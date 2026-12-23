//! Remote model catalog — the open-catalog "remote directory" channel.
//!
//! NeoMind fetches `models/catalog.json` from the NeoMind-Runtimes repo so a
//! new model can ship as "edit the JSON, clients pick it up on refresh" —
//! no product release required. Graceful degradation is the contract:
//!
//! - offline / timeout / parse error → `None` → callers fall back to the
//!   compiled-in curated models. A network failure must never degrade the
//!   core.
//! - the fetch is cached in-process with a TTL, so repeated `/models` calls
//!   don't hammer the network.
//!
//! The `CatalogModel` shape IS the unified model description used by the
//! picker / download / spawn — the compiled-in curated defs are converted
//! into it, so remote and builtin models are indistinguishable downstream.

use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde::Deserialize;

/// One model entry in the remote catalog (mirrors `models/catalog.json`).
/// Default for [`CatalogModel::format`] — everything predating the format
/// contract is GGUF.
fn default_catalog_format() -> String {
    "gguf".to_string()
}

/// Shape check for a catalog `format` value: lowercase ascii/digits/hyphen,
/// 2-16 chars. Open-ended on PURPOSE (vendors keep appearing — rkllm today,
/// others later): an UNKNOWN-but-well-formed format must parse fine and be
/// surfaced as "unsupported on this platform" by the eligibility layer, not
/// break catalog loading. Only malformed strings are rejected (entry
/// skipped + warned).
pub fn format_is_wellformed(f: &str) -> bool {
    (2..=16).contains(&f.len())
        && f.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// True when `s` is a valid 64-character hex SHA-256 digest.
pub(crate) fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Validate a single filesystem path segment (model `id`, `file_name`, or
/// `mmproj.file_name`) from the remote catalog so a compromised or malformed
/// catalog cannot inject path traversal (`..`, `/`, `\`, leading `.`, NUL).
pub fn is_safe_path_segment(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && !s.contains('/')
        && !s.contains('\\')
        && !s.contains("..")
        && !s.contains('\0')
}

/// Validate a parsed catalog entry before exposing it to download/storage paths.
fn is_valid_catalog_entry(m: &CatalogModel) -> bool {
    if !format_is_wellformed(&m.format) {
        tracing::warn!(
            id = %m.id,
            format = %m.format,
            "catalog: entry has a malformed format string — skipping"
        );
        return false;
    }
    if !is_safe_path_segment(&m.id) {
        tracing::warn!(
            id = %m.id,
            "catalog: entry has unsafe id path segment — skipping"
        );
        return false;
    }
    if !is_safe_path_segment(&m.file_name) {
        tracing::warn!(
            id = %m.id,
            file_name = %m.file_name,
            "catalog: entry has unsafe file_name path segment — skipping"
        );
        return false;
    }
    if let Some(mm) = m.mmproj.as_ref()
        && !is_safe_path_segment(&mm.file_name)
    {
        tracing::warn!(
            id = %m.id,
            mmproj_file_name = %mm.file_name,
            "catalog: entry has unsafe mmproj.file_name path segment — skipping"
        );
        return false;
    }
    if let Some(files) = m.files.as_ref() {
        for f in files {
            if !is_safe_path_segment(&f.file_name) {
                tracing::warn!(
                    id = %m.id,
                    package_file_name = %f.file_name,
                    "catalog: entry has unsafe files[].file_name path segment — skipping"
                );
                return false;
            }
            if m.format == "rknn3" {
                if !is_valid_sha256(f.sha256.trim()) {
                    tracing::warn!(
                        id = %m.id,
                        package_file_name = %f.file_name,
                        "catalog: rknn3 entry file missing valid 64-hex sha256 — skipping"
                    );
                    return false;
                }
                if let Some(u) = f.url.as_deref().map(str::trim).filter(|s| !s.is_empty())
                    && !super::runtime_manager::url_allowed(u)
                {
                    tracing::warn!(
                        id = %m.id,
                        package_file_name = %f.file_name,
                        url = %u,
                        "catalog: rknn3 entry url must be https (or loopback http) — skipping"
                    );
                    return false;
                }
            }
        }
    }
    true
}

/// Host hardware compatibility evaluation for a catalog model entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelEligibility {
    pub eligible: bool,
    pub reason: Option<String>,
}

/// Determine whether a catalog model can run on this host given detected
/// hardware tags (e.g. `["rk1828", "rk3572", "rknpu3"]`) and RKNPU3 runtime availability.
pub fn evaluate_model_eligibility(
    model: &CatalogModel,
    host_hw: &[String],
    has_rknn3: bool,
) -> ModelEligibility {
    let hw_matches = || -> bool {
        let Some(req) = model.target_hardware.as_ref().filter(|v| !v.is_empty()) else {
            return true;
        };
        req.iter()
            .any(|need| host_hw.iter().any(|h| h.eq_ignore_ascii_case(need)))
    };

    match model.format.as_str() {
        "gguf" => {
            if has_rknn3 {
                ModelEligibility {
                    eligible: false,
                    reason: Some(
                        "Host is using the Rockchip RKNN3 NPU runtime; select an RKNN3 model"
                            .to_string(),
                    ),
                }
            } else if hw_matches() {
                ModelEligibility {
                    eligible: true,
                    reason: None,
                }
            } else {
                ModelEligibility {
                    eligible: false,
                    reason: Some(format!(
                        "Requires target hardware: {}",
                        model.target_hardware.as_deref().unwrap_or(&[]).join(", ")
                    )),
                }
            }
        }
        "rknn3" => {
            if !has_rknn3 {
                ModelEligibility {
                    eligible: false,
                    reason: Some("Requires Rockchip RKNPU3/RK1828 hardware".to_string()),
                }
            } else if hw_matches() {
                ModelEligibility {
                    eligible: true,
                    reason: None,
                }
            } else {
                ModelEligibility {
                    eligible: false,
                    reason: Some(format!(
                        "Requires target hardware: {}",
                        model.target_hardware.as_deref().unwrap_or(&[]).join(", ")
                    )),
                }
            }
        }
        other => ModelEligibility {
            eligible: false,
            reason: Some(format!("Unsupported model format '{other}'")),
        },
    }
}

#[derive(Debug, Clone, serde::Serialize, Deserialize)]
pub struct CatalogModel {
    pub id: String,
    #[serde(rename = "name")]
    pub display_name: String,
    pub file_name: String,
    pub sha256: String,
    pub quant: String,
    /// Model package format (open string, see [`format_is_wellformed`]).
    /// Absent in older catalogs → "gguf".
    #[serde(default = "default_catalog_format")]
    pub format: String,
    /// SoC/board constraints for hardware-specific formats (e.g.
    /// `["rk3588", "rk3572"]`). `None`/empty = runs anywhere the format is
    /// supported. Parsed + exposed now; host-eligibility filtering arrives
    /// with the first hardware-specific model.
    #[serde(default)]
    pub target_hardware: Option<Vec<String>>,
    /// Minimum llama.cpp runtime tag (e.g. "b11960") — downloads are
    /// refused with guidance while the active runtime is older. `None` = no
    /// floor. Compared with `tag_cmp` (b-prefixed numeric ordering).
    #[serde(default)]
    pub min_runtime: Option<String>,
    pub hf_repo: String,
    pub hf_file: String,
    pub size_bytes: u64,
    pub default_ctx: u32,
    /// Native context ceiling of the model (what the UI should SHOW —
    /// "supports up to X"); `default_ctx` is the conservative run default
    /// (spawn -c), tuned for small-memory edge devices. Absent in older
    /// catalogs → fall back to default_ctx.
    #[serde(default)]
    pub max_ctx: Option<u32>,
    #[serde(default)]
    pub default_thinking: bool,
    #[serde(default)]
    pub min_ram_mb: u32,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub recommended: bool,
    /// Per-model sampling defaults (official where validated; absent = the
    /// platform-wide 0.6/0.85/20 legacy point). Applied at spawn (server
    /// defaults) and written into the backend instance.
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub top_p: Option<f32>,
    #[serde(default)]
    pub top_k: Option<u32>,
    /// min_p override (llama.cpp default 0.05); absent = server default.
    #[serde(default)]
    pub min_p: Option<f32>,
    /// repeat_penalty override (llama.cpp default 1.0 = off); absent =
    /// server default.
    #[serde(default)]
    pub repeat_penalty: Option<f32>,
    /// Vision projector shipped with the model; absent = text-only (and in
    /// pre-mmproj catalogs — resolve_model inherits from the compiled-in
    /// registry entry of the same id so a stale remote catalog can't
    /// silently disable vision).
    #[serde(default)]
    pub mmproj: Option<neomind_core::builtin_llm::manifest::MmprojSource>,
    /// Instance role: absent = main chat model; `Some("vlm")` = vision
    /// companion (own port, never the active chat backend). Pre-role
    /// catalogs parse as all-main — safe default.
    #[serde(default)]
    pub role: Option<String>,
    /// Multi-file package entries (used by non-GGUF formats such as `rknn3`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<neomind_core::builtin_llm::manifest::ModelPackageFile>>,
    /// Optional target NPU device override (`"native"` for `/dev/rknpu3` or PCIe BDF).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
}

impl CatalogModel {
    /// True when the catalog entry declares either a GGUF projector (`mmproj`)
    /// or an `rknn3` `"vision"` encoder constituent file.
    pub fn has_vision(&self) -> bool {
        self.mmproj.is_some()
            || self
                .files
                .as_ref()
                .is_some_and(|fs| fs.iter().any(|f| f.role == "vision"))
    }
}

/// Catalog fetch target. The Runtimes repo's `models/catalog.json` on the
/// default branch (bumped catalog_version to invalidate clients).
/// Default catalog source. Override with `NEOMIND_CATALOG_URL` (deployments
/// can point at a mirror; tests can force the offline path).
pub const CATALOG_URL: &str =
    "https://raw.githubusercontent.com/camthink-ai/NeoMind-Runtimes/main/models/catalog.json";

fn catalog_url() -> String {
    // Settings layer (mirror config) > env > default — see `sources.rs`.
    super::sources::catalog_url()
}
// Short TTL: catalog edits on GitHub should reach users on refresh-ish
// timescales (the "add a model = edit the JSON" flow), while still shielding
// the network from per-request fetches. Failed fetches keep the fallback.
const CATALOG_TTL: Duration = Duration::from_secs(60);
const FETCH_TIMEOUT: Duration = Duration::from_secs(3);

/// In-process cache state: `(fetched_at, Option<models>)`. `Some(list)` = last
/// fetch succeeded; `None` = last fetch failed (kept so an offline period
/// doesn't hammer the network on every /models call, and so callers correctly
/// fall back to the compiled-in curated set instead of an empty catalog).
type CatalogCacheState = Option<(Instant, Option<Vec<CatalogModel>>)>;

static CACHE: OnceLock<Arc<RwLock<CatalogCacheState>>> = OnceLock::new();
fn cache() -> &'static Arc<RwLock<CatalogCacheState>> {
    CACHE.get_or_init(|| Arc::new(RwLock::new(None)))
}

