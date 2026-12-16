//! Vision tool for multi-modal image analysis using VLM backends.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use neomind_core::llm::backend::{LlmInput, LlmRuntime};
use neomind_core::message::{Content, ContentPart, Message, MessageRole};
use neomind_core::tools::ToolCategory;
use serde_json::Value;
use tokio::sync::RwLock;

use super::error::{Result, ToolError};
use super::tool::{Tool, ToolOutput, object_schema, string_property};
use crate::image_utils::{is_private_host, resolve_image};
use crate::llm_backends::LlmBackendInstanceManager;

/// Maximum image size in bytes (10 MB). VLMs typically downsample to
/// ~448-672px anyway, so 10 MB is more than sufficient.
const MAX_IMAGE_SIZE: usize = 10 * 1024 * 1024;

/// Configuration for the vision tool.
#[derive(Debug, Clone)]
pub struct VisionConfig {
    /// Whether the vision tool is enabled (controlled by auto-detection).
    pub enabled: bool,
    /// Optional: explicit VLM backend ID to use.
    pub vlm_backend_id: Option<String>,
    /// Maximum tokens for VLM response (default 1024).
    pub max_tokens: u32,
    /// Timeout for HTTP image fetch in seconds (default 10).
    pub capture_timeout_secs: u64,
    /// Maximum image dimension (width/height) in pixels for VLM dispatch (default 1280).
    /// Images fetched via HTTP or read from disk are downscaled to fit within this
    /// box before base64 encoding. VLMs internally downsample to ~448-672px, so
    /// 1280 preserves full perceivable detail while cutting bandwidth 3-5x on
    /// cloud backends. Set to 0 to disable resizing (send original).
    pub max_image_dim: u32,
}

impl Default for VisionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            vlm_backend_id: None,
            max_tokens: 1024,
            capture_timeout_secs: crate::toolkit::timeouts::vision_capture().as_secs(),
            max_image_dim: 1280,
        }
    }
}

/// Vision tool — analyzes images using a vision-language model.
///
/// Accepts base64 data, data URLs, local file paths, or HTTP/HTTPS URLs.
/// Returns natural language analysis of the image content.
/// Process-local health tracking for VLM candidate backends. Lets
/// `resolve_vlm_candidates` skip backends that recently failed in a way that
/// either won't self-heal soon (404 model-missing, 403/quota exhausted) or
/// just needs a short cool-down (429 rate limit, a "can't see the image"
/// reply from a fake-multimodal model). Every window is best-effort: when
/// all candidates are blocked, `resolve_vlm_candidates` falls back to the
/// full list, so vision never hard-deadlocks on stale state.
#[derive(Debug, Default)]
struct VlmHealthTable {
    /// Hard failures (404 model-not-found, 403/quota). Won't recover without
    /// admin action (reinstall model, top up quota), so a long window.
    hard: HashMap<String, Instant>,
    /// "Produced no usable analysis" — a model marked multimodal that can't
    /// actually see images. Stable per model, but shorter than hard so a
    /// future model swap / re-check still gets a chance.
    cant_see: HashMap<String, Instant>,
    /// Transient: 429 rate limit / network. Recovers quickly.
    rate_limited: HashMap<String, Instant>,
}

impl VlmHealthTable {
    const HARD_TTL: Duration = Duration::from_secs(600);
    const CANT_SEE_TTL: Duration = Duration::from_secs(300);
    const RATE_TTL: Duration = Duration::from_secs(60);

    /// Record a runtime error from a candidate. Classifies by content:
    /// 404 / model-not-found / 403 / quota → hard; 429 / rate-limit → rate;
    /// anything else is ignored (don't penalize one-off unknown errors).
    fn record_failure(&mut self, id: &str, err: &str) {
        let e = err.to_lowercase();
        let now = Instant::now();
        if e.contains("404")
            || e.contains("not found")
            || e.contains("insufficient_quota")
            || e.contains("free quota")
            || e.contains("freetieronly")
            || e.contains("quota")
            || e.contains("403")
        {
            self.hard.insert(id.to_string(), now);
        } else if e.contains("429") || e.contains("rate limit") || e.contains("rate_limit") {
            self.rate_limited.insert(id.to_string(), now);
        }
        // Unknown error → don't penalize (could be a one-off transient).
    }

    /// Record a "produced no usable analysis" (empty or can't-see reply).
    fn record_cant_see(&mut self, id: &str) {
        self.cant_see.insert(id.to_string(), Instant::now());
    }

    /// Clear all failure records for a backend that just succeeded.
    fn clear(&mut self, id: &str) {
        self.hard.remove(id);
        self.cant_see.remove(id);
        self.rate_limited.remove(id);
    }

    /// True if `id` is still inside any failure cool-down window.
    fn is_blocked(&self, id: &str) -> bool {
        let now = Instant::now();
        Self::within(self.hard.get(id), Self::HARD_TTL, now)
            || Self::within(self.cant_see.get(id), Self::CANT_SEE_TTL, now)
            || Self::within(self.rate_limited.get(id), Self::RATE_TTL, now)
    }

    fn within(ts: Option<&Instant>, ttl: Duration, now: Instant) -> bool {
        match ts {
            Some(t) => now.duration_since(*t) < ttl,
            None => false,
        }
    }
}

/// Id prefix marking the platform's LOCAL vision companion instance. The
/// prefix is the cross-crate contract (defined in neomind-api's
/// builtin_llm::handlers); duplicated here as a literal so this crate stays
/// decoupled — keep the two in sync.
const LOCAL_COMPANION_PREFIX: &str = "builtin-vlm-";

fn is_local_companion(id: &str) -> bool {
    id.starts_with(LOCAL_COMPANION_PREFIX)
}

pub struct VisionTool {
    llm_manager: Arc<LlmBackendInstanceManager>,
    config: VisionConfig,
    http_client: reqwest::Client,
    /// Process-local VLM candidate health: backends that recently failed in a
    /// non-self-healing way (404 model-missing, 403/quota) or that need a
    /// short cool-down (429, "can't see the image"). Lets
    /// `resolve_vlm_candidates` skip known-bad backends instead of re-trying
    /// them every call — each 429 also pays a multi-second backoff.
    health: Arc<RwLock<VlmHealthTable>>,
}

