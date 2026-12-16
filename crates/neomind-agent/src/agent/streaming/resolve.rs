use super::super::types::LargeDataCache;

/// Argument names that typically hold image/base64 data.
const IMAGE_ARG_NAMES: &[&str] = &["image", "image_base64", "base64_data", "image_data", "img"];

/// Tools that legitimately consume an image argument. The omitted-field
/// auto-inject below is gated on this list to prevent leaking user-uploaded
/// images into tools that have nothing to do with images (e.g. `file_write`,
/// `shell`, extension tools that log arguments).
const IMAGE_AWARE_TOOLS: &[&str] = &["image_edit", "vision"];

/// Resolve `$cached:tool_name` references in tool arguments by replacing them
/// with the full cached data. Also **auto-injects** cached image data for any
/// image-related argument — the LLM cannot reliably pass binary image data, so
/// explicit source references are preserved; placeholders can use the latest cache.
///
/// HTTP(S), internal/local paths, and explicit cache selections are preserved.
/// Normalize `$cached:<key>` or model typo `/cached:<key>` (with optional whitespace)
/// into the canonical `$cached:<key>` handle. Returns `None` for non-cache strings.
pub(crate) fn normalize_cached_ref(s: &str) -> Option<String> {
    let trimmed = s.trim();
    if let Some(rest) = trimmed.strip_prefix("$cached:") {
        Some(format!("$cached:{rest}"))
    } else {
        trimmed
            .strip_prefix("/cached:")
            .map(|rest| format!("$cached:{rest}"))
    }
}

pub(crate) fn resolve_cached_arguments(
    arguments: &serde_json::Value,
    cache: &LargeDataCache,
    tool_name: &str,
) -> serde_json::Value {
    resolve_cached_arguments_inner(arguments, cache, tool_name, true)
}