/// Last-fetched catalog from the in-process cache (no network). None when
/// nothing has been fetched yet (cold process before the first /models call).
pub fn cached_catalog() -> Option<Vec<CatalogModel>> {
    let guard = cache().read().ok()?;
    guard.as_ref().and_then(|(_, models)| models.clone())
}

/// Fetch the remote catalog, honoring the TTL cache.
///
/// Returns `None` on any failure (network / timeout / parse / non-200) —
/// callers fall back to the compiled-in curated models.
pub async fn fetch_catalog() -> Option<Vec<CatalogModel>> {
    // Fresh enough → serve from cache. A previous FAILURE returns None too
    // (callers keep the builtin fallback), never an empty list.
    {
        let guard = cache().read().ok()?;
        if let Some((at, models)) = guard.as_ref()
            && at.elapsed() < CATALOG_TTL
        {
            return models.clone();
        }
    }

    let fetched = fetch_catalog_uncached().await;
    if let Ok(mut guard) = cache().write() {
        *guard = Some((Instant::now(), fetched.clone()));
    }
    fetched
}

async fn fetch_catalog_uncached() -> Option<Vec<CatalogModel>> {
    let client = match reqwest::Client::builder().timeout(FETCH_TIMEOUT).build() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(error = %e, "catalog: client build failed");
            return None;
        }
    };
    let resp = match client.get(catalog_url()).send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, url = catalog_url(), "catalog: fetch failed");
            return None;
        }
    };
    if !resp.status().is_success() {
        tracing::warn!(status = %resp.status(), "catalog: HTTP error");
        return None;
    }
    let body = match resp.text().await {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(error = %e, "catalog: read body failed");
            return None;
        }
    };
    let parsed: CatalogRoot = match serde_json::from_str(&body) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(error = %e, "catalog: parse failed");
            return None;
        }
    };
    // Validate format and path segments per entry: an unknown-but-wellformed
    // vendor format (rkllm, a future dxnn, …) survives parsing, while
    // malformed formats or path-traversal ids/filenames are dropped alone.
    let models: Vec<CatalogModel> = parsed
        .models
        .into_iter()
        .filter(is_valid_catalog_entry)
        .collect();
    Some(models)
}