impl VisionTool {
    /// Create a new vision tool.
    pub fn new(config: VisionConfig, llm_manager: Arc<LlmBackendInstanceManager>) -> Self {
        // Custom redirect policy: validate each redirect target against SSRF rules,
        // matching the pattern used by WebFetchTool.
        let redirect_policy = reqwest::redirect::Policy::custom(|attempt| {
            let url = attempt.url().clone();
            if let Err(e) = validate_url(&url) {
                tracing::warn!(url = %url, error = %e, "Vision: redirect blocked by SSRF check");
                return attempt.error(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("Redirect to '{}' blocked: {}", url, e),
                ));
            }
            if attempt.previous().len() >= 5 {
                return attempt.error(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "Too many redirects",
                ));
            }
            attempt.follow()
        });

        let http_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(config.capture_timeout_secs))
            .redirect(redirect_policy)
            .no_proxy()
            .build()
            .expect("Failed to build reqwest client for vision tool");

        Self {
            llm_manager,
            config,
            http_client,
            health: Arc::new(RwLock::new(VlmHealthTable::default())),
        }
    }

    /// Resolve VLM candidate runtimes for image analysis, in priority order.
    ///
    /// Returns MULTIPLE candidates so `analyze` can fall through on a 404
    /// (model marked multimodal but not actually installed) to the next
    /// multimodal backend, instead of failing the whole tool on one bad backend.
    ///
    /// Priority order (de-duplicated):
    /// 1. Explicit `vlm_backend_id` in config (and `model` param, handled above)
    /// 2. Other multimodal-capable instances (dedicated VLMs)
    /// 3. Current active backend (fallback) — tried last because a backend's
    ///    `supports_multimodal` flag can be wrong (a text model wrongly marked
    ///    multimodal); preferring a dedicated VLM avoids burning a round on the
    ///    active backend's false claim before health-tracking demotes it.
    async fn resolve_vlm_candidates(
        &self,
        model: Option<&str>,
    ) -> Result<Vec<(String, Arc<dyn LlmRuntime>)>> {
        let mut candidates: Vec<(String, Arc<dyn LlmRuntime>)> = Vec::new();
        let mut seen = std::collections::HashSet::new();

        // 0. Explicit `model` param — pin a specific VLM by model name. Use
        //    this when the auto-picked model can't handle images (text-only
        //    model wrongly marked multimodal). Case-insensitive substring on
        //    inst.model. Pinned first so it's tried before the fallbacks.
        if let Some(m) = model {
            let needle = m.to_lowercase();
            for inst in self.llm_manager.list_instances() {
                if inst.model.to_lowercase().contains(&needle)
                    && !seen.contains(&inst.id)
                    && let Ok(rt) = self.llm_manager.get_runtime(&inst.id).await
                {
                    seen.insert(inst.id.clone());
                    candidates.push((inst.id.clone(), rt));
                }
            }
        }

        // 1. Explicit backend ID
        if let Some(ref id) = self.config.vlm_backend_id
            && let Ok(rt) = self.llm_manager.get_runtime(id).await
        {
            seen.insert(id.clone());
            candidates.push((id.clone(), rt));
        }

        // 2. Other multimodal-capable instances (dedicated VLMs) — preferred
        //    over the active backend. A backend's `supports_multimodal` flag
        //    can be wrong (text model wrongly marked multimodal), and the
        //    active chat backend is the most common offender, so trying a
        //    dedicated VLM first avoids a wasted failed round before
        //    health-tracking demotes the fake-multimodal active backend.
        //    Within this tier, LOCAL companions (`builtin-vlm-*`) come before
        //    cloud VLMs — same-or-better quality for describe-the-image calls
        //    at zero cost and LAN latency (the local-companion feature made
        //    this tier routinely non-empty; keep the prefix literal in sync
        //    with builtin_llm::handlers::companion_instance_id in
        //    neomind-api).
        // The active backend is EXCLUDED here even when it claims
        // multimodal — tier 3 owns it, keeping "active last" deterministic
        // (list_instances order is a DashMap artifact, not a priority).
        let active_id = self.llm_manager.get_active_instance().map(|i| i.id);
        let mut multimodal: Vec<_> = self
            .llm_manager
            .list_instances()
            .into_iter()
            .filter(|inst| {
                inst.capabilities.supports_multimodal
                    && !seen.contains(&inst.id)
                    && Some(&inst.id) != active_id.as_ref()
            })
            .collect();
        multimodal.sort_by_key(|inst| !is_local_companion(&inst.id));
        for inst in multimodal {
            if let Ok(rt) = self.llm_manager.get_runtime(&inst.id).await {
                seen.insert(inst.id.clone());
                candidates.push((inst.id.clone(), rt));
            }
        }

        // 3. Active backend (fallback) — only reached if no dedicated VLM was
        //    found above. Gated on supports_multimodal; if that flag is a false
        //    positive, health-tracking demotes it after one failure.
        if let Some(active) = self.llm_manager.get_active_instance()
            && active.capabilities.supports_multimodal
            && !seen.contains(&active.id)
            && let Ok(rt) = self.llm_manager.get_runtime(&active.id).await
        {
            seen.insert(active.id.clone());
            candidates.push((active.id.clone(), rt));
        }

        if candidates.is_empty() {
            return Err(ToolError::ConfigurationError(
                "No vision model configured. Install the built-in vision companion (Model Wizard -> Vision Companion / builtin-llm models with role vlm), or register any multimodal backend (cloud or Ollama) and it will be picked up automatically.".into(),
            ));
        }
        // Drop backends still inside a failure cool-down window, so we don't
        // re-try a 404-model / quota-exhausted / rate-limited backend on every
        // call. If ALL candidates are blocked, keep the full list rather than
        // hard-failing — a window may be about to expire, or the user pinned a
        // `model` that's temporarily blocked and deserves one attempt.
        let blocked: Vec<String> = {
            let h = self.health.read().await;
            candidates
                .iter()
                .filter_map(|(id, _)| {
                    if h.is_blocked(id) {
                        Some(id.clone())
                    } else {
                        None
                    }
                })
                .collect()
        };
        if blocked.len() < candidates.len() {
            candidates.retain(|(id, _)| !blocked.contains(id));
        }
        Ok(candidates)
    }

    /// Resolve image input to (base64_data, mime_type).
    ///
    /// Wraps the free `image_utils::resolve_image` (raw bytes) and applies
    /// vision's resize-on-input behavior via `process_image_bytes`. The free
    /// function returns raw bytes; vision base64-encodes (after optional
    /// Lanczos3 downscale per `config.max_image_dim`) for VLM dispatch.
    async fn resolve_image(
        &self,
        image: &str,
    ) -> Result<(String, String, Option<(u32, u32)>, Option<(u32, u32)>)> {
        let (bytes, mime): (Vec<u8>, String) =
            resolve_image(image, &self.http_client, MAX_IMAGE_SIZE)
                .await
                .map_err(ToolError::from)?;
        Ok(self.process_image_bytes(bytes, &mime).await)
    }

    /// Process raw image bytes: optionally resize to `max_image_dim`, extract
    /// original and dispatched pixel dimensions, then base64-encode. Runs on `spawn_blocking`.
    async fn process_image_bytes(
        &self,
        bytes: Vec<u8>,
        detected_mime: &str,
    ) -> (String, String, Option<(u32, u32)>, Option<(u32, u32)>) {
        let max_dim = self.config.max_image_dim;
        let mime_owned = detected_mime.to_string();
        match tokio::task::spawn_blocking(move || {
            let orig_dims = image::ImageReader::new(std::io::Cursor::new(&bytes))
                .with_guessed_format()
                .ok()
                .and_then(|r| r.into_dimensions().ok());
            let (final_bytes, mime) = resize_image_if_needed(bytes, &mime_owned, max_dim);
            let sent_dims = image::ImageReader::new(std::io::Cursor::new(&final_bytes))
                .with_guessed_format()
                .ok()
                .and_then(|r| r.into_dimensions().ok())
                .or(orig_dims);
            let dims = orig_dims.or(sent_dims);
            let b64 =
                base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &final_bytes);
            (b64, mime, dims, sent_dims)
        })
        .await
        {
            Ok(result) => result,
            Err(e) => {
                tracing::error!(error = %e, "spawn_blocking panicked during image processing; image lost");
                // Bytes were moved into the closure and are unrecoverable on panic.
                // Return an explicit empty result so the caller surfaces a VLM error
                // rather than silently sending corrupt data.
                (String::new(), detected_mime.to_string(), None, None)
            }
        }
    }

    /// Run VLM analysis on the resolved image.
    ///
    /// Tries each candidate VLM backend in priority order. A failure on one
    /// (404 model-not-found, empty response, etc.) falls through to the next
    /// — a backend can be marked multimodal yet have its model uninstalled,
    /// and that shouldn't kill the whole tool. Only when ALL candidates fail
    /// is a clear error returned naming every backend tried.
    async fn analyze(
        &self,
        data: &str,
        mime: &str,
        prompt: &str,
        model: Option<&str>,
    ) -> Result<String> {
        let candidates = self.resolve_vlm_candidates(model).await?;
        let mut errors: Vec<String> = Vec::new();

        for (id, runtime) in &candidates {
            let msg = Message::new(
                MessageRole::User,
                Content::Parts(vec![
                    ContentPart::text(prompt),
                    ContentPart::image_base64(data, mime),
                ]),
            );
            let input = LlmInput {
                messages: vec![msg],
                params: neomind_core::llm::GenerationParams {
                    max_tokens: Some(self.config.max_tokens as usize),
                    cache_prompt: Some(false),
                    ..Default::default()
                },
                model: None,
                stream: false,
                tools: None,
                tool_choice: None,
            };
            match runtime.generate(input).await {
                Ok(output)
                    if !output.text.trim().is_empty()
                        && !looks_like_vision_failure(&output.text) =>
                {
                    // Recovered: clear any stale failure record so this
                    // backend is preferred again next time.
                    self.health.write().await.clear(id);
                    return Ok(output.text);
                }
                Ok(output) => {
                    // Empty, OR a non-empty "I can't see the image" reply —
                    // typically a text-only model that silently ignored the
                    // image bytes. Treat as failure so we fall through to the
                    // next (hopefully truly multimodal) candidate, and cool
                    // this backend down so we don't keep asking a blind model.
                    self.health.write().await.record_cant_see(id);
                    tracing::warn!(
                        backend_id = %id,
                        analysis_preview = %output.text.chars().take(80).collect::<String>(),
                        "VLM candidate produced no usable analysis, trying next"
                    );
                    errors.push(format!(
                        "{}: {}",
                        id,
                        output.text.chars().take(120).collect::<String>()
                    ));
                }
                Err(e) => {
                    let m = e.to_string();
                    self.health.write().await.record_failure(id, &m);
                    tracing::warn!(backend_id = %id, error = %m, "VLM candidate failed, trying next");
                    errors.push(format!("{}: {}", id, m));
                }
            }
        }

        Err(ToolError::Execution(format!(
            "VLM inference failed on all {} candidate backend(s) — {}. Install the built-in vision companion (models with role vlm) or fix/activate a working multimodal backend.",
            candidates.len(),
            errors.join("; ")
        )))
    }
}