fn resolve_cached_arguments_inner(
    arguments: &serde_json::Value,
    cache: &LargeDataCache,
    tool_name: &str,
    is_root: bool,
) -> serde_json::Value {
    // file_read is the `$cached:` READ-BACK door: its `path` may BE a
    // reference, and expanding it here would inject the whole blob where a
    // path belongs — the exact "91,680 bytes resolved into a path argument"
    // failure observed on 2026-11-09. Pass file_read arguments through
    // VERBATIM; the dispatch layer serves the reference from the cache
    // itself (`try_cached_file_read`).
    if crate::tools::resolve_tool_name(tool_name) == "file_read" {
        return arguments.clone();
    }
    match arguments {
        // Explicit $cached: or /cached: reference → normalize & resolve
        serde_json::Value::String(s) if normalize_cached_ref(s).is_some() => {
            let norm = normalize_cached_ref(s).expect("checked Some");
            if let Some(resolved) = cache.resolve_reference(&norm) {
                tracing::info!(
                    reference = %norm,
                    resolved_bytes = resolved.len(),
                    "Resolved cached data reference in tool arguments"
                );
                serde_json::Value::String(resolved)
            } else {
                tracing::warn!(reference = %norm, "Cached data reference not found, keeping normalized ref");
                serde_json::Value::String(norm)
            }
        }
        serde_json::Value::Object(map) => {
            let mut resolved: serde_json::Map<String, serde_json::Value> = map
                .iter()
                .map(|(k, v)| {
                    let resolved_val = resolve_cached_arguments_inner(v, cache, tool_name, false);
                    // Auto-injection for image arguments:
                    // The LLM cannot reliably pass binary image data — it will copy
                    // truncated previews, output MIME types, or invent values.
                    // If we have cached image data, always prefer it over the LLM's value.
                    if IMAGE_ARG_NAMES.contains(&k.as_str())
                        && let serde_json::Value::String(ref s) = resolved_val
                    {
                        // Pass through valid HTTP(S) URLs, genuine inline data URIs,
                        // and explicit file/env references (while still replacing tiny/truncated placeholders).
                        let explicit_reference = v.as_str().is_some_and(|original| {
                            let trimmed = original.trim();
                            let is_genuine_data_uri = trimmed.starts_with("data:image/")
                                && trimmed.contains(";base64,")
                                && trimmed.len() >= 128
                                && !trimmed.contains("...")
                                && !trimmed.contains("<base64");
                            normalize_cached_ref(trimmed).is_some()
                                || is_genuine_data_uri
                                || trimmed.starts_with("http://")
                                || trimmed.starts_with("https://")
                                || trimmed.starts_with('/')
                                || trimmed.starts_with("./")
                                || trimmed.starts_with("$NEOMIND_IMAGES_DIR/")
                                || trimmed.starts_with("${NEOMIND_IMAGES_DIR}/")
                                || trimmed.starts_with("$NEOMIND_DATA_DIR/")
                                || trimmed.starts_with("${NEOMIND_DATA_DIR}/")
                        });
                        if !explicit_reference
                            && let Some((image_data, source)) =
                                cache.get_latest_image_for_tool(tool_name)
                        {
                            tracing::info!(
                                arg_name = %k,
                                original_preview = %s.chars().take(80).collect::<String>(),
                                source = %source,
                                injected_bytes = image_data.len(),
                                "Auto-injected cached image data (LLM cannot pass binary data)"
                            );
                            return (k.clone(), serde_json::Value::String(image_data));
                        }
                    }
                    (k.clone(), resolved_val)
                })
                .collect();
            // Defense-in-depth: if the LLM entirely OMITTED an image argument at
            // the top level (common when chat-uploaded or device images are cached
            // in context), inject it under the canonical root `image` key ONLY.
            // Skip when a non-empty `images` array is already present (multi-image vision).
            let has_images_array = resolved
                .get("images")
                .and_then(|v| v.as_array())
                .is_some_and(|arr| !arr.is_empty());
            if is_root
                && IMAGE_AWARE_TOOLS.contains(&tool_name)
                && !has_images_array
                && !resolved
                    .keys()
                    .any(|k| IMAGE_ARG_NAMES.contains(&k.as_str()))
                && let Some((image_data, source)) = cache.get_latest_image_for_tool(tool_name)
            {
                tracing::info!(
                    tool = %tool_name,
                    source = %source,
                    injected_bytes = image_data.len(),
                    "Auto-injected `image` field — LLM omitted all image args but cached user image exists"
                );
                resolved.insert("image".to_string(), serde_json::Value::String(image_data));
            }
            serde_json::Value::Object(resolved)
        }
        serde_json::Value::Array(arr) => serde_json::Value::Array(
            arr.iter()
                .map(|v| resolve_cached_arguments_inner(v, cache, tool_name, false))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Map simplified tool names to real tool names.
///
/// Simplified names are used in LLM prompts (e.g., "device.discover")
/// while real names are used in ToolRegistry (e.g., "list_devices").
///
/// NOTE: This now uses the unified ToolNameMapper to ensure consistency.
pub(crate) fn resolve_tool_name(simplified_name: &str) -> String {
    crate::tools::resolve_tool_name(simplified_name)
}

/// The `$cached:` TEXT read-back door (2026-11-09 round).
///
/// `file_read(path="$cached:<ref>")` reads the blob from the CURRENT
/// session/execution cache — the reference reaches the reader VERBATIM
/// (`resolve_cached_arguments` deliberately leaves file_read args
/// untouched). Serves character windows with a hard cap; unknown/evicted/
/// cross-session references produce an explicit error, never empty
/// content. Image references keep their existing consumers
/// (vision/image_edit via `resolve_cached_arguments`) — this door only
/// serves file_read.
///
/// Registry-gated (2026-11-09 review round): the door serves a read ONLY
/// when the tool is registered and NOT disabled — otherwise it returns
/// `None` and the call falls through to the regular registry execution,
/// which produces the same `Disabled`/`NotFound` error any other disabled
/// tool call gets. A cache short-circuit must never bypass the registry's
/// defense-in-depth checks.
///
/// Returns `None` when the call is not a (servable) cached read: normal
/// file reads, disabled/unregistered file_read, and every other tool flow
/// through the regular execution path unchanged.
#[cfg(test)]
pub fn try_cached_file_read(
    registry: &crate::toolkit::registry::ToolRegistry,
    tool_name: &str,
    arguments: &serde_json::Value,
    cache: &LargeDataCache,
) -> Option<crate::toolkit::ToolOutput> {
    try_cached_file_read_with_context(registry, tool_name, arguments, cache, None)
}

/// Context-budget-aware `$cached:` read-back door supporting both `query`
/// targeted search and `char_offset`/`char_length` pagination.
pub fn try_cached_file_read_with_context(
    registry: &crate::toolkit::registry::ToolRegistry,
    tool_name: &str,
    arguments: &serde_json::Value,
    cache: &LargeDataCache,
    max_context_tokens: Option<usize>,
) -> Option<crate::toolkit::ToolOutput> {
    let resolved = crate::tools::resolve_tool_name(tool_name);
    if resolved != "file_read" {
        return None;
    }
    // Existence + disabled-state check BEFORE touching the cache. Falling
    // through to registry execution preserves the exact Disabled/NotFound
    // errors the normal path would produce.
    if registry.get(&resolved).is_none() || registry.is_disabled(&resolved) {
        return None;
    }
    let raw_path = arguments.get("path")?.as_str()?;
    let path_owned = normalize_cached_ref(raw_path)?;
    let path = path_owned.as_str();
    if let Some(query) = arguments
        .get("query")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|q| !q.is_empty())
    {
        let limit = arguments
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize);
        return Some(cache.file_read_cached_search(path, query, limit));
    }
    let char_offset = arguments
        .get("char_offset")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;
    let char_length = arguments
        .get("char_length")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    Some(cache.file_read_cached_for_context(path, char_offset, char_length, max_context_tokens))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_image_selection_is_not_replaced_by_latest_upload() {
        let mut cache = LargeDataCache::new();
        cache.store_user_image("user_image", "data:image/png;base64,iVBORw0KGgo=");
        cache.store_user_image("selected", "data:image/jpeg;base64,/9j/AA==");
        for source in [
            "/api/images/device/image/selected.jpg",
            "/home/user/selected.jpg",
            "$cached:selected",
            "$cached:missing",
        ] {
            let args = serde_json::json!({"image":source});
            let actual = resolve_cached_arguments(&args, &cache, "vision");
            let expected = if source == "$cached:selected" {
                cache.resolve_reference(source).unwrap()
            } else {
                source.to_string()
            };
            assert_eq!(actual["image"], expected, "source {source}");
        }
    }

    #[test]
    fn test_resolve_cached_arguments_passthrough() {
        let cache = LargeDataCache::new();
        let args = serde_json::json!({"name": "test", "count": 42});
        let resolved = resolve_cached_arguments(&args, &cache, "image_edit");
        assert_eq!(resolved["name"], "test");
        assert_eq!(resolved["count"], 42);
    }

    #[test]
    fn test_resolve_cached_arguments_missing_ref() {
        let cache = LargeDataCache::new();
        let args = serde_json::json!("$cached:nonexistent");
        let resolved = resolve_cached_arguments(&args, &cache, "image_edit");
        // Should pass through as-is when ref not found
        assert_eq!(resolved, serde_json::json!("$cached:nonexistent"));
    }

    #[test]
    fn test_http_urls_passed_through() {
        let cache = LargeDataCache::new();
        let args = serde_json::json!({"image": "https://example.com/img.png"});
        let resolved = resolve_cached_arguments(&args, &cache, "image_edit");
        assert_eq!(resolved["image"], "https://example.com/img.png");
    }

    #[test]
    fn test_resolve_tool_name_passthrough() {
        // Unknown simplified names should pass through unchanged
        let result = resolve_tool_name("unknown_tool");
        assert_eq!(result, "unknown_tool");
    }

    fn registry_with_file_read() -> crate::toolkit::registry::ToolRegistry {
        let mut registry = crate::toolkit::registry::ToolRegistry::new();
        registry.register(std::sync::Arc::new(
            crate::toolkit::file_read::FileReadTool::new(std::env::temp_dir()),
        ));
        registry
    }

    /// The `$cached:` read-back door only serves file_read with a
    /// reference path — every other call (other tools, plain file reads,
    /// DISABLED or unregistered file_read) flows through the regular
    /// execution path unchanged.
    #[test]
    fn try_cached_file_read_door_contract() {
        let mut cache = LargeDataCache::new();
        let payload = "{\"history\":[1,2,3]} ".repeat(4_000); // >32KB
        cache.store("shell.stdout", &payload);
        let registry = registry_with_file_read();
        let ref_args = serde_json::json!({"path": "$cached:shell.stdout", "char_offset": 10, "char_length": 500});

        // Not file_read → None (vision/shell keep their own paths).
        assert!(
            try_cached_file_read(
                &registry,
                "vision",
                &serde_json::json!({"image": "$cached:shell.stdout"}),
                &cache
            )
            .is_none()
        );
        assert!(
            try_cached_file_read(
                &registry,
                "shell",
                &serde_json::json!({"command": "cat x"}),
                &cache
            )
            .is_none()
        );
        // file_read with a NORMAL path → None (regular file execution).
        assert!(
            try_cached_file_read(
                &registry,
                "file_read",
                &serde_json::json!({"path": "logs/app.log", "offset": 1}),
                &cache
            )
            .is_none()
        );
        // UNREGISTERED file_read → None (registry NotFound governs).
        let empty = crate::toolkit::registry::ToolRegistry::new();
        assert!(try_cached_file_read(&empty, "file_read", &ref_args, &cache).is_none());
        // DISABLED file_read → None (falls through to the registry gate).
        let disabled = registry_with_file_read();
        disabled.set_disabled(std::collections::HashSet::from(["file_read".to_string()]));
        assert!(try_cached_file_read(&disabled, "file_read", &ref_args, &cache).is_none());

        // Registered + enabled + reference → served from the cache, verbatim
        // ref in, windowed content out, char params honored.
        let out = try_cached_file_read(&registry, "file_read", &ref_args, &cache)
            .expect("door serves cached reads");
        assert!(out.success);
        let data = &out.data;
        assert_eq!(data["reference"], "$cached:shell.stdout");
        assert_eq!(data["char_offset"], serde_json::json!(10));
        assert_eq!(data["returned_chars"], serde_json::json!(500));
        assert_eq!(
            data["content"].as_str().unwrap(),
            &payload.chars().skip(10).take(500).collect::<String>()
        );

        // Unknown ref → the door still answers, with an explicit error.
        let out = try_cached_file_read(
            &registry,
            "file_read",
            &serde_json::json!({"path": "$cached:gone#1234abcd"}),
            &cache,
        )
        .expect("door answers even on failure");
        assert!(!out.success);
        assert!(
            out.error
                .unwrap_or_default()
                .contains("Unknown $cached reference"),
            "explicit unknown-ref error"
        );
    }

    /// Fallthrough contract: when the door declines a DISABLED file_read,
    /// the regular registry execution produces the Disabled error — the
    /// same refusal any other disabled tool call gets.
    #[tokio::test]
    async fn disabled_file_read_gets_registry_disabled_error() {
        let registry = registry_with_file_read();
        registry.set_disabled(std::collections::HashSet::from(["file_read".to_string()]));
        let err = registry
            .execute("file_read", serde_json::json!({"path": "x"}))
            .await
            .unwrap_err();
        assert!(
            matches!(err, crate::toolkit::error::ToolError::Disabled(ref n) if n == "file_read"),
            "registry refuses disabled tool: {:?}",
            err
        );
    }

    /// The resolver must NOT expand `$cached:` references inside file_read
    /// arguments — the ref has to reach the read-back door VERBATIM (the
    /// 2026-11-09 incident had 91,680 bytes resolved INTO the path arg).
    #[test]
    fn resolver_leaves_file_read_refs_verbatim() {
        let mut cache = LargeDataCache::new();
        let payload = "x".repeat(91_680);
        cache.store("shell.stdout", &payload);

        let args = serde_json::json!({"path": "$cached:shell.stdout", "char_offset": 0});
        let resolved = resolve_cached_arguments(&args, &cache, "file_read");
        assert_eq!(
            resolved["path"], "$cached:shell.stdout",
            "path stays the REFERENCE, not the expanded blob"
        );
        assert_eq!(resolved["char_offset"], serde_json::json!(0));

        // Control: image consumers keep full resolution (unchanged path).
        let img_args = serde_json::json!({"image": "$cached:user_image"});
        let resolved_img = resolve_cached_arguments(&img_args, &cache, "vision");
        assert_eq!(
            resolved_img["image"], "$cached:user_image",
            "unknown image ref still passes through as-is for vision"
        );
    }

    /// Regression: when the LLM omits the `image` field entirely but the user
    /// uploaded an image to chat (cached as `user_image`), we must inject it
    /// so tools like `image_edit` don't fail with "missing field `image`".
    #[test]
    fn test_omitted_image_field_auto_injected_from_user_upload() {
        let mut cache = LargeDataCache::new();
        // Must exceed CACHE_THRESHOLD_BYTES (32KB) or store() passes through unchanged.
        // Use a fake base64 data URL of the right size.
        let big_b64: String = "A".repeat(40_000);
        let data_url = format!("data:image/png;base64,{}", big_b64);
        let _summary = cache.store("user_image", &data_url);

        // LLM omitted `image` field entirely — args only have `operations`.
        let args = serde_json::json!({
            "operations": [{"type": "crop", "x": 0, "y": 0, "width": 10, "height": 10}]
        });
        let resolved = resolve_cached_arguments(&args, &cache, "image_edit");

        // `image` should now be present, with the cached data URL.
        assert!(
            resolved.get("image").is_some(),
            "image field should be auto-injected; got: {}",
            resolved
        );
        let injected = resolved["image"].as_str().unwrap();
        assert!(
            injected.contains("data:image/png;base64,"),
            "injected value should be the data URL, got: {}...",
            &injected[..injected.len().min(50)]
        );
    }

    /// PRIVACY REGRESSION: a tool that is NOT image-aware (e.g. file_write,
    /// shell, extension tools) must NOT have a cached user image silently
    /// injected into its arguments. Such tools may log args verbatim, which
    /// would leak the user's uploaded image as base64 in their logs.
    #[test]
    fn test_no_injection_for_non_image_aware_tool() {
        let mut cache = LargeDataCache::new();
        let big_b64: String = "P".repeat(40_000);
        let data_url = format!("data:image/png;base64,{}", big_b64);
        cache.store("user_image", &data_url);

        // LLM called file_write with no image arg.
        let args = serde_json::json!({"path": "/tmp/x", "content": "hi"});
        let resolved = resolve_cached_arguments(&args, &cache, "file_write");
        assert!(
            resolved.get("image").is_none(),
            "non-image-aware tool must NOT receive auto-injected image data; got: {}",
            resolved
        );
    }

    /// Sanity: when LLM already provided an `image` arg (non-URL), the inject
    /// path still overwrites it with the cached value — this is the existing
    /// behavior and the new "missing field" branch must not interfere.
    #[test]
    fn test_present_non_url_image_arg_overwritten_by_cache() {
        let mut cache = LargeDataCache::new();
        let big_b64: String = "B".repeat(40_000);
        let data_url = format!("data:image/png;base64,{}", big_b64);
        cache.store("user_image", &data_url);

        // LLM passed a garbage/truncated preview.
        let args = serde_json::json!({"image": "data:image/png;base64,AAAA"});
        let resolved = resolve_cached_arguments(&args, &cache, "image_edit");
        let injected = resolved["image"].as_str().unwrap();
        assert!(
            injected.len() > 100,
            "expected full cached data URL, got len {}",
            injected.len()
        );
    }

    /// Sanity: HTTP URLs must still pass through even when cache has data.
    #[test]
    fn test_http_url_not_overwritten_when_cache_has_image() {
        let mut cache = LargeDataCache::new();
        let big_b64: String = "C".repeat(40_000);
        let data_url = format!("data:image/png;base64,{}", big_b64);
        cache.store("user_image", &data_url);

        let args = serde_json::json!({"image": "https://example.com/photo.jpg"});
        let resolved = resolve_cached_arguments(&args, &cache, "image_edit");
        assert_eq!(resolved["image"], "https://example.com/photo.jpg");
    }

    /// Sanity: no injection when there's no cached user image.
    #[test]
    fn test_no_injection_when_cache_empty() {
        let cache = LargeDataCache::new();
        let args = serde_json::json!({"operations": []});
        let resolved = resolve_cached_arguments(&args, &cache, "image_edit");
        // `image` should NOT be auto-added.
        assert!(resolved.get("image").is_none());
    }

    /// Regression (task #50, "Garbage Monitoring"): a scheduled/event agent
    /// receives its bound device image ONLY as a multimodal vision part. The
    /// LLM cannot reproduce base64 from a vision embedding, so it emits a
    /// truncated/fragmentary `data:image/jpeg;base64,...` (recognizable JPEG
    /// header, junk body) into an extension tool's `image` arg — the extension
    /// then decodes garbage and returns `null`.
    ///
    /// When the cache is seeded with the real bound image (`seed_bound_image`),
    /// the existing present-arg overwrite path must replace that fragment with
    /// the full image, for ANY tool whose arg name is image-shaped (extension
    /// tools are deliberately NOT in IMAGE_AWARE_TOOLS, but the present-arg
    /// branch is name-based, not tool-gated).
    #[test]
    fn seeded_bound_image_replaces_llm_fragment_for_extension_tool() {
        let mut cache = LargeDataCache::new();
        // The real bound image (a data URL the agent injects into the cache).
        let real_b64 = "U".repeat(8192);
        let bound_url = format!("data:image/jpeg;base64,{}", real_b64);
        cache.seed_bound_image(&bound_url);

        // What the LLM actually emitted — a fragment starting with the
        // well-known JPEG data-URI header, but NOT the real image bytes.
        let llm_fragment = "data:image/jpeg;base64,/9j/4AAQSkZJRgABAQEASABIAAD";
        let args = serde_json::json!({ "image": llm_fragment });

        // Extension tool name — not in IMAGE_AWARE_TOOLS.
        let resolved =
            resolve_cached_arguments(&args, &cache, "yolo-device-inference:analyze_image");

        let got = resolved["image"].as_str().expect("image arg present");
        assert_ne!(
            got, llm_fragment,
            "LLM's truncated fragment must not pass through to the extension"
        );
        assert!(
            got.contains(&real_b64),
            "extension should receive the real bound image, got: {}...",
            &got[..got.len().min(80)]
        );
    }

    /// `seed_bound_image` must work even for a small bound image (the regular
    /// `store()` skips anything under the 32KB threshold, which would leave
    /// small device images uninjected — the exact task #50 failure mode).
    #[test]
    fn seed_bound_image_bypasses_size_threshold() {
        let mut cache = LargeDataCache::new();
        // ~1KB — well under CACHE_THRESHOLD_BYTES (32KB).
        let small_b64 = "Q".repeat(1024);
        let bound_url = format!("data:image/png;base64,{}", small_b64);
        cache.seed_bound_image(&bound_url);

        // get_latest_image must surface it despite being tiny.
        let (data, _key) = cache.get_latest_image().expect("small bound image seeded");
        assert!(
            data.contains(&small_b64),
            "seeded small image should be retrievable via get_latest_image"
        );
    }

    #[test]
    fn try_cached_file_read_dispatches_query_search_and_respects_disabled_gate() {
        let mut cache = LargeDataCache::new();
        cache.store(
            "big",
            &format!(
                r#"{{"devices":[{{"id":"a1","status":"online"}},{{"id":"chiller-99","status":"critical"}}],"pad":"{}"}}"#,
                "x".repeat(40_000)
            ),
        );

        let registry = registry_with_file_read();
        let out = try_cached_file_read_with_context(
            &registry,
            "file_read",
            &serde_json::json!({"path": "$cached:big", "query": "critical"}),
            &cache,
            Some(16_384),
        )
        .expect("must intercept cached query read");
        assert!(out.success);
        assert_eq!(out.data["match_count"], serde_json::json!(1));
        assert!(
            out.data["matches"][0]["content"]
                .as_str()
                .unwrap()
                .contains("chiller-99")
        );

        registry.disable("file_read");
        assert!(
            try_cached_file_read_with_context(
                &registry,
                "file_read",
                &serde_json::json!({"path": "$cached:big", "query": "critical"}),
                &cache,
                Some(16_384),
            )
            .is_none(),
            "disabled file_read must fall through to registry gate"
        );
    }

    #[test]
    fn image_edit_preserves_original_user_image_while_vision_prefers_latest_edit() {
        let mut cache = LargeDataCache::new();
        let orig_b64 = "ORIGINALPHOTOBASE64PAYLOAD";
        let orig_url = format!("data:image/jpeg;base64,{orig_b64}");
        cache.store_user_image("user_image", &orig_url);

        cache.store_latest_image_ref("/api/images/edit1.jpg");

        // Explicit references remain distinct.
        assert_eq!(
            resolve_cached_arguments(
                &serde_json::json!("$cached:user_image"),
                &cache,
                "image_edit"
            ),
            serde_json::json!(orig_url)
        );
        assert_eq!(
            resolve_cached_arguments(
                &serde_json::json!("$cached:edited_image"),
                &cache,
                "image_edit"
            ),
            serde_json::json!("/api/images/edit1.jpg")
        );

        // Omitting `image` on `image_edit` injects the original `user_image` (no edit stacking).
        let edit_omitted = resolve_cached_arguments(
            &serde_json::json!({"ops": [{"op": "draw_text", "text": "Orange Tabby"}]}),
            &cache,
            "image_edit",
        );
        assert_eq!(edit_omitted["image"], serde_json::json!(orig_url));

        // Explicit URL / `$cached:edited_image` still lets `image_edit` chain edits.
        let edit_chained = resolve_cached_arguments(
            &serde_json::json!({"image": "/api/images/edit1.jpg", "ops": []}),
            &cache,
            "image_edit",
        );
        assert_eq!(
            edit_chained["image"],
            serde_json::json!("/api/images/edit1.jpg")
        );

        // Omitting `image` on `vision` inspects the latest edit.
        let vision_omitted = resolve_cached_arguments(&serde_json::json!({}), &cache, "vision");
        assert_eq!(
            vision_omitted["image"],
            serde_json::json!("/api/images/edit1.jpg")
        );

        // A new upload to `user_image` supersedes the prior edit for `vision`.
        let new_b64 = "SECONDPHOTOBASE64PAYLOAD";
        let new_url = format!("data:image/jpeg;base64,{new_b64}");
        cache.store_user_image("user_image", &new_url);
        let vision_after_new_upload =
            resolve_cached_arguments(&serde_json::json!({}), &cache, "vision");
        assert_eq!(vision_after_new_upload["image"], serde_json::json!(new_url));
    }

    #[test]
    fn slash_cached_typo_normalizes_for_vision_and_file_read_and_env_image_stays_explicit() {
        let mut cache = LargeDataCache::new();
        let big_payload = format!("hello cached stdout\n{}", "x".repeat(40_000));
        cache.store("shell_stdout", &big_payload);
        let slash_typo = "/cached:shell_stdout";

        // file_read handles `/cached:...` identically to `$cached:...`
        let reg = registry_with_file_read();
        let read_out = try_cached_file_read_with_context(
            &reg,
            "file_read",
            &serde_json::json!({ "path": slash_typo }),
            &cache,
            Some(4096),
        )
        .expect("file_read must resolve /cached: typo");
        assert!(read_out.success);
        assert!(
            read_out.data["content"]
                .as_str()
                .unwrap_or("")
                .contains("hello cached stdout")
        );

        // vision resolves `/cached:user_image` and keeps `$NEOMIND_IMAGES_DIR/...` un-overwritten.
        cache.store_user_image("user_image", "data:image/png;base64,AAA");
        let vision_slash = resolve_cached_arguments(
            &serde_json::json!({ "image": "/cached:user_image" }),
            &cache,
            "vision",
        );
        assert_eq!(
            vision_slash["image"],
            serde_json::json!("data:image/png;base64,AAA")
        );

        let explicit_env = resolve_cached_arguments(
            &serde_json::json!({ "image": "$NEOMIND_IMAGES_DIR/out.png" }),
            &cache,
            "vision",
        );
        assert_eq!(
            explicit_env["image"],
            serde_json::json!("$NEOMIND_IMAGES_DIR/out.png")
        );
    }

    #[test]
    fn resolve_cached_arguments_never_injects_image_into_nested_operation_objects() {
        let mut cache = LargeDataCache::new();
        cache.store_source_image_ref("/api/images/2222222/image_data/orig.jpg");

        let args_with_omitted_image = serde_json::json!({
            "operations": [
                { "type": "draw_circle", "cx": 100, "cy": 100, "radius": 25 },
                { "type": "draw_polygon", "points": [{"x": 10, "y": 20}, {"x": 30, "y": 40}] }
            ]
        });
        let resolved = resolve_cached_arguments(&args_with_omitted_image, &cache, "image_edit");
        assert_eq!(
            resolved["image"],
            serde_json::json!("/api/images/2222222/image_data/orig.jpg")
        );
        for op in resolved["operations"].as_array().unwrap() {
            assert!(
                op.get("image").is_none(),
                "nested op must not get image: {op}"
            );
            if let Some(pts) = op.get("points").and_then(|p| p.as_array()) {
                for pt in pts {
                    assert!(pt.get("image").is_none(), "point must not get image: {pt}");
                }
            }
        }
    }

    #[test]
    fn device_source_image_prevents_image_edit_stacking_without_user_upload() {
        let mut cache = LargeDataCache::new();
        cache.store_source_image_ref("/api/images/2222222/image_data/orig.jpg");
        cache.store_latest_image_ref("/api/images/edit1.jpg");

        let edit_omitted = resolve_cached_arguments(
            &serde_json::json!({"operations": [{"type": "draw_rect", "x": 1, "y": 2, "width": 10, "height": 10}]}),
            &cache,
            "image_edit",
        );
        assert_eq!(
            edit_omitted["image"],
            serde_json::json!("/api/images/2222222/image_data/orig.jpg")
        );

        let vision_omitted = resolve_cached_arguments(
            &serde_json::json!({"prompt": "check edit"}),
            &cache,
            "vision",
        );
        assert_eq!(
            vision_omitted["image"],
            serde_json::json!("/api/images/edit1.jpg")
        );
    }

    #[test]
    fn resolve_cached_arguments_preserves_vision_images_array_without_injecting_root_image() {
        let mut cache = LargeDataCache::new();
        cache.store_user_image("user_upload", "data:image/png;base64,USER_LATEST");
        let cam2_data = format!("data:image/jpeg;base64,{}", "A".repeat(40_000));
        cache.store("cam2", &cam2_data);

        let obj_args = serde_json::json!({
            "images": [
                {"image": "/api/images/cam1/image/1.jpg", "label": "Cam 1"},
                {"image": "$cached:cam2", "label": "Cam 2"}
            ],
            "prompt": "Compare"
        });
        let resolved_obj = resolve_cached_arguments(&obj_args, &cache, "vision");
        assert!(
            resolved_obj.get("image").is_none(),
            "root image must not be auto-injected when images array is present: {resolved_obj}"
        );
        assert_eq!(
            resolved_obj["images"][0]["image"],
            serde_json::json!("/api/images/cam1/image/1.jpg")
        );
        assert_eq!(
            resolved_obj["images"][0]["label"],
            serde_json::json!("Cam 1")
        );
        assert_eq!(
            resolved_obj["images"][1]["image"],
            serde_json::json!(cam2_data)
        );
        assert_eq!(
            resolved_obj["images"][1]["label"],
            serde_json::json!("Cam 2")
        );

        let str_args = serde_json::json!({
            "images": ["/api/images/cam1/1.jpg", "$cached:cam2"],
            "prompt": "Compare"
        });
        let resolved_str = resolve_cached_arguments(&str_args, &cache, "vision");
        assert!(resolved_str.get("image").is_none());
        assert_eq!(
            resolved_str["images"][0],
            serde_json::json!("/api/images/cam1/1.jpg")
        );
        assert_eq!(resolved_str["images"][1], serde_json::json!(cam2_data));
    }

    #[test]
    fn resolve_cached_arguments_keeps_genuine_data_uri_in_images_and_replaces_truncated() {
        let mut cache = LargeDataCache::new();
        cache.store_user_image("user_upload", "data:image/png;base64,USER_CACHED_LATEST");

        let genuine = format!("data:image/png;base64,{}", "B".repeat(160));
        let args = serde_json::json!({
            "images": [
                {"image": genuine, "label": "Inline"},
                {"image": "data:image/png;base64,...", "label": "Truncated"},
                {"image": "data:image/png;base64,<base64>", "label": "Placeholder"}
            ],
            "prompt": "Compare"
        });
        let resolved = resolve_cached_arguments(&args, &cache, "vision");
        assert_eq!(resolved["images"][0]["image"], serde_json::json!(genuine));
        assert_eq!(
            resolved["images"][1]["image"],
            serde_json::json!("data:image/png;base64,USER_CACHED_LATEST")
        );
        assert_eq!(
            resolved["images"][2]["image"],
            serde_json::json!("data:image/png;base64,USER_CACHED_LATEST")
        );
    }
}