#[derive(Deserialize)]
struct CatalogRoot {
    models: Vec<CatalogModel>,
}

/// Look up a model by id in the catalog cache (or hardcoded set via the
/// caller's conversion — this only consults the remote cache).
pub fn catalog_model(id: &str) -> Option<CatalogModel> {
    let guard = cache().read().ok()?;
    let models = guard.as_ref()?.1.as_ref()?;
    models.iter().find(|m| m.id == id).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mmproj extension must parse from real catalog JSON (the Runtimes
    /// file ships this shape since catalog_version 11) — and pre-mmproj
    /// entries must keep parsing (serde default, no deny_unknown_fields).
    /// Locks the JSON key names against the `MmprojSource` field names: a
    /// rename on either side silently turns every vision entry into
    /// text-only.
    #[test]
    fn catalog_json_with_and_without_mmproj_parses() {
        let raw = r#"{"catalog_version": 11, "schema": "neomind-model-catalog/v1", "models": [
            {"id":"gemma4-e2b","name":"Gemma4-E2B","file_name":"m.gguf","sha256":"aa",
             "quant":"q4_0","hf_repo":"r","hf_file":"m.gguf","size_bytes":1,
             "default_ctx":8192,
             "mmproj":{"file_name":"mm.gguf","sha256":"bb","hf_repo":"r",
                        "hf_file":"mm.gguf","size_bytes":2}},
            {"id":"old","name":"Old","file_name":"o.gguf","sha256":"cc",
             "quant":"q4_0","hf_repo":"r","hf_file":"o.gguf","size_bytes":1,
             "default_ctx":8192},
            {"id":"minicpm-v-4.7-1b","name":"MiniCPM-V-4.7-1B","file_name":"v.gguf","sha256":"dd",
             "quant":"q4_k_m","hf_repo":"r","hf_file":"v.gguf","size_bytes":3,
             "default_ctx":32768,"role":"vlm"}
        ]}"#;
        let parsed: CatalogRoot = serde_json::from_str(raw).expect("catalog parses");
        assert_eq!(parsed.models.len(), 3);
        let mm = parsed.models[0].mmproj.as_ref().expect("mmproj parsed");
        assert_eq!(mm.file_name, "mm.gguf");
        assert_eq!(mm.sha256, "bb");
        assert_eq!(mm.hf_repo, "r");
        assert_eq!(mm.hf_file, "mm.gguf");
        assert_eq!(mm.size_bytes, 2);
        assert!(
            parsed.models[1].mmproj.is_none(),
            "entry without mmproj must parse to None"
        );
        assert_eq!(parsed.models[1].role, None, "main model has no role");
        assert_eq!(
            parsed.models[2].role.as_deref(),
            Some("vlm"),
            "companion role must parse"
        );
        // Entries without a format field default to gguf.
        assert_eq!(parsed.models[1].format, "gguf");
    }

    #[test]
    fn format_shape_rules() {
        for good in ["gguf", "rkllm", "rkllm2", "dxnn", "a-b9"] {
            assert!(format_is_wellformed(good), "{good}");
        }
        for bad in [
            "",
            "g",
            "GGUF",
            "rk llm",
            "rk_llm",
            "rkllm/",
            "waytoolongformatstring",
        ] {
            assert!(!format_is_wellformed(bad), "{bad}");
        }
    }

    #[test]
    fn unknown_vendor_formats_parse_and_malformed_entries_drop_alone() {
        let raw = r#"{"models":[
            {"id":"rk","name":"RK","file_name":"llm.rkllm","sha256":"aa",
             "quant":"w4a16","format":"rkllm","target_hardware":["rk3588","rk3572"],
             "hf_repo":"r","hf_file":"llm.rkllm","size_bytes":1,"default_ctx":8192},
            {"id":"dx","name":"DX","file_name":"llm.dxnn","sha256":"bb",
             "quant":"w4","format":"dxnn",
             "hf_repo":"r","hf_file":"llm.dxnn","size_bytes":1,"default_ctx":8192},
            {"id":"bad","name":"Bad","file_name":"x","sha256":"cc",
             "quant":"q4_0","format":"Not A Format",
             "hf_repo":"r","hf_file":"x","size_bytes":1,"default_ctx":8192},
            {"id":"gg","name":"GG","file_name":"g.gguf","sha256":"dd",
             "quant":"q4_0","hf_repo":"r","hf_file":"g.gguf","size_bytes":1,
             "default_ctx":8192}
        ]}"#;
        let parsed: CatalogRoot = serde_json::from_str(raw).expect("parses");
        let kept: Vec<&CatalogModel> = parsed
            .models
            .iter()
            .filter(|m| format_is_wellformed(&m.format))
            .collect();
        // The future vendor formats parse — forward compatibility is the
        // whole point of the open string.
        assert_eq!(kept.len(), 3);
        assert_eq!(kept[0].format, "rkllm");
        assert_eq!(
            kept[0].target_hardware.as_deref(),
            Some(["rk3588".to_string(), "rk3572".to_string()].as_slice())
        );
        assert_eq!(kept[1].format, "dxnn");
        // Untouched gguf entries keep working regardless.
        assert_eq!(kept[2].format, "gguf");
    }

    #[test]
    fn path_segment_validation_rejects_traversal_and_unsafe_entries() {
        for good in ["gemma4-e2b", "minicpm-v-4.7-1b", "model.Q4_K_M.gguf"] {
            assert!(is_safe_path_segment(good), "expected safe: {good}");
        }
        for bad in [
            "",
            ".",
            "..",
            ".hidden",
            "../evil",
            "a/b",
            "a\\b",
            "foo..bar",
            "bad\0name",
        ] {
            assert!(!is_safe_path_segment(bad), "expected rejected: {bad:?}");
        }

        let raw = r#"{"models":[
            {"id":"../escape","name":"BadId","file_name":"m.gguf","sha256":"aa",
             "quant":"q4_0","hf_repo":"r","hf_file":"m.gguf","size_bytes":1,"default_ctx":8192},
            {"id":"good-id","name":"BadFile","file_name":"sub/m.gguf","sha256":"aa",
             "quant":"q4_0","hf_repo":"r","hf_file":"m.gguf","size_bytes":1,"default_ctx":8192},
            {"id":"good-id-2","name":"BadMmproj","file_name":"m.gguf","sha256":"aa",
             "quant":"q4_0","hf_repo":"r","hf_file":"m.gguf","size_bytes":1,"default_ctx":8192,
             "mmproj":{"file_name":"../../evil.gguf","sha256":"bb","hf_repo":"r",
                       "hf_file":"mm.gguf","size_bytes":2}},
            {"id":"valid-model","name":"Valid","file_name":"valid.gguf","sha256":"dd",
             "quant":"q4_0","hf_repo":"r","hf_file":"valid.gguf","size_bytes":1,"default_ctx":8192,
             "mmproj":{"file_name":"valid-mmproj.gguf","sha256":"ee","hf_repo":"r",
                       "hf_file":"valid-mmproj.gguf","size_bytes":2}}
        ]}"#;
        let parsed: CatalogRoot = serde_json::from_str(raw).expect("parses");
        let kept: Vec<CatalogModel> = parsed
            .models
            .into_iter()
            .filter(is_valid_catalog_entry)
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, "valid-model");
    }

    #[test]
    fn rknn3_catalog_entry_with_files_and_eligibility() {
        let sha_a = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let sha_b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let raw = format!(
            r#"{{"models":[
            {{"id":"sparkx2.6-1.7b-rk1828","name":"Spark-X2.6-1.7B (RK1828)","file_name":"m.rknn","sha256":"{sha_a}",
             "quant":"w4a16","format":"rknn3","target_hardware":["rk1828"],"min_runtime":"v0.2.0",
             "hf_repo":"","hf_file":"","size_bytes":1738709797,"default_ctx":65536,
             "files":[
               {{"file_name":"m.rknn","role":"model","sha256":"{sha_a}","size_bytes":100}},
               {{"file_name":"m.weight","role":"weight","sha256":"{sha_b}","size_bytes":200}}
             ]}},
            {{"id":"bad-rk-path","name":"BadRK","file_name":"m.rknn","sha256":"",
             "quant":"w4a16","format":"rknn3","hf_repo":"","hf_file":"","size_bytes":1,"default_ctx":65536,
             "files":[{{"file_name":"../evil.rknn","role":"model","sha256":"{sha_a}","size_bytes":1}}]}},
            {{"id":"bad-rk-empty-sha","name":"BadEmptySha","file_name":"m.rknn","sha256":"",
             "quant":"w4a16","format":"rknn3","hf_repo":"","hf_file":"","size_bytes":1,"default_ctx":65536,
             "files":[{{"file_name":"m.rknn","role":"model","sha256":"","size_bytes":1}}]}},
            {{"id":"bad-rk-short-sha","name":"BadShortSha","file_name":"m.rknn","sha256":"",
             "quant":"w4a16","format":"rknn3","hf_repo":"","hf_file":"","size_bytes":1,"default_ctx":65536,
             "files":[{{"file_name":"m.rknn","role":"model","sha256":"abcd","size_bytes":1}}]}},
            {{"id":"bad-rk-http-url","name":"BadHttpUrl","file_name":"m.rknn","sha256":"{sha_a}",
             "quant":"w4a16","format":"rknn3","hf_repo":"","hf_file":"","size_bytes":1,"default_ctx":65536,
             "files":[{{"file_name":"m.rknn","role":"model","sha256":"{sha_a}","url":"http://example.com/m.rknn","size_bytes":1}}]}}
        ]}}"#
        );
        let parsed: CatalogRoot = serde_json::from_str(&raw).expect("parses");
        let kept: Vec<CatalogModel> = parsed
            .models
            .into_iter()
            .filter(is_valid_catalog_entry)
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, "sparkx2.6-1.7b-rk1828");
        let rk = &kept[0];
        assert!(
            evaluate_model_eligibility(
                rk,
                &["rk1828".into(), "rk3572".into(), "rknpu3".into()],
                true
            )
            .eligible
        );
        assert!(evaluate_model_eligibility(rk, &["rk1828".into(), "rknpu3".into()], true).eligible);
        let pure_rk3572 = evaluate_model_eligibility(rk, &["rk3572".into(), "rknpu3".into()], true);
        assert!(!pure_rk3572.eligible);
        assert!(
            pure_rk3572
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("rk1828")),
            "unexpected reason: {:?}",
            pure_rk3572.reason
        );
        assert!(!evaluate_model_eligibility(rk, &[], false).eligible);
        assert!(!evaluate_model_eligibility(rk, &["rknpu3".into()], true).eligible);

        let vlm = CatalogModel {
            id: "minicpm-v-4.7-1b-rk3572".to_string(),
            display_name: "MiniCPM-V-4.7-1B (RK3572 NPU)".to_string(),
            file_name: "llm.rknn".to_string(),
            sha256: sha_a.to_string(),
            quant: "w4a16".to_string(),
            format: "rknn3".to_string(),
            target_hardware: Some(vec!["rk3572".to_string()]),
            min_runtime: Some("v0.3.0".to_string()),
            hf_repo: String::new(),
            hf_file: String::new(),
            size_bytes: 100,
            default_ctx: 512,
            max_ctx: Some(512),
            default_thinking: false,
            min_ram_mb: 768,
            notes: String::new(),
            recommended: false,
            temperature: None,
            top_p: None,
            top_k: None,
            min_p: None,
            repeat_penalty: None,
            mmproj: None,
            role: Some("vlm".to_string()),
            files: None,
            device_id: Some("native".to_string()),
        };
        assert!(
            evaluate_model_eligibility(&vlm, &["rk3572".into(), "rknpu3".into()], true).eligible
        );
        assert!(
            evaluate_model_eligibility(
                &vlm,
                &["rk1828".into(), "rk3572".into(), "rknpu3".into()],
                true
            )
            .eligible
        );
        let rk1828_only =
            evaluate_model_eligibility(&vlm, &["rk1828".into(), "rknpu3".into()], true);
        assert!(!rk1828_only.eligible);
        assert!(
            rk1828_only
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("rk3572")),
            "unexpected reason: {:?}",
            rk1828_only.reason
        );

        let gguf = CatalogModel {
            id: "gemma4-e2b".to_string(),
            display_name: "Gemma".to_string(),
            file_name: "m.gguf".to_string(),
            sha256: String::new(),
            quant: "q4_k_m".to_string(),
            format: "gguf".to_string(),
            target_hardware: None,
            min_runtime: None,
            hf_repo: "r/m".to_string(),
            hf_file: "m.gguf".to_string(),
            size_bytes: 100,
            default_ctx: 4096,
            max_ctx: None,
            default_thinking: false,
            min_ram_mb: 1024,
            notes: String::new(),
            recommended: true,
            temperature: None,
            top_p: None,
            top_k: None,
            min_p: None,
            repeat_penalty: None,
            mmproj: None,
            role: None,
            files: None,
            device_id: None,
        };
        assert!(evaluate_model_eligibility(&gguf, &[], false).eligible);
        assert!(
            !evaluate_model_eligibility(
                &gguf,
                &["rk1828".into(), "rk3572".into(), "rknpu3".into()],
                true
            )
            .eligible
        );
    }
}