#[async_trait]
impl Tool for VisionTool {
    fn name(&self) -> &str {
        "vision"
    }

    /// Read-only analysis — re-running after an interruption cannot double-apply.
    fn replay_safety(&self) -> crate::toolkit::tool::ReplaySafety {
        crate::toolkit::tool::ReplaySafety::Safe
    }

    fn description(&self) -> &str {
        "Analyze image via VLM (width/height + optional locate pixel boxes for image_edit). Accepts /api/images/…, $cached:…, URL, path, base64."
    }

    fn parameters(&self) -> Value {
        object_schema(
            serde_json::json!({
                "image": string_property("Image ref (/api/images/…, $cached:…, URL, path, base64)."),
                "prompt": string_property("Analysis instructions."),
                "locate": serde_json::json!({
                    "type": "string",
                    "description": "Target to locate (returns pixel boxes)."
                }),
                "model": serde_json::json!({"type": "string", "description": "Optional VLM model name."})
            }),
            vec!["image".to_string(), "prompt".to_string()],
        )
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    async fn execute(&self, args: Value) -> Result<ToolOutput> {
        let image = args["image"]
            .as_str()
            .ok_or_else(|| ToolError::InvalidArguments("image is required".into()))?;
        let prompt = args["prompt"]
            .as_str()
            .ok_or_else(|| ToolError::InvalidArguments("prompt is required".into()))?;
        let locate = args
            .get("locate")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let model = args.get("model").and_then(|v| v.as_str());

        if image.trim().is_empty() {
            return Err(ToolError::InvalidArguments("image cannot be empty".into()));
        }
        if prompt.trim().is_empty() {
            return Err(ToolError::InvalidArguments("prompt cannot be empty".into()));
        }

        tracing::info!(image_len = image.len(), "Vision tool: resolving image");

        let (data, mime, dims, sent_dims) = self.resolve_image(image).await?;
        let localize = wants_localization(prompt, locate);
        let vlm_prompt = if localize {
            if let Some((w, h)) = dims {
                let mut p = prompt.to_string();
                if let Some(target) = locate {
                    p.push_str(&format!("\nTarget to locate: {target}."));
                }
                p.push_str(&format!(
                    "\nImage dimensions: {w}x{h} pixels. Include a JSON block with bounding boxes using normalized 0-1000 coordinates [ymin, xmin, ymax, xmax] (top-left origin): {{\"boxes\":[{{\"label\":\"<name>\",\"box_1000\":[ymin,xmin,ymax,xmax]}}]}}."
                ));
                p
            } else {
                prompt.to_string()
            }
        } else {
            prompt.to_string()
        };
        let analysis = self.analyze(&data, &mime, &vlm_prompt, model).await?;

        let mut payload = serde_json::json!({
            "analysis": analysis,
            "image_type": mime,
        });
        if let Some((w, h)) = dims {
            payload["width"] = serde_json::json!(w);
            payload["height"] = serde_json::json!(h);
            if localize {
                payload["coordinate_space"] = serde_json::json!(format!("0..{w} x 0..{h} pixels"));
                let (sw, sh) = sent_dims.unwrap_or((w, h));
                let boxes = extract_detected_boxes_scaled(&analysis, w, h, sw, sh);
                if !boxes.is_empty() {
                    payload["boxes"] = Value::Array(boxes);
                }
            }
        }
        Ok(ToolOutput::success(payload))
    }
}

// ---------------------------------------------------------------------------
// Vision-only helpers
// ---------------------------------------------------------------------------

/// True when the caller explicitly requested localization via `locate` or
/// bounding-box/coordinate keywords in `prompt`.
pub(crate) fn wants_localization(prompt: &str, locate: Option<&str>) -> bool {
    if locate.is_some_and(|s| !s.trim().is_empty()) {
        return true;
    }
    let lower = prompt.to_ascii_lowercase();
    const KEYWORDS: &[&str] = &[
        "bbox",
        "bounding box",
        "coordinates",
        "locate",
        "position of",
        "where is",
        "检测框",
        "标注框",
        "坐标",
        "具体位置",
        "框出",
        "圈出",
    ];
    KEYWORDS.iter().any(|kw| lower.contains(kw))
}

/// Returns `true` when all values are finite within `-0.02..=1.02` and at least
/// one value is strictly fractional (`0.0 < v < 1.0`).
fn is_unit_normalized(vals: &[f64]) -> bool {
    !vals.is_empty()
        && vals
            .iter()
            .all(|v| v.is_finite() && (-0.02..=1.02).contains(v))
        && vals.iter().any(|&v| v > 0.0 && v < 1.0)
}

fn is_box_bounds_unit_normalized(ymin: f64, xmin: f64, ymax: f64, xmax: f64) -> bool {
    let vals = [ymin, xmin, ymax, xmax];
    is_unit_normalized(&vals)
        || (vals
            .iter()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            && (ymax - ymin).abs() > 0.0
            && (xmax - xmin).abs() > 0.0)
}

fn norm1000_to_pixel_box(
    label: &str,
    ymin: f64,
    xmin: f64,
    ymax: f64,
    xmax: f64,
    img_w: u32,
    img_h: u32,
) -> Option<Value> {
    if img_w == 0
        || img_h == 0
        || !ymin.is_finite()
        || !xmin.is_finite()
        || !ymax.is_finite()
        || !xmax.is_finite()
    {
        return None;
    }
    let scale = if is_box_bounds_unit_normalized(ymin, xmin, ymax, xmax) {
        1000.0
    } else {
        1.0
    };
    let (ymin, xmin, ymax, xmax) = (ymin * scale, xmin * scale, ymax * scale, xmax * scale);
    let (y1, y2) = if ymin <= ymax {
        (ymin, ymax)
    } else {
        (ymax, ymin)
    };
    let (x1, x2) = if xmin <= xmax {
        (xmin, xmax)
    } else {
        (xmax, xmin)
    };
    if img_w == 0
        || img_h == 0
        || x2 <= x1
        || y2 <= y1
        || x1 >= 1000.0
        || y1 >= 1000.0
        || x2 <= 0.0
        || y2 <= 0.0
    {
        return None;
    }
    let x1 = x1.clamp(0.0, 1000.0);
    let x2 = x2.clamp(0.0, 1000.0);
    let y1 = y1.clamp(0.0, 1000.0);
    let y2 = y2.clamp(0.0, 1000.0);
    let px = ((x1 * img_w as f64) / 1000.0).round() as u32;
    let py = ((y1 * img_h as f64) / 1000.0).round() as u32;
    let px2 = ((x2 * img_w as f64) / 1000.0).round() as u32;
    let py2 = ((y2 * img_h as f64) / 1000.0).round() as u32;
    let px2 = px2.min(img_w);
    let py2 = py2.min(img_h);
    if px >= img_w || py >= img_h || px2 <= px || py2 <= py {
        return None;
    }
    let pw = px2 - px;
    let ph = py2 - py;
    Some(serde_json::json!({
        "label": label,
        "x": px,
        "y": py,
        "width": pw,
        "height": ph,
    }))
}

fn clamp_pixel_box(
    label: &str,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    img_w: u32,
    img_h: u32,
) -> Option<Value> {
    if img_w == 0
        || img_h == 0
        || !x.is_finite()
        || !y.is_finite()
        || !w.is_finite()
        || !h.is_finite()
        || w <= 0.0
        || h <= 0.0
    {
        return None;
    }
    let x1 = x.max(0.0);
    let y1 = y.max(0.0);
    let x2 = (x + w).min(img_w as f64);
    let y2 = (y + h).min(img_h as f64);
    if x1 >= img_w as f64 || y1 >= img_h as f64 || x2 <= x1 || y2 <= y1 {
        return None;
    }
    let px = (x1.round() as u32).min(img_w);
    let py = (y1.round() as u32).min(img_h);
    let px2 = (x2.round() as u32).min(img_w);
    let py2 = (y2.round() as u32).min(img_h);
    if px >= img_w || py >= img_h || px2 <= px || py2 <= py {
        return None;
    }
    let pw = px2 - px;
    let ph = py2 - py;
    Some(serde_json::json!({
        "label": label,
        "x": px,
        "y": py,
        "width": pw,
        "height": ph,
    }))
}

fn find_json_boxes_array(text: &str) -> Option<Vec<Value>> {
    let bytes = text.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b != b'{' {
            continue;
        }
        let slice = &text[idx..];
        let mut depth = 0usize;
        let mut in_str = false;
        let mut esc = false;
        for (rel, ch) in slice.char_indices() {
            if esc {
                esc = false;
                continue;
            }
            if in_str {
                if ch == '\\' {
                    esc = true;
                } else if ch == '"' {
                    in_str = false;
                }
                continue;
            }
            match ch {
                '"' => in_str = true,
                '{' => depth += 1,
                '}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        let cand = &slice[..=rel];
                        if let Ok(val) = serde_json::from_str::<Value>(cand)
                            && let Some(arr) = val.get("boxes").and_then(|v| v.as_array())
                        {
                            return Some(arr.clone());
                        }
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    None
}

/// Extract normalized `0..1000` or pixel bounding boxes from a VLM response and
/// convert them into pixel `{label, x, y, width, height}` entries ready for `image_edit`.
#[allow(dead_code)]
pub(crate) fn extract_detected_boxes(analysis: &str, img_w: u32, img_h: u32) -> Vec<Value> {
    extract_detected_boxes_scaled(analysis, img_w, img_h, img_w, img_h)
}

pub(crate) fn extract_detected_boxes_scaled(
    analysis: &str,
    img_w: u32,
    img_h: u32,
    sent_w: u32,
    sent_h: u32,
) -> Vec<Value> {
    if img_w == 0 || img_h == 0 || analysis.trim().is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();

    // 1. Structured JSON `{"boxes": [...]}` (box_1000 / box_2d / bbox / box,
    //    corner x1/y1/x2/y2 or xmin/ymin/xmax/ymax, or x/y/width/height).
    if let Some(arr) = find_json_boxes_array(analysis) {
        let mut raw_xywh_boxes: Vec<(&str, f64, f64, f64, f64)> = Vec::new();
        let mut raw_corner_checks: Vec<[f64; 4]> = Vec::new();
        let mut saw_invalid_corner_bounds = false;
        for item in &arr {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let label = obj
                .get("label")
                .or_else(|| obj.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("target");

            if let Some(coords) = obj
                .get("box_1000")
                .or_else(|| obj.get("box_2d"))
                .and_then(Value::as_array)
                .filter(|a| a.len() == 4)
            {
                if let Some(ns) = coords
                    .iter()
                    .map(|v| v.as_f64())
                    .collect::<Option<Vec<f64>>>()
                    && let Some(b) =
                        norm1000_to_pixel_box(label, ns[0], ns[1], ns[2], ns[3], img_w, img_h)
                {
                    out.push(b);
                    continue;
                }
            } else if let Some(coords) = obj
                .get("bbox")
                .or_else(|| obj.get("box"))
                .and_then(Value::as_array)
                .filter(|a| a.len() == 4)
                && let Some(ns) = coords
                    .iter()
                    .map(|v| v.as_f64())
                    .collect::<Option<Vec<f64>>>()
            {
                if ns.iter().all(|v| v.is_finite()) && ns.iter().any(|&v| v > 1000.0) {
                    let (x, y, w, h) = (
                        ns[0].min(ns[2]),
                        ns[1].min(ns[3]),
                        (ns[2] - ns[0]).abs(),
                        (ns[3] - ns[1]).abs(),
                    );
                    if w > 0.0 && h > 0.0 {
                        raw_xywh_boxes.push((label, x, y, w, h));
                        continue;
                    }
                } else if let Some(b) =
                    norm1000_to_pixel_box(label, ns[0], ns[1], ns[2], ns[3], img_w, img_h)
                {
                    out.push(b);
                    continue;
                }
            }

            if let (Some(x1), Some(y1), Some(x2), Some(y2)) = (
                obj.get("x1")
                    .or_else(|| obj.get("xmin"))
                    .and_then(Value::as_f64),
                obj.get("y1")
                    .or_else(|| obj.get("ymin"))
                    .and_then(Value::as_f64),
                obj.get("x2")
                    .or_else(|| obj.get("xmax"))
                    .and_then(Value::as_f64),
                obj.get("y2")
                    .or_else(|| obj.get("ymax"))
                    .and_then(Value::as_f64),
            ) {
                let (w, h) = ((x2 - x1).abs(), (y2 - y1).abs());
                if x1.is_finite()
                    && y1.is_finite()
                    && x2.is_finite()
                    && y2.is_finite()
                    && w > 0.0
                    && h > 0.0
                {
                    if !(is_unit_normalized(&[x1, y1, x2, y2])
                        || (x1 >= 0.0 && y1 >= 0.0 && x2 <= 1.0 && y2 <= 1.0))
                    {
                        saw_invalid_corner_bounds = true;
                    }
                    raw_corner_checks.push([x1, y1, x2, y2]);
                    raw_xywh_boxes.push((label, x1.min(x2), y1.min(y2), w, h));
                    continue;
                }
            }

            if let (Some(x), Some(y), Some(w), Some(h)) = (
                obj.get("x").and_then(Value::as_f64),
                obj.get("y").and_then(Value::as_f64),
                obj.get("width").and_then(Value::as_f64),
                obj.get("height").and_then(Value::as_f64),
            ) && x.is_finite()
                && y.is_finite()
                && w.is_finite()
                && h.is_finite()
                && w > 0.0
                && h > 0.0
            {
                raw_xywh_boxes.push((label, x, y, w, h));
            }
        }
        if !raw_xywh_boxes.is_empty() {
            let all_coords: Vec<f64> = raw_xywh_boxes
                .iter()
                .flat_map(|&(_, x, y, w, h)| [x, y, w, h])
                .collect();
            let corners_allow_unit = !saw_invalid_corner_bounds
                && (raw_corner_checks.is_empty()
                    || is_unit_normalized(
                        &raw_corner_checks
                            .iter()
                            .flat_map(|c| c.iter().copied())
                            .collect::<Vec<_>>(),
                    ));
            let (sx, sy) = if corners_allow_unit && is_unit_normalized(&all_coords) {
                (img_w as f64, img_h as f64)
            } else {
                let was_downscaled = sent_w > 0 && sent_h > 0 && (sent_w < img_w || sent_h < img_h);
                let all_within_sent = was_downscaled
                    && raw_xywh_boxes.iter().all(|&(_, x, y, w, h)| {
                        x >= 0.0
                            && y >= 0.0
                            && x + w <= sent_w as f64 + 1.0
                            && y + h <= sent_h as f64 + 1.0
                    });
                if all_within_sent {
                    (img_w as f64 / sent_w as f64, img_h as f64 / sent_h as f64)
                } else {
                    (1.0, 1.0)
                }
            };
            for (label, x, y, w, h) in raw_xywh_boxes {
                if let Some(b) =
                    clamp_pixel_box(label, x * sx, y * sy, w * sx, h * sy, img_w, img_h)
                {
                    out.push(b);
                }
            }
        }
        if !out.is_empty() {
            return out;
        }
    }

    // 2. MiniCPM-V / Qwen-VL `<box>ymin xmin ymax xmax</box>` tags (with optional preceding `<ref>...</ref>`).
    let mut search_from = 0usize;
    while let Some(rel) = analysis[search_from..].find("<box>") {
        let start = search_from + rel + "<box>".len();
        let Some(end_rel) = analysis[start..].find("</box>") else {
            break;
        };
        let end = start + end_rel;
        let inner = analysis[start..end].trim();
        let nums: Vec<f64> = inner
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .filter(|t| !t.is_empty())
            .filter_map(|t| t.parse::<f64>().ok())
            .collect();
        if nums.len() == 4 {
            let prefix = &analysis[search_from..search_from + rel];
            let label = prefix
                .rsplit_once("<ref>")
                .and_then(|(_, rest)| rest.split_once("</ref>").map(|(lbl, _)| lbl.trim()))
                .filter(|s| !s.is_empty())
                .unwrap_or("target");
            if let Some(b) =
                norm1000_to_pixel_box(label, nums[0], nums[1], nums[2], nums[3], img_w, img_h)
            {
                out.push(b);
            }
        }
        search_from = end + "</box>".len();
    }

    out
}

/// Heuristic: detect a VLM reply that means "I didn't actually receive/see
/// the image". A text-only model wrongly marked multimodal ignores the image
/// bytes and replies with variants of "I can't view images / 我无法查看图片".
/// Treat such replies as failure so `analyze` falls through to the next
/// candidate instead of returning a useless "I can't see it" as the result.
fn looks_like_vision_failure(text: &str) -> bool {
    let lower = text.to_lowercase();
    const MARKERS: &[&str] = &[
        "cannot view",
        "can't view",
        "cannot see",
        "can't see",
        "unable to view",
        "unable to see",
        "cannot process image",
        "i don't see",
        "i do not see",
        "no image",
        "image is not",
        "not visible",
        "cannot display",
        "cannot access",
        "no access to",
        "无法查看",
        "看不到",
        "无法看到",
        "无法识别图片",
        "没有权限加载",
        "无法直接查看",
        "无法解析",
    ];
    MARKERS.iter().any(|m| lower.contains(m))
}

// ---------------------------------------------------------------------------
// Shared helpers (SSRF protection + MIME detection)
// ---------------------------------------------------------------------------

/// Validate a reqwest::Url against SSRF rules.
fn validate_url(url: &reqwest::Url) -> Result<()> {
    match url.scheme() {
        "http" | "https" => {}
        _ => {
            return Err(ToolError::PermissionDenied(
                "Only http:// and https:// URLs are allowed".into(),
            ));
        }
    }

    let host = url
        .host_str()
        .ok_or_else(|| ToolError::InvalidArguments("URL has no host".into()))?;

    if is_private_host(host) {
        return Err(ToolError::PermissionDenied(format!(
            "Access to private address '{}' is not allowed. {}",
            host,
            crate::image_utils::INTERNAL_IMAGE_INPUT_HINT
        )));
    }

    Ok(())
}

/// Resize image bytes if either dimension exceeds `max_dim`.
///
/// - If `max_dim == 0` or the image is already within bounds, returns the
///   original bytes with the detected MIME unchanged.
/// - Otherwise resizes with Lanczos3 and re-encodes as JPEG (mime → `image/jpeg`).
/// - **Fail-open**: any decode/encode error logs a warning and returns the
///   original bytes so the VLM still receives the image. This covers
///   formats the `image` crate can't decode (e.g. TIFF/BMP/HEIC when the
///   feature isn't enabled) without blocking the analysis.
fn resize_image_if_needed(bytes: Vec<u8>, detected_mime: &str, max_dim: u32) -> (Vec<u8>, String) {
    if max_dim == 0 || bytes.is_empty() {
        return (bytes, detected_mime.to_string());
    }
    let img = match image::load_from_memory(&bytes) {
        Ok(img) => img,
        Err(e) => {
            tracing::debug!(
                error = %e, mime = %detected_mime, bytes = bytes.len(),
                "Image decode failed for resize; sending original bytes"
            );
            return (bytes, detected_mime.to_string());
        }
    };
    let (w, h) = (img.width(), img.height());
    if w <= max_dim && h <= max_dim {
        return (bytes, detected_mime.to_string());
    }
    let resized = img.resize(max_dim, max_dim, image::imageops::FilterType::Lanczos3);
    let mut buf = std::io::Cursor::new(Vec::new());
    match resized.write_to(&mut buf, image::ImageFormat::Jpeg) {
        Ok(()) => {
            let new_bytes = buf.into_inner();
            tracing::info!(
                orig_w = w,
                orig_h = h,
                new_w = resized.width(),
                new_h = resized.height(),
                orig_bytes = bytes.len(),
                new_bytes = new_bytes.len(),
                "Resized image for VLM dispatch"
            );
            (new_bytes, "image/jpeg".to_string())
        }
        Err(e) => {
            tracing::warn!(error = %e, "JPEG re-encode failed after resize; sending original bytes");
            (bytes, detected_mime.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_vision_config_default() {
        let config = VisionConfig::default();
        assert!(config.enabled);
        assert!(config.vlm_backend_id.is_none());
        assert_eq!(config.max_tokens, 1024);
        assert_eq!(config.capture_timeout_secs, 10);
    }

    #[test]
    fn test_validate_url_blocks_ftp() {
        let url = reqwest::Url::parse("ftp://example.com").unwrap();
        assert!(validate_url(&url).is_err());
    }

    #[test]
    fn test_validate_url_blocks_localhost() {
        let url = reqwest::Url::parse("http://localhost:9375").unwrap();
        assert!(validate_url(&url).is_err());
    }

    #[test]
    fn test_validate_url_allows_public() {
        let url = reqwest::Url::parse("https://example.com/photo.jpg").unwrap();
        assert!(validate_url(&url).is_ok());
    }

    // --- resize_image_if_needed tests ---

    /// Helper: create a solid-color PNG of the given dimensions.
    fn make_test_png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([200, 50, 50]));
        let mut buf = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut buf, image::ImageFormat::Png)
            .expect("write test PNG");
        buf.into_inner()
    }

    #[test]
    fn test_resize_skips_when_within_limit() {
        let bytes = make_test_png(800, 600);
        let (out, mime) = resize_image_if_needed(bytes.clone(), "image/png", 1280);
        assert_eq!(mime, "image/png", "no resize → original mime preserved");
        assert_eq!(out, bytes, "no resize → bytes unchanged");
    }

    #[test]
    fn test_resize_downscales_large_image() {
        let bytes = make_test_png(3000, 2000);
        let orig_len = bytes.len();
        let (out, mime) = resize_image_if_needed(bytes, "image/png", 1280);
        assert_eq!(mime, "image/jpeg", "resized → re-encoded as JPEG");
        let img = image::load_from_memory(&out).expect("decoded resized output");
        assert!(
            img.width() <= 1280 && img.height() <= 1280,
            "dims within 1280 box"
        );
        assert!(out.len() < orig_len, "resized output smaller than original");
    }

    #[test]
    fn test_resize_disabled_when_max_dim_zero() {
        let bytes = make_test_png(3000, 2000);
        let (out, mime) = resize_image_if_needed(bytes.clone(), "image/png", 0);
        assert_eq!(out, bytes, "max_dim=0 → no resize");
        assert_eq!(mime, "image/png");
    }

    #[test]
    fn test_resize_fail_open_on_undecodable() {
        // Garbage bytes that aren't a valid image → fail-open, return original
        let bytes = b"not-an-image-at-all!!".to_vec();
        let (out, mime) = resize_image_if_needed(bytes.clone(), "image/jpeg", 1280);
        assert_eq!(out, bytes, "decode failure → original bytes returned");
        assert_eq!(mime, "image/jpeg");
    }

    // --- VlmHealthTable: candidate failure cool-down ---

    #[test]
    fn health_404_blocks_and_clear_releases() {
        let mut h = super::VlmHealthTable::default();
        assert!(!h.is_blocked("ollama_x"));
        h.record_failure(
            "ollama_x",
            "API error 404: {\"error\":\"model 'qwen3.6' not found\"}",
        );
        assert!(h.is_blocked("ollama_x"), "404 model-not-found must block");
        h.clear("ollama_x");
        assert!(!h.is_blocked("ollama_x"), "clear releases the block");
    }

    #[test]
    fn health_quota_is_hard_failure() {
        let mut h = super::VlmHealthTable::default();
        // Real-world OpenAI/DashScope quota-exhausted payload. Must block.
        h.record_failure(
            "openai_x",
            "API error 429: insufficient_quota / FreeTierOnly free quota exhausted",
        );
        assert!(h.is_blocked("openai_x"));
    }

    #[test]
    fn health_rate_limit_blocks_within_window() {
        let mut h = super::VlmHealthTable::default();
        h.record_failure("cloud_x", "API error 429: rate limit exceeded");
        assert!(h.is_blocked("cloud_x"));
    }

    #[test]
    fn health_unknown_error_not_penalized() {
        let mut h = super::VlmHealthTable::default();
        // A one-off parse / serialization error must NOT block the backend.
        h.record_failure("cloud_x", "request body serialization failed");
        assert!(!h.is_blocked("cloud_x"));
    }

    #[test]
    fn health_cant_see_reply_blocks() {
        let mut h = super::VlmHealthTable::default();
        h.record_cant_see("ollama_tiny");
        assert!(h.is_blocked("ollama_tiny"));
    }

    #[test]
    fn health_clear_after_success_releases_all_kinds() {
        let mut h = super::VlmHealthTable::default();
        h.record_failure("a", "404 not found");
        h.record_cant_see("a");
        h.record_failure("a", "429 rate limit");
        assert!(h.is_blocked("a"));
        h.clear("a");
        assert!(!h.is_blocked("a"));
    }
}

#[cfg(test)]
mod candidate_tests {
    use super::*;
    use crate::llm_backends::{LlmBackendInstanceManager, set_instance_manager};
    use crate::toolkit::tool::Tool;
    use neomind_storage::{LlmBackendInstance, LlmBackendStore, LlmBackendType};
    use std::sync::Arc;

    fn test_store(tag: &str) -> Arc<LlmBackendStore> {
        let path = std::env::temp_dir().join(format!(
            "neomind-vision-{}-{}.redb",
            tag,
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        LlmBackendStore::open(&path).expect("open test store")
    }

    /// Raw-socket OpenAI-compatible fake (this crate has no axum; same
    /// pattern as the session delegation tests). Every request gets the
    /// canned `content`.
    async fn fake_vlm(content: &'static str) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let h = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 8192];
                let _ = socket.read(&mut buf).await;
                let body = format!(
                    "{{\"choices\":[{{\"message\":{{\"role\":\"assistant\",\"content\":{content}}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":1,\"completion_tokens\":1,\"total_tokens\":2}},\"created\":0,\"model\":\"fake\",\"id\":\"x\",\"object\":\"chat.completion\"}}"
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), h)
    }

    /// A multimodal OpenAI-type instance (default `cloud` feature builds its
    /// runtime keyless against the fake endpoint). The runtime_api source
    /// keeps ensure_instance_capabilities' name heuristic from flipping the
    /// vision flag on read.
    fn vlm_instance(id: &str, model: &str, endpoint: &str) -> LlmBackendInstance {
        let mut inst = LlmBackendInstance::new(id.into(), id.into(), LlmBackendType::OpenAi);
        inst.endpoint = Some(endpoint.into());
        // Upsert validation requires a key for cloud types; the fake server
        // never reads it.
        inst.api_key = Some("test-key".into());
        inst.model = model.into();
        inst.capabilities.supports_multimodal = true;
        inst.capabilities.multimodal_source = Some("runtime_api".into());
        inst
    }

    #[serial_test::serial]
    #[tokio::test]
    async fn existing_vision_tool_accepts_backend_added_after_construction() {
        let manager = Arc::new(LlmBackendInstanceManager::new(test_store("late-vlm")));
        let tool = VisionTool::new(VisionConfig::default(), manager.clone());
        assert!(matches!(
            tool.resolve_vlm_candidates(None).await,
            Err(ToolError::ConfigurationError(_))
        ));
        let (endpoint, task) = fake_vlm("\"late vision ready\"").await;
        manager
            .upsert_instance(vlm_instance("late-vlm", "gpt-4o", &endpoint))
            .await
            .unwrap();
        let candidates = tool.resolve_vlm_candidates(None).await.unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].0, "late-vlm");
        task.abort();
    }

    #[serial_test::serial]
    #[tokio::test]
    async fn candidate_order_local_companion_first_then_cloud_then_active() {
        let (ep_cloud, _h1) = fake_vlm("\"cloud says hi\"").await;
        let (ep_local, _h2) = fake_vlm("\"local says hi\"").await;
        let (ep_active, _h3) = fake_vlm("\"active says hi\"").await;
        let manager = Arc::new(LlmBackendInstanceManager::new(test_store("order")));
        // Registration order deliberately hostile: cloud first, local last.
        manager
            .upsert_instance(vlm_instance("openai-cloud", "gpt-4o", &ep_cloud))
            .await
            .unwrap();
        manager
            .upsert_instance(vlm_instance(
                &(LOCAL_COMPANION_PREFIX.to_string() + "x"),
                "minicpm-v",
                &ep_local,
            ))
            .await
            .unwrap();
        let mut active = vlm_instance("active-main", "main-model", &ep_active);
        active.is_active = true;
        manager.upsert_instance(active).await.unwrap();
        // The candidates resolver reads the manager's ACTIVE POINTER (not the
        // stored is_active flag) — set it the way the platform does.
        manager.set_active("active-main").await.unwrap();
        set_instance_manager(manager.clone());

        let tool = VisionTool::new(VisionConfig::default(), manager);
        let cands = tool.resolve_vlm_candidates(None).await.expect("candidates");
        let ids: Vec<&str> = cands.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["builtin-vlm-x", "openai-cloud", "active-main"],
            "local companion outranks cloud; the active backend is the last resort"
        );
    }

    #[serial_test::serial]
    #[tokio::test]
    async fn candidate_order_explicit_pin_beats_everything() {
        let (ep_a, _h1) = fake_vlm("\"a\"").await;
        let (ep_b, _h2) = fake_vlm("\"b\"").await;
        let manager = Arc::new(LlmBackendInstanceManager::new(test_store("pin")));
        manager
            .upsert_instance(vlm_instance("vlm-a", "pinned-model", &ep_a))
            .await
            .unwrap();
        manager
            .upsert_instance(vlm_instance(
                &(LOCAL_COMPANION_PREFIX.to_string() + "y"),
                "minicpm-v",
                &ep_b,
            ))
            .await
            .unwrap();
        set_instance_manager(manager.clone());

        let tool = VisionTool::new(VisionConfig::default(), manager);
        // `model` param pins by MODEL-NAME substring (not id); the pinned
        // candidate must lead even past the local-first tier rule.
        let cands = tool
            .resolve_vlm_candidates(Some("pinned"))
            .await
            .expect("candidates");
        assert_eq!(cands[0].0, "vlm-a", "explicit pin is tried first");
    }

    #[serial_test::serial]
    #[tokio::test]
    async fn analyze_falls_through_on_cant_see_and_demotes() {
        // First candidate replies with the classic blind-model answer; the
        // tool must fall through to the second and cool the first down.
        let (ep_blind, _h1) = fake_vlm("\"Sorry, I cannot see the image.\"").await;
        let (ep_good, _h2) = fake_vlm("\"a red square\"").await;
        let manager = Arc::new(LlmBackendInstanceManager::new(test_store("fallthrough")));
        let mut blind = vlm_instance("vlm-blind", "blind-model", &ep_blind);
        blind.capabilities.supports_multimodal = true;
        manager.upsert_instance(blind).await.unwrap();
        manager
            .upsert_instance(vlm_instance("vlm-good", "good-model", &ep_good))
            .await
            .unwrap();
        set_instance_manager(manager.clone());

        let tool = VisionTool::new(VisionConfig::default(), manager);
        let out = tool
            .analyze("aGVsbG8=", "image/png", "describe", Some("blind-model"))
            .await
            .expect("must fall through to the good candidate");
        assert_eq!(out, "a red square");
        // The blind reply must now be inside a cool-down window: a fresh
        // resolve skips it while a healthy alternative exists.
        {
            let h = tool.health.read().await;
            assert!(
                h.is_blocked("vlm-blind"),
                "cant-see reply must demote the backend"
            );
        }
    }

    #[serial_test::serial]
    #[tokio::test]
    async fn no_multimodal_backend_gives_actionable_error() {
        let manager = Arc::new(LlmBackendInstanceManager::new(test_store("empty")));
        let mut text_only = LlmBackendInstance::new("t".into(), "t".into(), LlmBackendType::OpenAi);
        text_only.endpoint = Some("http://127.0.0.1:1".into());
        text_only.api_key = Some("test-key".into());
        text_only.model = "text-model".into();
        manager.upsert_instance(text_only).await.unwrap();
        set_instance_manager(manager.clone());

        let tool = VisionTool::new(VisionConfig::default(), manager);
        let err = tool
            .analyze("aGVsbG8=", "image/png", "describe", None)
            .await
            .expect_err("no candidates");
        assert!(
            err.to_string().contains("No vision model configured"),
            "error should tell the user how to fix it: {err}"
        );
    }

    #[serial_test::serial]
    #[tokio::test]
    async fn execute_validates_arguments() {
        let manager = Arc::new(LlmBackendInstanceManager::new(test_store("args")));
        set_instance_manager(manager.clone());
        let tool = VisionTool::new(VisionConfig::default(), manager);

        let missing = serde_json::json!({ "prompt": "x" });
        assert!(tool.execute(missing).await.is_err(), "image is required");
        let empty_img = serde_json::json!({ "image": "  ", "prompt": "x" });
        assert!(
            tool.execute(empty_img).await.is_err(),
            "image must be non-empty"
        );
        let empty_prompt = serde_json::json!({ "image": "abc", "prompt": "" });
        assert!(
            tool.execute(empty_prompt).await.is_err(),
            "prompt must be non-empty"
        );
    }

    #[serial_test::serial]
    #[tokio::test]
    async fn execute_returns_real_pixel_dimensions() {
        let (ep, _h) = fake_vlm("\"tiny png\"").await;
        let manager = Arc::new(LlmBackendInstanceManager::new(test_store("dims")));
        manager
            .upsert_instance(vlm_instance("vlm-dims", "good-model", &ep))
            .await
            .unwrap();
        set_instance_manager(manager.clone());

        let tool = VisionTool::new(VisionConfig::default(), manager);
        let one_by_one_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
        let out = tool
            .execute(serde_json::json!({
                "image": one_by_one_png,
                "prompt": "describe"
            }))
            .await
            .expect("vision execute");
        assert!(out.success);
        assert_eq!(out.data["width"], serde_json::json!(1));
        assert_eq!(out.data["height"], serde_json::json!(1));
    }

    #[test]
    fn extract_detected_boxes_supports_json_norm1000_pixels_and_minicpm_tags() {
        assert!(wants_localization(
            "describe the image",
            Some("overhead crane")
        ));
        assert!(wants_localization("请给出吊机检测框的坐标", None));
        assert!(!wants_localization("describe this warehouse scene", None));

        let json_norm = r#"Overhead crane is at top-center.
```json
{"boxes":[{"label":"crane","box_1000":[50,250,300,750]},{"label":"bad","box_1000":[100,100,100,100]}]}
```"#;
        let boxes = extract_detected_boxes(json_norm, 534, 536);
        assert_eq!(boxes.len(), 1);
        assert_eq!(boxes[0]["label"], serde_json::json!("crane"));
        assert_eq!(boxes[0]["x"], serde_json::json!(134));
        assert_eq!(boxes[0]["y"], serde_json::json!(27));
        assert_eq!(boxes[0]["width"], serde_json::json!(267));
        assert_eq!(boxes[0]["height"], serde_json::json!(134));

        let pixel_json =
            r#"{"boxes":[{"label":"person","x":500,"y":500,"width":200,"height":100}]}"#;
        let px_boxes = extract_detected_boxes(pixel_json, 534, 536);
        assert_eq!(px_boxes.len(), 1);
        assert_eq!(px_boxes[0]["x"], serde_json::json!(500));
        assert_eq!(px_boxes[0]["width"], serde_json::json!(34)); // clamped to 534 - 500
        assert_eq!(px_boxes[0]["height"], serde_json::json!(36)); // clamped to 536 - 500

        let tag_out = "<ref>yellow crane</ref><box>10 200 250 800</box>";
        let tag_boxes = extract_detected_boxes(tag_out, 1000, 1000);
        assert_eq!(tag_boxes.len(), 1);
        assert_eq!(tag_boxes[0]["label"], serde_json::json!("yellow crane"));
        assert_eq!(tag_boxes[0]["x"], serde_json::json!(200));
        assert_eq!(tag_boxes[0]["y"], serde_json::json!(10));
        assert_eq!(tag_boxes[0]["width"], serde_json::json!(600));
        assert_eq!(tag_boxes[0]["height"], serde_json::json!(240));

        assert!(
            extract_detected_boxes("Just plain prose without coordinates.", 534, 536).is_empty()
        );
    }

    #[serial_test::serial]
    #[tokio::test]
    async fn execute_with_locate_attaches_coordinate_space_and_pixel_boxes() {
        let (ep, _h) = fake_vlm(
            r#""Crane found.\n```json\n{\"boxes\":[{\"label\":\"crane\",\"box_1000\":[0,250,300,750]}]}\n```""#,
        )
        .await;
        let manager = Arc::new(LlmBackendInstanceManager::new(test_store("locate")));
        manager
            .upsert_instance(vlm_instance("vlm-locate", "good-model", &ep))
            .await
            .unwrap();
        set_instance_manager(manager.clone());

        let img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            100,
            100,
            image::Rgba([200, 200, 200, 255]),
        ));
        let mut png_bytes = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
        let data_url = format!(
            "data:image/png;base64,{}",
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &png_bytes)
        );

        let tool = VisionTool::new(VisionConfig::default(), manager);
        let out = tool
            .execute(serde_json::json!({
                "image": data_url,
                "prompt": "Find the overhead crane",
                "locate": "overhead crane"
            }))
            .await
            .expect("vision locate execute");
        assert!(out.success);
        assert_eq!(
            out.data["coordinate_space"],
            serde_json::json!("0..100 x 0..100 pixels")
        );
        assert_eq!(out.data["boxes"][0]["label"], serde_json::json!("crane"));
        assert_eq!(out.data["boxes"][0]["x"], serde_json::json!(25));
        assert_eq!(out.data["boxes"][0]["y"], serde_json::json!(0));
        assert_eq!(out.data["boxes"][0]["width"], serde_json::json!(50));
        assert_eq!(out.data["boxes"][0]["height"], serde_json::json!(30));

        // Out-of-bounds, zero-area, and negative-offset clamping regressions.
        assert!(
            extract_detected_boxes(
                r#"{"boxes":[{"box_1000":[1000,1000,1000,1000]},{"box_1000":[1200,1200,1500,1500]},{"x":600,"y":600,"width":20,"height":20}]}"#,
                534,
                536,
            )
            .is_empty(),
            "out-of-bounds / zero-area boxes must never fabricate phantom 1x1 boxes"
        );
        let neg_clip = extract_detected_boxes(
            r#"{"boxes":[{"label":"left","x":-50,"y":10,"width":100,"height":40}]}"#,
            200,
            200,
        );
        assert_eq!(neg_clip.len(), 1);
        assert_eq!(neg_clip[0]["x"], serde_json::json!(0));
        assert_eq!(neg_clip[0]["width"], serde_json::json!(50));

        // Downscaled pixel coordinates are rescaled back to original image dimensions.
        let scaled = extract_detected_boxes_scaled(
            r#"{"boxes":[{"label":"crane","x":100,"y":50,"width":200,"height":100}]}"#,
            3000,
            2000,
            1280,
            853,
        );
        assert_eq!(scaled.len(), 1);
        assert!(scaled[0]["width"].as_u64().unwrap() > 400);
    }

    #[test]
    fn extract_detected_boxes_supports_unit_normalized_0_to_1_formats() {
        // Exact MiniCPM-V output from live log on a 521x383 image: [ymin, xmin, ymax, xmax] in 0..1.
        let minicpm_tag = "<ref>fighter</ref><box>0.021 0.051 0.225 0.299</box>";
        let tag_boxes = extract_detected_boxes(minicpm_tag, 521, 383);
        assert_eq!(tag_boxes.len(), 1);
        assert_eq!(tag_boxes[0]["label"], serde_json::json!("fighter"));
        assert_eq!(tag_boxes[0]["x"], serde_json::json!(27)); // round(0.051 * 521) = 27
        assert_eq!(tag_boxes[0]["y"], serde_json::json!(8)); // round(0.021 * 383) = 8
        assert_eq!(tag_boxes[0]["width"], serde_json::json!(129)); // round(0.299 * 521) - 27 = 156 - 27
        assert_eq!(tag_boxes[0]["height"], serde_json::json!(78)); // round(0.225 * 383) - 8 = 86 - 8

        // Same 0..1 coordinates inside JSON `box_1000`, `box_2d`, `bbox`, and `box` keys.
        for key in ["box_1000", "box_2d", "bbox", "box"] {
            let payload =
                format!(r#"{{"boxes":[{{"label":"p1","{key}":[0.021, 0.051, 0.225, 0.299]}}]}}"#);
            let boxes = extract_detected_boxes(&payload, 521, 383);
            assert_eq!(boxes.len(), 1, "key={key}");
            assert_eq!(boxes[0]["x"], serde_json::json!(27), "key={key}");
            assert_eq!(boxes[0]["y"], serde_json::json!(8), "key={key}");
            assert_eq!(boxes[0]["width"], serde_json::json!(129), "key={key}");
            assert_eq!(boxes[0]["height"], serde_json::json!(78), "key={key}");
        }

        // 0..1 floats in {x, y, width, height}.
        let xywh_unit = extract_detected_boxes(
            r#"{"boxes":[{"label":"left","x":0.1,"y":0.2,"width":0.5,"height":0.4}]}"#,
            1000,
            500,
        );
        assert_eq!(xywh_unit.len(), 1);
        assert_eq!(xywh_unit[0]["x"], serde_json::json!(100));
        assert_eq!(xywh_unit[0]["y"], serde_json::json!(100));
        assert_eq!(xywh_unit[0]["width"], serde_json::json!(500));
        assert_eq!(xywh_unit[0]["height"], serde_json::json!(200));

        // 0..1 floats in {x1, y1, x2, y2} and {xmin, ymin, xmax, ymax}.
        let corner_unit = extract_detected_boxes(
            r#"{"boxes":[{"label":"c1","x1":0.1,"y1":0.2,"x2":0.6,"y2":0.8},{"label":"c2","xmin":0.25,"ymin":0.5,"xmax":0.75,"ymax":1.0}]}"#,
            400,
            200,
        );
        assert_eq!(corner_unit.len(), 2);
        assert_eq!(corner_unit[0]["x"], serde_json::json!(40));
        assert_eq!(corner_unit[0]["y"], serde_json::json!(40));
        assert_eq!(corner_unit[0]["width"], serde_json::json!(200));
        assert_eq!(corner_unit[0]["height"], serde_json::json!(120));
        assert_eq!(corner_unit[1]["x"], serde_json::json!(100));
        assert_eq!(corner_unit[1]["y"], serde_json::json!(100));
        assert_eq!(corner_unit[1]["width"], serde_json::json!(200));
        assert_eq!(corner_unit[1]["height"], serde_json::json!(100));

        // Pixel {x1, y1, x2, y2} (including downscaled sent_dims) stays in pixel space.
        let corner_px = extract_detected_boxes_scaled(
            r#"{"boxes":[{"label":"px","x1":100,"y1":50,"x2":300,"y2":150}]}"#,
            3000,
            2000,
            1500,
            1000,
        );
        assert_eq!(corner_px.len(), 1);
        assert_eq!(corner_px[0]["x"], serde_json::json!(200));
        assert_eq!(corner_px[0]["y"], serde_json::json!(100));
        assert_eq!(corner_px[0]["width"], serde_json::json!(400));
        assert_eq!(corner_px[0]["height"], serde_json::json!(200));

        // Full-frame [0, 0, 1, 1], slight overshoot 1.01, degenerate batch immunity, and pixel bbox >1000.
        let full_frame = extract_detected_boxes("<box>0.0 0.0 1.0 1.0</box>", 521, 383);
        assert_eq!(full_frame.len(), 1);
        assert_eq!(full_frame[0]["x"], serde_json::json!(0));
        assert_eq!(full_frame[0]["y"], serde_json::json!(0));
        assert_eq!(full_frame[0]["width"], serde_json::json!(521));
        assert_eq!(full_frame[0]["height"], serde_json::json!(383));

        let overshoot = extract_detected_boxes(
            r#"{"boxes":[{"label":"edge","box_1000":[0.1,0.2,0.9,1.01]}]}"#,
            500,
            400,
        );
        assert_eq!(overshoot.len(), 1);
        assert_eq!(overshoot[0]["x"], serde_json::json!(100));
        assert_eq!(overshoot[0]["width"], serde_json::json!(400));

        let mixed_degenerate = extract_detected_boxes(
            r#"{"boxes":[{"label":"bad","x":500,"y":500,"width":0,"height":0},{"label":"good","x":0.1,"y":0.2,"width":0.5,"height":0.4}]}"#,
            1000,
            500,
        );
        assert_eq!(mixed_degenerate.len(), 1);
        assert_eq!(mixed_degenerate[0]["x"], serde_json::json!(100));

        let pixel_bbox = extract_detected_boxes(
            r#"{"boxes":[{"label":"big","bbox":[1100,200,1500,600]}]}"#,
            1920,
            1080,
        );
        assert_eq!(pixel_bbox.len(), 1);
        assert_eq!(pixel_bbox[0]["x"], serde_json::json!(1100));
        assert_eq!(pixel_bbox[0]["width"], serde_json::json!(400));

        // Unusable >1000 bbox falls through to valid sibling x/y/width/height.
        let fallback_xywh = extract_detected_boxes(
            r#"{"boxes":[{"label":"dog","bbox":[1200,1200,1200,1200],"x":10,"y":20,"width":30,"height":40}]}"#,
            1920,
            1080,
        );
        assert_eq!(fallback_xywh.len(), 1);
        assert_eq!(fallback_xywh[0]["x"], serde_json::json!(10));
        assert_eq!(fallback_xywh[0]["width"], serde_json::json!(30));
    }
}
