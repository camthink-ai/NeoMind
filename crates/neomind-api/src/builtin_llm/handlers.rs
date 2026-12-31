//! REST handlers for `/api/builtin-llm/*`.
//!
//! Endpoints:
//! - `GET    /api/builtin-llm/status`   — installed + server_state + progress
//! - `POST   /api/builtin-llm/download` — single-flight background model download
//! - `DELETE /api/builtin-llm/model`    — stop server + delete model files
//! - `POST   /api/builtin-llm/restart`  — ensure the bundled llama-server is running
//! - `POST   /api/builtin-llm/activate` — `set_active(BUILTIN_INSTANCE_ID)`
//!
//! # Server-state derivation
//!
//! `bootstrap()` (state.rs) drops its `LlamaServerProcess` handle, so no live
//! handle exists to probe. We derive liveness from the port instead:
//! `server_state = "running"` iff `health_check(cfg.port)` is true, else
//! `"stopped"`. `"downloading"` is reported while the single-flight download
//! lock is active. `"not_configured"` when no manifest / model file exists.
//! `"error"` when the manifest cannot be read.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::extract::{Extension, Json, Query, State};
use serde_json::json;
use std::collections::HashMap;

use super::runtime::ensure_runtime_for_format;
use neomind_agent::LlmBackend;
use neomind_agent::llm_backends::{LlmBackendInstanceManager, get_instance_manager};
use neomind_core::NeoMindEvent;
use neomind_core::builtin_llm::manifest::{
    BUILTIN_MODEL_ID, BUILTIN_MODELS, BuiltinModelDef, MODEL_FORMAT_GGUF, MODEL_FORMAT_RKNN3,
    MmprojFile, ModelManifest, ModelPackageFile, load_manifest, model_def, save_manifest,
};
use neomind_core::builtin_llm::runtime::{RuntimeVariant, detect_host_hardware};
use neomind_storage::{LlmBackendInstance, LlmBackendType};

use super::config::BuiltinConfig;
use super::download::{DownloadProgress, download_with_resume};
use super::server::{LlamaServerConfig, LlamaServerProcess, Rknn3LaunchFiles, health_check};
use super::state::BUILTIN_INSTANCE_ID;
use crate::handlers::common::{HandlerResult, ok};
use crate::models::ErrorResponse;

// ---------------------------------------------------------------------------
// Process-level single-flight download state
// ---------------------------------------------------------------------------

/// Serializes `POST /api/builtin-llm/download` so a concurrent request gets
/// `{ started: false, already_running: true }` instead of a double download.
static DOWNLOAD_LOCK: OnceLock<Arc<tokio::sync::Mutex<()>>> = OnceLock::new();

/// Authoritative "a download is in progress" flag for the status endpoint.
/// (The mutex above is the single-flight gate; this flag is the observable
/// state, updated even across the tiny window between lock acquisition and
/// the background task actually starting.)
static DL_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether a builtin model download is in flight — the runtime upgrade
/// refuses to start while this is true (mutual exclusion, the other
/// direction being `runtime::runtime_download_active`).
pub(crate) fn model_download_active() -> bool {
    DL_ACTIVE.load(Ordering::SeqCst)
}

/// Cross-module test serializer for the builtin-LLM process-globals
/// (download lock, UPGRADE_ACTIVE, DL_ACTIVE). Tests touching those must
/// hold this guard for their whole body.
#[cfg(test)]
pub(crate) fn builtin_llm_test_serial() -> &'static std::sync::Mutex<()> {
    static LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

/// Latest progress values reported by the download callback (0 = unknown).
static DL_DOWNLOADED: AtomicU64 = AtomicU64::new(0);
static DL_TOTAL: AtomicU64 = AtomicU64::new(0);

/// Model id currently downloading (for the status endpoint + events).
static DL_MODEL: OnceLock<std::sync::Mutex<String>> = OnceLock::new();
fn dl_model() -> &'static std::sync::Mutex<String> {
    DL_MODEL.get_or_init(|| std::sync::Mutex::new(BUILTIN_MODEL_ID.to_string()))
}

fn download_lock() -> Arc<tokio::sync::Mutex<()>> {
    DOWNLOAD_LOCK
        .get_or_init(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

/// Clears `DL_ACTIVE` on drop (including task panic) so the status endpoint
/// never sticks in "downloading" after a crashed download task.
struct DownloadActiveGuard;

impl Drop for DownloadActiveGuard {
    fn drop(&mut self) {
        DL_ACTIVE.store(false, Ordering::SeqCst);
    }
}

pub(crate) fn models_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("models")
}

// ---------------------------------------------------------------------------
// Pinned download source (HuggingFace)
// ---------------------------------------------------------------------------

/// Convert a compiled-in curated def into the unified catalog shape, so the
/// picker / download / spawn treat remote and builtin models identically.
fn builtin_to_catalog(def: &BuiltinModelDef) -> super::catalog::CatalogModel {
    super::catalog::CatalogModel {
        id: def.manifest.id.clone(),
        display_name: def.display_name.to_string(),
        file_name: def.manifest.file_name.clone(),
        sha256: def.manifest.sha256.clone(),
        quant: def.manifest.quant.clone(),
        format: def.manifest.format.clone(),
        target_hardware: None,
        min_runtime: def.min_runtime.map(str::to_string),
        hf_repo: def.hf_repo.to_string(),
        hf_file: def.hf_file.to_string(),
        size_bytes: def.size_bytes,
        default_ctx: def.default_ctx,
        max_ctx: Some(def.max_ctx),
        default_thinking: def.default_thinking,
        min_ram_mb: def.min_ram_mb as u32,
        notes: def.notes.to_string(),
        recommended: def.recommended,
        temperature: def.temperature,
        top_p: def.top_p,
        top_k: def.top_k,
        min_p: def.min_p,
        repeat_penalty: def.repeat_penalty,
        mmproj: def.mmproj.clone(),
        role: def.role.map(str::to_string),
        files: None,
        device_id: def.manifest.device_id.clone(),
    }
}

// ---------------------------------------------------------------------------
// Vision-companion (VLM) role helpers
// ---------------------------------------------------------------------------

/// Stable instance id for the vision companion running `model_id` (e.g.
/// `builtin-vlm-minicpm-v-4.7-1b`). The `builtin-vlm-` prefix IS the role
/// marker — derived, never stored, so no schema migration can drift it.
pub(crate) fn companion_instance_id(model_id: &str) -> String {
    format!("builtin-vlm-{model_id}")
}

/// True when an instance id names a vision companion (not a chat backend).
pub(crate) fn is_companion_instance_id(id: &str) -> bool {
    id.starts_with("builtin-vlm-")
}

/// Stable instance id for the decision companion (`/v1/systemone`) running
/// `model_id` (e.g. `builtin-decision-intern-decision-0.8b`).
pub(crate) fn decision_instance_id(model_id: &str) -> String {
    format!("builtin-decision-{model_id}")
}

/// True when an instance id names a decision companion (not a chat backend).
pub(crate) fn is_decision_instance_id(id: &str) -> bool {
    id.starts_with("builtin-decision-")
}

/// True when an instance id names any non-chat companion (`vlm` or `decision`).
pub(crate) fn is_any_companion_instance_id(id: &str) -> bool {
    is_companion_instance_id(id) || is_decision_instance_id(id)
}

/// True when a model id names a decision-companion entry (registry or catalog
/// role == "decision").
pub(crate) fn is_decision_model(model_id: &str) -> bool {
    model_def(model_id)
        .map(|d| d.role == Some("decision"))
        .unwrap_or(false)
        || super::catalog::catalog_model(model_id)
            .map(|m| m.role.as_deref() == Some("decision"))
            .unwrap_or(false)
}

fn is_installed_decision(mdir: &Path, id: &str) -> bool {
    is_decision_model(id)
        || installed_catalog_metadata(mdir, id)
            .is_some_and(|m| m.role.as_deref() == Some("decision"))
}

fn is_companion_role(role: Option<&str>) -> bool {
    matches!(role, Some("vlm") | Some("decision"))
}

/// The installed decision companion (`role == "decision"`), if any.
/// Honors `.active-decision` when multiple decision models coexist on disk,
/// respects the explicit disabled sentinel written when the user deletes the
/// active decision model while older ones remain on disk, and otherwise falls
/// back to the first installed decision entry from directory scan.
pub(crate) fn installed_decision_companion(mdir: &Path) -> Option<InstalledModel> {
    let chosen_id = match read_active_decision_pointer(mdir) {
        ActiveDecisionPointer::Disabled => return None,
        ActiveDecisionPointer::Model(id) => is_installed_decision(mdir, &id)
            .then(|| installed_model_by_id(mdir, &id))
            .flatten(),
        ActiveDecisionPointer::Unset => None,
    };
    let mut companion = chosen_id.or_else(|| {
        installed_model_ids(mdir)
            .into_iter()
            .find(|id| is_installed_decision(mdir, id))
            .and_then(|id| installed_model_by_id(mdir, &id))
    })?;
    if let Some(def) = model_def(&companion.manifest.id) {
        companion.display_name = def.display_name.to_string();
    }
    Some(companion)
}

/// True when a model id names a vision-companion entry (registry or catalog
/// role == "vlm").
pub(crate) fn is_vlm_model(model_id: &str) -> bool {
    model_def(model_id)
        .map(|d| d.role == Some("vlm"))
        .unwrap_or(false)
        || super::catalog::catalog_model(model_id)
            .map(|m| m.role.as_deref() == Some("vlm"))
            .unwrap_or(false)
}

fn is_installed_vlm(mdir: &Path, id: &str) -> bool {
    is_vlm_model(id)
        || installed_catalog_metadata(mdir, id).is_some_and(|m| m.role.as_deref() == Some("vlm"))
}

/// The installed vision companion, if any (scan on-disk ids for a vlm role —
/// main-model discovery excludes these entries).
pub(crate) fn installed_companion(mdir: &Path) -> Option<InstalledModel> {
    let mut companion = installed_model_ids(mdir)
        .into_iter()
        .find(|id| is_installed_vlm(mdir, id))
        .and_then(|id| installed_model_by_id(mdir, &id))?;
    // by-id resolution only knows the id — restamp the registry's display
    // name so status/UI show "MiniCPM-V-4.7-1B", not the slug.
    if let Some(def) = model_def(&companion.manifest.id) {
        companion.display_name = def.display_name.to_string();
    }
    Some(companion)
}

/// Why a companion spawn didn't happen (status surfaces it; none of these
/// are errors — the main model is unaffected).
#[derive(Debug)]
pub(crate) enum CompanionSkip {
    Disabled,
    NotInstalled,
    LowRam {
        available_mb: u64,
        need_mb: u64,
    },
    PortBusy(u16),
    /// Spawn attempted and failed (binary missing, unhealthy, …). Still not
    /// an error for the platform — the main model runs on without vision.
    Other(String),
}

impl std::fmt::Display for CompanionSkip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompanionSkip::Disabled => write!(f, "companion disabled"),
            CompanionSkip::NotInstalled => write!(f, "no companion installed"),
            CompanionSkip::LowRam {
                available_mb,
                need_mb,
            } => write!(
                f,
                "skipped: low RAM (need ~{need_mb} MB, {available_mb} MB available)"
            ),
            CompanionSkip::PortBusy(p) => write!(f, "skipped: port {p} in use"),
            CompanionSkip::Other(msg) => write!(f, "spawn failed: {msg}"),
        }
    }
}

/// RAM gate for the companion: weights + projector + headroom must fit in
/// AVAILABLE memory (the main model already holds its share — this is the
/// marginal budget for a second resident server).
fn companion_ram_ok(available_mb: u64, need_mb: u64) -> bool {
    available_mb >= need_mb
}

/// Resolve a model by id: compiled-in curated def first, else the remote
/// catalog (so a model added to the Runtimes catalog is installable without a
/// product release). `None` → unknown id.
fn resolve_model(model_id: Option<&str>) -> Result<super::catalog::CatalogModel, ErrorResponse> {
    let id = model_id.unwrap_or(BUILTIN_MODEL_ID);
    // Compiled registry wins resolution outright — a stale remote catalog
    // can never strip a projector (or anything else) from a known model.
    if let Some(def) = model_def(id) {
        return Ok(builtin_to_catalog(def));
    }
    if let Some(m) = super::catalog::catalog_model(id) {
        return Ok(m);
    }
    Err(ErrorResponse::bad_request(format!(
        "unknown builtin model id: {id} (available: {})",
        BUILTIN_MODELS
            .iter()
            .map(|d| d.manifest.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    )))
}

/// Validate an explicit quant override (`env quant_override`) against the
/// catalog / registry entry's single declared `quant`.
fn validate_quant_override(
    cfg: &BuiltinConfig,
    def: &super::catalog::CatalogModel,
) -> Result<(), ErrorResponse> {
    let Some(q) = cfg.quant_override.as_deref() else {
        return Ok(());
    };
    let canonical = def.quant.to_ascii_lowercase();
    if q.eq_ignore_ascii_case(&canonical) {
        return Ok(());
    }
    Err(ErrorResponse::bad_request(format!(
        "unsupported quant '{q}' for {} (supported: {canonical})",
        def.id
    )))
}

/// effective_ctx (env override / per-model default) + the spawn-time RAM
/// guard in one step — every spawn AND status path goes through this so the
/// window the UI shows is the window the server actually gets. Models
/// without a KV cost model (Ling, catalog-only imports) pass through
/// uncapped.
///
/// A spawn REPLACES the llama-server on `port`, so the available-RAM clamp
/// adds that server's live RSS back (it frees on replacement) — without
/// this, a status poll or respawn evaluated while the old server held
/// ~1.2 GB floored the window to 8192 (2026-10-15 incident). Servers on
/// other ports (the vision companion during a main respawn) stay out of
/// the add-back. Status polling uses [`guarded_ctx_quiet`] so the cap
/// doesn't warn every poll.
pub(crate) fn guarded_ctx(
    cfg: &BuiltinConfig,
    port: u16,
    default_ctx: u32,
    def: Option<&BuiltinModelDef>,
) -> usize {
    guarded_ctx_ex(cfg, port, default_ctx, def, true)
}

/// Default context budget by device RAM tier, applied only when no explicit
/// override is set. Deliberately conservative — a small box at a huge window
/// thrashes and OOMs rather than answering slower.
fn tier_default_ctx(total_ram_mb: u64) -> usize {
    const GB: u64 = 1024;
    if total_ram_mb < 8 * GB {
        16 * 1024
    } else if total_ram_mb < 16 * GB {
        32 * 1024
    } else if total_ram_mb < 32 * GB {
        64 * 1024
    } else {
        usize::MAX // no tier cap — the model default governs
    }
}

/// [`guarded_ctx`] without the cap WARN — for status/display paths that
/// compute a hypothetical spawn every UI poll (3s); the warn belongs to
/// actual spawns only.
pub fn guarded_ctx_quiet(
    cfg: &BuiltinConfig,
    port: u16,
    default_ctx: u32,
    def: Option<&BuiltinModelDef>,
) -> usize {
    guarded_ctx_ex(cfg, port, default_ctx, def, false)
}

fn guarded_ctx_ex(
    cfg: &BuiltinConfig,
    port: u16,
    default_ctx: u32,
    def: Option<&BuiltinModelDef>,
    warn_on_cap: bool,
) -> usize {
    let (total_mb, available_mb) = memory_snapshot_mb();
    // Tier default when the user has NOT overridden: the policy layer under
    // the hard available-RAM guard below. Evidence from the 7.4 GB NG4520:
    // 32K+f16 OOM-killed llama-server 10× over two days; 16K was the stable
    // window (and 128K never loaded there at all). Conservative by RAM,
    // always further capped by the guard, always overridable.
    let requested = match cfg.ctx {
        Some(v) => v,
        None => (default_ctx as usize).min(tier_default_ctx(total_mb)),
    };
    let Some(d) = def else {
        return requested;
    };
    let Some(kv_per_token) = d.kv_bytes_per_token else {
        return requested;
    };
    // The registry cost is the f16 figure; the spawn default quantizes KV to
    // q8_0 (≈half), so model what is actually allocated — otherwise the
    // guard over-reserves ~675 MB at 32K and clamps spawns the box can fund
    // (observed: a 32K request clamped to 16K on the NG4520 with q8 active).
    let kv_per_token = if cfg.kv_quant {
        kv_per_token / 2
    } else {
        kv_per_token
    };
    // Replacement semantics: the live server ON THIS PORT frees when the new
    // spawn takes over, so count its RSS as available. Port-scoped: the
    // vision companion keeps running through a main respawn — its memory is
    // not about-to-free, and counting it inflated the budget on every
    // companion-box respawn (the RAM analogue of the VRAM planner's
    // per-port reclaim).
    let live_rss = super::server::live_llama_rss_bytes_on_port(port);
    // Resident weights include the vision projector when the model ships one
    // (~0.7–1 GB) — a budget that ignores it green-lights spawns that OOM
    // the moment llama-server mmaps the mtmd adapter.
    let mmproj_bytes = d.mmproj.as_ref().map(|m| m.size_bytes).unwrap_or(0);
    let capped = super::server::cap_ctx_by_ram(
        requested,
        total_mb * 1_048_576,
        available_mb * 1_048_576 + live_rss,
        d.size_bytes + mmproj_bytes,
        kv_per_token,
        d.kv_const_bytes.unwrap_or(0),
    );
    if capped < requested && warn_on_cap {
        tracing::warn!(
            model = %d.manifest.id,
            requested,
            capped,
            total_ram_mb = total_mb,
            "builtin llm: ctx capped by device RAM (KV cache would not fit)"
        );
    }
    capped
}

/// The installed model, if any (scan the registry — one builtin model is
/// installed at a time; the server runs one llama-server process).
///
/// Returns the *on-disk* manifest (its `file_name` is the real file — e.g.
/// Docker may pre-bundle QAD under the QAD name) plus the registry def (for
/// ctx/name/thinking flags).
/// Static parts of a CATALOG-ONLY model, leaked once per process. The
/// registry (`BuiltinModelDef`) is `&'static str`-shaped; catalog-only ids
/// synthesize into it via these memoized strings (bounded: one leak per id).
struct CatalogOnlyInfo {
    display_name: &'static str,
    hf_repo: &'static str,
    hf_file: &'static str,
    notes: &'static str,
    role: Option<&'static str>,
    mmproj: Option<neomind_core::builtin_llm::manifest::MmprojSource>,
    temperature: Option<f32>,
    top_p: Option<f32>,
    top_k: Option<u32>,
    min_p: Option<f32>,
    repeat_penalty: Option<f32>,
    default_ctx: u32,
    max_ctx: u32,
    size_bytes: u64,
    min_ram_mb: u64,
    default_thinking: bool,
}

fn leak_str(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

fn save_catalog_metadata(mdir: &Path, cat: &super::catalog::CatalogModel) -> std::io::Result<()> {
    let dir = mdir.join(&cat.id);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("runtime_catalog.json");
    let tmp = dir.join(format!("runtime_catalog-{}.tmp", uuid::Uuid::new_v4()));
    let bytes = serde_json::to_vec_pretty(cat).map_err(std::io::Error::other)?;
    std::fs::write(&tmp, bytes)?;
    let result = std::fs::rename(&tmp, path);
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Freeze runtime defaults with the installed weights, independent of network
/// cache warmth. A warm lookup migrates pre-sidecar installations.
fn installed_catalog_metadata(mdir: &Path, id: &str) -> Option<super::catalog::CatalogModel> {
    let manifest = load_manifest(mdir, id).ok().flatten();
    if let Ok(bytes) = std::fs::read(mdir.join(id).join("runtime_catalog.json"))
        && let Ok(cat) = serde_json::from_slice::<super::catalog::CatalogModel>(&bytes)
        && cat.id == id
        && manifest.as_ref().is_some_and(|m| m.sha256 == cat.sha256)
    {
        return Some(cat);
    }
    let mut cat = super::catalog::cached_catalog()?
        .into_iter()
        .find(|m| m.id == id)?;
    if let Some(manifest) = manifest {
        cat.sha256 = manifest.sha256;
        cat.file_name = manifest.file_name;
        cat.quant = manifest.quant;
        if let Err(error) = save_catalog_metadata(mdir, &cat) {
            tracing::warn!(%error, model = id, "cannot persist installed catalog metadata");
        }
    }
    Some(cat)
}

fn catalog_only_info(mdir: &Path, id: &str) -> Option<&'static CatalogOnlyInfo> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<String, Option<&'static CatalogOnlyInfo>>>> =
        OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let cache_key = format!(
        "{}:{}",
        mdir.join(id).display(),
        load_manifest(mdir, id)
            .ok()
            .flatten()
            .map(|m| m.sha256)
            .unwrap_or_default()
    );
    if let Some(hit) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&cache_key)
    {
        return *hit;
    }
    // Registry ids never take this path (their defs are already static).
    let computed: Option<Box<CatalogOnlyInfo>> = (|| {
        if BUILTIN_MODELS.iter().any(|d| d.manifest.id == id) {
            return None;
        }
        let cat = installed_catalog_metadata(mdir, id)?;
        let default_ctx = cat.default_ctx;
        Some(Box::new(CatalogOnlyInfo {
            display_name: leak_str(&cat.display_name),
            hf_repo: leak_str(&cat.hf_repo),
            hf_file: leak_str(&cat.hf_file),
            notes: leak_str(&cat.notes),
            role: cat.role.as_deref().map(leak_str),
            mmproj: cat.mmproj.clone(),
            temperature: cat.temperature,
            top_p: cat.top_p,
            top_k: cat.top_k,
            min_p: cat.min_p,
            repeat_penalty: cat.repeat_penalty,
            default_ctx,
            max_ctx: cat.max_ctx.unwrap_or(default_ctx),
            size_bytes: cat.size_bytes,
            min_ram_mb: u64::from(cat.min_ram_mb),
            default_thinking: cat.default_thinking,
        }))
    })();
    // Leak once per id — the &'static return keeps downstream signatures
    // (&'static str fields) unchanged; bounded by the catalog size.
    let leaked: Option<&'static CatalogOnlyInfo> = computed.map(|b| &*Box::leak(b));
    if leaked.is_some() {
        cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(cache_key, leaked);
    }
    leaked
}

/// Synthesize a registry-shaped def for a CATALOG-ONLY model from its
/// on-disk manifest + the cached catalog. Bootstrap and restart validation
/// are registry-shaped; without this a catalog-only active model vanishes
/// on cold boot (state's ModelMissing) and restart?model= 400s. The KV
/// fields stay None — the RAM guard skips unknown models by design (the
/// GGUF-header cost model is a separate workstream). Returns None for
/// registry ids (they take the registry path) and models without a
/// manifest on disk.
pub(crate) fn catalog_only_def(mdir: &Path, id: &str) -> Option<BuiltinModelDef> {
    // Registry ids are served by their static def, never this path.
    if BUILTIN_MODELS.iter().any(|d| d.manifest.id == id) {
        return None;
    }
    let manifest = load_manifest(mdir, id).ok().flatten()?;
    if !manifest.all_required_files_exist(mdir) {
        return None;
    }
    // Catalog info when the remote catalog is warm; otherwise fall back to a
    // manifest-derived def so a cold boot can still run the active model
    // (2026-10-30: active pointer lfm3-1.7b was unusable until /models had
    // warmed the process cache, so the scan ran minicpm5-2b instead).
    let info = catalog_only_info(mdir, id);
    let ctx = info.map(|i| i.default_ctx).unwrap_or_else(|| {
        if manifest.is_rknn3() {
            return 65_536;
        }
        // Conservative offline default: never let a 1M-native GGUF become the
        // spawn default just because the catalog was cold. The user can raise
        // ctx explicitly; the RAM guard caps it further.
        let native = super::gguf::parse_gguf(&manifest.model_path(mdir))
            .ok()
            .and_then(|g| g.context_length)
            .and_then(|c| u32::try_from(c).ok())
            .unwrap_or(32_768);
        native.clamp(8_192, 32_768)
    });
    let size_bytes = info
        .map(|i| i.size_bytes)
        .filter(|&s| s > 0)
        .unwrap_or_else(|| manifest.total_disk_bytes(mdir));
    Some(BuiltinModelDef {
        manifest,
        display_name: info.map(|i| i.display_name).unwrap_or_else(|| leak_str(id)),
        hf_repo: info.map(|i| i.hf_repo).unwrap_or(""),
        hf_file: info.map(|i| i.hf_file).unwrap_or(""),
        size_bytes,
        default_ctx: ctx,
        max_ctx: info.map(|i| i.max_ctx).unwrap_or(ctx),
        kv_bytes_per_token: None,
        kv_const_bytes: None,
        temperature: info.and_then(|i| i.temperature),
        top_p: info.and_then(|i| i.top_p),
        top_k: info.and_then(|i| i.top_k),
        min_p: info.and_then(|i| i.min_p),
        repeat_penalty: info.and_then(|i| i.repeat_penalty),
        notes: info.map(|i| i.notes).unwrap_or(""),
        recommended: false,
        default_thinking: info.map(|i| i.default_thinking).unwrap_or(false),
        thinking_is_integral: false,
        min_ram_mb: info.map(|i| i.min_ram_mb).unwrap_or(0),
        mmproj: info.and_then(|i| i.mmproj.clone()),
        role: info.and_then(|i| i.role),
        min_runtime: None,
    })
}

pub fn installed_model(mdir: &Path) -> Option<(BuiltinModelDef, ModelManifest)> {
    // Active pointer wins: downloaded model files are kept across switches
    // (multi-model coexistence — switching must never re-download, the
    // single-model purge made every lfm↔minicpm flip cost 1.5 GB), so the
    // pointer is the only authority for "which one is active". Fall back to
    // the registry-order scan for single-model installs predating the
    // pointer file.
    if let Some(active) = read_active_model(mdir) {
        // The pointer may name a model that is NOT in the compiled registry:
        // remote-catalog models (LFM3 etc.) install under their catalog id and
        // must remain switchable/active. Resolving only against BUILTIN_MODELS
        // treated a perfectly valid catalog-only pointer as stale and fell
        // back to the first installed compiled model (2026-10-30: pointer
        // lfm3-1.7b silently ran minicpm5-2b, and the picker kept that name).
        let def = BUILTIN_MODELS
            .iter()
            .find(|d| d.manifest.id == active)
            .cloned()
            .or_else(|| catalog_only_def(mdir, &active));
        if let Some(def) = def.filter(|d| !is_companion_role(d.role))
            && let Ok(Some(manifest)) = load_manifest(mdir, &def.manifest.id)
            && manifest.all_required_files_exist(mdir)
        {
            return Some((def, manifest));
        }
        tracing::warn!(
            active = %active,
            "builtin llm: active-model pointer stale (model missing) — falling back to scan"
        );
    }
    BUILTIN_MODELS
        .iter()
        .filter(|d| !is_companion_role(d.role))
        .find_map(|def| {
            let manifest = load_manifest(mdir, &def.manifest.id).ok().flatten()?;
            manifest
                .all_required_files_exist(mdir)
                .then(|| (def.clone(), manifest))
        })
        // Catalog-only fallback (models added via the remote catalog): newest
        // on-disk manifest whose id isn't in the registry, synthesized into a
        // registry-shaped def. Without this a catalog-only active model
        // vanishes on cold boot (bootstrap's ModelMissing).
        .or_else(|| {
            let builtin: std::collections::HashSet<&str> = BUILTIN_MODELS
                .iter()
                .map(|d| d.manifest.id.as_str())
                .collect();
            let mut best: Option<(BuiltinModelDef, ModelManifest, std::time::SystemTime)> = None;
            let Ok(rd) = std::fs::read_dir(mdir) else {
                return None;
            };
            for entry in rd.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let id = entry.file_name().to_string_lossy().into_owned();
                if builtin.contains(id.as_str()) {
                    continue;
                }
                let Ok(manifest) = load_manifest(mdir, &id) else {
                    continue;
                };
                let Some(manifest) = manifest else {
                    continue;
                };
                if !manifest.all_required_files_exist(mdir) {
                    continue;
                }
                let mtime = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                if best.as_ref().is_none_or(|(_, _, best_t)| mtime >= *best_t)
                    && let Some(def) =
                        catalog_only_def(mdir, &id).filter(|d| !is_companion_role(d.role))
                {
                    best = Some((def, manifest, mtime));
                }
            }
            best.map(|(d, m, _)| (d, m))
        })
}

// ---------------------------------------------------------------------------
// Active-model pointer (data/models/.active-model)
// ---------------------------------------------------------------------------

/// The id of the model the builtin server should run. One line, plain text,
/// beside the model dirs — visible, debuggable, survives restarts.
const ACTIVE_MODEL_FILE: &str = ".active-model";

pub fn read_active_model(mdir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(mdir.join(ACTIVE_MODEL_FILE)).ok()?;
    let id = raw.trim().to_string();
    (!id.is_empty()).then_some(id)
}

pub fn write_active_model(mdir: &Path, id: &str) {
    if let Err(e) = std::fs::write(mdir.join(ACTIVE_MODEL_FILE), format!("{id}\n")) {
        tracing::warn!(error = %e, id, "builtin llm: failed to persist active-model pointer");
    }
}

pub fn clear_active_model(mdir: &Path) {
    let _ = std::fs::remove_file(mdir.join(ACTIVE_MODEL_FILE));
}

/// The id of the active decision companion (`/v1/systemone`) when multiple
/// decision models are installed on disk.
const ACTIVE_DECISION_FILE: &str = ".active-decision";
/// Sentinel persisted in `.active-decision` when the user deletes the active
/// decision model while other decision models remain on disk, preventing the
/// background watchdog from silently reviving an unselected leftover model.
const ACTIVE_DECISION_DISABLED_SENTINEL: &str = "__none__";

#[derive(Debug, Clone, PartialEq, Eq)]
enum ActiveDecisionPointer {
    Unset,
    Disabled,
    Model(String),
}

fn read_active_decision_pointer(mdir: &Path) -> ActiveDecisionPointer {
    match std::fs::read_to_string(mdir.join(ACTIVE_DECISION_FILE)) {
        Ok(raw) => match raw.trim() {
            "" => ActiveDecisionPointer::Unset,
            ACTIVE_DECISION_DISABLED_SENTINEL => ActiveDecisionPointer::Disabled,
            id => ActiveDecisionPointer::Model(id.to_string()),
        },
        Err(_) => ActiveDecisionPointer::Unset,
    }
}

fn restore_active_decision_pointer(mdir: &Path, ptr: &ActiveDecisionPointer) {
    match ptr {
        ActiveDecisionPointer::Unset => clear_active_decision(mdir),
        ActiveDecisionPointer::Disabled => disable_active_decision(mdir),
        ActiveDecisionPointer::Model(id) => write_active_decision(mdir, id),
    }
}

pub fn read_active_decision(mdir: &Path) -> Option<String> {
    match read_active_decision_pointer(mdir) {
        ActiveDecisionPointer::Model(id) => Some(id),
        ActiveDecisionPointer::Unset | ActiveDecisionPointer::Disabled => None,
    }
}

pub fn write_active_decision(mdir: &Path, id: &str) {
    if let Err(e) = std::fs::write(mdir.join(ACTIVE_DECISION_FILE), format!("{id}\n")) {
        tracing::warn!(error = %e, id, "builtin llm: failed to persist active-decision pointer");
    }
}

pub fn disable_active_decision(mdir: &Path) {
    if let Err(e) = std::fs::write(
        mdir.join(ACTIVE_DECISION_FILE),
        format!("{ACTIVE_DECISION_DISABLED_SENTINEL}\n"),
    ) {
        tracing::warn!(
            error = %e,
            "builtin llm: failed to persist disabled active-decision sentinel"
        );
    }
}

pub fn clear_active_decision(mdir: &Path) {
    let _ = std::fs::remove_file(mdir.join(ACTIVE_DECISION_FILE));
}

/// Every builtin model whose files are on disk (for the status/picker UI).
pub fn installed_model_ids(mdir: &Path) -> Vec<String> {
    let mut ids: Vec<String> = BUILTIN_MODELS
        .iter()
        .filter(|def| {
            load_manifest(mdir, &def.manifest.id)
                .ok()
                .flatten()
                .is_some_and(|m| m.all_required_files_exist(mdir))
        })
        .map(|def| def.manifest.id.clone())
        .collect();
    // Catalog-only installs: manifest dirs whose id isn't in the registry.
    // Without these, restart?model=<catalog-id> 400s "not downloaded" even
    // though the files are on disk and the spawn path handles them fine.
    if let Ok(rd) = std::fs::read_dir(mdir) {
        let mut extra_ids: Vec<String> = Vec::new();
        for entry in rd.flatten() {
            let id = entry.file_name().to_string_lossy().into_owned();
            if ids.iter().any(|v| v == &id) || id.starts_with('.') {
                continue;
            }
            let is_installed = load_manifest(mdir, &id)
                .ok()
                .flatten()
                .is_some_and(|m| m.all_required_files_exist(mdir));
            if is_installed {
                extra_ids.push(id);
            }
        }
        extra_ids.sort();
        ids.extend(extra_ids);
    }
    ids
}

/// Default context for an imported GGUF: the header's context_length capped
/// at 128K (a header claiming 1M would OOM llama-server). Single source so
/// spawn, the picker and the import response never diverge.
pub fn import_default_ctx(model_path: &Path) -> u32 {
    super::gguf::parse_gguf(model_path)
        .ok()
        .and_then(|m| m.context_length)
        .and_then(|c| u32::try_from(c).ok())
        .map(|c| c.min(131_072))
        .unwrap_or(32768)
}
/// Owned view of the currently installed builtin-LLM model — builtin registry
/// OR a locally imported "custom" GGUF. Decouples the spawn/status paths from
/// the static `BuiltinModelDef` (whose string fields are `&'static`), so a
/// custom model participates in the single-model switch uniformly.
pub struct InstalledModel {
    pub manifest: ModelManifest,
    pub display_name: String,
    pub default_ctx: u32,
    /// Native context ceiling for display (None → fall back to default_ctx).
    pub max_ctx: Option<u32>,
    /// Per-model sampling point (official/measured). None (custom imports,
    /// older manifests) → platform-wide legacy default.
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    pub min_p: Option<f32>,
    pub repeat_penalty: Option<f32>,
    pub default_thinking: bool,
    /// Model property (see the registry field): thinking cannot be disabled.
    pub thinking_is_integral: bool,
    /// Vision projector recorded on the manifest (file presence is checked
    /// at spawn — a deleted file degrades to text-only).
    pub mmproj: Option<MmprojFile>,
    /// Minimum host RAM requirement (MB) from the registry/catalog (`0` = unknown).
    pub min_ram_mb: u64,
    pub is_custom: bool,
}

/// The installed model: a builtin registry entry first, else the most recent
/// locally-imported custom model (`data/models/<id>/manifest.json`, id not in
/// the builtin registry).
pub fn installed_model_any(mdir: &Path) -> Option<InstalledModel> {
    if let Some((def, manifest)) = installed_model(mdir) {
        return Some(InstalledModel {
            manifest: manifest.clone(),
            display_name: def.display_name.to_string(),
            default_ctx: def.default_ctx,
            max_ctx: Some(def.max_ctx),
            temperature: def.temperature,
            top_p: def.top_p,
            top_k: def.top_k,
            min_p: def.min_p,
            repeat_penalty: def.repeat_penalty,
            default_thinking: def.default_thinking,
            thinking_is_integral: def.thinking_is_integral,
            mmproj: manifest.mmproj,
            min_ram_mb: def.min_ram_mb,
            is_custom: false,
        });
    }
    // Custom scan: newest manifest whose id isn't builtin.
    let builtin_ids: std::collections::HashSet<&str> = BUILTIN_MODELS
        .iter()
        .map(|d| d.manifest.id.as_str())
        .collect();
    let mut best: Option<(ModelManifest, std::time::SystemTime)> = None;
    if let Ok(entries) = std::fs::read_dir(mdir) {
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let Some(id) = dir.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            // Dot-dirs are import backups / internal state, not models.
            if id.starts_with('.') {
                continue;
            }
            if builtin_ids.contains(id)
                || is_installed_vlm(mdir, id)
                || is_installed_decision(mdir, id)
            {
                continue;
            }
            let Ok(Some(manifest)) = load_manifest(mdir, id) else {
                continue;
            };
            if !manifest.all_required_files_exist(mdir) {
                continue;
            }
            let mtime = std::fs::metadata(&dir)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            if best.as_ref().map(|(_, t)| mtime > *t).unwrap_or(true) {
                best = Some((manifest, mtime));
            }
        }
    }
    let (manifest, _) = best?;
    let name = manifest.id.clone();
    let model_path = manifest.model_path(mdir);
    let (ctx, max) = if manifest.is_rknn3() {
        (65_536, Some(65_536))
    } else {
        let ctx = import_default_ctx(&model_path);
        // The header's context_length IS the native ceiling — show it (display
        // only; the run default stays the capped conservative value above).
        let max = super::gguf::parse_gguf(&model_path)
            .ok()
            .and_then(|m| m.context_length)
            .and_then(|c| u32::try_from(c).ok())
            .or(Some(ctx));
        (ctx, max)
    };
    Some(InstalledModel {
        display_name: name,
        default_ctx: ctx,
        max_ctx: max,
        // Custom imports have no catalog entry — legacy global defaults.
        temperature: None,
        top_p: None,
        top_k: None,
        min_p: None,
        repeat_penalty: None,
        default_thinking: false,
        // Genuinely unknown provenance (a GGUF dropped in models/ with no
        // registry or catalog entry) — assume the thinking toggle works.
        // The IMPORT path goes through `installed_model_by_id`, which
        // resolves registry ids and keeps their integral-thinking property.
        thinking_is_integral: false,
        mmproj: manifest.mmproj.clone(),
        min_ram_mb: 0,
        is_custom: true,
        manifest,
    })
}

/// Build an `InstalledModel` for a SPECIFIC id (import spawn path) — load its
/// manifest directly instead of relying on installed_model_any's preference
/// scan, so an import can spawn the new model before the old one is removed.
pub fn installed_model_by_id(mdir: &Path, id: &str) -> Option<InstalledModel> {
    let manifest = load_manifest(mdir, id).ok().flatten()?;
    if !manifest.all_required_files_exist(mdir) {
        return None;
    }
    let model_path = manifest.model_path(mdir);
    let (default_ctx_guess, default_max_guess) = if manifest.is_rknn3() {
        (65_536, Some(65_536))
    } else {
        let c = import_default_ctx(&model_path);
        let m = super::gguf::parse_gguf(&model_path)
            .ok()
            .and_then(|g| g.context_length)
            .and_then(|v| u32::try_from(v).ok())
            .or(Some(c));
        (c, m)
    };
    // Catalog-only model? Try the cached catalog for its sampling point
    // (sync read of the last fetch; a cold process falls back to the global
    // defaults until the next /models refresh warms the cache).
    let cat = installed_catalog_metadata(mdir, id);
    let ctx = cat
        .as_ref()
        .map(|c| c.default_ctx)
        .unwrap_or(default_ctx_guess);
    let max = cat.as_ref().and_then(|c| c.max_ctx).or(default_max_guess);
    let (temperature, top_p, top_k, min_p, repeat_penalty) = cat
        .as_ref()
        .map(|m| (m.temperature, m.top_p, m.top_k, m.min_p, m.repeat_penalty))
        .unwrap_or((None, None, None, None, None));
    // Display name and thinking default come from the catalog too — the
    // slug + `false` fallback made every catalog-only model show its id and
    // lose its thinking default on this path.
    let display_name = cat
        .as_ref()
        .map(|m| m.display_name.clone())
        .unwrap_or_else(|| id.to_string());
    let default_thinking = cat
        .as_ref()
        .map(|m| m.default_thinking)
        .unwrap_or_else(|| neomind_core::llm::capability::detect_thinking(id));
    Some(InstalledModel {
        display_name,
        default_ctx: ctx,
        max_ctx: max,
        temperature,
        top_p,
        top_k,
        min_p,
        repeat_penalty,
        default_thinking,
        // If this id names a registry model (importing an LFM/Ling GGUF
        // under its real id), keep that model's integral-thinking property —
        // otherwise the import recreates the "toggle that does nothing"
        // state the registry field exists to prevent.
        thinking_is_integral: model_def(id)
            .map(|d| d.thinking_is_integral)
            .unwrap_or(false),
        mmproj: manifest.mmproj.clone(),
        min_ram_mb: cat
            .as_ref()
            .map(|c| c.min_ram_mb as u64)
            .or_else(|| model_def(id).map(|d| d.min_ram_mb))
            .unwrap_or(0),
        is_custom: true,
        manifest,
    })
}

/// Resolve remote download URL for a single constituent file of an `rknn3` package.
///
/// Priority:
/// 1. Explicit `file.url`
/// 2. Per-file `file.hf_repo` + `file.hf_file` (honors `NEOMIND_HF_BASE_URL` / mirror)
/// 3. Model-level `def.hf_repo` + (`file.hf_file` fallback `&file.file_name`)
pub(crate) fn resolve_rknn3_file_url(
    def: &super::catalog::CatalogModel,
    f: &ModelPackageFile,
) -> Option<String> {
    if let Some(u) = f.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(u.to_string());
    }
    if let (Some(repo), Some(file)) = (
        f.hf_repo
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        f.hf_file
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        return Some(super::sources::hf_file_url(repo, file));
    }
    let repo = def.hf_repo.trim();
    if !repo.is_empty() {
        let file = f
            .hf_file
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(f.file_name.trim());
        if !file.is_empty() {
            return Some(super::sources::hf_file_url(repo, file));
        }
    }
    None
}

const DOWNLOAD_DISK_HEADROOM_BYTES: u64 = 64 * 1024 * 1024;

/// Verify available disk space covers remaining download bytes plus 64 MB headroom.
pub(crate) fn check_download_disk_space(
    available: Option<u64>,
    required_bytes: u64,
    already_on_disk: u64,
) -> Result<(), String> {
    let remaining = required_bytes.saturating_sub(already_on_disk);
    if remaining == 0 {
        return Ok(());
    }
    let needed = remaining.saturating_add(DOWNLOAD_DISK_HEADROOM_BYTES);
    if let Some(avail) = available
        && avail < needed
    {
        return Err(format!(
            "insufficient disk space for model download: need ~{} MB (including 64 MB headroom), only {} MB available",
            needed.div_ceil(1024 * 1024),
            avail / (1024 * 1024)
        ));
    }
    Ok(())
}

fn file_bytes_or_zero(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn existing_bytes_for_download(
    def: &super::catalog::CatalogModel,
    rknn3_plan: &[(ModelPackageFile, String)],
    mmproj_src: Option<&(String, String, String)>,
    mdir: &Path,
    dest: &Path,
) -> (u64, u64) {
    if def.format == MODEL_FORMAT_RKNN3 {
        let sum_files: u64 = rknn3_plan.iter().map(|(f, _)| f.size_bytes).sum();
        let required = if sum_files > 0 {
            sum_files
        } else {
            def.size_bytes
        };
        let on_disk: u64 = rknn3_plan
            .iter()
            .map(|(f, _)| {
                let p = mdir.join(&def.id).join(&f.file_name);
                file_bytes_or_zero(&p)
                    .saturating_add(file_bytes_or_zero(&super::download::part_path_for(&p)))
            })
            .sum();
        (required, on_disk)
    } else {
        let mm_size = def.mmproj.as_ref().map(|m| m.size_bytes).unwrap_or(0);
        let required = def.size_bytes.saturating_add(mm_size);
        let mut on_disk = file_bytes_or_zero(dest)
            .saturating_add(file_bytes_or_zero(&super::download::part_path_for(dest)));
        if let Some((_, _, mp_file)) = mmproj_src {
            let mp_dest = mdir.join(&def.id).join(mp_file);
            on_disk = on_disk
                .saturating_add(file_bytes_or_zero(&mp_dest))
                .saturating_add(file_bytes_or_zero(&super::download::part_path_for(
                    &mp_dest,
                )));
        }
        (required, on_disk)
    }
}

/// Build the validated per-file download plan `(package_file, resolved_url)` for
/// a remote `rknn3` package. Refuses unsafe filenames, missing/invalid SHA-256,
/// non-HTTPS (non-loopback) URLs, or missing remote sources.
pub(crate) fn resolve_rknn3_download_plan(
    def: &super::catalog::CatalogModel,
) -> Result<Vec<(ModelPackageFile, String)>, String> {
    let files = def.files.as_deref().unwrap_or(&[]);
    if files.is_empty() {
        return Err(format!(
            "model '{}' (format: rknn3) declares no package files — import its local directory via POST /api/builtin-llm/import-local",
            def.id
        ));
    }
    let mut plan = Vec::with_capacity(files.len());
    for f in files {
        if !super::catalog::is_safe_path_segment(&f.file_name) {
            return Err(format!(
                "model '{}' contains unsafe file name '{}'",
                def.id, f.file_name
            ));
        }
        if !super::catalog::is_valid_sha256(f.sha256.trim()) {
            return Err(format!(
                "model '{}' (format: rknn3) file '{}' is missing a valid 64-hex sha256",
                def.id, f.file_name
            ));
        }
        let Some(url) = resolve_rknn3_file_url(def, f) else {
            return Err(format!(
                "model '{}' (format: rknn3) file '{}' has no remote download URL/HF repo — import its local directory via POST /api/builtin-llm/import-local",
                def.id, f.file_name
            ));
        };
        if !super::runtime_manager::url_allowed(&url) {
            return Err(format!(
                "model '{}' (format: rknn3) file '{}' URL must use https (or loopback http): {}",
                def.id, f.file_name, url
            ));
        }
        plan.push((f.clone(), url));
    }
    Ok(plan)
}

/// Download source for a def: HF repo + file + sha + local filename.
fn resolve_source(def: &super::catalog::CatalogModel) -> (String, String, String) {
    (
        super::sources::hf_file_url(&def.hf_repo, &def.hf_file),
        def.sha256.clone(),
        def.file_name.clone(),
    )
}

/// Download source for the model's vision projector: `(url, sha256, local
/// file_name)`.
fn resolve_mmproj_source(def: &super::catalog::CatalogModel) -> Option<(String, String, String)> {
    let mm = def.mmproj.as_ref()?;
    Some((
        super::sources::hf_file_url(&mm.hf_repo, &mm.hf_file),
        mm.sha256.clone(),
        mm.file_name.clone(),
    ))
}

// ---------------------------------------------------------------------------
// Local import (open catalog)
// ---------------------------------------------------------------------------

fn slugify(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if out.ends_with('-') {
            continue;
        } else {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        "imported-model".to_string()
    } else {
        out
    }
}

fn sha256_of_file(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| format!("open: {e}"))?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("read: {e}"))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Defense-in-depth admin check for destructive / privileged builtin-LLM
/// handlers (import, upload, delete, stop, restart).
fn require_admin(user: Option<&crate::auth_users::SessionInfo>) -> Result<(), ErrorResponse> {
    match user {
        Some(session) if session.role == crate::auth_users::UserRole::Admin => Ok(()),
        _ => Err(ErrorResponse::forbidden("Admin access required")),
    }
}

/// RAII guard that removes a staged upload temp file on drop so mid-stream
/// upload failures or client disconnects never leak multi-GB files.
struct TempFileCleanupGuard(PathBuf);

impl Drop for TempFileCleanupGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// POST /api/builtin-llm/import-local — body `{ "path": "/abs/to/model.gguf" }`.
///
/// The open-catalog local channel: register an arbitrary GGUF into the builtin
/// model directory (validated + header-parsed), then participate in the
/// single-model switch exactly like a downloaded builtin — other model dirs are
/// removed, the port freed, and the server respawned for the imported model.
#[utoipa::path(
    post,
    path = "/api/builtin-llm/import-local",
    tag = "builtin-llm",
    request_body = serde_json::Value,
    responses(
        (status = 200, description = "Existing local model imported"),
    )
)]
pub async fn import_local_handler(
    State(state): State<crate::server::types::ServerState>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
    Json(req): Json<serde_json::Value>,
) -> HandlerResult<serde_json::Value> {
    require_admin(user.as_deref())?;
    if super::runtime_manager::upgrade_active() {
        return Err(ErrorResponse::conflict(
            "cannot import a model while a runtime upgrade is in progress",
        ));
    }
    if model_download_active() {
        return Err(ErrorResponse::conflict(
            "cannot import a model while a model download is in progress",
        ));
    }
    let path = req
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ErrorResponse::bad_request("field 'path' required"))?;
    let src = std::path::Path::new(path);
    if src.is_dir() {
        return import_rknn3_from_dir(&state, src, &req).await;
    }
    if !src.is_file() {
        return Err(ErrorResponse::bad_request(format!(
            "not a file or model directory: {path}"
        )));
    }
    let role = req
        .get("role")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    import_gguf_from_path(&state, src, role).await
}

/// Discover constituent files of an RKNN3 model directory (`*.rknn`, `*.weight`,
/// `*.gguf` tokenizer, `*.bin` embedding table, optional `*.safetensors` RoPE LUT,
/// optional multimodal encoders `*vision*.rknn`/`*vit*.rknn`/`*mmproj*.rknn`,
/// `*vision*.weight`, and `*audio*.rknn`).
pub(crate) fn discover_rknn3_files(dir: &Path) -> Result<Vec<ModelPackageFile>, String> {
    let mut rknns: Vec<String> = Vec::new();
    let mut weights: Vec<String> = Vec::new();
    let mut vision_rknns: Vec<String> = Vec::new();
    let mut vision_weights: Vec<String> = Vec::new();
    let mut audio_rknns: Vec<String> = Vec::new();
    let mut tokenizers: Vec<String> = Vec::new();
    let mut hf_tokenizers: Vec<String> = Vec::new();
    let mut calibrations: Vec<String> = Vec::new();
    let mut embeds: Vec<String> = Vec::new();
    let mut ropes: Vec<String> = Vec::new();

    let rd = std::fs::read_dir(dir)
        .map_err(|e| format!("cannot read directory {}: {e}", dir.display()))?;
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|s| s.to_str()).map(str::to_string) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let is_vision_name =
            lower.contains("vision") || lower.contains("vit") || lower.contains("mmproj");
        let is_audio_name =
            lower.contains("audio") || lower.contains("whisper") || lower.contains("sensevoice");
        if lower.ends_with(".rknn") {
            if is_vision_name {
                vision_rknns.push(name);
            } else if is_audio_name {
                audio_rknns.push(name);
            } else {
                rknns.push(name);
            }
        } else if lower.ends_with(".weight") {
            if is_vision_name {
                vision_weights.push(name);
            } else if !is_audio_name {
                weights.push(name);
            }
        } else if lower.ends_with(".gguf") {
            tokenizers.push(name);
        } else if lower == "tokenizer.json" {
            hf_tokenizers.push(name);
        } else if lower == "calibration.json" {
            calibrations.push(name);
        } else if lower.ends_with(".bin") {
            embeds.push(name);
        } else if lower.ends_with(".safetensors") {
            ropes.push(name);
        }
    }

    let pick_preferred = |mut list: Vec<String>, exact: &str, hint: &str| -> Option<String> {
        list.sort();
        if let Some(pos) = list.iter().position(|n| n.eq_ignore_ascii_case(exact)) {
            return Some(list.swap_remove(pos));
        }
        if let Some(pos) = list
            .iter()
            .position(|n| n.to_ascii_lowercase().contains(hint))
        {
            return Some(list.swap_remove(pos));
        }
        list.into_iter().next()
    };

    let model = pick_preferred(rknns, "model.rknn", ".rknn")
        .ok_or_else(|| format!("missing *.rknn model graph in {}", dir.display()))?;
    let weight = pick_preferred(weights, "model.weight", ".weight")
        .ok_or_else(|| format!("missing *.weight file in {}", dir.display()))?;
    let tokenizer = pick_preferred(tokenizers, "tokenizer.gguf", "tokenizer")
        .or_else(|| pick_preferred(hf_tokenizers, "tokenizer.json", "tokenizer"))
        .ok_or_else(|| {
            format!(
                "missing tokenizer *.gguf or tokenizer.json in {}",
                dir.display()
            )
        })?;
    let embed = pick_preferred(embeds, "embed.bin", "embed")
        .ok_or_else(|| format!("missing embedding *.bin in {}", dir.display()))?;
    let rope = pick_preferred(ropes, "rope.safetensors", "rope");
    let vision = pick_preferred(vision_rknns, "vision.rknn", "vision");
    let vision_weight = pick_preferred(vision_weights, "vision.weight", "vision");
    let audio = pick_preferred(audio_rknns, "audio.rknn", "audio");
    let calibration = pick_preferred(calibrations, "calibration.json", "calibration");

    let file_entry = |file_name: String, role: &str| -> ModelPackageFile {
        let size_bytes = std::fs::metadata(dir.join(&file_name))
            .map(|m| m.len())
            .unwrap_or(0);
        ModelPackageFile {
            file_name,
            role: role.to_string(),
            sha256: String::new(),
            url: None,
            hf_repo: None,
            hf_file: None,
            size_bytes,
        }
    };

    let mut out = vec![
        file_entry(model, "model"),
        file_entry(weight, "weight"),
        file_entry(tokenizer, "tokenizer"),
        file_entry(embed, "embed"),
    ];
    if let Some(rope_name) = rope {
        out.push(file_entry(rope_name, "rope"));
    }
    if let Some(vision_name) = vision {
        out.push(file_entry(vision_name, "vision"));
    }
    if let Some(vw_name) = vision_weight {
        out.push(file_entry(vw_name, "vision_weight"));
    }
    if let Some(audio_name) = audio {
        out.push(file_entry(audio_name, "audio"));
    }
    if let Some(cal_name) = calibration {
        out.push(file_entry(cal_name, "calibration"));
    }
    Ok(out)
}

async fn import_rknn3_from_dir(
    state: &crate::server::types::ServerState,
    src: &Path,
    req: &serde_json::Value,
) -> HandlerResult<serde_json::Value> {
    let pkg_files = discover_rknn3_files(src).map_err(ErrorResponse::bad_request)?;
    let dir_stem = src
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("rknn3-model");
    let id = match req.get("id").and_then(|v| v.as_str()).map(str::trim) {
        Some(custom_id) => {
            if !super::catalog::is_safe_path_segment(custom_id) {
                return Err(ErrorResponse::bad_request(format!(
                    "invalid model id '{custom_id}'"
                )));
            }
            custom_id.to_string()
        }
        None => slugify(dir_stem),
    };
    if BUILTIN_MODELS.iter().any(|d| d.manifest.id == id) {
        return Err(ErrorResponse::bad_request(format!(
            "imported model id '{id}' collides with a built-in model — pass explicit 'id'"
        )));
    }
    let link = req.get("link").and_then(|v| v.as_bool()).unwrap_or(true);
    let role = req
        .get("role")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let is_vlm_companion = role.as_deref() == Some("vlm");
    let is_decision_companion = role.as_deref() == Some("decision");
    let is_any_companion = is_vlm_companion || is_decision_companion;
    let default_ctx_for_role = if is_decision_companion {
        4_096
    } else if is_vlm_companion {
        8_192
    } else {
        65_536
    };
    let ctx = req
        .get("ctx")
        .and_then(|v| v.as_u64())
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&c| (1024..=1_048_576).contains(&c))
        .unwrap_or(default_ctx_for_role);
    let device_id = req
        .get("device_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    // Default omitted `device_id` to `"native"` and persist it in BOTH manifest and
    // catalog so host-RAM OOM guards (`rknn3_companion_need_mb`) and native launch flags
    // (`--device-id native`) never misclassify native RK3572 imports as PCIe RK1828 cards.
    let normalized_device_id = device_id.unwrap_or_else(|| "native".to_string());
    let default_thinking = req
        .get("thinking")
        .and_then(|v| v.as_bool())
        .unwrap_or(!is_any_companion);
    let display_name = req
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&id)
        .to_string();

    let mdir = models_dir(&state.data_dir);
    let model_dir = mdir.join(&id);
    let backup_dir = mdir.join(format!(".{id}-old"));
    let had_existing = model_dir.exists();
    if had_existing {
        let _ = std::fs::remove_dir_all(&backup_dir);
        std::fs::rename(&model_dir, &backup_dir)
            .map_err(|e| ErrorResponse::internal(format!("backup existing model: {e}")))?;
    }

    let stage_res = (|| -> Result<(), String> {
        std::fs::create_dir_all(&model_dir).map_err(|e| format!("mkdir: {e}"))?;
        for f in &pkg_files {
            let src_file = src.join(&f.file_name);
            let real_src = src_file.canonicalize().unwrap_or(src_file);
            let dest_file = model_dir.join(&f.file_name);
            #[cfg(unix)]
            if link {
                std::os::unix::fs::symlink(&real_src, &dest_file).map_err(|e| {
                    format!(
                        "symlink {} -> {}: {e}",
                        dest_file.display(),
                        real_src.display()
                    )
                })?;
                continue;
            }
            std::fs::copy(&real_src, &dest_file)
                .map_err(|e| format!("copy to {}: {e}", dest_file.display()))?;
        }
        Ok(())
    })();
    if let Err(msg) = stage_res {
        let _ = std::fs::remove_dir_all(&model_dir);
        if had_existing {
            let _ = std::fs::rename(&backup_dir, &model_dir);
        }
        return Err(ErrorResponse::internal(msg));
    }

    let model_file_name = pkg_files[0].file_name.clone();
    let has_vision = pkg_files.iter().any(|f| f.role == "vision");
    let total_size: u64 = pkg_files.iter().map(|f| f.size_bytes).sum();
    let manifest = ModelManifest {
        id: id.clone(),
        version: "1.0".to_string(),
        file_name: model_file_name.clone(),
        sha256: String::new(),
        quant: "w4a16".to_string(),
        format: MODEL_FORMAT_RKNN3.to_string(),
        mmproj: None,
        files: Some(pkg_files.clone()),
        device_id: Some(normalized_device_id.clone()),
    };
    let effective_device_id = Some(normalized_device_id.as_str());
    let cat_snap = super::catalog::CatalogModel {
        id: id.clone(),
        display_name: display_name.clone(),
        file_name: model_file_name,
        sha256: String::new(),
        quant: "w4a16".to_string(),
        format: MODEL_FORMAT_RKNN3.to_string(),
        target_hardware: Some(vec![if is_rknn3_native_device(effective_device_id) {
            detect_host_hardware()
                .into_iter()
                .find(|t| t.starts_with("rk") && t != "rknpu3" && t != "rk1828")
                .unwrap_or_else(|| "rknpu3".to_string())
        } else {
            "rk1828".to_string()
        }]),
        min_runtime: Some(neomind_core::builtin_llm::runtime::RKNN3_RUNTIME_VERSION.to_string()),
        hf_repo: String::new(),
        hf_file: String::new(),
        size_bytes: total_size,
        default_ctx: ctx,
        max_ctx: Some(ctx),
        default_thinking,
        min_ram_mb: if is_rknn3_native_device(effective_device_id) {
            if is_decision_companion {
                1280
            } else if is_vlm_companion {
                1024
            } else {
                768
            }
        } else {
            0
        },
        notes: format!("Rockchip RKNPU3 local package ({})", src.display()),
        recommended: false,
        temperature: if is_decision_companion {
            None
        } else {
            Some(if is_vlm_companion { 0.1 } else { 0.6 })
        },
        top_p: if is_decision_companion {
            None
        } else {
            Some(if is_vlm_companion { 0.95 } else { 0.85 })
        },
        top_k: if is_decision_companion {
            None
        } else {
            Some(if is_vlm_companion { 40 } else { 20 })
        },
        min_p: None,
        repeat_penalty: None,
        mmproj: None,
        role: role.clone(),
        files: Some(pkg_files),
        device_id: Some(normalized_device_id),
    };
    if let Err(e) = save_catalog_metadata(&mdir, &cat_snap)
        .map_err(anyhow::Error::from)
        .and_then(|_| save_manifest(&mdir, &manifest))
    {
        let _ = std::fs::remove_dir_all(&model_dir);
        if had_existing {
            let _ = std::fs::rename(&backup_dir, &model_dir);
        }
        return Err(ErrorResponse::internal(format!("manifest: {e}")));
    }

    let _engine_change = super::config::ENGINE_CHANGE_LOCK.lock().await;
    let cfg = BuiltinConfig::from_env();
    let spawned_endpoint = if cfg.stopped {
        if !is_any_companion {
            write_active_model(&mdir, &id);
        } else if is_decision_companion {
            write_active_decision(&mdir, &id);
        }
        let _ = std::fs::remove_dir_all(&backup_dir);
        None
    } else if is_decision_companion {
        let prev_active_decision = read_active_decision_pointer(&mdir);
        write_active_decision(&mdir, &id);
        stop_single_port(cfg.decision_port).await;
        match get_instance_manager() {
            Ok(manager) => match ensure_decision_companion(&state.data_dir, &cfg, &manager).await {
                Ok(endpoint) => {
                    let _ = std::fs::remove_dir_all(&backup_dir);
                    Some(endpoint)
                }
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&model_dir);
                    if had_existing {
                        let _ = std::fs::rename(&backup_dir, &model_dir);
                    }
                    restore_active_decision_pointer(&mdir, &prev_active_decision);
                    if let Ok(manager) = get_instance_manager() {
                        let _ = ensure_decision_companion(&state.data_dir, &cfg, &manager).await;
                    }
                    return Err(ErrorResponse::internal(format!(
                        "imported rknn3 decision companion could not start ({e}) — rolled back"
                    )));
                }
            },
            Err(e) => {
                return Err(ErrorResponse::internal(format!(
                    "instance manager unavailable ({e}) — rknn3 decision companion installed but not started"
                )));
            }
        }
    } else if is_vlm_companion {
        if super::server::health_check(cfg.vlm_port).await {
            kill_process_on_port(cfg.vlm_port);
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        match get_instance_manager() {
            Ok(manager) => match spawn_companion_server(&state.data_dir, &cfg, &manager).await {
                Ok(endpoint) => {
                    let _ = std::fs::remove_dir_all(&backup_dir);
                    Some(endpoint)
                }
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&model_dir);
                    if had_existing {
                        let _ = std::fs::rename(&backup_dir, &model_dir);
                    }
                    if let Ok(manager) = get_instance_manager() {
                        let _ = ensure_companion(&state.data_dir, &cfg, &manager).await;
                    }
                    return Err(ErrorResponse::internal(format!(
                        "imported rknn3 vlm companion could not start ({e}) — rolled back"
                    )));
                }
            },
            Err(e) => {
                return Err(ErrorResponse::internal(format!(
                    "instance manager unavailable ({e}) — rknn3 companion installed but not started"
                )));
            }
        }
    } else {
        if super::server::health_check(cfg.port).await {
            kill_process_on_port(cfg.port);
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        match get_instance_manager() {
            Ok(manager) => match spawn_builtin_server(&state.data_dir, &cfg, &manager, Some(&id))
                .await
            {
                Ok(endpoint) => {
                    write_active_model(&mdir, &id);
                    let _ = std::fs::remove_dir_all(&backup_dir);
                    if manager
                        .get_active_instance()
                        .is_some_and(|i| i.id == BUILTIN_INSTANCE_ID)
                        && let Some(instance) = manager.get_instance(BUILTIN_INSTANCE_ID)
                    {
                        let backend = LlmBackend::LlamaCpp {
                            endpoint: endpoint.clone(),
                            model: instance.model.clone(),
                            is_rknn3: instance.is_rknn3,
                            capabilities: Some(convert_capabilities(&instance.capabilities)),
                        };
                        let _ = state.agents.session_manager.set_llm_backend(backend).await;
                    }
                    Some(endpoint)
                }
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&model_dir);
                    if had_existing {
                        let _ = std::fs::rename(&backup_dir, &model_dir);
                    }
                    if let Ok(manager) = get_instance_manager() {
                        let _ = spawn_builtin_server(&state.data_dir, &cfg, &manager, None).await;
                    }
                    return Err(ErrorResponse::internal(format!(
                        "imported rknn3 model could not start ({e}) — rolled back"
                    )));
                }
            },
            Err(e) => {
                return Err(ErrorResponse::internal(format!(
                    "instance manager unavailable ({e}) — rknn3 files installed but not started"
                )));
            }
        }
    };

    ok(json!({
        "success": true,
        "model_id": id,
        "name": display_name,
        "format": MODEL_FORMAT_RKNN3,
        "role": role,
        "vision": has_vision,
        "device_id": manifest.device_id,
        "port": if is_decision_companion {
            cfg.decision_port
        } else if is_vlm_companion {
            cfg.vlm_port
        } else {
            cfg.port
        },
        "ctx": ctx,
        "quant": manifest.quant,
        "installed": true,
        "size_bytes": total_size,
        "endpoint": spawned_endpoint,
    }))
}

/// Stream an uploaded GGUF to a temp file, then run it through the same
/// import pipeline as `import-local` (validation, manifest, spawn,
/// rollback-on-failure). The temp copy is always removed afterwards — the
/// import itself moves or copies into `data/models/<id>/`.
///
/// POST /api/builtin-llm/upload-model (multipart, field "file")
#[utoipa::path(
    post,
    path = "/api/builtin-llm/upload-model",
    tag = "builtin-llm",
    responses(
        (status = 200, description = "GGUF uploaded multipart (12GB limit)"),
    )
)]
pub async fn upload_model_handler(
    State(state): State<crate::server::types::ServerState>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
    mut multipart: axum::extract::Multipart,
) -> HandlerResult<serde_json::Value> {
    require_admin(user.as_deref())?;
    if super::runtime_manager::upgrade_active() {
        return Err(ErrorResponse::conflict(
            "cannot upload a model while a runtime upgrade is in progress",
        ));
    }
    if model_download_active() {
        return Err(ErrorResponse::conflict(
            "cannot upload a model while a model download is in progress",
        ));
    }
    // Data dir for the temp upload (same tree the import moves/copies into).
    let uploads_dir = std::path::Path::new(&state.data_dir)
        .join("models")
        .join("uploads");
    std::fs::create_dir_all(&uploads_dir)
        .map_err(|e| ErrorResponse::internal(format!("mkdir uploads: {e}")))?;

    // Find the "file" field and stream it to disk. Streaming (not buffering)
    // matters: GGUFs run to ~5 GB and must not be held in memory.
    let mut tmp_guard: Option<TempFileCleanupGuard> = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ErrorResponse::bad_request(format!("multipart: {e}")))?
    {
        if field.name() != Some("file") {
            continue; // ignore unknown fields (e.g. future metadata)
        }
        let file_name = field
            .file_name()
            .map(|n| n.to_string())
            .unwrap_or_else(|| "upload.gguf".to_string());
        // Only keep the file name — drop any client path parts.
        let safe_name = std::path::Path::new(&file_name)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("upload.gguf")
            .to_string();
        let dest = uploads_dir.join(format!("{}-{}", uuid::Uuid::new_v4().simple(), safe_name));
        // Attach the drop guard immediately so mid-stream errors or client
        // disconnects unlink the partial file right away instead of leaking
        // multi-GB temp files for 24h.
        let guard = TempFileCleanupGuard(dest.clone());
        let mut file = tokio::io::BufWriter::new(
            tokio::fs::File::create(&dest)
                .await
                .map_err(|e| ErrorResponse::internal(format!("create temp file: {e}")))?,
        );
        use tokio::io::AsyncWriteExt;
        let mut stream = field;
        while let Some(chunk) = stream
            .chunk()
            .await
            .map_err(|e| ErrorResponse::bad_request(format!("read upload: {e}")))?
        {
            file.write_all(&chunk)
                .await
                .map_err(|e| ErrorResponse::internal(format!("write upload: {e}")))?;
        }
        file.flush()
            .await
            .map_err(|e| ErrorResponse::internal(format!("flush upload: {e}")))?;
        drop(file);
        tmp_guard = Some(guard);
        break; // single-file upload
    }
    let tmp_guard =
        tmp_guard.ok_or_else(|| ErrorResponse::bad_request("multipart field 'file' required"))?;

    // Import from the temp path; drop guard cleans up `tmp_guard.0` if it was
    // copied (or if import failed before rename).
    let result = import_gguf_from_path(&state, &tmp_guard.0, None).await;
    drop(tmp_guard);
    // Also sweep any leftovers from failed older uploads (best-effort).
    // Expire only STALE leftovers (>24h by mtime). Sweeping every file in
    // the directory unlinked the temp copy of any CONCURRENT upload, whose
    // import then failed on a missing file.
    let cutoff = std::time::SystemTime::now() - std::time::Duration::from_secs(24 * 60 * 60);
    let _ = std::fs::read_dir(&uploads_dir).map(|rd| {
        for e in rd.flatten() {
            let stale = e
                .metadata()
                .and_then(|m| m.modified())
                .map(|t| t < cutoff)
                .unwrap_or(false);
            if stale {
                let _ = std::fs::remove_file(e.path());
            }
        }
    });
    result
}

/// Normalize and validate the optional `role` parameter for single-file GGUF imports.
fn normalize_gguf_import_role(requested_role: Option<&str>) -> Result<Option<String>, String> {
    match requested_role
        .map(|r| r.trim().to_ascii_lowercase())
        .as_deref()
    {
        None | Some("") | Some("main") => Ok(None),
        Some("decision") => Ok(Some("decision".to_string())),
        Some("vlm") => Err(
            "importing a single GGUF file as a vision companion (vlm) is not supported without a \
             matching mmproj projector — download a VLM from the catalog or import an RKNN3 directory"
                .to_string(),
        ),
        Some(other) => Err(format!(
            "invalid role '{other}' (expected 'main', 'vlm', or 'decision')"
        )),
    }
}

/// Shared import pipeline: validate the GGUF at `src`, copy it into
/// `data/models/<id>/`, write the manifest, and start either the main builtin
/// server or (for `role == "decision"`) the decision companion port — rolling
/// back to the previous model on any failure.
async fn import_gguf_from_path(
    state: &crate::server::types::ServerState,
    src: &Path,
    requested_role: Option<&str>,
) -> HandlerResult<serde_json::Value> {
    let role = normalize_gguf_import_role(requested_role).map_err(ErrorResponse::bad_request)?;
    let is_decision = role.as_deref() == Some("decision");
    let meta = super::gguf::parse_gguf(src)
        .map_err(|e| ErrorResponse::bad_request(format!("not a valid GGUF: {e}")))?;

    // A projector file is a VALID GGUF (it would parse above and then spawn
    // a llama-server with no language model in it). architecture 'clip' is
    // the mmproj signature — reject with a pointer at what the file is.
    if meta.architecture.as_deref() == Some("clip") {
        return Err(ErrorResponse::bad_request(
            "this file is a vision projector (mmproj, architecture 'clip'), not a runnable \
             model — vision projectors download automatically with models that ship one",
        ));
    }

    let mdir = models_dir(&state.data_dir);
    let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("model");
    let id = slugify(meta.name.as_deref().unwrap_or(stem));
    // A slug colliding with a curated builtin id (e.g. general.name 'Gemma4-E2B'
    // → 'gemma4-e2b') would overwrite the builtin's manifest/file in place —
    // corrupting the curated entry and orphaning the real model. Reject.
    if BUILTIN_MODELS.iter().any(|d| d.manifest.id == id) {
        return Err(ErrorResponse::bad_request(format!(
            "imported model id '{id}' collides with a built-in model — rename the GGUF's general.name (or the file) so it doesn't map to a curated id"
        )));
    }
    let file_name = format!("{id}.gguf");
    let dest = mdir.join(&id).join(&file_name);
    // Same-id re-import: the copy below would overwrite the working model in
    // place — a failed spawn would then lose it. Back the existing dir aside
    // FIRST; restored on failure, discarded on success.
    let backup_dir = mdir.join(format!(".{id}-old"));
    let had_existing = mdir.join(&id).exists();
    if had_existing {
        let _ = std::fs::remove_dir_all(&backup_dir);
        std::fs::rename(mdir.join(&id), &backup_dir)
            .map_err(|e| ErrorResponse::internal(format!("backup existing model: {e}")))?;
    }
    // When importing from the staged uploads dir (`data/models/uploads/`),
    // try an O(1) same-filesystem rename first and fall back to copy if needed.
    // Offload both file placement and multi-GB SHA-256 hashing to spawn_blocking
    // so async worker threads are never blocked.
    let uploads_dir = mdir.join("uploads");
    let is_staged_upload = src.starts_with(&uploads_dir)
        || uploads_dir
            .canonicalize()
            .ok()
            .zip(src.parent().and_then(|p| p.canonicalize().ok()))
            .is_some_and(|(u, p)| p.starts_with(&u));
    let src_owned = src.to_path_buf();
    let dest_owned = dest.clone();
    let sha_result = tokio::task::spawn_blocking(move || -> Result<String, String> {
        if let Some(parent) = dest_owned.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("mkdir: {e}"))?;
        }
        if is_staged_upload {
            if std::fs::rename(&src_owned, &dest_owned).is_err() {
                std::fs::copy(&src_owned, &dest_owned)
                    .map_err(|e| format!("copy to {}: {e}", dest_owned.display()))?;
            }
        } else {
            std::fs::copy(&src_owned, &dest_owned)
                .map_err(|e| format!("copy to {}: {e}", dest_owned.display()))?;
        }
        sha256_of_file(&dest_owned).map_err(|e| format!("sha256: {e}"))
    })
    .await
    .map_err(|e| ErrorResponse::internal(format!("import task panicked: {e}")))?;

    let sha = match sha_result {
        Ok(s) => s,
        Err(msg) => {
            // Restore the backed-up model so a failed copy/hash never leaves a hole.
            let _ = std::fs::remove_dir_all(mdir.join(&id));
            if had_existing {
                let _ = std::fs::rename(&backup_dir, mdir.join(&id));
            }
            return Err(ErrorResponse::internal(msg));
        }
    };
    let quant = meta.quant.clone().unwrap_or_else(|| "imported".to_string());
    let manifest = ModelManifest {
        id: id.clone(),
        version: "1.0".to_string(),
        file_name: file_name.clone(),
        sha256: sha,
        quant,
        // The import pipeline is GGUF-only today; an RKNN/other-format
        // import gets its own validated path when such models ship.
        format: neomind_core::builtin_llm::manifest::MODEL_FORMAT_GGUF.to_string(),
        // Imported GGUFs carry no projector (imports are rejected for
        // clip-arch files); vision is a catalog-download feature.
        mmproj: None,
        files: None,
        device_id: None,
    };
    if let Err(e) = save_manifest(&mdir, &manifest) {
        let _ = std::fs::remove_dir_all(mdir.join(&id));
        if had_existing {
            let _ = std::fs::rename(&backup_dir, mdir.join(&id));
        }
        return Err(ErrorResponse::internal(format!("manifest: {e}")));
    }

    if is_decision {
        let display_name = meta.name.clone().unwrap_or_else(|| id.clone());
        let file_size_bytes = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
        let file_size_mb = (file_size_bytes / (1024 * 1024)) as u32;
        let cat_snap = super::catalog::CatalogModel {
            id: id.clone(),
            display_name: display_name.clone(),
            file_name: file_name.clone(),
            sha256: manifest.sha256.clone(),
            quant: manifest.quant.clone(),
            format: MODEL_FORMAT_GGUF.to_string(),
            target_hardware: None,
            min_runtime: None,
            hf_repo: String::new(),
            hf_file: String::new(),
            size_bytes: file_size_bytes,
            default_ctx: 4096,
            max_ctx: Some(8192),
            default_thinking: false,
            min_ram_mb: (file_size_mb + 512).max(1024),
            notes: format!("Local GGUF decision model ({})", src.display()),
            recommended: false,
            temperature: None,
            top_p: None,
            top_k: None,
            min_p: None,
            repeat_penalty: None,
            mmproj: None,
            role: Some("decision".to_string()),
            files: None,
            device_id: None,
        };
        if let Err(e) = save_catalog_metadata(&mdir, &cat_snap) {
            let _ = std::fs::remove_dir_all(mdir.join(&id));
            if had_existing {
                let _ = std::fs::rename(&backup_dir, mdir.join(&id));
            }
            return Err(ErrorResponse::internal(format!("metadata: {e}")));
        }

        let _engine_change = super::config::ENGINE_CHANGE_LOCK.lock().await;
        let cfg = BuiltinConfig::from_env();
        let prev_active_decision = read_active_decision_pointer(&mdir);
        write_active_decision(&mdir, &id);
        let spawned_endpoint = if cfg.stopped {
            let _ = std::fs::remove_dir_all(&backup_dir);
            tracing::info!(
                model = %id,
                "builtin llm: engine deliberately stopped — decision import kept on disk, not started"
            );
            None
        } else {
            stop_single_port(cfg.decision_port).await;
            match get_instance_manager() {
                Ok(manager) => {
                    match ensure_decision_companion(&state.data_dir, &cfg, &manager).await {
                        Ok(endpoint) => {
                            let _ = std::fs::remove_dir_all(&backup_dir);
                            Some(endpoint)
                        }
                        Err(skip) => {
                            tracing::warn!(
                                reason = %skip,
                                model = %id,
                                "builtin llm: decision import spawn failed — rolling back"
                            );
                            let _ = std::fs::remove_dir_all(mdir.join(&id));
                            if had_existing {
                                let _ = std::fs::rename(&backup_dir, mdir.join(&id));
                            }
                            restore_active_decision_pointer(&mdir, &prev_active_decision);
                            let _ =
                                ensure_decision_companion(&state.data_dir, &cfg, &manager).await;
                            return Err(ErrorResponse::internal(format!(
                                "imported decision model could not start ({skip}) — rolled back"
                            )));
                        }
                    }
                }
                Err(e) => {
                    return Err(ErrorResponse::internal(format!(
                        "instance manager unavailable ({e}) — decision model files installed but not started; run /restart?decision_only=true"
                    )));
                }
            }
        };

        return ok(json!({
            "success": true,
            "model_id": id,
            "name": display_name,
            "role": "decision",
            "ctx": 4096,
            "quant": manifest.quant,
            "arch": meta.architecture,
            "installed": true,
            "endpoint": spawned_endpoint,
        }));
    }

    // Free the port the previous model's server may still hold, then spawn the
    // IMPORTED model explicitly (preferred_id) — the old model dirs are only
    // removed AFTER the new one is confirmed live.
    let _engine_change = super::config::ENGINE_CHANGE_LOCK.lock().await;
    let cfg = BuiltinConfig::from_env();
    // The ctx the server will actually run with (env override wins, RAM
    // guard caps) — registry id if the import names one, else uncapped.
    let spawn_ctx = guarded_ctx(&cfg, cfg.port, import_default_ctx(&dest), model_def(&id));
    let spawned_endpoint = if cfg.stopped {
        // Deliberate stop: keep the imported files and move the pointer (Start
        // will serve this model), but do NOT bring the engine up.
        write_active_model(&mdir, &id);
        let _ = std::fs::remove_dir_all(&backup_dir);
        tracing::info!(model = %id,
            "builtin llm: engine deliberately stopped — import kept on disk, not started");
        None
    } else {
        if super::server::health_check(cfg.port).await {
            kill_process_on_port(cfg.port);
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        match get_instance_manager() {
            Ok(manager) => {
                match spawn_builtin_server(&state.data_dir, &cfg, &manager, Some(&id)).await {
                    Ok(endpoint) => {
                        tracing::info!(endpoint = %endpoint, model = %id, "builtin llm: server started after local import");
                        // Multi-model coexistence: keep other models on disk; the
                        // pointer decides which runs. Same-id backup still goes.
                        write_active_model(&mdir, &id);
                        let _ = std::fs::remove_dir_all(&backup_dir);
                        Some(endpoint)
                    }
                    Err(e) => {
                        // A failed spawn rolls the import back: delete the new (bad)
                        // model, restore the previous one (same-id backup or the intact
                        // other dirs), and RESTART the previous server so the working
                        // model is back online — not just its files.
                        tracing::warn!(error = %e, model = %id, "builtin llm: import spawn failed — restoring previous model");
                        let _ = std::fs::remove_dir_all(mdir.join(&id));
                        if had_existing {
                            let _ = std::fs::rename(&backup_dir, mdir.join(&id));
                        }
                        if let Ok(manager) = get_instance_manager()
                            && let Err(restart_err) =
                                spawn_builtin_server(&state.data_dir, &cfg, &manager, None).await
                        {
                            tracing::warn!(error = %restart_err, "builtin llm: failed to restart previous model after import rollback");
                        }
                        return Err(ErrorResponse::internal(format!(
                            "imported model could not start ({e}) — rolled back; the previous model was restored"
                        )));
                    }
                }
            }
            Err(e) => {
                // Transient manager failure: the import is VALID — keep the files
                // (a /restart can serve it) and report an error rather than a
                // misleading success.
                tracing::warn!(error = %e, model = %id, "builtin llm: import spawn skipped (instance manager unavailable) — files kept, use /restart");
                return Err(ErrorResponse::internal(format!(
                    "instance manager unavailable ({e}) — model files installed but not started; run /restart once the server is fully up"
                )));
            }
        }
    };

    ok(json!({
        "success": true,
        "model_id": id,
        "name": meta.name.unwrap_or_else(|| id.clone()),
        // The ctx the server actually runs with (env override wins).
        "ctx": spawn_ctx,
        "quant": manifest.quant,
        "arch": meta.architecture,
        "installed": true,
        "endpoint": spawned_endpoint,
    }))
}

// ---------------------------------------------------------------------------
// Status
// ---------------------------------------------------------------------------

/// GET /api/builtin-llm/status
#[utoipa::path(
    get,
    path = "/api/builtin-llm/status",
    tag = "builtin-llm",
    responses(
        (status = 200, description = "Bundled LLM download/runtime status"),
    )
)]
pub async fn status_handler(
    State(state): State<crate::server::types::ServerState>,
) -> HandlerResult<serde_json::Value> {
    let cfg = BuiltinConfig::from_env();

    // Runtime layer (variant/tag/channel) — additive block consumed by the
    // settings card; peek-only, never fetches (cheap for the 3s poll).
    let runtime = super::runtime_manager::runtime_snapshot(&state.data_dir).await;

    // manifest + model_path + installed, independent of download state so the
    // "downloading" branch below can still report `installed` truthfully.
    let mdir = models_dir(&state.data_dir);
    let installed_pair = installed_model(&mdir);
    let model_id = installed_pair.as_ref().map(|(_, m)| m.id.clone());
    let installed = installed_pair.is_some();
    let model_path = installed_pair.as_ref().map(|(_, m)| {
        cfg.model_path
            .clone()
            .unwrap_or_else(|| m.model_path(&mdir))
    });

    // Vision companion: reported in EVERY branch (downloading /
    // not_configured included) — it runs independently of the main model,
    // and the UI's companion row must not blink out mid-download or after a
    // main-model delete. Null when the feature is off or none installed
    // (old and new frontends agree "absent").
    let companion = if !cfg.vlm_enabled {
        serde_json::Value::Null
    } else {
        match installed_companion(&mdir) {
            Some(c) => {
                // Effective ctx from the REGISTERED instance (what the
                // companion actually runs with) when present.
                // Never "—": instance truth first, then the env override,
                // then the model's default — same "effective" contract as
                // the main ctx display.
                let inst_ctx = get_instance_manager()
                    .ok()
                    .and_then(|m| {
                        m.list_instances()
                            .into_iter()
                            .find(|i| is_companion_instance_id(&i.id))
                            .map(|i| i.capabilities.max_context)
                    })
                    .filter(|c| *c > 0)
                    .or(cfg.vlm_ctx)
                    .or(Some(c.default_ctx as usize));
                json!({
                    "model_id": c.manifest.id,
                    "name": c.display_name,
                    "port": cfg.vlm_port,
                    "running": health_check(cfg.vlm_port).await,
                    "ctx": inst_ctx,
                    // Same engine-fact pair the main row shows: effective KV
                    // (dedicated override else shared) and the slot count
                    // (the companion is deliberately single-slot).
                    "kv_cache": if cfg.vlm_kv_quant.unwrap_or(cfg.kv_quant) { "q8_0" } else { "f16" },
                    "parallel": 1,
                    // Last spawn's offload decision for the companion's own
                    // port (null before its first spawn in this process).
                    "gpu_offload": super::vram::last_decision_on(cfg.vlm_port),
                })
            }
            None => serde_json::Value::Null,
        }
    };

    let decision_companion = if !cfg.decision_enabled {
        serde_json::Value::Null
    } else {
        match installed_decision_companion(&mdir) {
            Some(c) => {
                let dec_inst = get_instance_manager().ok().and_then(|m| {
                    let list = m.list_instances();
                    list.iter()
                        .find(|i| is_decision_instance_id(&i.id) && i.model == c.manifest.id)
                        .or_else(|| list.iter().find(|i| is_decision_instance_id(&i.id)))
                        .cloned()
                });
                let inst_ctx = dec_inst
                    .as_ref()
                    .map(|i| i.capabilities.max_context)
                    .filter(|c| *c > 0)
                    .or(cfg.decision_ctx)
                    .or(Some(c.default_ctx as usize));
                let primitives = dec_inst
                    .as_ref()
                    .and_then(|i| i.capabilities.decision.as_ref())
                    .map(|d| d.primitives.clone())
                    .filter(|p| !p.is_empty())
                    .unwrap_or_else(|| {
                        neomind_core::decision::infer_decision_primitives_for_model(&c.manifest.id)
                    });
                let supports_vision = dec_inst
                    .as_ref()
                    .and_then(|i| i.capabilities.decision.as_ref())
                    .map(|d| d.supports_vision)
                    .unwrap_or_else(|| {
                        c.manifest.mmproj_path(&mdir).is_some_and(|p| p.exists())
                            || c.manifest
                                .rknn3_package_paths(&mdir)
                                .and_then(|rk| rk.vision)
                                .is_some_and(|p| p.exists())
                    });
                let reported_parallel = if c.manifest.is_rknn3() {
                    1
                } else {
                    cfg.decision_parallel.clamp(1, 16)
                };
                json!({
                    "model_id": c.manifest.id,
                    "name": c.display_name,
                    "port": cfg.decision_port,
                    "running": health_check(cfg.decision_port).await,
                    "ctx": inst_ctx,
                    "parallel": reported_parallel,
                    "primitives": primitives,
                    "supports_vision": supports_vision,
                    "gpu_offload": super::vram::last_decision_on(cfg.decision_port),
                })
            }
            None => serde_json::Value::Null,
        }
    };

    let installed_decision_models: Vec<String> = installed_model_ids(&mdir)
        .into_iter()
        .filter(|id| is_installed_decision(&mdir, id))
        .collect();

    // Downloading overrides running/stopped/not_configured. The lock is the
    // authoritative single-flight gate (per the task design decision); the
    // atomic covers the brief window between lock acquisition and the spawned
    // task actually running.
    let downloading = DL_ACTIVE.load(Ordering::SeqCst) || download_lock().try_lock().is_err();
    if downloading {
        let downloaded = DL_DOWNLOADED.load(Ordering::SeqCst);
        let total = DL_TOTAL.load(Ordering::SeqCst);
        let dl_id = dl_model().lock().unwrap_or_else(|e| e.into_inner()).clone();
        return ok(json!({
            "installed": installed,
            "model_id": dl_id,
            "server_state": "downloading",
            "companion": companion,
            "decision": decision_companion,
            "installed_decision_models": installed_decision_models,
            "runtime": runtime,
            "downloaded_bytes": downloaded,
            "total_bytes": if total > 0 { json!(total) } else { serde_json::Value::Null },
        }));
    }

    let Some(_) = installed_pair else {
        return ok(json!({
            "installed": false,
            "model_id": serde_json::Value::Null,
            "server_state": "not_configured",
            "deliberately_stopped": cfg.stopped,
            "companion": companion,
            "decision": decision_companion,
            "installed_decision_models": installed_decision_models,
            "runtime": runtime,
            "downloaded_bytes": serde_json::Value::Null,
            "total_bytes": serde_json::Value::Null,
        }));
    };

    let file_size = match installed_pair.as_ref() {
        Some((_, m)) if cfg.model_path.is_none() => m.total_disk_bytes(&mdir),
        _ => model_path
            .and_then(|p| std::fs::metadata(&p).ok())
            .map(|m| m.len())
            .unwrap_or(0),
    };
    let bootstrap_err = super::runtime_manager::bootstrap_error();
    let server_state = if health_check(cfg.port).await {
        "running"
    } else if bootstrap_err.is_some() {
        // Bootstrap (incl. runtime download) failed and the server never
        // came up — "stopped" hid the reason; the frontend's existing
        // error-pill branch renders it once `error` is present.
        "error"
    } else {
        "stopped"
    };

    // Effective ctx: override (env / restart API) else per-model default —
    // surfaced so the UI can show and edit it. Quiet: this endpoint is
    // polled every few seconds by the UI; the cap warn belongs to actual
    // spawn paths.
    let model_def_ctx = installed_pair
        .as_ref()
        .map(|(d, _)| d.default_ctx)
        .unwrap_or(0);
    let is_rknn3_installed = installed_pair.as_ref().is_some_and(|(_, m)| m.is_rknn3());
    let effective_ctx = if is_rknn3_installed {
        cfg.ctx.unwrap_or(model_def_ctx as usize)
    } else {
        guarded_ctx_quiet(
            &cfg,
            cfg.port,
            model_def_ctx,
            installed_pair.as_ref().map(|(d, _)| d),
        )
    };
    let (total_mb, available_mb) = memory_snapshot_mb();
    let main_rss_mb = super::server::live_llama_rss_bytes_on_port(cfg.port) / (1024 * 1024);
    let min_ram_mb = installed_pair
        .as_ref()
        .map(|(d, _)| d.min_ram_mb)
        .unwrap_or(0);

    ok(json!({
        "installed": true,
        "model_id": model_id,
        // Multi-model coexistence: everything on disk + which one the
        // pointer selects, so the picker can offer instant switches
        // (restart?model=<id>) instead of a re-download for downloaded ones.
        "installed_models": installed_model_ids(&mdir),
        "installed_decision_models": installed_decision_models,
        "active_model": read_active_model(&mdir),
        // Registry display name for the installed model — the frontend used
        // to guess it from a hardcoded id→name map that drifted from the
        // registry (e.g. MiniCPM missing entirely).
        "model_name": installed_pair.as_ref().map(|(d, _)| d.display_name),
        "server_state": server_state,
        // Deliberate API stop (vs. crashed/dead): lets the UI offer "start"
        // instead of implying self-healing. Only meaningful when a model is
        // installed and the server is down.
        "deliberately_stopped": cfg.stopped,
        "error": if server_state == "error" { bootstrap_err } else { None },
        "runtime": runtime,
        "downloaded_bytes": file_size,
        "total_bytes": file_size,
        "ctx": effective_ctx,
        "ctx_override": cfg.ctx,
        // KV cache quantization the current spawn uses (spawn-time env).
        "kv_cache": if cfg.kv_quant { "q8_0" } else { "f16" },
        // Slot count the current spawn uses; null = flag omitted (upstream
        // default, 4 slots on current builds).
        "parallel": cfg.parallel,
        // Last spawn's GPU offload decision for the main port (ngl, layer
        // count, free VRAM at decision time, and WHY — the 2026-10-27 T4
        // "why is the builtin slow" was answerable only over ssh).
        "gpu_offload": super::vram::last_decision_on(cfg.port),
        "default_ctx": model_def_ctx,
        "memory_ok": available_mb.saturating_add(main_rss_mb) >= min_ram_mb,
        "min_ram_mb": min_ram_mb,
        "available_ram_mb": available_mb,
        "total_ram_mb": total_mb,
        "companion": companion,
        "decision": decision_companion,
    }))
}

// ---------------------------------------------------------------------------
// Models list (registry)
// ---------------------------------------------------------------------------

/// Fill `mmproj` on catalog entries that lack it from the compiled registry
/// entry of the same id. The remote catalog is the DISPLAY list while
/// downloads resolve through the registry first — without this, a stale
/// catalog predating the mmproj field shows no vision badge yet still
/// downloads the projector (the registry wins download resolution).
fn inherit_registry_mmproj(base: &mut [super::catalog::CatalogModel]) {
    for m in base.iter_mut() {
        if m.mmproj.is_none() {
            m.mmproj = model_def(&m.id).and_then(|d| d.mmproj.clone());
        }
    }
}

/// Inherit compiled-in `recommended: true` flags for decision companions when a
/// remote catalog lists decision entries with none marked recommended.
fn inherit_registry_decision_recommendations(base: &mut [super::catalog::CatalogModel]) {
    let has_recommended_decision = base
        .iter()
        .any(|m| m.role.as_deref() == Some("decision") && m.recommended);
    if has_recommended_decision {
        return;
    }
    for m in base.iter_mut() {
        if m.role.as_deref() == Some("decision") && model_def(&m.id).is_some_and(|d| d.recommended)
        {
            m.recommended = true;
        }
    }
}

/// Pick the default main model id for `/api/builtin-llm/models`.
/// On RKNN3 hosts, never fall back to the compiled-in GGUF default because
/// GGUF entries are filtered out when `active_format == "rknn3"`.
fn select_default_model_id(
    base: &[super::catalog::CatalogModel],
    host_hw: &[String],
    active_rknn3: bool,
) -> Option<String> {
    if active_rknn3 {
        base.iter()
            .find(|d| {
                d.format == MODEL_FORMAT_RKNN3
                    && !is_companion_role(d.role.as_deref())
                    && d.recommended
                    && super::catalog::evaluate_model_eligibility(d, host_hw, active_rknn3).eligible
            })
            .or_else(|| {
                base.iter().find(|d| {
                    d.format == MODEL_FORMAT_RKNN3
                        && !is_companion_role(d.role.as_deref())
                        && super::catalog::evaluate_model_eligibility(d, host_hw, active_rknn3)
                            .eligible
                })
            })
            .map(|d| d.id.clone())
    } else {
        Some(BUILTIN_MODEL_ID.to_string())
    }
}

/// GET /api/builtin-llm/models — the installable builtin models with
/// per-entry install state.
#[utoipa::path(
    get,
    path = "/api/builtin-llm/models",
    tag = "builtin-llm",
    responses(
        (status = 200, description = "Catalog entries for the bundled model"),
    )
)]
pub async fn models_handler(
    State(state): State<crate::server::types::ServerState>,
) -> HandlerResult<serde_json::Value> {
    let mdir = models_dir(&state.data_dir);
    let (_total_mb, available_mb) = memory_snapshot_mb();
    // Source of truth: the REMOTE catalog when reachable (new models ship as
    // a JSON edit), else the compiled-in curated set. A network failure must
    // never degrade the list — offline fallback is the full builtin default.
    let mut catalog_fallback = false;
    let mut base: Vec<super::catalog::CatalogModel> = match super::catalog::fetch_catalog().await {
        Some(catalog) => {
            tracing::debug!(
                count = catalog.len(),
                "builtin llm: using remote model catalog"
            );
            catalog
        }
        None => {
            tracing::debug!("builtin llm: catalog unreachable — using compiled-in curated models");
            catalog_fallback = true;
            BUILTIN_MODELS.iter().map(builtin_to_catalog).collect()
        }
    };
    inherit_registry_mmproj(&mut base);
    inherit_registry_decision_recommendations(&mut base);
    // One online refresh migrates pre-sidecar installs for future offline boot.
    for cat in &base {
        if !mdir.join(&cat.id).join("runtime_catalog.json").exists()
            && let Ok(Some(manifest)) = load_manifest(&mdir, &cat.id)
        {
            let mut snapshot = cat.clone();
            snapshot.sha256 = manifest.sha256;
            snapshot.file_name = manifest.file_name;
            snapshot.quant = manifest.quant;
            if let Err(error) = save_catalog_metadata(&mdir, &snapshot) {
                tracing::warn!(%error, model = %cat.id, "cannot migrate installed runtime metadata");
            }
        }
    }
    let cfg = BuiltinConfig::from_env();
    let main_rss_mb = super::server::live_llama_rss_bytes_on_port(cfg.port) / (1024 * 1024);
    let companion_rss_mb =
        super::server::live_llama_rss_bytes_on_port(cfg.vlm_port) / (1024 * 1024);
    let decision_rss_mb =
        super::server::live_llama_rss_bytes_on_port(cfg.decision_port) / (1024 * 1024);
    let host_hw = detect_host_hardware();
    let active_rknn3 = super::runtime_manager::effective_variant() == RuntimeVariant::Rknn3;
    let active_format = if active_rknn3 {
        MODEL_FORMAT_RKNN3
    } else {
        MODEL_FORMAT_GGUF
    };
    let default_model_id = select_default_model_id(&base, &host_hw, active_rknn3);

    let mut models: Vec<serde_json::Value> = base
        .iter()
        .filter_map(|d| {
            let installed = load_manifest(&mdir, &d.id)
                .ok()
                .flatten()
                .map(|m| m.all_required_files_exist(&mdir))
                .unwrap_or(false);
            if d.format != active_format && !installed {
                return None;
            }
            let elig = super::catalog::evaluate_model_eligibility(d, &host_hw, active_rknn3);
            let budget_mb = if d.role.as_deref() == Some("vlm") {
                available_mb.saturating_add(companion_rss_mb)
            } else if d.role.as_deref() == Some("decision") {
                available_mb.saturating_add(decision_rss_mb)
            } else {
                available_mb.saturating_add(main_rss_mb)
            };
            Some(json!({
                "id": d.id,
                "name": d.display_name,
                "file_name": d.file_name,
                "quant": d.quant,
                // Model package format + hardware constraints — consumed by
                // the eligibility filter once non-gguf formats ship; the
                // wizard can already display them.
                "format": d.format,
                "target_hardware": d.target_hardware,
                "eligible": elig.eligible,
                "ineligible_reason": elig.reason,
                // Minimum llama.cpp runtime tag (wizard badge + download
                // gate); null = no floor.
                "min_runtime": d.min_runtime,
                "size_bytes": d.size_bytes,
                "default_ctx": d.default_ctx,
                // Native ceiling for display; null on older catalogs (the
                // frontend falls back to default_ctx).
                "max_ctx": d.max_ctx,
                "min_ram_mb": d.min_ram_mb,
                // Below the model's floor → the UI discourages the install.
                "memory_ok": budget_mb >= d.min_ram_mb as u64,
                "notes": d.notes,
                "recommended": d.recommended,
                "installed": installed,
                // Vision projector ships with the model — the wizard badge
                // and the picker derive it from this, not from notes text.
                "vision": d.has_vision(),
                // "vlm" = vision companion entry (wizard groups it apart;
                // spawn registers it as builtin-vlm-*, never chat-active).
                "role": d.role.clone(),
                "device_id": d.device_id.clone(),
                "custom": false,
            }))
        })
        .collect();

    // Open catalog local channel: every imported model whose id is not
    // represented by the catalog/registry above is listed so the picker shows
    // it alongside the curated set.
    let builtin_ids: std::collections::HashSet<&str> = BUILTIN_MODELS
        .iter()
        .map(|d| d.manifest.id.as_str())
        .collect();
    // Ids already represented by the catalog-derived list. Without this a
    // remote-catalog model (LFM3) is listed TWICE: once as its catalog card
    // and once as a "本地导入" card (2026-10-30).
    let listed_ids: std::collections::HashSet<String> = models
        .iter()
        .filter_map(|m| m.get("id").and_then(|v| v.as_str()).map(str::to_string))
        .collect();
    if let Ok(entries) = std::fs::read_dir(&mdir) {
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let Some(id) = dir.file_name().and_then(|s| s.to_str()).map(str::to_string) else {
                continue;
            };
            // Dot-dirs are import backups / internal state, not models.
            if id.starts_with('.') {
                continue;
            }
            if builtin_ids.contains(id.as_str()) || listed_ids.contains(&id) {
                continue;
            }
            let Ok(Some(m)) = load_manifest(&mdir, &id) else {
                continue;
            };
            if !m.all_required_files_exist(&mdir) {
                continue;
            }
            let cat_meta = installed_catalog_metadata(&mdir, &m.id);
            let ctx = if m.is_rknn3() {
                cat_meta.as_ref().map(|c| c.default_ctx).unwrap_or(65_536)
            } else {
                super::gguf::parse_gguf(&m.model_path(&mdir))
                    .ok()
                    .and_then(|g| g.context_length)
                    .and_then(|c| u32::try_from(c).ok())
                    .unwrap_or(32768)
            };
            let size = m.total_disk_bytes(&mdir);
            let (eligible, ineligible_reason) = if let Some(c) = cat_meta.as_ref() {
                let elig = super::catalog::evaluate_model_eligibility(c, &host_hw, active_rknn3);
                (elig.eligible, elig.reason)
            } else {
                let ok = m.is_rknn3() == active_rknn3;
                let reason = if ok {
                    None
                } else if m.is_rknn3() {
                    Some("Requires Rockchip RKNPU3/RK1828 hardware".to_string())
                } else {
                    Some(
                        "Host is using the Rockchip RKNN3 NPU runtime; select an RKNN3 model"
                            .to_string(),
                    )
                };
                (ok, reason)
            };
            models.push(json!({
                "id": m.id,
                "name": cat_meta.as_ref().map(|c| c.display_name.as_str()).unwrap_or(m.id.as_str()),
                "file_name": m.file_name,
                "quant": m.quant,
                "format": m.format,
                "target_hardware": cat_meta.as_ref().and_then(|c| c.target_hardware.clone()),
                "eligible": eligible,
                "ineligible_reason": ineligible_reason,
                "size_bytes": size,
                "default_ctx": ctx,
                "min_ram_mb": 0,
                "memory_ok": true,
                "notes": if m.is_rknn3() { "本地导入的 RKNN3 模型" } else { "本地导入的模型" },
                "recommended": false,
                "installed": true,
                "vision": m.has_vision_encoder(&mdir),
                "role": cat_meta.as_ref().and_then(|c| c.role.clone()),
                "device_id": m.device_id.clone(),
                "custom": true,
            }));
        }
    }
    // `catalog_fallback`: the remote catalog was unreachable and this list is
    // the compiled-in curated set — the wizard shows an "offline catalog"
    // badge instead of silently pretending this is the live catalog.
    ok(json!({
        "models": models,
        "default_model_id": default_model_id,
        "active_format": active_format,
        "catalog_fallback": catalog_fallback,
        "host_hardware": host_hw,
    }))
}

// ---------------------------------------------------------------------------
// Download
// ---------------------------------------------------------------------------

/// POST /api/builtin-llm/download — body `{ "model_id"?: string }`, default
/// model when omitted.
/// POST /api/builtin-llm/download/cancel — stop the in-flight model
/// download. The partial file is kept, so re-downloading the same model
/// resumes; the lock is released once the task winds down, and a different
/// model can be downloaded immediately after.
#[utoipa::path(
    post,
    path = "/api/builtin-llm/download/cancel",
    tag = "builtin-llm",
    responses(
        (status = 200, description = "Download cancelled"),
    )
)]
pub async fn download_cancel_handler(
    State(_state): State<crate::server::types::ServerState>,
) -> HandlerResult<serde_json::Value> {
    if !DL_ACTIVE.load(Ordering::SeqCst) {
        return ok(json!({ "cancelled": false, "active": false }));
    }
    super::download::request_download_cancel();
    ok(json!({ "cancelled": true }))
}

#[utoipa::path(
    post,
    path = "/api/builtin-llm/download",
    tag = "builtin-llm",
    request_body = serde_json::Value,
    responses(
        (status = 200, description = "Model download started (optional selection body)"),
    )
)]
pub async fn download_handler(
    State(state): State<crate::server::types::ServerState>,
    payload: Option<axum::Json<serde_json::Value>>,
) -> HandlerResult<serde_json::Value> {
    let cfg = BuiltinConfig::from_env();
    if !cfg.enabled {
        return Err(ErrorResponse::bad_request(
            "builtin LLM disabled (NEOMIND_BUILTIN_LLM=off)",
        ));
    }
    // Mutual exclusion with the runtime upgrade (the other direction is in
    // upgrade_runtime): a model download's post-download spawn could race
    // the upgrade's stop/respawn otherwise.
    if super::runtime_manager::upgrade_active() {
        return Err(ErrorResponse::conflict(
            "a llama.cpp runtime upgrade is in flight — retry after it finishes",
        ));
    }

    let lock = download_lock();
    // OwnedMutexGuard: owns a clone of the Arc, so the guard can be moved into
    // the 'static background task (a borrowed guard would not live that long).
    let Ok(guard) = lock.clone().try_lock_owned() else {
        return ok(json!({ "started": false, "already_running": true }));
    };

    // Stop holds the download lock until its state is persisted. Re-read after acquiring it.
    let cfg = BuiltinConfig::from_env();

    let model_id = payload.and_then(|json| {
        json.0
            .get("model_id")
            .and_then(|v| v.as_str())
            .map(str::to_string)
    });
    // Ensure the remote catalog is fetched before resolving — a cold process
    // restarting and downloading a catalog-only model would otherwise fail
    // (resolve_model consults the process-local cache only).
    let fetched_catalog = super::catalog::fetch_catalog().await;
    let host_hw = detect_host_hardware();
    let active_rknn3 = super::runtime_manager::effective_variant() == RuntimeVariant::Rknn3;
    let effective_model_id = if model_id.is_some() {
        model_id
    } else if active_rknn3 {
        let cat = fetched_catalog
            .or_else(super::catalog::cached_catalog)
            .unwrap_or_default();
        let picked = cat
            .iter()
            .find(|d| {
                d.format == MODEL_FORMAT_RKNN3
                    && !is_companion_role(d.role.as_deref())
                    && d.recommended
                    && super::catalog::evaluate_model_eligibility(d, &host_hw, active_rknn3)
                        .eligible
            })
            .or_else(|| {
                cat.iter().find(|d| {
                    d.format == MODEL_FORMAT_RKNN3
                        && !is_companion_role(d.role.as_deref())
                        && super::catalog::evaluate_model_eligibility(d, &host_hw, active_rknn3)
                            .eligible
                })
            })
            .map(|d| d.id.clone());
        if picked.is_none() {
            return Err(ErrorResponse::bad_request(
                "No eligible RKNN3 model found in catalog for this Rockchip NPU host",
            ));
        }
        picked
    } else {
        None
    };
    let def = resolve_model(effective_model_id.as_deref())?;
    // Runtime floor (e.g. LFM3 needs >= b11960): refuse with guidance while
    // the active runtime is older — the error points at the upgrade dialog.
    if let Some(min_runtime) = def
        .min_runtime
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let active = super::runtime_manager::active_runtime_tag(&state.data_dir).await;
        super::runtime_manager::runtime_gate(active.as_deref(), min_runtime)
            .map_err(ErrorResponse::conflict)?;
    }
    validate_quant_override(&cfg, &def)?;
    let (url, sha, file_name) = resolve_source(&def);
    // Vision projector source (quant-override independent — see
    // resolve_mmproj_source). None = text-only model.
    let mmproj_src = resolve_mmproj_source(&def);
    let quant_label = def.quant.clone();
    // Role split: `vlm` and `decision` entries become companions (own port, own
    // instance, never the active chat model).
    let companion_role = def
        .role
        .clone()
        .filter(|r| is_companion_role(Some(r.as_str())));
    let is_vlm = companion_role.as_deref() == Some("vlm");
    let is_decision = companion_role.as_deref() == Some("decision");
    let mdir = models_dir(&state.data_dir);
    let dest = mdir.join(&def.id).join(&file_name);

    if let Ok(Some(manifest)) = load_manifest(&mdir, &def.id) {
        let mut metadata = def.clone();
        metadata.sha256 = manifest.sha256;
        metadata.file_name = manifest.file_name;
        metadata.quant = manifest.quant;
        save_catalog_metadata(&mdir, &metadata)
            .map_err(|e| ErrorResponse::internal(format!("persist model runtime metadata: {e}")))?;
    }

    // Multi-model coexistence: model files are never removed on switch, so
    // "download" of an on-disk model is really a SWITCH — pointer + respawn,
    // zero bytes re-downloaded, never the old fake "downloading 0%"
    // ceremony. Gate on the REQUESTED model's own manifest AND file (a
    // tampered/missing file still takes the self-healing download path).
    let on_disk = load_manifest(&mdir, &def.id)
        .ok()
        .flatten()
        .is_some_and(|m| m.all_required_files_exist(&mdir));
    let elig = super::catalog::evaluate_model_eligibility(&def, &host_hw, active_rknn3);
    if !elig.eligible {
        return Err(ErrorResponse::bad_request(elig.reason.unwrap_or_else(
            || "model is not compatible with this host hardware".into(),
        )));
    }
    let mut rknn3_plan: Vec<(ModelPackageFile, String)> = Vec::new();
    if !on_disk {
        if def.format == MODEL_FORMAT_RKNN3 {
            rknn3_plan = resolve_rknn3_download_plan(&def).map_err(ErrorResponse::bad_request)?;
        }
        let (required_bytes, already_on_disk) =
            existing_bytes_for_download(&def, &rknn3_plan, mmproj_src.as_ref(), &mdir, &dest);
        check_download_disk_space(
            super::runtime_manager::available_disk_bytes(&mdir),
            required_bytes,
            already_on_disk,
        )
        .map_err(ErrorResponse::bad_request)?;
    }
    if on_disk {
        let _engine_change = super::config::ENGINE_CHANGE_LOCK.lock().await;
        // Companion on-disk = "make sure it runs", never a main-model
        // switch: the active-model pointer and the main port are untouched.
        if is_vlm || is_decision {
            let switching_decision =
                is_decision && read_active_decision(&mdir).as_deref() != Some(def.id.as_str());
            let prev_active_decision = if is_decision {
                Some(read_active_decision_pointer(&mdir))
            } else {
                None
            };
            if is_decision {
                write_active_decision(&mdir, &def.id);
            }
            if !cfg.stopped {
                if let Ok(manager) = get_instance_manager() {
                    if is_decision {
                        if switching_decision {
                            stop_single_port(cfg.decision_port).await;
                        }
                        match ensure_decision_companion(&state.data_dir, &cfg, &manager).await {
                            Ok(ep) => {
                                tracing::info!(endpoint = %ep, "builtin llm: decision companion running after install request")
                            }
                            Err(skip) => {
                                tracing::warn!(reason = %skip, "builtin llm: decision companion switch/start failed — rolling back");
                                if let Some(prev) = prev_active_decision {
                                    restore_active_decision_pointer(&mdir, &prev);
                                    if prev != ActiveDecisionPointer::Disabled {
                                        let _ = ensure_decision_companion(
                                            &state.data_dir,
                                            &cfg,
                                            &manager,
                                        )
                                        .await;
                                    }
                                }
                                return Err(ErrorResponse::internal(format!(
                                    "decision companion failed to start ({skip})"
                                )));
                            }
                        }
                    } else {
                        match ensure_companion(&state.data_dir, &cfg, &manager).await {
                            Ok(ep) => {
                                tracing::info!(endpoint = %ep, "builtin llm: vision companion running after install request")
                            }
                            Err(skip) => {
                                tracing::warn!(reason = %skip, "builtin llm: vision companion not running")
                            }
                        }
                    }
                }
            } else {
                tracing::info!(
                    "builtin llm: engine deliberately stopped — companion install kept, not started"
                );
            }
            return ok(json!({
                "started": false,
                "already_running": false,
                "already_installed": true,
                "switched": switching_decision,
                "companion": true,
                "role": companion_role,
            }));
        }
        let switching = read_active_model(&mdir).as_deref() != Some(def.id.as_str());
        if switching {
            write_active_model(&mdir, &def.id);
            if cfg.stopped {
                // Deliberate stop: the pointer moved (Start serves the new
                // model), but the engine stays down — no kill, no spawn.
                tracing::info!(model = %def.id,
                    "builtin llm: engine deliberately stopped — active-model pointer switched without spawn");
            } else {
                if health_check(cfg.port).await {
                    kill_process_on_port(cfg.port);
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                if let Ok(manager) = get_instance_manager()
                    && spawn_builtin_server(&state.data_dir, &cfg, &manager, Some(&def.id))
                        .await
                        .is_ok()
                {
                    // The builtin may be the ACTIVE chat backend — its
                    // session-manager snapshot still carries the OLD model
                    // (prompt budget + chat dropdown name). Re-push, same as
                    // the restart handler does after a respawn.
                    let builtin_active = manager
                        .get_active_instance()
                        .map(|i| i.id == BUILTIN_INSTANCE_ID)
                        .unwrap_or(false);
                    if builtin_active
                        && let Some(instance) = manager.get_instance(BUILTIN_INSTANCE_ID)
                    {
                        let backend = LlmBackend::LlamaCpp {
                            endpoint: instance
                                .endpoint
                                .clone()
                                .unwrap_or_else(|| format!("http://127.0.0.1:{}", cfg.port)),
                            model: instance.model.clone(),
                            is_rknn3: instance.is_rknn3,
                            capabilities: Some(convert_capabilities(&instance.capabilities)),
                        };
                        if let Err(e) = state.agents.session_manager.set_llm_backend(backend).await
                        {
                            tracing::warn!(
                                error = %e,
                                "builtin llm: failed to refresh session backend after switch"
                            );
                        }
                    }
                }
            }
            tracing::info!(model = %def.id, "builtin llm: switched active model (files kept)");
        }
        return ok(json!({
            "started": false,
            "already_running": false,
            "already_installed": true,
            "switched": switching
        }));
    }

    tracing::info!(
        model = %def.id,
        url = %url,
        dest = %dest.display(),
        "builtin llm: starting model download"
    );

    // A stale cancel from a previous run must not kill this fresh download.
    super::download::clear_download_cancel();
    DL_ACTIVE.store(true, Ordering::SeqCst);
    DL_DOWNLOADED.store(0, Ordering::SeqCst);
    DL_TOTAL.store(0, Ordering::SeqCst);
    *dl_model().lock().unwrap_or_else(|e| e.into_inner()) = def.id.clone();

    let state_for_task = state.clone();
    let cfg_for_task = cfg.clone();
    let model_id_task = def.id.clone();
    let mmproj_src_task = mmproj_src.clone();
    let quant_task = quant_label.clone();
    tokio::spawn(async move {
        // `guard` single-flights concurrent POSTs; `_active` flips DL_ACTIVE
        // back off on finish/panic (or earlier — run_builtin_download drops it
        // right after the model lands, so the post-download spawn/runtime
        // download doesn't keep the UI stuck at "downloading 100%").
        let _active = DownloadActiveGuard;
        let _guard = guard;
        match run_builtin_download(
            &state_for_task,
            &cfg_for_task,
            DownloadJob {
                model_id: model_id_task,
                dest,
                url,
                sha,
                quant: quant_task,
                format: def.format.clone(),
                runtime_metadata: def.clone(),
                mmproj_src: mmproj_src_task,
                rknn3_files: rknn3_plan,
                companion_role,
            },
            _active,
        )
        .await
        {
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "builtin llm: download failed"),
        }
    });

    ok(json!({ "started": true, "already_running": false }))
}

/// Pass-through payload for [`run_builtin_download`] — grouped so the
/// signature stays clippy-sized while the call site reads as one bundle.
struct DownloadJob {
    runtime_metadata: super::catalog::CatalogModel,
    model_id: String,
    dest: PathBuf,
    url: String,
    sha: String,
    quant: String,
    /// Model package format (catalog entry; written into the manifest).
    format: String,
    mmproj_src: Option<(String, String, String)>,
    rknn3_files: Vec<(ModelPackageFile, String)>,
    companion_role: Option<String>,
}

async fn run_builtin_download(
    state: &crate::server::types::ServerState,
    cfg: &BuiltinConfig,
    job: DownloadJob,
    _active: DownloadActiveGuard,
) -> anyhow::Result<()> {
    let DownloadJob {
        mut runtime_metadata,
        model_id,
        dest,
        url,
        sha,
        quant,
        format: model_format,
        mmproj_src,
        rknn3_files,
        companion_role,
    } = job;
    let companion = companion_role.is_some();
    let model_id = model_id.as_str();
    let dest = dest.as_path();
    let url = url.as_str();
    let sha = sha.as_str();
    let quant = quant.as_str();
    let client = reqwest::Client::new();
    let bus = state.event_bus();

    // Clone for the callback — the closure is `move`, so without a clone the
    // outer `bus` would be moved in and unavailable for the complete/error
    // events below.
    let bus_for_cb = bus.clone();
    let phase_offset = Arc::new(AtomicU64::new(0));
    let expected_total_bytes = Arc::new(AtomicU64::new(0));
    let last_publish_ms = Arc::new(AtomicU64::new(0));
    let on_progress = {
        let bus_for_cb = bus_for_cb.clone();
        let phase_offset = phase_offset.clone();
        let expected_total_bytes = expected_total_bytes.clone();
        move |p: DownloadProgress| {
            let offset = phase_offset.load(Ordering::SeqCst);
            let downloaded = p.downloaded + offset;
            let known_total = expected_total_bytes.load(Ordering::SeqCst);
            let total = if known_total > 0 {
                Some(known_total.max(downloaded))
            } else {
                p.total.map(|t| t + offset)
            };
            DL_DOWNLOADED.store(downloaded, Ordering::SeqCst);
            DL_TOTAL.store(total.unwrap_or(0), Ordering::SeqCst);
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let last = last_publish_ms.load(Ordering::Relaxed);
            if now.saturating_sub(last) < 250 && last != 0 {
                return;
            }
            last_publish_ms.store(now, Ordering::Relaxed);
            if let Some(bus) = &bus_for_cb {
                bus.publish_sync(NeoMindEvent::ModelDownloadProgress {
                    model_id: model_id.to_string(),
                    downloaded,
                    total,
                    status: "downloading".to_string(),
                    error: None,
                });
            }
        }
    };

    let mdir = models_dir(&state.data_dir);
    let manifest_res: anyhow::Result<ModelManifest> = if model_format == MODEL_FORMAT_RKNN3 {
        let total_hint: u64 = rknn3_files.iter().map(|(f, _)| f.size_bytes).sum();
        expected_total_bytes.store(total_hint, Ordering::SeqCst);
        DL_TOTAL.store(total_hint, Ordering::SeqCst);
        let mut completed_bytes: u64 = 0;
        let mut installed_files = Vec::with_capacity(rknn3_files.len());
        let mut step_res: anyhow::Result<()> = Ok(());
        for (pkg_file, file_url) in &rknn3_files {
            if super::download::download_cancel_requested() {
                step_res = Err(anyhow::anyhow!("cancelled by user"));
                break;
            }
            let file_dest = mdir.join(model_id).join(&pkg_file.file_name);
            phase_offset.store(completed_bytes, Ordering::SeqCst);
            match download_with_resume(
                &client,
                file_url,
                &file_dest,
                &pkg_file.sha256,
                Some(&on_progress),
            )
            .await
            {
                Ok(_) => {
                    let on_disk_len = std::fs::metadata(&file_dest)
                        .map(|m| m.len())
                        .unwrap_or(pkg_file.size_bytes);
                    completed_bytes = completed_bytes.saturating_add(on_disk_len);
                    DL_DOWNLOADED.store(completed_bytes, Ordering::SeqCst);
                    let mut saved = pkg_file.clone();
                    if saved.size_bytes == 0 {
                        saved.size_bytes = on_disk_len;
                    }
                    installed_files.push(saved);
                }
                Err(e) => {
                    step_res = Err(e);
                    break;
                }
            }
        }
        step_res.and_then(|_| {
            let primary = installed_files
                .iter()
                .find(|f| f.role == "model")
                .or_else(|| {
                    installed_files
                        .iter()
                        .find(|f| f.file_name.ends_with(".rknn"))
                })
                .or_else(|| installed_files.first())
                .ok_or_else(|| anyhow::anyhow!("rknn3 download produced no files"))?;
            Ok(ModelManifest {
                id: model_id.to_string(),
                version: "1.0".to_string(),
                file_name: primary.file_name.clone(),
                sha256: primary.sha256.clone(),
                quant: quant.to_string(),
                format: MODEL_FORMAT_RKNN3.to_string(),
                mmproj: None,
                files: Some(installed_files),
                device_id: runtime_metadata.device_id.clone(),
            })
        })
    } else {
        match download_with_resume(&client, url, dest, sha, Some(&on_progress)).await {
            Ok(_) => {
                let mut mmproj_installed: Option<MmprojFile> = None;
                if let Some((mp_url, mp_sha, mp_file)) = mmproj_src.as_ref() {
                    let mp_dest = mdir.join(model_id).join(mp_file);
                    phase_offset.store(
                        std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0),
                        Ordering::SeqCst,
                    );
                    match download_with_resume(
                        &client,
                        mp_url,
                        &mp_dest,
                        mp_sha,
                        Some(&on_progress),
                    )
                    .await
                    {
                        Ok(_) => {
                            mmproj_installed = Some(MmprojFile {
                                file_name: mp_file.clone(),
                                sha256: mp_sha.clone(),
                            });
                        }
                        Err(e) => {
                            tracing::warn!(
                                error = %e,
                                model = model_id,
                                "builtin llm: mmproj download failed — installing text-only"
                            );
                            phase_offset.store(0, Ordering::SeqCst);
                        }
                    }
                }

                Ok(ModelManifest {
                    id: model_id.to_string(),
                    version: "1.0".to_string(),
                    file_name: dest
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| model_id.to_string()),
                    sha256: sha.to_string(),
                    quant: quant.to_string(),
                    format: model_format.clone(),
                    mmproj: mmproj_installed,
                    files: None,
                    device_id: None,
                })
            }
            Err(e) => Err(e),
        }
    };

    match manifest_res {
        Ok(manifest) => {
            runtime_metadata.sha256 = manifest.sha256.clone();
            runtime_metadata.file_name = manifest.file_name.clone();
            runtime_metadata.quant = manifest.quant.clone();
            save_catalog_metadata(&mdir, &runtime_metadata)?;
            save_manifest(&mdir, &manifest)?;

            // Multi-model coexistence: downloaded files are NEVER removed on
            // switch — the active-model pointer is the sole authority for
            // which one runs (the old purge made every switch cost a full
            // 1.5 GB re-download; observed 2026-10-15 lfm↔minicpm).
            // The pointer is a MAIN-model concept — a companion download
            // must never move it.
            let prev_decision = (companion_role.as_deref() == Some("decision"))
                .then(|| read_active_decision(&mdir))
                .flatten();
            if !companion {
                write_active_model(&mdir, model_id);
            } else if companion_role.as_deref() == Some("decision") {
                // Persist active decision pointer even when the engine is
                // deliberately stopped so any prior `__none__` sentinel is
                // cleared and a subsequent Start brings up the fresh model.
                write_active_decision(&mdir, model_id);
            }

            // Hold ENGINE_CHANGE_LOCK across the port-stop + fresh-spawn bring-up so
            // the 30s builtin LLM watchdog cannot double-spawn the same port/GPU/NPU.
            let _engine_change = super::config::ENGINE_CHANGE_LOCK.lock().await;

            // If a server is still running the PREVIOUS model (its files were
            // just removed above), it owns the port — a fresh spawn would die
            // on bind while health-checks pass against the stale server
            // (port misattribution). Free the port first. Main-model path
            // only — a companion never touches the main port.
            if !companion && health_check(cfg.port).await {
                tracing::info!(
                    port = cfg.port,
                    "builtin llm: stopping previous-model server before spawn"
                );
                stop_single_port(cfg.port).await;
            }

            // Model is on disk — release DL_ACTIVE so the status endpoint stops
            // reporting "downloading" (the wizard flips to installed → ready /
            // auto-activate). The spawn below (which may download the llama-
            // server runtime on first use) then runs without keeping the UI
            // frozen at 100%.
            drop(_active);
            super::runtime_manager::record_download_error(None);

            if let Some(bus) = &bus {
                bus.publish_sync(NeoMindEvent::ModelDownloadProgress {
                    model_id: model_id.to_string(),
                    downloaded: DL_DOWNLOADED.load(Ordering::SeqCst),
                    total: Some(DL_TOTAL.load(Ordering::SeqCst)),
                    status: "complete".to_string(),
                    error: None,
                });
            }

            // Bring the builtin instance + active policy up (spawn server,
            // upsert instance with is_builtin/thinking_is_integral, set_active
            // only when nothing else is active). Failures here are logged, not
            // fatal — the model is downloaded and restart/status can recover.
            // A companion download brings up the COMPANION instead (own port,
            // never active).
            //
            // Deliberate stop wins over bring-up: re-read the flag (the user
            // may have stopped between DL_ACTIVE's drop above and here) and
            // leave the engine down — Start will serve the fresh model.
            if BuiltinConfig::from_env().stopped {
                tracing::info!(model = %model_id,
                    "builtin llm: engine deliberately stopped — model kept on disk, not started");
            } else if let Ok(manager) = get_instance_manager() {
                if companion_role.as_deref() == Some("decision") {
                    if prev_decision.as_deref() != Some(model_id) {
                        stop_single_port(cfg.decision_port).await;
                    }
                    match ensure_decision_companion(&state.data_dir, cfg, &manager).await {
                        Ok(endpoint) => {
                            tracing::info!(endpoint = %endpoint, "builtin llm: decision companion started after download")
                        }
                        Err(skip) => {
                            tracing::warn!(reason = %skip, "builtin llm: decision companion not started after download")
                        }
                    }
                } else if companion_role.as_deref() == Some("vlm") {
                    match ensure_companion(&state.data_dir, cfg, &manager).await {
                        Ok(endpoint) => {
                            tracing::info!(endpoint = %endpoint, "builtin llm: vision companion started after download")
                        }
                        Err(skip) => {
                            tracing::warn!(reason = %skip, "builtin llm: vision companion not started after download")
                        }
                    }
                } else {
                    match spawn_builtin_server(&state.data_dir, cfg, &manager, None).await {
                        Ok(endpoint) => {
                            tracing::info!(endpoint = %endpoint, "builtin llm: server started after download")
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "builtin llm: server spawn after download failed (run /restart)")
                        }
                    }
                }
            }
            Ok(())
        }
        Err(e) => {
            if model_format == MODEL_FORMAT_RKNN3 {
                let model_dir = mdir.join(model_id);
                if model_dir.exists() && !model_dir.join("manifest.json").exists() {
                    if let Err(rm_err) = std::fs::remove_dir_all(&model_dir) {
                        tracing::warn!(
                            model = model_id,
                            dir = %model_dir.display(),
                            error = %rm_err,
                            "builtin llm: failed to clean up incomplete rknn3 download directory"
                        );
                    } else {
                        tracing::info!(
                            model = model_id,
                            dir = %model_dir.display(),
                            "builtin llm: removed incomplete rknn3 download directory after failure/cancel"
                        );
                    }
                }
            }
            // Remember the failure text (status `sources.last_download_error`)
            // unless the user cancelled — a cancel is not a network problem.
            if !super::download::download_cancel_requested() {
                super::runtime_manager::record_download_error(Some(e.to_string()));
            }
            if let Some(bus) = &bus {
                let cancelled = super::download::download_cancel_requested();
                bus.publish_sync(NeoMindEvent::ModelDownloadProgress {
                    model_id: model_id.to_string(),
                    downloaded: DL_DOWNLOADED.load(Ordering::SeqCst),
                    total: if DL_TOTAL.load(Ordering::SeqCst) > 0 {
                        Some(DL_TOTAL.load(Ordering::SeqCst))
                    } else {
                        None
                    },
                    status: if cancelled {
                        "cancelled".to_string()
                    } else {
                        "error".to_string()
                    },
                    error: Some(if cancelled {
                        "cancelled by user".to_string()
                    } else {
                        e.to_string()
                    }),
                });
            }
            Err(e)
        }
    }
}

// ---------------------------------------------------------------------------
// Server spawn + instance registration (shared by download + restart)
// ---------------------------------------------------------------------------

/// Find binary + model, spawn, wait healthy, upsert the builtin instance
/// (`is_builtin`, `thinking_is_integral`, endpoint `http://127.0.0.1:<port>`),
/// and set it active ONLY when no backend is already active ("有后端不抢").
///
/// Mirrors `state.rs::bootstrap()` but bypasses the "instance already exists →
/// ServerAlreadyRunning" short-circuit, so this is the right entry point for
/// restart / post-download bring-up when the server may be down despite an
/// instance record existing.
async fn spawn_builtin_server(
    data_dir: &Path,
    cfg: &BuiltinConfig,
    manager: &LlmBackendInstanceManager,
    preferred_id: Option<&str>,
) -> anyhow::Result<String> {
    // Model check BEFORE the runtime fetch — same ordering contract as
    // bootstrap: the llama-server download belongs to the user's decision to
    // install a builtin model, never to a restart hitting a model-less host.
    let mdir = models_dir(data_dir);
    // `preferred_id` lets the import spawn the NEW model explicitly instead of
    // relying on installed_model_any's preference scan (which favors a present
    // builtin / newest custom) — so we can remove the old model only AFTER the
    // new one is confirmed live.
    let installed = match preferred_id {
        Some(id) => installed_model_by_id(&mdir, id)
            .ok_or_else(|| anyhow::anyhow!("model {id} not installed (no manifest)"))?,
        None => installed_model_any(&mdir)
            .ok_or_else(|| anyhow::anyhow!("model not installed (no manifest)"))?,
    };
    let binary = ensure_runtime_for_format(data_dir, &installed.manifest.format)
        .await
        .map_err(|e| anyhow::anyhow!(e))?;
    if !installed.manifest.all_required_files_exist(&mdir) && cfg.model_path.is_none() {
        anyhow::bail!(
            "model files missing under {}",
            mdir.join(&installed.manifest.id).display()
        );
    }

    let def = model_def(&installed.manifest.id);
    let (model_path, ctx, mmproj, mmproj_attached, rknn3_has_vision, ngl, rknn3) =
        if installed.manifest.is_rknn3() {
            let rk = installed
                .manifest
                .rknn3_package_paths(&mdir)
                .ok_or_else(|| anyhow::anyhow!("invalid rknn3 package manifest"))?;
            let ctx = cfg.ctx.unwrap_or(installed.default_ctx as usize);
            let has_vision = rk.vision.as_ref().is_some_and(|p| p.exists());
            (
                rk.model.clone(),
                ctx,
                None,
                false,
                has_vision,
                None,
                Some(Rknn3LaunchFiles {
                    model: rk.model,
                    weight: rk.weight,
                    tokenizer: rk.tokenizer,
                    embed: rk.embed,
                    rope: rk.rope,
                    vision: rk.vision,
                    vision_weight: rk.vision_weight,
                    audio: rk.audio,
                    device_id: rk.device_id.or_else(|| Some("native".to_string())),
                    model_alias: installed.display_name.clone(),
                    thinking: installed.default_thinking,
                    mode: None,
                    keep_vision: false,
                    decision_temp: None,
                }),
            )
        } else {
            let model_path = cfg
                .model_path
                .clone()
                .unwrap_or_else(|| installed.manifest.model_path(&mdir));
            if !model_path.exists() {
                anyhow::bail!("model file missing at {}", model_path.display());
            }
            let ctx = guarded_ctx(cfg, cfg.port, installed.default_ctx, def);
            let mmproj = if cfg.model_path.is_some() {
                None
            } else {
                match installed.manifest.mmproj_path(&mdir) {
                    Some(p) if p.exists() => Some(p),
                    Some(p) => {
                        tracing::warn!(
                            path = %p.display(),
                            "builtin llm: mmproj recorded but file missing — spawning text-only"
                        );
                        None
                    }
                    None => None,
                }
            };
            let mmproj_attached = mmproj.is_some();
            let ngl = super::vram::resolve_spawn_ngl_async(super::vram::OwnedNglQuery {
                explicit: cfg.ngl,
                binary: binary.clone(),
                model_path: model_path.clone(),
                mmproj: mmproj.clone(),
                ctx,
                port: cfg.port,
                kv_bytes_per_token_f16: def.and_then(|d| d.kv_bytes_per_token),
                kv_const_bytes: def.and_then(|d| d.kv_const_bytes),
                kv_quant: cfg.kv_quant,
            })
            .await;
            (model_path, ctx, mmproj, mmproj_attached, false, ngl, None)
        };
    let server_cfg = LlamaServerConfig {
        binary,
        model: model_path,
        port: cfg.port,
        ctx,
        ngl,
        threads: None,
        temperature: installed.temperature,
        top_p: installed.top_p,
        top_k: installed.top_k,
        min_p: installed.min_p,
        repeat_penalty: installed.repeat_penalty,
        kv_quant: cfg.kv_quant,
        parallel: cfg.parallel,
        mmproj,
        reasoning_budget: super::server::default_reasoning_budget_from_env(),
        cache_reuse: super::server::default_cache_reuse_from_env(),
        batch_size: None,
        ubatch_size: None,
        rknn3,
    };
    let mut proc = LlamaServerProcess::spawn(&server_cfg)?;
    if let Err(e) = proc.wait_healthy(Duration::from_secs(60)).await {
        let _ = proc.stop().await;
        anyhow::bail!("server unhealthy: {}", e);
    }
    // Same port-misattribution guard as state.rs::bootstrap: wait_healthy can
    // succeed against a foreign server on our port while our child died on
    // bind. Verify the spawned child is alive before registering it.
    if !proc.is_alive() {
        let _ = proc.stop().await;
        anyhow::bail!(
            "port {} in use — llama-server exited after bind (another server on that port?)",
            cfg.port
        );
    }
    let endpoint = format!("http://127.0.0.1:{}", cfg.port);

    let mut instance = match manager.get_instance(BUILTIN_INSTANCE_ID) {
        Some(mut i) => {
            i.endpoint = Some(endpoint.clone());
            i
        }
        None => LlmBackendInstance::new(
            BUILTIN_INSTANCE_ID.to_string(),
            installed.display_name.clone(),
            LlmBackendType::LlamaCpp,
        ),
    };
    instance.is_builtin = true;
    // The builtin instance id is STABLE across model switches, so the name
    // pinned at first creation kept showing the OLD model in the chat picker
    // (`name` renders before `model` there) — restamp it per spawn.
    instance.name = installed.display_name.clone();
    // LFM2.5's thinking is integral (cannot be turned off); this is a MODEL
    // property, not "is the default" — the comparison against
    // BUILTIN_MODEL_ID silently flipped when the default moved to MiniCPM,
    // mis-flagging LFM installs on the restart path (bootstrap hardcodes
    // the id correctly).
    instance.thinking_is_integral = installed.thinking_is_integral;
    instance.thinking_enabled = installed.default_thinking;
    instance.endpoint = Some(endpoint.clone());
    instance.model = installed.manifest.id.clone();
    // Capabilities must be set here — the startup capability-refresh loop ran
    // before this instance existed, so a default (max_context=4096) would
    // surface as a tiny chat context window. The ctx we spawned with is the
    // TOTAL KV pool; the server is now healthy, so report the per-slot
    // share (auto slot count divides it at runtime).
    instance.capabilities.supports_streaming = true;
    instance.capabilities.supports_tools = true;
    instance.capabilities.supports_thinking = installed.default_thinking;
    instance.capabilities.max_context = effective_spawn_ctx(cfg.port, ctx).await;
    // Vision capability, stamped AT SPAWN so the chat picker / image-upload
    // gate reflects it immediately — the alternative (build_runtime's /props
    // probe) only lands on the first chat round. /props is the authority: a
    // projector that failed to mount leaves modalities.vision off while our
    // `mmproj` variable still says attached; manifest presence is only the
    // fallback for runtimes that don't report modalities at all.
    //
    // `multimodal_source = "runtime_api"` matters as much as the value:
    // get_instance() runs ensure_instance_capabilities, which re-derives
    // supports_multimodal from the MODEL NAME (registry/heuristic tables of
    // cloud model names — "gemma4-e2b" isn't in them) and would clobber an
    // observed value back to false on every read. runtime_api-sourced
    // values are exempt; user overrides still win over both.
    let multimodal = query_server_modalities_vision(cfg.port)
        .await
        .unwrap_or(mmproj_attached || rknn3_has_vision);
    instance.capabilities.supports_multimodal = multimodal;
    instance.capabilities.multimodal_source = Some("runtime_api".to_string());
    instance.is_rknn3 = installed.manifest.is_rknn3();
    // Per-model sampling: applies both as server-side defaults (above) and
    // on the request side (the instance fields are what chat sends).
    if let Some(t) = installed.temperature {
        instance.temperature = t;
    }
    if let Some(p) = installed.top_p {
        instance.top_p = p;
    }
    if let Some(k) = installed.top_k {
        instance.top_k = k as usize;
    }
    let _ = manager.upsert_instance(instance).await;

    // 活跃策略:仅当没有任何活跃后端时设为活跃(「有后端不抢」)。
    if manager.get_active_instance().is_none() {
        let _ = manager.set_active(BUILTIN_INSTANCE_ID).await;
    }

    Ok(endpoint)
}

/// File size in MB (0 when unreadable) — the companion RAM gate prefers the
/// bytes actually on disk over catalog numbers (imports, quant overrides).
fn metadata_len_mb(p: &Path) -> u64 {
    std::fs::metadata(p)
        .map(|m| m.len() / (1024 * 1024))
        .unwrap_or(0)
}

/// Spawn the installed vision companion on its own port and register the
/// `builtin-vlm-<id>` instance. Mirrors `spawn_builtin_server` with three
/// deliberate differences: its own port (`cfg.vlm_port`), its own instance
/// id, and it NEVER calls set_active — the companion serves the vision tool
/// and chat image-delegation, not chat itself.
async fn spawn_companion_server(
    data_dir: &Path,
    cfg: &BuiltinConfig,
    manager: &LlmBackendInstanceManager,
) -> Result<String, CompanionSkip> {
    if !cfg.vlm_enabled {
        return Err(CompanionSkip::Disabled);
    }
    let mdir = models_dir(data_dir);
    let installed = installed_companion(&mdir).ok_or(CompanionSkip::NotInstalled)?;

    // Marginal RAM gate: GGUF needs weights + mmproj + headroom; RKNN3 runs
    // on NPU DDR (external PCIe = 0 MB host RAM needed; native /dev/rknpu3 = 512 MB).
    const COMPANION_HEADROOM_MB: u64 = 768;
    let need_mb = if installed.manifest.is_rknn3() {
        rknn3_companion_need_mb(
            installed.manifest.device_id.as_deref().or(Some("native")),
            installed.min_ram_mb,
            1024,
        )
    } else {
        let weights_mb = metadata_len_mb(&installed.manifest.model_path(&mdir));
        let mmproj_mb = installed
            .manifest
            .mmproj_path(&mdir)
            .map(|p| metadata_len_mb(&p))
            .unwrap_or(0);
        weights_mb + mmproj_mb + COMPANION_HEADROOM_MB
    };
    let (_total_mb, available_mb) = memory_snapshot_mb();
    if !companion_ram_ok(available_mb, need_mb) {
        tracing::warn!(
            model = %installed.manifest.id,
            available_mb, need_mb,
            "builtin llm: vision companion skipped — not enough RAM for a second server"
        );
        return Err(CompanionSkip::LowRam {
            available_mb,
            need_mb,
        });
    }

    // A healthy listener already on the port: ours and registered →
    // idempotent success; anything else → skip rather than fight for the
    // bind (the main spawn's port-misattribution lesson applies).
    let endpoint = format!("http://127.0.0.1:{}", cfg.vlm_port);
    if health_check(cfg.vlm_port).await {
        let ours = manager.list_instances().iter().any(|i| {
            is_companion_instance_id(&i.id) && i.endpoint.as_deref() == Some(endpoint.as_str())
        });
        if ours {
            return Ok(endpoint);
        }
        return Err(CompanionSkip::PortBusy(cfg.vlm_port));
    }

    let binary = match ensure_runtime_for_format(data_dir, &installed.manifest.format).await {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(error = %e, format = %installed.manifest.format, "builtin llm: vision companion spawn failed (no runtime)");
            return Err(CompanionSkip::Other(format!(
                "runtime unavailable ({}): {e}",
                installed.manifest.format
            )));
        }
    };
    if !installed.manifest.all_required_files_exist(&mdir) {
        return Err(CompanionSkip::NotInstalled);
    }
    let ccfg = build_companion_config(cfg);
    let (model_path, ctx, mmproj, mmproj_attached, rknn3_has_vision, ngl, rknn3) = if installed
        .manifest
        .is_rknn3()
    {
        let Some(rk) = installed.manifest.rknn3_package_paths(&mdir) else {
            return Err(CompanionSkip::NotInstalled);
        };
        let ctx = ccfg.effective_ctx(installed.default_ctx);
        let has_vision = rk.vision.as_ref().is_some_and(|p| p.exists());
        (
            rk.model.clone(),
            ctx,
            None,
            false,
            has_vision,
            None,
            Some(Rknn3LaunchFiles {
                model: rk.model,
                weight: rk.weight,
                tokenizer: rk.tokenizer,
                embed: rk.embed,
                rope: rk.rope,
                vision: rk.vision,
                vision_weight: rk.vision_weight,
                audio: rk.audio,
                device_id: rk.device_id,
                model_alias: installed.display_name.clone(),
                thinking: installed.default_thinking,
                mode: None,
                keep_vision: false,
                decision_temp: None,
            }),
        )
    } else {
        let model_path = installed.manifest.model_path(&mdir);
        if !model_path.exists() {
            return Err(CompanionSkip::NotInstalled);
        }
        let ctx = guarded_ctx(
            &ccfg,
            cfg.vlm_port,
            installed.default_ctx,
            model_def(&installed.manifest.id),
        );
        // Same projector resolution rules as the main spawn.
        let mmproj = match installed.manifest.mmproj_path(&mdir) {
            Some(p) if p.exists() => Some(p),
            Some(p) => {
                tracing::warn!(
                    path = %p.display(),
                    "builtin llm: companion mmproj recorded but file missing — spawning text-only"
                );
                None
            }
            None => None,
        };
        let mmproj_attached = mmproj.is_some();
        // GPU offload sizing with the COMPANION's own scope: its port (reclaim
        // must not count the still-running main server's VRAM as freeing) and
        // the merged cfg (dedicated VLM_NGL/KV overrides applied above).
        let ngl = super::vram::resolve_spawn_ngl_async(super::vram::OwnedNglQuery {
            explicit: ccfg.ngl,
            binary: binary.clone(),
            model_path: model_path.clone(),
            mmproj: mmproj.clone(),
            ctx,
            port: cfg.vlm_port,
            kv_bytes_per_token_f16: model_def(&installed.manifest.id)
                .and_then(|d| d.kv_bytes_per_token),
            kv_const_bytes: model_def(&installed.manifest.id).and_then(|d| d.kv_const_bytes),
            kv_quant: ccfg.kv_quant,
        })
        .await;
        (model_path, ctx, mmproj, mmproj_attached, false, ngl, None)
    };
    let server_cfg = LlamaServerConfig {
        binary,
        model: model_path,
        port: cfg.vlm_port,
        ctx,
        ngl,
        threads: None,
        temperature: installed.temperature,
        top_p: installed.top_p,
        top_k: installed.top_k,
        min_p: installed.min_p,
        repeat_penalty: installed.repeat_penalty,
        kv_quant: ccfg.kv_quant,
        parallel: Some(1),
        mmproj,
        reasoning_budget: super::server::default_reasoning_budget_from_env(),
        cache_reuse: super::server::default_cache_reuse_from_env(),
        batch_size: None,
        ubatch_size: None,
        rknn3,
    };
    let mut proc = match LlamaServerProcess::spawn(&server_cfg) {
        Ok(p) => p,
        Err(e) => return Err(CompanionSkip::Other(format!("companion spawn failed: {e}"))),
    };
    if let Err(e) = proc.wait_healthy(Duration::from_secs(60)).await {
        let _ = proc.stop().await;
        return Err(CompanionSkip::Other(format!("companion unhealthy: {e}")));
    }
    // Same port-misattribution guard as the main spawn.
    if !proc.is_alive() {
        let _ = proc.stop().await;
        return Err(CompanionSkip::PortBusy(cfg.vlm_port));
    }

    // Register — the companion is describe-only: no tool calls, and it is
    // NEVER set active (chat backends are main models; the vision tool and
    // image delegation find it through supports_multimodal).
    let inst_id = companion_instance_id(&installed.manifest.id);
    let mut instance = match manager.get_instance(&inst_id) {
        Some(mut i) => {
            i.endpoint = Some(endpoint.clone());
            i
        }
        None => LlmBackendInstance::new(
            inst_id.clone(),
            installed.display_name.clone(),
            LlmBackendType::LlamaCpp,
        ),
    };
    instance.is_builtin = true;
    instance.name = installed.display_name.clone();
    instance.thinking_is_integral = installed.thinking_is_integral;
    instance.thinking_enabled = installed.default_thinking;
    instance.endpoint = Some(endpoint.clone());
    instance.model = installed.manifest.id.clone();
    instance.capabilities.supports_streaming = true;
    instance.capabilities.supports_tools = false;
    instance.capabilities.supports_thinking = installed.default_thinking;
    instance.capabilities.max_context = effective_spawn_ctx(cfg.vlm_port, ctx).await;
    let multimodal = query_server_modalities_vision(cfg.vlm_port)
        .await
        .unwrap_or(mmproj_attached || rknn3_has_vision);
    instance.capabilities.supports_multimodal = multimodal;
    instance.capabilities.multimodal_source = Some("runtime_api".to_string());
    instance.is_rknn3 = installed.manifest.is_rknn3();
    let _ = manager.upsert_instance(instance).await;

    tracing::info!(
        model = %installed.manifest.id,
        port = cfg.vlm_port,
        "builtin llm: vision companion ready"
    );
    Ok(endpoint)
}

/// Build the effective `BuiltinConfig` for spawning the VLM companion.
///
/// Decouples engine knobs from the main text model so an unset `vlm_ctx`/`vlm_ngl`
/// never inherits a large text `ctx` (e.g. 64K/128K) or `ngl` — leaving them `None`
/// lets `guarded_ctx` and `resolve_spawn_ngl` size the companion safely.
pub(crate) fn build_companion_config(cfg: &BuiltinConfig) -> BuiltinConfig {
    let mut ccfg = cfg.clone();
    ccfg.ctx = cfg.vlm_ctx;
    if let Some(kv) = cfg.vlm_kv_quant {
        ccfg.kv_quant = kv;
    }
    ccfg.ngl = if cfg.vlm_ngl_auto { None } else { cfg.vlm_ngl };
    ccfg
}

/// Idempotent companion bring-up (bootstrap + restart): heal orphan/stale
/// instances, spawn when down. Every failure is a logged skip — the MAIN
/// model's outcome is never affected.
pub(crate) async fn ensure_companion(
    data_dir: &Path,
    cfg: &BuiltinConfig,
    manager: &LlmBackendInstanceManager,
) -> Result<String, CompanionSkip> {
    if !cfg.vlm_enabled {
        return Err(CompanionSkip::Disabled);
    }
    let mdir = models_dir(data_dir);

    // The companion that WOULD run now (first installed vlm entry).
    let chosen = installed_companion(&mdir).map(|m| m.manifest.id.clone());

    // Orphan/stale heal: companion instances whose model is gone — or that
    // name a DIFFERENT vlm than the chosen one (single-companion semantics;
    // a switched-away model would otherwise linger as a dead entry in the
    // include=vlm listing).
    for inst in manager.list_instances() {
        if !is_companion_instance_id(&inst.id) {
            continue;
        }
        let stale = match (&chosen, &inst.model) {
            (Some(c), m) => m != c,
            (None, _) => true,
        } || installed_model_by_id(&mdir, &inst.model)
            .map(|m| !is_installed_vlm(&mdir, &m.manifest.id))
            .unwrap_or(true);
        if stale {
            tracing::info!(instance = %inst.id, "builtin llm: removing stale companion instance");
            let _ = manager.force_remove_instance(&inst.id).await;
        }
    }

    // Idempotent fast path: healthy port + our instance registered.
    if health_check(cfg.vlm_port).await {
        let endpoint = format!("http://127.0.0.1:{}", cfg.vlm_port);
        let ours = manager.list_instances().iter().any(|i| {
            is_companion_instance_id(&i.id) && i.endpoint.as_deref() == Some(endpoint.as_str())
        });
        if ours {
            return Ok(endpoint);
        }
    }

    spawn_companion_server(data_dir, cfg, manager).await
}

/// Spawn the installed decision companion (`role == "decision"`) on
/// `cfg.decision_port` and register `builtin-decision-<id>`.
///
/// Topology A: always runs in its own server process (`--mode decision` for
/// RKNN3, `--ubatch-size <ctx>` for GGUF `llama-server`). Never calls
/// `set_active`.
/// True when an RKNN3 `device_id` names the host SoC's native NPU (`"native"`),
/// normalizing surrounding whitespace and ASCII casing consistently across RAM
/// sizing and `keep_vision` selection.
fn is_rknn3_native_device(device_id: Option<&str>) -> bool {
    device_id.is_some_and(|d| d.trim().eq_ignore_ascii_case("native"))
}

/// Compute host RAM required (in MB) before spawning an RKNN3 companion server.
/// - External PCIe coprocessors (e.g. RK1828) keep weights/KV in card DDR → `0 MB`.
/// - Native `/dev/rknpu3` (e.g. RK3572) allocates dmabuf from host RAM, so honor the
///   catalog/registry `min_ram_mb` when present, falling back to measured defaults.
fn rknn3_companion_need_mb(
    device_id: Option<&str>,
    manifest_min_ram_mb: u64,
    native_fallback_mb: u64,
) -> u64 {
    if !is_rknn3_native_device(device_id) {
        return 0;
    }
    if manifest_min_ram_mb > 0 {
        manifest_min_ram_mb
    } else {
        native_fallback_mb
    }
}

/// Decide whether to pass `--keep-vision on` for an RKNN3 decision companion.
/// - Non-native coprocessors (e.g. PCIe RK1828) keep vision resident in card DDR.
/// - Native RK3572 shares host RAM; with `>= 1800 MB` available, keeping vision
///   resident enables `shared_io=yes` (lower peak RSS: 1,315 MB vs 1,352 MB, and
///   3.3x faster cold image encoding: 376 ms vs 1,233 ms).
fn should_keep_rknn3_decision_vision(
    has_vision: bool,
    device_id: Option<&str>,
    available_mb: u64,
) -> bool {
    if !has_vision {
        return false;
    }
    if !is_rknn3_native_device(device_id) {
        return true;
    }
    available_mb >= 1800
}

async fn spawn_decision_companion_server(
    data_dir: &Path,
    cfg: &BuiltinConfig,
    manager: &LlmBackendInstanceManager,
) -> Result<String, CompanionSkip> {
    if !cfg.decision_enabled {
        return Err(CompanionSkip::Disabled);
    }
    let mdir = models_dir(data_dir);
    let installed = installed_decision_companion(&mdir).ok_or(CompanionSkip::NotInstalled)?;

    const DECISION_HEADROOM_MB: u64 = 512;
    let need_mb = if installed.manifest.is_rknn3() {
        // Default omitted `device_id` to `"native"` matching the launch args below
        // so host-RAM floor guards cannot be bypassed by locally imported packages.
        let effective_device_id = installed.manifest.device_id.as_deref().or(Some("native"));
        rknn3_companion_need_mb(effective_device_id, installed.min_ram_mb, 1280)
    } else {
        let mmproj_mb = installed
            .manifest
            .mmproj_path(&mdir)
            .filter(|p| p.exists())
            .map(|p| metadata_len_mb(&p))
            .unwrap_or(0);
        metadata_len_mb(&installed.manifest.model_path(&mdir)) + mmproj_mb + DECISION_HEADROOM_MB
    };
    let (_total_mb, available_mb) = memory_snapshot_mb();
    if !companion_ram_ok(available_mb, need_mb) {
        tracing::warn!(
            model = %installed.manifest.id,
            available_mb, need_mb,
            "builtin llm: decision companion skipped — not enough RAM"
        );
        return Err(CompanionSkip::LowRam {
            available_mb,
            need_mb,
        });
    }

    let endpoint = format!("http://127.0.0.1:{}", cfg.decision_port);
    if health_check(cfg.decision_port).await {
        let ours = manager.list_instances().iter().any(|i| {
            is_decision_instance_id(&i.id) && i.endpoint.as_deref() == Some(endpoint.as_str())
        });
        if ours {
            return Ok(endpoint);
        }
        return Err(CompanionSkip::PortBusy(cfg.decision_port));
    }

    let binary = match ensure_runtime_for_format(data_dir, &installed.manifest.format).await {
        Ok(b) => b,
        Err(e) => {
            return Err(CompanionSkip::Other(format!(
                "runtime unavailable ({}): {e}",
                installed.manifest.format
            )));
        }
    };
    if !installed.manifest.all_required_files_exist(&mdir) {
        return Err(CompanionSkip::NotInstalled);
    }

    let parallel_slots = if installed.manifest.is_rknn3() {
        1
    } else {
        cfg.decision_parallel.clamp(1, 16)
    };
    let ctx = cfg.decision_ctx.unwrap_or_else(|| {
        if installed.manifest.is_rknn3() {
            installed.default_ctx.max(512) as usize
        } else {
            (installed.default_ctx.max(512) as usize).max(4096 * parallel_slots)
        }
    });
    let (model_path, mmproj, rknn3_has_vision, ngl, ubatch_size, rknn3) =
        if installed.manifest.is_rknn3() {
            let Some(rk) = installed.manifest.rknn3_package_paths(&mdir) else {
                return Err(CompanionSkip::NotInstalled);
            };
            let has_vision = rk.vision.as_ref().is_some_and(|p| p.exists());
            let effective_device_id = rk.device_id.clone().or_else(|| Some("native".to_string()));
            let keep_vision = should_keep_rknn3_decision_vision(
                has_vision,
                effective_device_id.as_deref(),
                available_mb,
            );
            (
                rk.model.clone(),
                None,
                has_vision,
                None,
                None,
                Some(Rknn3LaunchFiles {
                    model: rk.model,
                    weight: rk.weight,
                    tokenizer: rk.tokenizer,
                    embed: rk.embed,
                    rope: rk.rope,
                    vision: rk.vision,
                    vision_weight: rk.vision_weight,
                    audio: rk.audio,
                    device_id: effective_device_id,
                    model_alias: installed.display_name.clone(),
                    thinking: false,
                    mode: Some("decision".to_string()),
                    // Keep vision resident on RK1828 coprocessors and on native RK3572
                    // hosts with >= 1800 MB available RAM (`shared_io=yes` lowers peak RSS
                    // and cuts cold vision encode by 3.3x); fall back to on-demand when tight.
                    keep_vision,
                    decision_temp: installed.temperature,
                }),
            )
        } else {
            let model_path = installed.manifest.model_path(&mdir);
            if !model_path.exists() {
                return Err(CompanionSkip::NotInstalled);
            }
            let mmproj = installed.manifest.mmproj_path(&mdir).filter(|p| p.exists());
            let ngl = super::vram::resolve_spawn_ngl_async(super::vram::OwnedNglQuery {
                explicit: cfg.decision_ngl,
                binary: binary.clone(),
                model_path: model_path.clone(),
                mmproj: mmproj.clone(),
                ctx,
                port: cfg.decision_port,
                kv_bytes_per_token_f16: model_def(&installed.manifest.id)
                    .and_then(|d| d.kv_bytes_per_token),
                kv_const_bytes: model_def(&installed.manifest.id).and_then(|d| d.kv_const_bytes),
                kv_quant: false,
            })
            .await;
            let per_slot_ubatch = (ctx / parallel_slots).clamp(512, 8192);
            (model_path, mmproj, false, ngl, Some(per_slot_ubatch), None)
        };

    let has_vision_files = rknn3_has_vision || mmproj.is_some();
    let server_cfg = LlamaServerConfig {
        binary,
        model: model_path,
        port: cfg.decision_port,
        ctx,
        ngl,
        threads: None,
        temperature: installed.temperature,
        top_p: installed.top_p,
        top_k: installed.top_k,
        min_p: installed.min_p,
        repeat_penalty: installed.repeat_penalty,
        kv_quant: false,
        parallel: Some(parallel_slots),
        mmproj,
        reasoning_budget: None,
        cache_reuse: None,
        batch_size: ubatch_size,
        ubatch_size,
        rknn3,
    };
    let mut proc = match LlamaServerProcess::spawn(&server_cfg) {
        Ok(p) => p,
        Err(e) => return Err(CompanionSkip::Other(format!("decision spawn failed: {e}"))),
    };
    if let Err(e) = proc.wait_healthy(Duration::from_secs(60)).await {
        let _ = proc.stop().await;
        return Err(CompanionSkip::Other(format!("decision unhealthy: {e}")));
    }
    if !proc.is_alive() {
        let _ = proc.stop().await;
        return Err(CompanionSkip::PortBusy(cfg.decision_port));
    }

    // Probe GET /v1/models (NOT /props) for decision modalities, and query
    // live `/props` n_ctx (falling back to requested spawn `ctx`) so status
    // reports the actual runtime context window instead of `n_ctx_train`.
    let effective_ctx = effective_spawn_ctx(cfg.decision_port, ctx).await;
    let probed = neomind_agent::llm_backends::probe_decision_capabilities(&endpoint, None).await;
    let inferred_primitives = {
        let by_id =
            neomind_core::decision::infer_decision_primitives_for_model(&installed.manifest.id);
        if by_id.len() > neomind_core::decision::CORE_DECISION_PRIMITIVES.len() {
            by_id
        } else {
            neomind_core::decision::infer_decision_primitives_for_model(&installed.display_name)
        }
    };
    let decision_cap = match probed {
        Some(c) => {
            let primitives =
                if c.primitives.len() > neomind_core::decision::CORE_DECISION_PRIMITIVES.len() {
                    c.primitives
                } else {
                    inferred_primitives
                };
            neomind_storage::llm_backends::DecisionCapabilities {
                decision_only: c.decision_only,
                supports_vision: c.supports_vision || has_vision_files,
                max_ctx: Some(effective_ctx),
                primitives,
            }
        }
        None => neomind_storage::llm_backends::DecisionCapabilities {
            decision_only: true,
            supports_vision: has_vision_files,
            max_ctx: Some(effective_ctx),
            primitives: inferred_primitives,
        },
    };

    let inst_id = decision_instance_id(&installed.manifest.id);
    let mut instance = match manager.get_instance(&inst_id) {
        Some(mut i) => {
            i.endpoint = Some(endpoint.clone());
            i
        }
        None => LlmBackendInstance::new(
            inst_id.clone(),
            installed.display_name.clone(),
            LlmBackendType::LlamaCpp,
        ),
    };
    instance.is_builtin = true;
    instance.name = installed.display_name.clone();
    instance.thinking_is_integral = false;
    instance.thinking_enabled = false;
    instance.endpoint = Some(endpoint.clone());
    instance.model = installed.manifest.id.clone();
    instance.capabilities.supports_streaming = false;
    instance.capabilities.supports_tools = false;
    instance.capabilities.supports_thinking = false;
    instance.capabilities.supports_multimodal = decision_cap.supports_vision;
    instance.capabilities.multimodal_source = Some("runtime_api".to_string());
    instance.capabilities.max_context = effective_ctx;
    instance.capabilities.decision = Some(decision_cap);
    instance.is_rknn3 = installed.manifest.is_rknn3();
    let _ = manager.upsert_instance(instance).await;

    tracing::info!(
        model = %installed.manifest.id,
        port = cfg.decision_port,
        "builtin llm: decision companion ready"
    );
    Ok(endpoint)
}

/// Remove all persisted `builtin-decision-*` (and optionally `builtin-vlm-*`)
/// companion instances from `LlmBackendInstanceManager`, clearing cached
/// runtimes and shared `DecisionGateway` entries so stopped/disabled engines
/// never leave ghost instances behind.
pub(crate) async fn prune_builtin_companion_instances(
    manager: &LlmBackendInstanceManager,
    include_vlm: bool,
) {
    let stale_ids: Vec<String> = manager
        .list_instances()
        .into_iter()
        .filter(|i| {
            is_decision_instance_id(&i.id) || (include_vlm && is_companion_instance_id(&i.id))
        })
        .map(|i| i.id)
        .collect();
    for stale_id in stale_ids {
        tracing::info!(instance = %stale_id, "builtin llm: pruning inactive/stopped companion instance");
        let _ = manager.force_remove_instance(&stale_id).await;
    }
}

/// Idempotent decision companion bring-up (mirrors `ensure_companion`).
pub(crate) async fn ensure_decision_companion(
    data_dir: &Path,
    cfg: &BuiltinConfig,
    manager: &LlmBackendInstanceManager,
) -> Result<String, CompanionSkip> {
    let mdir = models_dir(data_dir);
    let chosen = if cfg.decision_enabled && !cfg.stopped {
        installed_decision_companion(&mdir).map(|m| m.manifest.id.clone())
    } else {
        None
    };

    // Always prune stale `builtin-decision-*` entries BEFORE returning
    // Disabled/NotInstalled so disabling via env, stopping, or deleting files
    // never leaves orphaned dead instances registered in the manager.
    for inst in manager.list_instances() {
        if !is_decision_instance_id(&inst.id) {
            continue;
        }
        let stale = match (&chosen, &inst.model) {
            (Some(c), m) => m != c,
            (None, _) => true,
        } || installed_model_by_id(&mdir, &inst.model)
            .map(|m| !is_installed_decision(&mdir, &m.manifest.id))
            .unwrap_or(true);
        if stale {
            tracing::info!(instance = %inst.id, "builtin llm: removing stale decision instance");
            let _ = manager.force_remove_instance(&inst.id).await;
        }
    }

    if !cfg.decision_enabled || cfg.stopped {
        return Err(CompanionSkip::Disabled);
    }
    if chosen.is_none() {
        return Err(CompanionSkip::NotInstalled);
    }

    if health_check(cfg.decision_port).await {
        let endpoint = format!("http://127.0.0.1:{}", cfg.decision_port);
        let ours = manager.list_instances().iter().any(|i| {
            is_decision_instance_id(&i.id) && i.endpoint.as_deref() == Some(endpoint.as_str())
        });
        if ours {
            return Ok(endpoint);
        }
    }

    spawn_decision_companion_server(data_dir, cfg, manager).await
}

/// Parse listening socket inodes from Linux `/proc/net/tcp` or `/proc/net/tcp6`
/// where state is `0A` (`TCP_LISTEN`), local hex port matches `port`, and `inode > 0`.
#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
fn parse_proc_net_tcp_listening_inodes(
    contents: &str,
    port: u16,
) -> std::collections::HashSet<u64> {
    let mut inodes = std::collections::HashSet::new();
    for line in contents.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 10 {
            continue;
        }
        // State 0x0A = TCP_LISTEN
        if !cols[3].eq_ignore_ascii_case("0A") {
            continue;
        }
        let Some((_, hex_port)) = cols[1].rsplit_once(':') else {
            continue;
        };
        let Ok(parsed_port) = u16::from_str_radix(hex_port, 16) else {
            continue;
        };
        if parsed_port != port {
            continue;
        }
        if let Ok(inode) = cols[9].parse::<u64>()
            && inode > 0
        {
            inodes.insert(inode);
        }
    }
    inodes
}

/// Strictly parse `lsof -ti ...` stdout where every non-empty line must be a
/// single integer PID. Multi-column output (such as BusyBox `lsof`, which
/// ignores `-ti` and prints `pid\tcmd\tfd\tpath`) is rejected as a whole so we
/// never pass an FD number (`0`, `1`), PID 1, or our own PID to `kill`.
#[cfg_attr(not(any(test, all(unix, not(target_os = "linux")))), allow(dead_code))]
fn parse_lsof_pid_lines(stdout: &str, self_pid: u32) -> Vec<u32> {
    let mut pids = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for raw_line in stdout.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(pid) = trimmed.parse::<u32>() else {
            tracing::warn!(
                line = trimmed,
                "builtin llm: ignoring malformed lsof output line — refusing to kill arbitrary tokens"
            );
            return Vec::new();
        };
        if pid <= 1 || pid == self_pid {
            continue;
        }
        if seen.insert(pid) {
            pids.push(pid);
        }
    }
    pids
}

/// Find PIDs on Linux holding any listening socket inode from `/proc/net/tcp{,6}`
/// by scanning `/proc/<pid>/fd/* -> socket:[<inode>]`, avoiding external `lsof`/`fuser`.
#[cfg(target_os = "linux")]
fn linux_listening_pids_on_port(port: u16, self_pid: u32) -> Vec<u32> {
    let mut inodes = std::collections::HashSet::new();
    for path in ["/proc/net/tcp", "/proc/net/tcp6"] {
        if let Ok(text) = std::fs::read_to_string(path) {
            inodes.extend(parse_proc_net_tcp_listening_inodes(&text, port));
        }
    }
    if inodes.is_empty() {
        return Vec::new();
    }

    let mut pids = Vec::new();
    let Ok(proc_entries) = std::fs::read_dir("/proc") else {
        return pids;
    };
    for entry in proc_entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if pid <= 1 || pid == self_pid {
            continue;
        }
        let fd_dir = entry.path().join("fd");
        let Ok(fds) = std::fs::read_dir(&fd_dir) else {
            continue;
        };
        for fd in fds.flatten() {
            let Ok(target) = std::fs::read_link(fd.path()) else {
                continue;
            };
            let Some(target_str) = target.to_str() else {
                continue;
            };
            if let Some(rest) = target_str
                .strip_prefix("socket:[")
                .and_then(|s| s.strip_suffix(']'))
                && let Ok(inode) = rest.parse::<u64>()
                && inodes.contains(&inode)
            {
                pids.push(pid);
                break;
            }
        }
    }
    pids
}

/// Return PIDs (excluding `self_pid` and PID 1) currently listening on `port`.
fn list_listening_pids_on_port(port: u16) -> Vec<u32> {
    #[cfg(target_os = "linux")]
    {
        linux_listening_pids_on_port(port, std::process::id())
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        use std::process::Command;
        if let Ok(out) = Command::new("lsof")
            .arg("-ti")
            .arg(format!("tcp:{}", port))
            .arg("-sTCP:LISTEN")
            .output()
            && out.status.success()
            && let Ok(stdout) = String::from_utf8(out.stdout)
        {
            return parse_lsof_pid_lines(&stdout, std::process::id());
        }
        Vec::new()
    }
    #[cfg(not(unix))]
    {
        let _ = port;
        Vec::new()
    }
}

fn send_signal_pid(pid: u32, force: bool) {
    #[cfg(unix)]
    {
        use std::process::Command;
        let mut cmd = Command::new("kill");
        if force {
            cmd.arg("-9");
        }
        let _ = cmd.arg(pid.to_string()).status();
    }
    #[cfg(not(unix))]
    {
        let _ = (pid, force);
    }
}

fn pid_is_alive(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        use std::process::Command;
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn port_is_free_local(port: u16) -> bool {
    std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).is_ok()
}

/// Best-effort kill of whatever process listens on `port` (unix only).
///
/// Used to free a wedged llama-server/rkllm-server port before a fresh spawn.
/// Stops any tracked child process in `LLAMA_SERVERS` first, then inspects
/// `/proc/net/tcp{,6}` + `/proc/<pid>/fd` on Linux (so BusyBox `lsof` can never
/// dump multi-column FD lines) or strictly validated `lsof -ti` on other Unix.
pub(crate) fn kill_process_on_port(port: u16) {
    super::server::stop_llama_server_on_port(port);

    for pid in list_listening_pids_on_port(port) {
        tracing::info!(pid, port, "builtin llm: killing process on port");
        send_signal_pid(pid, false);
    }
}

/// Stop only the managed server (and any stray listener) bound to `port`,
/// leaving servers on all other ports untouched.
async fn stop_single_port(port: u16) {
    crate::builtin_llm::server::stop_llama_server_on_port_and_wait(port, Duration::from_secs(5))
        .await;
    if health_check(port).await {
        kill_process_on_port(port);
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

/// True when `model_id` is the active decision companion that currently owns
/// `decision_port` (so deleting it should stop the port, while deleting an
/// inactive secondary decision model must leave the running companion alive).
fn is_active_decision_model(mdir: &Path, model_id: &str) -> bool {
    installed_decision_companion(mdir).is_some_and(|m| m.manifest.id == model_id)
}

/// Stop all managed llama/rkllm child processes, signal any remaining listeners
/// on `ports` (e.g. main + companion), and wait up to 6s (escalating to `SIGKILL`
/// after 3s) for both PIDs and local sockets to be released before spawning.
async fn stop_and_wait_ports(ports: &[u16]) {
    crate::builtin_llm::server::stop_all_llama_servers_and_wait(Duration::from_secs(5)).await;

    let mut unique_ports = Vec::new();
    for &port in ports {
        if port != 0 && !unique_ports.contains(&port) {
            unique_ports.push(port);
        }
    }

    let mut killed_pids = Vec::new();
    for &port in &unique_ports {
        for pid in list_listening_pids_on_port(port) {
            tracing::info!(pid, port, "builtin llm: killing process on port");
            send_signal_pid(pid, false);
            if !killed_pids.contains(&pid) {
                killed_pids.push(pid);
            }
        }
    }

    let started = std::time::Instant::now();
    let mut escalated = false;
    loop {
        let all_pids_gone = killed_pids.iter().all(|&pid| !pid_is_alive(pid));
        let all_ports_free = unique_ports.iter().all(|&port| port_is_free_local(port));
        if all_pids_gone && all_ports_free {
            break;
        }
        let elapsed = started.elapsed();
        if elapsed >= Duration::from_secs(6) {
            tracing::warn!(
                ports = ?unique_ports,
                ?killed_pids,
                "builtin llm: timed out waiting for old server processes/ports to clear"
            );
            break;
        }
        if elapsed >= Duration::from_secs(3) && !escalated {
            for &pid in &killed_pids {
                if pid_is_alive(pid) {
                    tracing::warn!(pid, "builtin llm: escalating lingering process to SIGKILL");
                    send_signal_pid(pid, true);
                }
            }
            for &port in &unique_ports {
                for pid in list_listening_pids_on_port(port) {
                    tracing::warn!(
                        pid,
                        port,
                        "builtin llm: escalating lingering port listener to SIGKILL"
                    );
                    send_signal_pid(pid, true);
                    if !killed_pids.contains(&pid) {
                        killed_pids.push(pid);
                    }
                }
            }
            escalated = true;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    // Brief settle so kernel NPU/GPU device handles and transfer proxies finish
    // tearing down closed sockets before the replacement binds.
    tokio::time::sleep(Duration::from_millis(500)).await;
}

fn is_transient_startup_exit(err: &str) -> bool {
    err.contains("exited during startup")
}

// ---------------------------------------------------------------------------
// Delete
// ---------------------------------------------------------------------------

/// DELETE /api/builtin-llm/model
#[utoipa::path(
    delete,
    path = "/api/builtin-llm/model",
    tag = "builtin-llm",
    responses(
        (status = 200, description = "Bundled model files deleted"),
    )
)]
pub async fn delete_model_handler(
    State(state): State<crate::server::types::ServerState>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
    Query(params): Query<HashMap<String, String>>,
) -> HandlerResult<serde_json::Value> {
    require_admin(user.as_deref())?;
    if super::runtime_manager::upgrade_active() {
        return Err(ErrorResponse::conflict(
            "cannot delete a model while a runtime upgrade is in progress",
        ));
    }
    if model_download_active() {
        return Err(ErrorResponse::conflict(
            "cannot delete a model while a model download is in progress",
        ));
    }
    let _engine_change = super::config::ENGINE_CHANGE_LOCK.lock().await;
    let cfg = BuiltinConfig::from_env();
    let mdir = models_dir(&state.data_dir);

    // `?model=<id>`: delete THAT model. Absent = the legacy contract —
    // delete the active MAIN model (what the shipped UI does today; keeping
    // it byte-compatible for every existing caller).
    let model_id = match params.get("model") {
        Some(m) => {
            let m = m.trim().to_string();
            if m.is_empty() {
                return Err(ErrorResponse::bad_request("model must not be empty"));
            }
            if !installed_model_ids(&mdir).contains(&m) {
                return Err(ErrorResponse::bad_request(format!(
                    "model '{m}' is not installed (installed: {})",
                    installed_model_ids(&mdir).join(", ")
                )));
            }
            m
        }
        None => installed_model(&mdir)
            .map(|(_, m)| m.id)
            .unwrap_or_else(|| BUILTIN_MODEL_ID.to_string()),
    };

    // Companion target: stop ITS port + drop ITS instance; the main model,
    // its instance and the main port are untouched.
    if is_installed_vlm(&mdir, &model_id) {
        if health_check(cfg.vlm_port).await {
            tracing::info!(
                port = cfg.vlm_port,
                "builtin llm: stopping vision companion for delete"
            );
            stop_single_port(cfg.vlm_port).await;
        }
        if let Ok(manager) = get_instance_manager() {
            let id = companion_instance_id(&model_id);
            if manager.get_instance(&id).is_some()
                && let Err(e) = manager.force_remove_instance(&id).await
            {
                return Err(ErrorResponse::internal(format!(
                    "Failed to remove companion instance: {e}"
                )));
            }
        }
        let model_dir = mdir.join(&model_id);
        let deleted = match std::fs::remove_dir_all(&model_dir) {
            Ok(_) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => {
                tracing::warn!(error = %e, path = %model_dir.display(), "builtin llm: failed to remove companion dir");
                false
            }
        };
        return ok(json!({ "deleted": deleted, "model_id": model_id, "companion": true }));
    }

    if is_installed_decision(&mdir, &model_id) {
        let is_active_dec = is_active_decision_model(&mdir, &model_id);
        if is_active_dec {
            // Stop unconditionally (not gated on health_check) so a still-loading
            // or wedged child bound for cfg.decision_port cannot survive delete
            // as a zombie that causes PortBusy on subsequent hot-replug.
            tracing::info!(
                port = cfg.decision_port,
                model = %model_id,
                "builtin llm: stopping active decision companion for delete"
            );
            stop_single_port(cfg.decision_port).await;
        }
        if let Ok(manager) = get_instance_manager() {
            if is_active_dec {
                // Prune every builtin-decision-* instance (not just `model_id`) so
                // previously stopped/switched legacy decision entries cannot linger
                // in LlmBackendInstanceManager after the active companion is deleted.
                let stale_ids: Vec<String> = manager
                    .list_instances()
                    .into_iter()
                    .filter(|i| is_decision_instance_id(&i.id))
                    .map(|i| i.id)
                    .collect();
                for stale_id in stale_ids {
                    if let Err(e) = manager.force_remove_instance(&stale_id).await {
                        return Err(ErrorResponse::internal(format!(
                            "Failed to remove decision companion instance '{stale_id}': {e}"
                        )));
                    }
                }
            } else {
                let id = decision_instance_id(&model_id);
                if manager.get_instance(&id).is_some()
                    && let Err(e) = manager.force_remove_instance(&id).await
                {
                    return Err(ErrorResponse::internal(format!(
                        "Failed to remove decision companion instance: {e}"
                    )));
                }
            }
        }
        let model_dir = mdir.join(&model_id);
        let deleted = match std::fs::remove_dir_all(&model_dir) {
            Ok(_) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => {
                tracing::warn!(error = %e, path = %model_dir.display(), "builtin llm: failed to remove decision companion dir");
                false
            }
        };
        if deleted {
            let has_remaining_decision = installed_model_ids(&mdir)
                .into_iter()
                .any(|id| is_installed_decision(&mdir, &id));
            if !has_remaining_decision {
                clear_active_decision(&mdir);
            } else if is_active_dec {
                // Deleting the active decision model must not let the background
                // watchdog silently revive an unselected leftover decision model
                // on disk; keep decision inactive until the user switches/installs.
                disable_active_decision(&mdir);
            }
        }
        return ok(
            json!({ "deleted": deleted, "model_id": model_id, "companion": true, "role": "decision" }),
        );
    }

    // Multi-model coexistence: only stop the main llama-server and remove the
    // shared `builtin` backend instance when deleting the ACTIVE main model (or
    // the last remaining main model). Deleting an inactive secondary main model
    // must leave the currently active server and backend instance running.
    let active_main_id = read_active_model(&mdir);
    let main_installed: Vec<String> = installed_model_ids(&mdir)
        .into_iter()
        .filter(|id| !is_installed_vlm(&mdir, id) && !is_installed_decision(&mdir, id))
        .collect();
    let is_active_main = active_main_id.as_deref() == Some(model_id.as_str())
        || (active_main_id.is_none()
            && installed_model(&mdir).is_some_and(|(_, m)| m.id == model_id))
        || (main_installed.len() <= 1 && main_installed.iter().any(|id| id == &model_id));

    if is_active_main {
        // Stop the server first (tracked handle + best-effort orphan kill).
        if health_check(cfg.port).await {
            tracing::info!(
                port = cfg.port,
                "builtin llm: stopping server for active model delete"
            );
            stop_single_port(cfg.port).await;
        }

        // Drop the manager instance so state stays consistent (a stale builtin
        // instance pointing at a deleted model would break the next download's
        // bootstrap bring-up, and activate would reference a dead model).
        // force_remove: the builtin is usually the ACTIVE backend, which plain
        // remove_instance refuses to delete — the previously swallowed failure
        // left an orphan instance listed (and selectable) in the chat picker
        // forever. Fail loudly BEFORE the files go: files deleted + instance
        // stuck is exactly the inconsistent state this prevents.
        if let Ok(manager) = get_instance_manager()
            && manager.get_instance(BUILTIN_INSTANCE_ID).is_some()
            && let Err(e) = manager.force_remove_instance(BUILTIN_INSTANCE_ID).await
        {
            tracing::error!(error = %e, "builtin llm: failed to remove backend instance");
            return Err(ErrorResponse::internal(format!(
                "Failed to remove builtin backend instance: {e}"
            )));
        }
    }

    let model_dir = mdir.join(&model_id);
    let deleted = match std::fs::remove_dir_all(&model_dir) {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            tracing::warn!(error = %e, path = %model_dir.display(), "builtin llm: failed to remove model dir");
            false
        }
    };

    if deleted {
        tracing::info!("builtin llm: model deleted");
        // Multi-model coexistence: the deleted model must not stay the
        // active pointer — clear it; installed_model's scan fallback picks
        // the remaining model (if any) on the next bootstrap.
        if read_active_model(&mdir).as_deref() == Some(model_id.as_str()) {
            clear_active_model(&mdir);
        }
    }

    ok(json!({ "deleted": deleted, "model_id": model_id }))
}

// ---------------------------------------------------------------------------
// Restart
// ---------------------------------------------------------------------------

/// POST /api/builtin-llm/restart
///
/// Because bootstrap drops the process handle, a true "kill a healthy server
/// and start a new one" is not possible — this endpoint therefore guarantees
/// the *end state*: a running, healthy builtin server. If the server is
/// already healthy it reports `already_running` and does nothing (never
/// destroys a working server). If it is down/wedged, it frees the port
/// (best-effort) and spawns a fresh one.
#[utoipa::path(
    post,
    path = "/api/builtin-llm/restart",
    tag = "builtin-llm",
    responses(
        (status = 200, description = "llama.cpp server restarted"),
    )
)]
pub async fn restart_handler(
    State(state): State<crate::server::types::ServerState>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
    Query(params): Query<HashMap<String, String>>,
) -> HandlerResult<serde_json::Value> {
    require_admin(user.as_deref())?;
    let _engine_change = super::config::ENGINE_CHANGE_LOCK.lock().await;
    // Optional model switch (?model=<id>): multi-model coexistence — model
    // files stay on disk, switching is pointer + respawn, never a
    // re-download. Validated against the downloaded set; unknown/missing →
    // 400 pointing at the download flow.
    let mdir_switch = models_dir(&state.data_dir);
    if params.contains_key("model") && params.contains_key("decision_model") {
        return Err(ErrorResponse::bad_request(
            "cannot specify both 'model' and 'decision_model' in one restart request",
        ));
    }
    let requested_decision_model: Option<String> = match params.get("decision_model") {
        Some(want) => {
            let want = want.trim().to_string();
            if want.is_empty() {
                return Err(ErrorResponse::bad_request(
                    "decision_model must not be empty",
                ));
            }
            if !installed_model_ids(&mdir_switch).contains(&want) {
                return Err(ErrorResponse::bad_request(format!(
                    "decision model '{want}' is not downloaded — download it first (installed: {})",
                    installed_model_ids(&mdir_switch).join(", ")
                )));
            }
            if !is_installed_decision(&mdir_switch, &want) {
                return Err(ErrorResponse::bad_request(format!(
                    "model '{want}' is not a decision companion"
                )));
            }
            Some(want)
        }
        None => None,
    };
    let model_change_requested = match params.get("model") {
        Some(want) => {
            let want = want.trim().to_string();
            if want.is_empty() {
                return Err(ErrorResponse::bad_request("model must not be empty"));
            }
            if !installed_model_ids(&mdir_switch).contains(&want) {
                return Err(ErrorResponse::bad_request(format!(
                    "model '{want}' is not downloaded — download it first (installed: {})",
                    installed_model_ids(&mdir_switch).join(", ")
                )));
            }
            if is_installed_vlm(&mdir_switch, &want) {
                return Err(ErrorResponse::bad_request(
                    "a vision companion cannot be selected as the main model",
                ));
            }
            if is_installed_decision(&mdir_switch, &want) {
                return Err(ErrorResponse::bad_request(
                    "a decision companion cannot be selected as the main model",
                ));
            }

            read_active_model(&mdir_switch).as_deref() != Some(want.as_str())
        }
        None => false,
    };

    // Optional ctx override (?ctx=N): validated and persisted for future
    // bootstraps. Invalid values return before any settings are saved.
    let mut cfg = BuiltinConfig::from_env();
    // API-owned engine knobs are persisted beside the models so a service
    // restart cannot silently revert them (ctx 32768 -> 8192 on 2026-10-30).
    let overrides_path = state.data_dir.join("builtin_engine.json");
    let mut overrides = super::config::EngineOverrides::try_load(&overrides_path)
        .map_err(|e| ErrorResponse::internal(format!("read engine overrides: {e}")))?;
    overrides.apply_to(&mut cfg);
    // restart doubles as START: a deliberate stop only holds until someone
    // restarts. Clear the flag BEFORE any early return so the persisted
    // state never says stopped while a server is actually running. The
    // engine-change flag is OR-ed in later (after its declaration) to force
    // a full — not companion-only — restart so the main comes back.
    let restarting_from_stop = cfg.stopped;
    if restarting_from_stop {
        cfg.stopped = false;
        overrides.stopped = false;
    }
    let mut overrides_dirty = restarting_from_stop;
    // The installed model's own default — used to give `?ctx=<default>` a
    // "reset to default" meaning (clears the override instead of pinning it).
    let model_default_ctx: Option<u32> = params
        .get("model")
        .and_then(|id| {
            model_def(id.trim())
                .map(|d| d.default_ctx)
                .or_else(|| catalog_only_def(&mdir_switch, id.trim()).map(|d| d.default_ctx))
        })
        .or_else(|| installed_model(&mdir_switch).map(|(d, _)| d.default_ctx));
    if let Some(ctx_str) = params.get("ctx") {
        match ctx_str.trim().parse::<usize>() {
            Ok(n) if (1024..=1_048_576).contains(&n) => {
                if model_default_ctx == Some(n as u32) {
                    // Requested == the model default → clear any override.

                    cfg.ctx = None;
                    overrides.ctx = None;
                    overrides.ctx_default = true;
                    overrides_dirty = true;
                } else {
                    cfg.ctx = Some(n);
                    overrides.ctx = Some(n);
                    overrides.ctx_default = false;
                    overrides_dirty = true;
                }
            }
            _ => {
                return Err(ErrorResponse::bad_request(
                    "invalid ctx (expected 1024..=1048576)",
                ));
            }
        }
    }
    let decision_only_requested = requested_decision_model.is_some()
        || params.get("decision_only").is_some_and(|v| {
            matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
        });
    if decision_only_requested && !cfg.decision_enabled {
        return Err(ErrorResponse::bad_request(
            "builtin decision companion disabled (NEOMIND_BUILTIN_DECISION=off)",
        ));
    }
    if !decision_only_requested && !cfg.enabled {
        return Err(ErrorResponse::bad_request(
            "builtin LLM disabled (NEOMIND_BUILTIN_LLM=off)",
        ));
    }
    // Mutual exclusion with the runtime upgrade (completes the pair with
    // download_handler's guard): a mid-upgrade restart would race the
    // upgrade's own stop/respawn step.
    if super::runtime_manager::upgrade_active() {
        return Err(ErrorResponse::conflict(
            "a llama.cpp runtime upgrade is in flight — retry after it finishes",
        ));
    }

    // A healthy server is normally left alone — EXCEPT when a ctx override
    // was requested that differs from the running server's actual n_ctx:
    // applying a new context requires a respawn.
    // Optional engine knobs (?parallel=N, ?kv=q8_0|f16) are persisted with
    // the context setting. parallel=0 omits `--parallel`
    // entirely (upstream default: 4 slots, unified KV); kv=f16 disables
    // the q8_0 KV + flash-attention default.
    let mut engine_change_requested = restarting_from_stop;
    let mut explicit_main_knob = model_change_requested || params.contains_key("ctx");
    if let Some(p_str) = params.get("parallel") {
        match p_str.trim().parse::<usize>() {
            Ok(0) => {
                engine_change_requested |= cfg.parallel.is_some();
                explicit_main_knob |= cfg.parallel.is_some();

                cfg.parallel = None;
                overrides.parallel = Some(0);
                overrides_dirty = true;
            }
            Ok(n) if (1..=16).contains(&n) => {
                engine_change_requested |= cfg.parallel != Some(n);
                explicit_main_knob |= cfg.parallel != Some(n);

                cfg.parallel = Some(n);
                overrides.parallel = Some(n);
                overrides_dirty = true;
            }
            _ => {
                return Err(ErrorResponse::bad_request(
                    "invalid parallel (expected 0..=16; 0 = upstream default)",
                ));
            }
        }
    }
    if let Some(kv_str) = params.get("kv") {
        match kv_str.trim().to_ascii_lowercase().as_str() {
            "q8_0" | "q8" => {
                engine_change_requested |= !cfg.kv_quant;
                explicit_main_knob |= !cfg.kv_quant;

                cfg.kv_quant = true;
                overrides.kv_quant = Some(true);
                overrides_dirty = true;
            }
            "f16" | "off" => {
                engine_change_requested |= cfg.kv_quant;
                explicit_main_knob |= cfg.kv_quant;

                cfg.kv_quant = false;
                overrides.kv_quant = Some(false);
                overrides_dirty = true;
            }
            _ => {
                return Err(ErrorResponse::bad_request("invalid kv (expected q8_0|f16)"));
            }
        }
    }

    // Optional GPU offload pin (?ngl=N or ?ngl=auto). `auto` clears the pin
    // so the VRAM planner sizes the offload; N passes an explicit -ngl.
    if let Some(v) = params.get("ngl") {
        let v = v.trim();
        if v.eq_ignore_ascii_case("auto") || v.is_empty() {
            engine_change_requested = true;
            explicit_main_knob = true;

            cfg.ngl = None;
            overrides.ngl = None;
            overrides.ngl_auto = true;
            overrides_dirty = true;
        } else {
            match v.parse::<u16>() {
                Ok(n) => {
                    engine_change_requested |= cfg.ngl != Some(n);
                    explicit_main_knob |= cfg.ngl != Some(n);

                    cfg.ngl = Some(n);
                    overrides.ngl = Some(n);
                    overrides.ngl_auto = false;
                    overrides_dirty = true;
                }
                Err(_) => {
                    return Err(ErrorResponse::bad_request(
                        "invalid ngl (expected 0..=65535 or auto)",
                    ));
                }
            }
        }
    }

    // Companion-only engine knobs (?vlm_ctx= / ?vlm_kv=): persisted the
    // same env-backed way; a change respawns ONLY the companion below —
    // the main server must not bounce because a describe-model knob moved.
    let mut vlm_change_requested = false;
    if let Some(v) = params.get("vlm_ctx") {
        match v.trim().parse::<usize>() {
            Ok(n) if (1024..=1_048_576).contains(&n) => {
                vlm_change_requested |= cfg.vlm_ctx != Some(n);

                cfg.vlm_ctx = Some(n);
                overrides.vlm_ctx = Some(n);
                overrides_dirty = true;
            }
            _ => {
                return Err(ErrorResponse::bad_request(
                    "invalid vlm_ctx (expected 1024..=1048576)",
                ));
            }
        }
    }
    if let Some(kv_str) = params.get("vlm_kv") {
        match kv_str.trim().to_ascii_lowercase().as_str() {
            "q8_0" | "q8" => {
                vlm_change_requested |= cfg.vlm_kv_quant != Some(true);

                cfg.vlm_kv_quant = Some(true);
                overrides.vlm_kv_quant = Some(true);
                overrides_dirty = true;
            }
            "f16" | "off" => {
                vlm_change_requested |= cfg.vlm_kv_quant != Some(false);

                cfg.vlm_kv_quant = Some(false);
                overrides.vlm_kv_quant = Some(false);
                overrides_dirty = true;
            }
            _ => {
                return Err(ErrorResponse::bad_request(
                    "invalid vlm_kv (expected q8_0|f16)",
                ));
            }
        }
    }

    // Companion GPU-layer override (?vlm_ngl=N | auto).
    if let Some(v) = params.get("vlm_ngl") {
        let v = v.trim();
        if v.eq_ignore_ascii_case("auto") || v.is_empty() {
            vlm_change_requested = true;

            cfg.vlm_ngl = None;
            cfg.vlm_ngl_auto = true;
            overrides.vlm_ngl = None;
            overrides.vlm_ngl_auto = true;
            overrides_dirty = true;
        } else {
            match v.parse::<u16>() {
                Ok(n) => {
                    vlm_change_requested |= cfg.vlm_ngl != Some(n);

                    cfg.vlm_ngl = Some(n);
                    cfg.vlm_ngl_auto = false;
                    overrides.vlm_ngl = Some(n);
                    overrides.vlm_ngl_auto = false;
                    overrides_dirty = true;
                }
                Err(_) => {
                    return Err(ErrorResponse::bad_request(
                        "invalid vlm_ngl (expected 0..=65535 or auto)",
                    ));
                }
            }
        }
    }

    if overrides_dirty {
        overrides
            .save(&overrides_path)
            .map_err(|e| ErrorResponse::internal(format!("persist engine overrides: {e}")))?;
    }
    // Only publish the model choice after every knob has validated and saved.
    if model_change_requested && let Some(want) = params.get("model") {
        write_active_model(&mdir_switch, want.trim());
        if read_active_model(&mdir_switch).as_deref() != Some(want.trim()) {
            return Err(ErrorResponse::internal("failed to persist active model"));
        }
    }

    let main_settings_changed = if decision_only_requested && !explicit_main_knob {
        false
    } else {
        engine_change_requested || model_change_requested
    };
    let scope = restart_scope(
        &cfg,
        params.get("ctx").and_then(|v| v.trim().parse().ok()),
        main_settings_changed,
        vlm_change_requested,
        decision_only_requested,
    )
    .await;

    // Decision companion restart alone: bounce ONLY cfg.decision_port — works
    // whether the main builtin model is healthy or absent (cloud main model).
    if scope == RestartScope::DecisionOnly {
        let manager = get_manager()?;
        let prev_active_decision = read_active_decision_pointer(&mdir_switch);
        if let Some(ref want) = requested_decision_model {
            write_active_decision(&mdir_switch, want);
        }
        stop_single_port(cfg.decision_port).await;
        match ensure_decision_companion(&state.data_dir, &cfg, &manager).await {
            Ok(ep) => {
                return ok(json!({
                    "restarted": true,
                    "already_running": false,
                    "decision_endpoint": ep,
                    "decision_only": true,
                    "decision_restarted": true,
                    "decision_model": requested_decision_model,
                }));
            }
            Err(skip) => {
                if requested_decision_model.is_some() {
                    restore_active_decision_pointer(&mdir_switch, &prev_active_decision);
                    if prev_active_decision != ActiveDecisionPointer::Disabled {
                        let _ = ensure_decision_companion(&state.data_dir, &cfg, &manager).await;
                    }
                }
                return match skip {
                    CompanionSkip::NotInstalled => Err(ErrorResponse::not_found(
                        "decision companion restart failed: not installed",
                    )),
                    other => Err(ErrorResponse::internal(format!(
                        "decision companion restart failed: {other}"
                    ))),
                };
            }
        }
    }

    // Companion knob change alone: respawn ONLY the companion and return —
    // no main-server bounce, no full stop_all (which would kill the main).
    if scope == RestartScope::CompanionOnly {
        let manager = get_manager()?;
        if health_check(cfg.vlm_port).await {
            kill_process_on_port(cfg.vlm_port);
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        match ensure_companion(&state.data_dir, &cfg, &manager).await {
            Ok(ep) => {
                return ok(json!({
                    "restarted": true,
                    "already_running": false,
                    "companion_endpoint": ep,
                    "companion_only": true,
                    "companion_restarted": true,
                }));
            }
            Err(skip) => {
                return Err(ErrorResponse::internal(format!(
                    "vision companion restart failed: {skip}"
                )));
            }
        }
    }

    if scope == RestartScope::AlreadyRunning {
        if let Ok(manager) = get_manager()
            && let Some(mut instance) = manager.get_instance(BUILTIN_INSTANCE_ID)
        {
            let live_ctx = effective_spawn_ctx(cfg.port, instance.capabilities.max_context).await;
            if live_ctx > 0 && instance.capabilities.max_context != live_ctx {
                instance.capabilities.max_context = live_ctx;
                let _ = manager.upsert_instance(instance.clone()).await;
                let builtin_active = manager
                    .get_active_instance()
                    .map(|i| i.id == BUILTIN_INSTANCE_ID)
                    .unwrap_or(false);
                if builtin_active {
                    let backend = LlmBackend::LlamaCpp {
                        endpoint: instance
                            .endpoint
                            .clone()
                            .unwrap_or_else(|| format!("http://127.0.0.1:{}", cfg.port)),
                        model: instance.model.clone(),
                        is_rknn3: instance.is_rknn3,
                        capabilities: Some(convert_capabilities(&instance.capabilities)),
                    };
                    let _ = state.agents.session_manager.set_llm_backend(backend).await;
                }
            }
        }
        return ok(json!({
            "restarted": true,
            "already_running": true,
            "endpoint": format!("http://127.0.0.1:{}", cfg.port),
        }));
    }

    // Companion-only deployment (cloud/Ollama chat LLM + local decision/VLM
    // companion, no main builtin model installed): bounce only the companions
    // instead of killing :29395 and failing 404 on missing main manifest.
    let has_main_model = cfg.model_path.is_some() || installed_model_any(&mdir_switch).is_some();
    if !has_main_model {
        let has_vlm = installed_companion(&mdir_switch).is_some();
        let has_decision = installed_decision_companion(&mdir_switch).is_some();
        if has_vlm || has_decision {
            stop_and_wait_ports(&[cfg.vlm_port, cfg.decision_port]).await;
            let manager = get_manager()?;
            let mut companion_ep: Option<String> = None;
            let mut decision_ep: Option<String> = None;
            if has_vlm {
                match ensure_companion(&state.data_dir, &cfg, &manager).await {
                    Ok(ep) => companion_ep = Some(ep),
                    Err(skip) => {
                        tracing::info!(reason = %skip, "builtin llm: vision companion not restored on restart")
                    }
                }
            }
            if has_decision {
                match ensure_decision_companion(&state.data_dir, &cfg, &manager).await {
                    Ok(ep) => decision_ep = Some(ep),
                    Err(skip) => {
                        tracing::info!(reason = %skip, "builtin llm: decision companion not restored on restart")
                    }
                }
            }
            return ok(json!({
                "restarted": true,
                "already_running": false,
                "companion_only_deployment": true,
                "companion_endpoint": companion_ep,
                "decision_endpoint": decision_ep,
            }));
        }
    }

    // Free a possibly-wedged port, then spawn fresh. Kill BOTH ways: the
    // in-process registry catches servers still LOADING (not yet bound, so
    // a port-only kill misses them — they then hang in CUDA init while the
    // replacement binds, leaving an orphan that eats nvmap and confuses the
    // next restart; observed 2026-10-15), and the port kill catches
    // foreign/legacy listeners.
    stop_and_wait_ports(&[cfg.port, cfg.vlm_port, cfg.decision_port]).await;

    let manager = get_manager()?;
    match spawn_builtin_server(&state.data_dir, &cfg, &manager, None).await {
        Ok(endpoint) => {
            // The builtin may be the ACTIVE chat backend — its session-manager
            // snapshot still carries the OLD endpoint/capabilities (prompt
            // budget + Context X/Y display). Re-push the backend when active.
            let builtin_active = manager
                .get_active_instance()
                .map(|i| i.id == BUILTIN_INSTANCE_ID)
                .unwrap_or(false);
            if builtin_active && let Some(instance) = manager.get_instance(BUILTIN_INSTANCE_ID) {
                let backend = LlmBackend::LlamaCpp {
                    endpoint: instance
                        .endpoint
                        .clone()
                        .unwrap_or_else(|| endpoint.clone()),
                    model: instance.model.clone(),
                    is_rknn3: instance.is_rknn3,
                    capabilities: Some(convert_capabilities(&instance.capabilities)),
                };
                if let Err(e) = state.agents.session_manager.set_llm_backend(backend).await {
                    tracing::warn!(error = %e, "Failed to refresh session backend after ctx change");
                }
            }
            // stop_all_llama_servers above killed the companion too — bring
            // it back whenever one is installed (idempotent; skip reasons
            // logged, never fatal to the restart).
            match ensure_companion(&state.data_dir, &cfg, &manager).await {
                Ok(ep) => {
                    tracing::info!(endpoint = %ep, "builtin llm: vision companion restored after restart")
                }
                Err(skip) => {
                    tracing::info!(reason = %skip, "builtin llm: vision companion not restored")
                }
            }
            match ensure_decision_companion(&state.data_dir, &cfg, &manager).await {
                Ok(ep) => {
                    tracing::info!(endpoint = %ep, "builtin llm: decision companion restored after restart")
                }
                Err(skip) => {
                    tracing::info!(reason = %skip, "builtin llm: decision companion not restored")
                }
            }
            ok(json!({ "restarted": true, "already_running": false, "endpoint": endpoint }))
        }
        Err(e) => {
            let msg = e.to_string();
            // "no manifest" / "model file missing" mean the model was never
            // (successfully) downloaded — a 404 pointing the caller at the
            // download flow, not a 500.
            if msg.contains("no manifest") || msg.contains("model file missing") {
                Err(ErrorResponse::not_found(format!(
                    "builtin LLM restart failed: {msg}"
                )))
            } else {
                Err(ErrorResponse::internal(format!(
                    "builtin LLM restart failed: {msg}"
                )))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Stop (deliberate, reversible)
// ---------------------------------------------------------------------------

/// Ports managed by `stop_handler`: includes each port only when its
/// respective feature flag is enabled so a foreign listener on a disabled
/// main/companion port does not block stopping an active companion.
pub(crate) fn stop_managed_ports(cfg: &BuiltinConfig) -> Vec<u16> {
    let mut ports = Vec::new();
    if cfg.enabled {
        ports.push(cfg.port);
    }
    if cfg.vlm_enabled {
        ports.push(cfg.vlm_port);
    }
    if cfg.decision_enabled {
        ports.push(cfg.decision_port);
    }
    ports
}

/// POST /api/builtin-llm/stop — kill the builtin llama-server processes
/// (main + companion) WITHOUT deleting any files, and persist a `stopped`
/// flag so neither the boot bootstrap nor the watchdog respawns them. The
/// next `restart` (any params) clears the flag and starts the engine.
/// Nothing here unregisters the backend instance or the active selection:
/// a chat sent while stopped fails with a connection error by design.
#[utoipa::path(
    post,
    path = "/api/builtin-llm/stop",
    tag = "builtin-llm",
    responses(
        (status = 200, description = "Builtin engine stopped (deliberate)"),
        (status = 409, description = "Engine disabled via environment, or a download is in progress"),
    )
)]
pub async fn stop_handler(
    State(state): State<crate::server::types::ServerState>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
) -> HandlerResult<serde_json::Value> {
    require_admin(user.as_deref())?;
    let _engine_change = super::config::ENGINE_CHANGE_LOCK.lock().await;
    let cfg = BuiltinConfig::from_env();
    if !cfg.enabled && !cfg.vlm_enabled && !cfg.decision_enabled {
        return Err(ErrorResponse::conflict(
            "builtin engine and companions are disabled via environment — nothing to stop",
        ));
    }
    // A download owns the spawn flow (it spawns on completion); stopping
    // mid-download would race its completion handler. Restart guards the
    // same way.
    let download_guard_lock = download_lock();
    let _download_guard = download_guard_lock.try_lock().map_err(|_| {
        ErrorResponse::conflict(
            "a builtin model download is in progress — cancel it before stopping the engine",
        )
    })?;
    if DL_ACTIVE.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(ErrorResponse::conflict(
            "a builtin model download is in progress — cancel it before stopping the engine",
        ));
    }
    // The runtime upgrade does its own stop/respawn; a concurrent deliberate
    // stop would fight its respawn step. Mirrors restart's guard.
    if super::runtime_manager::upgrade_active() {
        return Err(ErrorResponse::conflict(
            "a llama.cpp runtime upgrade is in flight — retry after it finishes",
        ));
    }

    // Kill BOTH ways, mirroring restart: the in-process registry catches
    // servers still loading (port not yet bound), port kills catch foreign /
    // legacy listeners. Main + companion both — the companion is part of
    // the builtin engine service.
    // Wait up to 5s for every in-process spawned server (main + companion) to
    // exit and release its listening socket cleanly; also reclaim any legacy
    // NeoMind PID files while preserving unrelated foreign listeners.
    crate::builtin_llm::server::stop_all_llama_servers_and_wait(Duration::from_secs(5)).await;
    let managed_ports = stop_managed_ports(&cfg);
    for &port in &managed_ports {
        super::state::reclaim_legacy_llama_port(port, &state.data_dir).await;
    }

    // Do not acknowledge a successful stop while any enabled managed listener remains.
    // Foreign listeners are preserved; report the conflict instead of killing them.
    for &port in &managed_ports {
        if std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).is_err() {
            return Err(ErrorResponse::conflict(format!(
                "cannot confirm builtin engine stopped: port {port} is still occupied; foreign listeners are left untouched"
            )));
        }
    }

    let overrides_path = state.data_dir.join("builtin_engine.json");
    let mut overrides = super::config::EngineOverrides::try_load(&overrides_path)
        .map_err(|e| ErrorResponse::internal(format!("read engine overrides: {e}")))?;
    overrides.stopped = true;
    overrides
        .save(&overrides_path)
        .map_err(|e| ErrorResponse::internal(format!("persist engine overrides: {e}")))?;

    // Unregister managed companion instances (`builtin-decision-*`,
    // `builtin-vlm-*`) so stopped companion ports are never reported as
    // `available: true` / `runtime.active: true`, never shadow external
    // `NEOMIND_SYSTEMONE_ENDPOINT`, and never receive dead-port pillar traffic.
    // Restart deterministically re-registers them when started again.
    if let Ok(manager) = get_instance_manager() {
        prune_builtin_companion_instances(&manager, true).await;
    }

    tracing::info!(
        port = cfg.port,
        vlm_port = cfg.vlm_port,
        decision_port = cfg.decision_port,
        "builtin llm stopped by user (deliberate; bootstrap/watchdog suppressed)"
    );
    ok(json!({
        "stopped": true,
        "restarted": false,
        "endpoint_cleared": true,
    }))
}

// ---------------------------------------------------------------------------
// Activate
// ---------------------------------------------------------------------------

/// POST /api/builtin-llm/activate
#[utoipa::path(
    post,
    path = "/api/builtin-llm/activate",
    tag = "builtin-llm",
    responses(
        (status = 200, description = "Bundled backend marked active"),
    )
)]
pub async fn activate_handler(
    State(state): State<crate::server::types::ServerState>,
) -> HandlerResult<serde_json::Value> {
    let manager = get_manager()?;
    let instance = manager.get_instance(BUILTIN_INSTANCE_ID).ok_or_else(|| {
        ErrorResponse::not_found(format!(
            "builtin instance {} not found — download the model first",
            BUILTIN_INSTANCE_ID
        ))
    })?;

    manager
        .set_active(BUILTIN_INSTANCE_ID)
        .await
        .map_err(|e| ErrorResponse::internal(e.to_string()))?;

    // Surface the builtin to chat sessions + persist as default, mirroring
    // `llm_backends::activate_backend_handler` (builtin is always LlamaCpp).
    let endpoint = instance
        .endpoint
        .clone()
        .unwrap_or_else(|| format!("http://127.0.0.1:{}", BuiltinConfig::from_env().port));
    let backend = LlmBackend::LlamaCpp {
        endpoint,
        model: instance.model.clone(),
        is_rknn3: instance.is_rknn3,
        capabilities: Some(convert_capabilities(&instance.capabilities)),
    };
    state
        .agents
        .session_manager
        .set_llm_backend(backend)
        .await
        .map_err(|e| ErrorResponse::internal(e.to_string()))?;

    let settings_request = crate::config::LlmSettingsRequest {
        backend: "llamacpp".to_string(),
        model: instance.model.clone(),
        endpoint: instance.endpoint.clone(),
        api_key: None,
    };
    if let Err(e) = state.save_llm_config(&settings_request).await {
        tracing::warn!(error = %e, "Failed to save LLM config after builtin activate");
    }

    ok(json!({
        "id": BUILTIN_INSTANCE_ID,
        "message": "Builtin backend activated",
    }))
}

/// Compute effective available memory in bytes.
///
/// Workaround for `sysinfo 0.32` on macOS: `sysinfo` computes
/// `mem_available = (free + inactive + purgeable).saturating_sub(compressor)`,
/// subtracting `compressor_page_count` even though compressed pages are
/// already excluded from `free + inactive + purgeable`. On Macs with active
/// memory compression (e.g. 48 GB host with 17 GB compressed), this drops
/// `available_memory()` to 0–1.5 GB while `total - used` is 13+ GB, clamping
/// `cap_ctx_by_ram` down to 8192. Using `raw_available.max(total - used)` on
/// macOS recovers the true reclaimable headroom without affecting Linux
/// (`MemAvailable` from `/proc/meminfo`).
fn effective_available_memory_bytes(
    total: u64,
    used: u64,
    raw_available: u64,
    is_macos: bool,
) -> u64 {
    if is_macos {
        raw_available.max(total.saturating_sub(used)).min(total)
    } else if raw_available == 0 {
        total
    } else {
        raw_available
    }
}

/// One-shot system memory snapshot for the installability check (MB).
fn memory_snapshot_mb() -> (u64, u64) {
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    let total_bytes = sys.total_memory();
    let total = total_bytes / (1024 * 1024);
    let available = effective_available_memory_bytes(
        total_bytes,
        sys.used_memory(),
        sys.available_memory(),
        cfg!(target_os = "macos"),
    ) / (1024 * 1024);
    (total, available)
}

/// Read the running llama-server's vision modality from /props
/// (`modalities.vision` — present only when a projector mounted). `None`
/// when unreachable or the field is absent (older runtimes); callers fall
/// back to what they know about the spawn.
pub(super) async fn query_server_modalities_vision(port: u16) -> Option<bool> {
    let url = format!("http://127.0.0.1:{}/props", port);
    let resp = reqwest::Client::new()
        .get(&url)
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .ok()?;
    let v: serde_json::Value = resp.json().await.ok()?;
    v.get("modalities")?.get("vision")?.as_bool()
}

#[derive(Debug, PartialEq, Eq)]
enum RestartScope {
    AlreadyRunning,
    CompanionOnly,
    DecisionOnly,
    MainAndCompanion,
}

/// A submitted ctx may already match the running engine. Companion changes
/// must still apply in that case, without unnecessarily bouncing the main.
async fn restart_scope(
    cfg: &BuiltinConfig,
    requested_ctx: Option<usize>,
    main_settings_changed: bool,
    companion_settings_changed: bool,
    decision_only_requested: bool,
) -> RestartScope {
    let ctx_changed = if let Some(want) = requested_ctx {
        query_server_n_ctx(cfg.port).await != Some(want)
    } else {
        false
    };
    if !main_settings_changed && !ctx_changed {
        if companion_settings_changed {
            return RestartScope::CompanionOnly;
        }
        if decision_only_requested {
            return RestartScope::DecisionOnly;
        }
        if health_check(cfg.port).await {
            return RestartScope::AlreadyRunning;
        }
    }
    RestartScope::MainAndCompanion
}

/// Read the running llama-server's actual context size from /props.
/// `None` when the server is unreachable or the field is absent.
async fn query_server_n_ctx(port: u16) -> Option<usize> {
    let url = format!("http://127.0.0.1:{}/props", port);
    let resp = reqwest::Client::new()
        .get(&url)
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .ok()?;
    let v: serde_json::Value = resp.json().await.ok()?;
    v.get("default_generation_settings")
        .and_then(|g| g.get("n_ctx"))
        .and_then(|n| n.as_u64())
        .map(|n| n as usize)
        .or_else(|| v.get("n_ctx").and_then(|n| n.as_u64()).map(|n| n as usize))
}

/// The context the running builtin llama-server actually serves: /props
/// `n_ctx` verbatim — the server's own per-request truth. Falls back to
/// the requested ctx when the server can't be queried. (An earlier version
/// divided by the auto slot count, which silently shrank the window 4×
/// once /props reported multiple slots — the 8K-wedge class.)
pub(super) async fn effective_spawn_ctx(port: u16, requested_ctx: usize) -> usize {
    let url = format!("http://127.0.0.1:{}/props", port);
    let props: Option<serde_json::Value> = async {
        let resp = reqwest::Client::new()
            .get(&url)
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .ok()?;
        resp.json().await.ok()
    }
    .await;
    let Some(v) = props else {
        return requested_ctx;
    };

    v.get("default_generation_settings")
        .and_then(|g| g.get("n_ctx"))
        .and_then(|n| n.as_u64())
        .map(|n| n as usize)
        .or_else(|| v.get("n_ctx").and_then(|n| n.as_u64()).map(|n| n as usize))
        .unwrap_or(requested_ctx)
}

/// Convert storage `BackendCapabilities` to core `BackendCapabilities`
/// (same shape as `llm_backends::activate_backend_handler`).
fn convert_capabilities(
    caps: &neomind_storage::BackendCapabilities,
) -> neomind_core::BackendCapabilities {
    neomind_core::BackendCapabilities {
        streaming: caps.supports_streaming,
        multimodal: caps.supports_multimodal,
        function_calling: caps.supports_tools,
        thinking_display: caps.supports_thinking,
        max_context: Some(caps.max_context),
        multiple_models: false,
        modalities: Vec::new(),
        supports_images: caps.supports_multimodal,
        reasoning: neomind_core::ReasoningCapabilities::default(),
    }
}

/// Get the global instance manager (error instead of panic).
fn get_manager() -> Result<Arc<LlmBackendInstanceManager>, ErrorResponse> {
    get_instance_manager().map_err(|e| ErrorResponse::internal(e.to_string()))
}

// ---------------------------------------------------------------------------
// Runtime management (standalone llama.cpp upgrades — see runtime_manager)
// ---------------------------------------------------------------------------

/// Stop + respawn the builtin engine (main + companion) so a newly
/// installed/reverted runtime actually takes effect. Skipped (Ok) when no
/// model is installed — nothing to spawn. Mirrors the tail of
/// `restart_handler` (dual kill, session-backend re-push, companion
/// restore).
async fn restart_builtin_engine(state: &crate::server::types::ServerState) -> Result<(), String> {
    let _engine_change = super::config::ENGINE_CHANGE_LOCK.lock().await;
    let mdir = models_dir(&state.data_dir);
    let has_main = installed_model(&mdir).is_some();
    let has_vlm = installed_companion(&mdir).is_some();
    let has_decision = installed_decision_companion(&mdir).is_some();
    if !has_main && !has_vlm && !has_decision {
        return Ok(()); // nothing installed — the next spawn picks the new runtime up
    }
    let cfg = BuiltinConfig::from_env();
    if cfg.stopped {
        // Deliberate stop: the new runtime is on disk and the next Start
        // resolves it at spawn time — do not bring the engine up.
        tracing::info!(
            "builtin llm: engine deliberately stopped — runtime change applied without respawn"
        );
        return Ok(());
    }
    if !has_main {
        stop_and_wait_ports(&[cfg.vlm_port, cfg.decision_port]).await;
        let manager = get_manager().map_err(|e| e.message)?;
        if has_vlm {
            match ensure_companion(&state.data_dir, &cfg, &manager).await {
                Ok(ep) => {
                    tracing::info!(endpoint = %ep, "builtin llm: companion restored after runtime change")
                }
                Err(skip) => {
                    tracing::info!(reason = %skip, "builtin llm: companion not restored")
                }
            }
        }
        if has_decision {
            match ensure_decision_companion(&state.data_dir, &cfg, &manager).await {
                Ok(ep) => {
                    tracing::info!(endpoint = %ep, "builtin llm: decision companion restored after runtime change")
                }
                Err(skip) => {
                    tracing::info!(reason = %skip, "builtin llm: decision companion not restored")
                }
            }
        }
        return Ok(());
    }
    stop_and_wait_ports(&[cfg.port, cfg.vlm_port, cfg.decision_port]).await;
    let manager = get_manager().map_err(|e| e.message)?;
    let mut spawn_res = spawn_builtin_server(&state.data_dir, &cfg, &manager, None).await;
    if let Err(ref first_err) = spawn_res
        && is_transient_startup_exit(&first_err.to_string())
    {
        tracing::warn!(
            error = %first_err,
            "builtin llm: respawn exited during startup after runtime change — retrying once"
        );
        tokio::time::sleep(Duration::from_secs(2)).await;
        stop_and_wait_ports(&[cfg.port, cfg.vlm_port, cfg.decision_port]).await;
        spawn_res = spawn_builtin_server(&state.data_dir, &cfg, &manager, None).await;
    }
    match spawn_res {
        Ok(_) => {
            // The builtin may be the ACTIVE chat backend — re-push so its
            // session-manager snapshot (endpoint/capabilities) refreshes.
            let builtin_active = manager
                .get_active_instance()
                .map(|i| i.id == BUILTIN_INSTANCE_ID)
                .unwrap_or(false);
            if builtin_active && let Some(instance) = manager.get_instance(BUILTIN_INSTANCE_ID) {
                let backend = LlmBackend::LlamaCpp {
                    endpoint: instance.endpoint.clone().unwrap_or_default(),
                    model: instance.model.clone(),
                    is_rknn3: instance.is_rknn3,
                    capabilities: Some(convert_capabilities(&instance.capabilities)),
                };
                if let Err(e) = state.agents.session_manager.set_llm_backend(backend).await {
                    tracing::warn!(error = %e, "Failed to refresh session backend after runtime change");
                }
            }
            match ensure_companion(&state.data_dir, &cfg, &manager).await {
                Ok(ep) => {
                    tracing::info!(endpoint = %ep, "builtin llm: companion restored after runtime change")
                }
                Err(skip) => {
                    tracing::info!(reason = %skip, "builtin llm: companion not restored")
                }
            }
            match ensure_decision_companion(&state.data_dir, &cfg, &manager).await {
                Ok(ep) => {
                    tracing::info!(endpoint = %ep, "builtin llm: decision companion restored after runtime change")
                }
                Err(skip) => {
                    tracing::info!(reason = %skip, "builtin llm: decision companion not restored")
                }
            }
            Ok(())
        }
        Err(e) => Err(e.to_string()),
    }
}

fn publish_runtime_event(
    bus: &Option<Arc<neomind_core::eventbus::EventBus>>,
    phase: &str,
    target_tag: Option<&str>,
    error: Option<&str>,
) {
    if let Some(bus) = bus {
        let _ = bus.publish_sync(NeoMindEvent::RuntimeUpgradeProgress {
            phase: phase.to_string(),
            variant: Some(
                super::runtime_manager::variant_name(&super::runtime_manager::effective_variant())
                    .to_string(),
            ),
            target_tag: target_tag.map(str::to_string),
            current_tag: None,
            downloaded: None,
            total: None,
            message: None,
            error: error.map(str::to_string),
        });
    }
}

/// GET /api/builtin-llm/runtime — resolved/installed runtimes, the bundled
/// identity, and the channel recommendation (`update_available`).
#[utoipa::path(
    get,
    path = "/api/builtin-llm/runtime",
    tag = "builtin-llm",
    responses(
        (status = 200, description = "llama.cpp runtime status + channel recommendation"),
    )
)]
pub async fn runtime_status_handler(
    State(state): State<crate::server::types::ServerState>,
) -> HandlerResult<serde_json::Value> {
    ok(super::runtime_manager::runtime_snapshot(&state.data_dir).await)
}

/// POST /api/builtin-llm/runtime/check — force a channel refresh (admin).
#[utoipa::path(
    post,
    path = "/api/builtin-llm/runtime/check",
    tag = "builtin-llm",
    responses(
        (status = 200, description = "Channel re-fetched; snapshot returned"),
    )
)]
pub async fn runtime_check_handler(
    State(state): State<crate::server::types::ServerState>,
    Extension(admin): Extension<crate::auth_users::SessionInfo>,
) -> HandlerResult<serde_json::Value> {
    if admin.role != crate::auth_users::UserRole::Admin {
        return Err(ErrorResponse::bad_request("Admin access required"));
    }
    let _ = super::runtime_manager::fetch_channel(true).await;
    ok(super::runtime_manager::runtime_snapshot(&state.data_dir).await)
}

/// POST /api/builtin-llm/runtime/variant — persist (or clear, "auto"/"")
/// the runtime variant override (admin). Effective on the next spawn.
#[utoipa::path(
    post,
    path = "/api/builtin-llm/runtime/variant",
    tag = "builtin-llm",
    request_body = serde_json::Value,
    responses(
        (status = 200, description = "Override persisted"),
    )
)]
pub async fn runtime_variant_handler(
    Extension(admin): Extension<crate::auth_users::SessionInfo>,
    payload: Option<Json<serde_json::Value>>,
) -> HandlerResult<serde_json::Value> {
    if admin.role != crate::auth_users::UserRole::Admin {
        return Err(ErrorResponse::bad_request("Admin access required"));
    }
    let value = payload
        .and_then(|Json(v)| {
            v.get("variant")
                .and_then(|x| x.as_str())
                .map(str::to_string)
        })
        .unwrap_or_default();
    super::runtime_manager::set_persisted_variant(&value).map_err(ErrorResponse::bad_request)?;
    ok(json!({ "saved": value }))
}

/// POST /api/builtin-llm/runtime/upgrade — install the channel-recommended
/// runtime (admin). Returns immediately; progress flows via
/// `RuntimeUpgradeProgress` events and `GET /api/builtin-llm/runtime`.
#[utoipa::path(
    post,
    path = "/api/builtin-llm/runtime/upgrade",
    tag = "builtin-llm",
    responses(
        (status = 200, description = "Upgrade started"),
    )
)]
pub async fn runtime_upgrade_handler(
    State(state): State<crate::server::types::ServerState>,
    Extension(admin): Extension<crate::auth_users::SessionInfo>,
) -> HandlerResult<serde_json::Value> {
    if admin.role != crate::auth_users::UserRole::Admin {
        return Err(ErrorResponse::bad_request("Admin access required"));
    }
    if super::runtime_manager::upgrade_active() {
        return ok(json!({ "started": false, "already_running": true }));
    }
    if model_download_active() {
        return Err(ErrorResponse::conflict(
            "a model download is in flight — retry after it finishes",
        ));
    }
    let task_state = state.clone();
    let bus = state.event_bus();
    tokio::spawn(async move {
        let data_dir = task_state.data_dir.clone();
        match super::runtime_manager::upgrade_runtime(&data_dir, bus.clone()).await {
            Ok((_from, to)) => {
                publish_runtime_event(&bus, "restarting", Some(&to), None);
                match restart_builtin_engine(&task_state).await {
                    Ok(()) => {
                        tracing::info!(tag = %to, "builtin llm: runtime upgraded to {to}");
                        publish_runtime_event(&bus, "done", Some(&to), None);
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "builtin llm: restart after runtime upgrade failed");
                        publish_runtime_event(&bus, "error", Some(&to), Some(&e));
                    }
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "builtin llm: runtime upgrade failed");
                publish_runtime_event(&bus, "error", None, Some(&e));
            }
        }
    });
    ok(json!({ "started": true, "already_running": false }))
}

/// POST /api/builtin-llm/runtime/revert — delete the NEWEST cached runtime
/// (admin); resolution falls back to the previous cache / the bundled
/// binary, then the engine restarts onto it.
#[utoipa::path(
    post,
    path = "/api/builtin-llm/runtime/revert",
    tag = "builtin-llm",
    responses(
        (status = 200, description = "Newest runtime cache removed"),
    )
)]
pub async fn runtime_revert_handler(
    State(state): State<crate::server::types::ServerState>,
    Extension(admin): Extension<crate::auth_users::SessionInfo>,
) -> HandlerResult<serde_json::Value> {
    if admin.role != crate::auth_users::UserRole::Admin {
        return Err(ErrorResponse::bad_request("Admin access required"));
    }
    let removed =
        super::runtime_manager::revert_runtime(&state.data_dir).map_err(ErrorResponse::conflict)?;
    let bus = state.event_bus();
    publish_runtime_event(&bus, "restarting", None, None);
    restart_builtin_engine(&state)
        .await
        .map_err(ErrorResponse::internal)?;
    ok(json!({ "reverted": true, "removed_tag": removed }))
}

#[cfg(test)]
// Several tests hold the `test_serial()` std guard and the tokio download
// lock across the whole test body ON PURPOSE — that serialization (and, for
// the download tests, holding the lock while awaiting) is the point.
#[allow(clippy::await_holding_lock)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn restart_scope_applies_companion_changes_with_unchanged_main_context() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let engine = Router::new()
            .route("/health", get(|| async { Json(json!({"status": "ok"})) }))
            .route("/props", get(|| async { Json(json!({"n_ctx": 32768})) }));
        let server = tokio::spawn(async move {
            axum::serve(listener, engine).await.unwrap();
        });
        let cfg = BuiltinConfig {
            port,
            ..Default::default()
        };
        let cases = [
            (None, false, false, RestartScope::AlreadyRunning),
            (Some(32768), false, false, RestartScope::AlreadyRunning),
            (Some(32768), false, true, RestartScope::CompanionOnly),
            (None, false, true, RestartScope::CompanionOnly),
            (Some(65536), false, true, RestartScope::MainAndCompanion),
            (Some(32768), true, true, RestartScope::MainAndCompanion),
            (None, true, false, RestartScope::MainAndCompanion),
        ];
        for (ctx, main, companion, expected) in cases {
            assert_eq!(
                restart_scope(&cfg, ctx, main, companion, false).await,
                expected,
                "ctx={ctx:?}, main={main}, companion={companion}"
            );
        }
        assert_eq!(
            restart_scope(&cfg, None, false, false, true).await,
            RestartScope::DecisionOnly,
            "decision_only must not bounce main when main settings are unchanged"
        );
        assert_eq!(
            restart_scope(&cfg, Some(32768), false, false, true).await,
            RestartScope::DecisionOnly
        );
        server.abort();
        let _ = server.await;
        assert_eq!(
            restart_scope(&cfg, Some(32768), false, false, false).await,
            RestartScope::MainAndCompanion,
            "unreachable context probe requires recovery"
        );
        assert_eq!(
            restart_scope(&cfg, None, false, false, true).await,
            RestartScope::DecisionOnly,
            "decision_only must work even when no main builtin server is running"
        );
    }

    #[test]
    fn gguf_import_role_validation_and_rknn3_native_normalization() {
        assert_eq!(normalize_gguf_import_role(None).unwrap(), None);
        assert_eq!(normalize_gguf_import_role(Some("  ")).unwrap(), None);
        assert_eq!(normalize_gguf_import_role(Some("MAIN")).unwrap(), None);
        assert_eq!(
            normalize_gguf_import_role(Some(" Decision ")).unwrap(),
            Some("decision".to_string())
        );
        assert!(
            normalize_gguf_import_role(Some("vlm"))
                .unwrap_err()
                .contains("mmproj")
        );
        assert!(normalize_gguf_import_role(Some("bogus")).is_err());

        assert!(is_rknn3_native_device(Some("native")));
        assert!(is_rknn3_native_device(Some(" NATIVE ")));
        assert!(!is_rknn3_native_device(Some("0001:11:00.0")));
        assert!(!is_rknn3_native_device(None));
    }

    #[test]
    fn installed_catalog_defaults_survive_cold_start_for_text_and_vision() {
        for role in [None, Some("vlm")] {
            let dir = tempfile::tempdir().unwrap();
            let id = if role.is_some() {
                "test-cold-vlm"
            } else {
                "test-cold-text"
            };
            let mut cat = builtin_to_catalog(&BUILTIN_MODELS[0]);
            cat.id = id.into();
            cat.temperature = Some(0.13);
            cat.top_p = Some(0.91);
            cat.default_thinking = true;
            cat.default_ctx = 16384;
            cat.role = role.map(str::to_string);
            cat.mmproj = Some(neomind_core::builtin_llm::manifest::MmprojSource {
                file_name: "projector.gguf".into(),
                sha256: "projector-hash".into(),
                hf_repo: "test/test".into(),
                hf_file: "projector.gguf".into(),
                size_bytes: 10,
            });
            let manifest = ModelManifest {
                id: id.into(),
                version: "1".into(),
                file_name: cat.file_name.clone(),
                sha256: cat.sha256.clone(),
                quant: cat.quant.clone(),
                format: "gguf".into(),
                mmproj: None,
                files: None,
                device_id: None,
            };
            save_manifest(dir.path(), &manifest).unwrap();
            std::fs::write(manifest.model_path(dir.path()), b"test weights").unwrap();
            save_catalog_metadata(dir.path(), &cat).unwrap();
            // No network/catalog warmup: only the installed record is available.
            let def = catalog_only_def(dir.path(), id).unwrap();
            assert_eq!(def.temperature, Some(0.13));
            assert_eq!(def.top_p, Some(0.91));
            assert_eq!(def.default_ctx, 16384);
            assert!(def.default_thinking);
            assert_eq!(def.role, role);
            assert!(def.mmproj.is_some());
            let imported = installed_model_by_id(dir.path(), id).unwrap();
            assert_eq!(imported.temperature, Some(0.13));
            assert_eq!(imported.default_ctx, 16384);
            if role.is_some() {
                assert!(installed_companion(dir.path()).is_some());
                assert!(installed_model_any(dir.path()).is_none());
            }
        }
    }

    fn test_admin_session() -> crate::auth_users::SessionInfo {
        crate::auth_users::SessionInfo {
            user_id: "admin-1".to_string(),
            username: "admin".to_string(),
            role: crate::auth_users::UserRole::Admin,
            created_at: 0,
            expires_at: i64::MAX,
        }
    }

    #[tokio::test]
    async fn restart_validation_and_save_errors_do_not_change_persisted_settings() {
        let _serial = test_serial().lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut state = ServerState::new_for_testing().await;
        state.data_dir = dir.path().to_path_buf();
        let path = dir.path().join("builtin_engine.json");
        let before = super::super::config::EngineOverrides {
            ctx: Some(16384),
            ..Default::default()
        };
        before.save(&path).unwrap();
        let params = HashMap::from([
            ("ctx".into(), "32768".into()),
            ("kv".into(), "invalid".into()),
        ]);
        assert!(
            restart_handler(
                State(state.clone()),
                Some(Extension(test_admin_session())),
                Query(params)
            )
            .await
            .is_err()
        );
        assert_eq!(super::super::config::EngineOverrides::load(&path), before);
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(
            restart_handler(
                State(state),
                Some(Extension(test_admin_session())),
                Query(HashMap::from([("ctx".into(), "32768".into())]))
            )
            .await
            .is_err()
        );
        assert!(path.is_dir());
    }

    #[tokio::test]
    async fn privileged_builtin_handlers_reject_non_admin() {
        let state = ServerState::new_for_testing().await;
        let viewer = crate::auth_users::SessionInfo {
            user_id: "viewer-1".to_string(),
            username: "viewer".to_string(),
            role: crate::auth_users::UserRole::Viewer,
            created_at: 0,
            expires_at: i64::MAX,
        };
        let err = stop_handler(State(state.clone()), Some(Extension(viewer.clone())))
            .await
            .expect_err("viewer must be forbidden from stop");
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        let err = restart_handler(
            State(state.clone()),
            Some(Extension(viewer.clone())),
            Query(HashMap::new()),
        )
        .await
        .expect_err("viewer must be forbidden from restart");
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        let err = delete_model_handler(
            State(state.clone()),
            Some(Extension(viewer.clone())),
            Query(HashMap::new()),
        )
        .await
        .expect_err("viewer must be forbidden from delete");
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        let err = import_local_handler(
            State(state),
            Some(Extension(viewer)),
            Json(json!({"path": "/tmp/nonexistent.gguf"})),
        )
        .await
        .expect_err("viewer must be forbidden from import-local");
        assert_eq!(err.status, StatusCode::FORBIDDEN);
    }

    #[test]
    fn tier_default_ctx_buckets() {
        // RAM-tier defaults double per tier; >=32GB leaves the model default.
        assert_eq!(tier_default_ctx(4096), 16 * 1024);
        assert_eq!(tier_default_ctx(7 * 1024), 16 * 1024); // NG4520 7.4 GB
        assert_eq!(tier_default_ctx(8 * 1024), 32 * 1024);
        assert_eq!(tier_default_ctx(16 * 1024), 64 * 1024);
        assert_eq!(tier_default_ctx(32 * 1024), usize::MAX);
    }
    use crate::server::ServerState;
    use axum::Json;
    use axum::Router;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::routing::get;
    use std::path::PathBuf;
    use tower::ServiceExt;

    fn temp_data_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "neomind-builtin-api-{}-{}",
            tag,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The tests below share process-global download state (DOWNLOAD_LOCK /
    /// DL_ACTIVE). tokio runs tests in parallel on separate threads, so a
    /// lock-holding test would leak "downloading" into a concurrent status
    /// test. Serialize all of them through one mutex (same pattern as
    /// config.rs's env_lock).
    fn test_serial() -> &'static std::sync::Mutex<()> {
        // Shared with runtime_manager's integration test via the pub(crate)
        // helper below: the upgrade orchestration and these handler tests
        // mutate the same process-globals (UPGRADE_ACTIVE, DL_ACTIVE, the
        // download lock) and must not run concurrently.
        builtin_llm_test_serial()
    }

    /// Pin the builtin port to a just-freed ephemeral port for the duration
    /// of the closure. The status handler health-checks `cfg.port` — with the
    /// default 8081 the tests collided with any live dev instance's
    /// llama-server (reported "running" instead of "stopped", and the panic
    /// poisoned the shared serial lock for the following tests).
    async fn with_ephemeral_port<F, Fut>(f: F) -> serde_json::Value
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = serde_json::Value>,
    {
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").expect("ephemeral bind");
            l.local_addr().expect("addr").port()
        };
        let prev = std::env::var("NEOMIND_BUILTIN_LLM_PORT").ok();
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_LLM_PORT", port.to_string()) };
        let out = f().await;
        match prev {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            Some(v) => unsafe { std::env::set_var("NEOMIND_BUILTIN_LLM_PORT", v) },
            // SAFETY: Test-scoped environment override serialized within the test harness.
            None => unsafe { std::env::remove_var("NEOMIND_BUILTIN_LLM_PORT") },
        }
        out
    }

    async fn status_body(data_dir: PathBuf) -> serde_json::Value {
        with_ephemeral_port(|| async {
            let mut state = ServerState::new_for_testing().await;
            state.data_dir = data_dir;
            let app = Router::new()
                .route("/api/builtin-llm/status", get(super::status_handler))
                .with_state(state);
            let resp = app
                .oneshot(
                    Request::builder()
                        .uri("/api/builtin-llm/status")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            serde_json::from_slice(&body).unwrap()
        })
        .await
    }

    #[tokio::test]
    async fn status_reports_not_installed_when_empty_dir() {
        let _g = test_serial().lock().unwrap();
        let v = status_body(temp_data_dir("empty")).await;
        assert_eq!(v["data"]["installed"], false);
        assert_eq!(v["data"]["server_state"], "not_configured");
        assert!(v["data"]["model_id"].is_null());
    }

    #[tokio::test]
    async fn deliberate_stop_persists_flag_and_restart_clears_it() {
        let _llama_test_guard = crate::builtin_llm::server::LLAMA_SERVERS_TEST_LOCK
            .lock()
            .await;
        let _g = test_serial().lock().unwrap();
        use axum::routing::post;

        // Just-freed ephemeral ports for BOTH engines: stop_handler kills
        // whatever listens on cfg.port / cfg.vlm_port, and a dev machine
        // may run live llama-servers on the defaults (29375/29385).
        let pin = |var: &str| {
            let l = std::net::TcpListener::bind("127.0.0.1:0").expect("ephemeral bind");
            let port = l.local_addr().unwrap().port();
            drop(l);
            let prev = std::env::var(var).ok();
            // SAFETY: Test-scoped environment override serialized within the test harness.
            unsafe { std::env::set_var(var, port.to_string()) };
            prev
        };
        let prev_main = pin("NEOMIND_BUILTIN_LLM_PORT");
        let prev_vlm = pin("NEOMIND_BUILTIN_VLM_PORT");
        let prev_decision = pin("NEOMIND_BUILTIN_DECISION_PORT");

        let dir = temp_data_dir("stop-flag");
        let overrides_path = dir.join("builtin_engine.json");
        let mut state = ServerState::new_for_testing().await;
        state.data_dir = dir.clone();
        let app = Router::new()
            .route("/api/builtin-llm/stop", post(super::stop_handler))
            .route("/api/builtin-llm/restart", post(super::restart_handler))
            .layer(axum::Extension(test_admin_session()))
            .with_state(state);

        let stop = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/builtin-llm/stop")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(stop.status(), StatusCode::OK);
        assert!(
            super::super::config::EngineOverrides::load(&overrides_path).stopped,
            "stop must persist the deliberate flag"
        );

        // restart doubles as START: the flag clears BEFORE the spawn
        // attempt (no model installed here — the spawn fails, but the
        // persisted state must already say not-stopped).
        let restart = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/builtin-llm/restart")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(restart.status(), StatusCode::OK);
        assert!(
            !super::super::config::EngineOverrides::load(&overrides_path).stopped,
            "restart must clear the deliberate flag before spawning"
        );

        for (var, prev) in [
            ("NEOMIND_BUILTIN_LLM_PORT", prev_main),
            ("NEOMIND_BUILTIN_VLM_PORT", prev_vlm),
            ("NEOMIND_BUILTIN_DECISION_PORT", prev_decision),
        ] {
            match prev {
                // SAFETY: Test-scoped environment override serialized within the test harness.
                Some(v) => unsafe { std::env::set_var(var, v) },
                // SAFETY: Test-scoped environment override serialized within the test harness.
                None => unsafe { std::env::remove_var(var) },
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn status_reports_installed_stopped_when_manifest_and_model_exist() {
        let _g = test_serial().lock().unwrap();
        use neomind_core::builtin_llm::manifest::{BUILTIN_MODEL_ID, ModelManifest, save_manifest};

        let dir = temp_data_dir("installed");
        let mdir = dir.join("models");
        std::fs::create_dir_all(mdir.join(BUILTIN_MODEL_ID)).unwrap();
        // Fake model file (non-empty so file_size is reported).
        std::fs::write(
            mdir.join(BUILTIN_MODEL_ID).join("lfm25-2.6b-q4_k_m.gguf"),
            b"fake-model",
        )
        .unwrap();
        save_manifest(
            &mdir,
            &ModelManifest {
                id: BUILTIN_MODEL_ID.to_string(),
                version: "1.0".to_string(),
                file_name: "lfm25-2.6b-q4_k_m.gguf".to_string(),
                sha256: "abc".to_string(),
                quant: "q4_k_m".to_string(),
                format: neomind_core::builtin_llm::manifest::MODEL_FORMAT_GGUF.to_string(),
                mmproj: None,
                files: None,
                device_id: None,
            },
        )
        .expect("save manifest");

        let v = status_body(dir).await;
        assert_eq!(v["data"]["installed"], true);
        // Nothing listens on the builtin port → stopped (not running).
        assert_eq!(v["data"]["server_state"], "stopped");
        assert_eq!(v["data"]["model_id"], BUILTIN_MODEL_ID);
    }

    #[tokio::test]
    async fn status_reports_downloading_when_lock_active() {
        let _g = test_serial().lock().unwrap();
        // Hold the download lock so the status endpoint reports "downloading".
        let _lock = download_lock();
        let _guard = _lock.lock().await;
        let v = status_body(temp_data_dir("dl")).await;
        assert_eq!(v["data"]["server_state"], "downloading");
        assert_eq!(v["data"]["installed"], false);
    }

    #[tokio::test]
    async fn download_returns_already_running_when_lock_held() {
        let _g = test_serial().lock().unwrap();
        let state = ServerState::new_for_testing().await;
        let _lock = download_lock();
        let _guard = _lock.lock().await;
        // Direct handler call (matches crate test style for handlers).
        let Json(resp) = download_handler(State(state), None).await.unwrap();
        let data = resp.data.unwrap();
        assert_eq!(data["started"], false);
        assert_eq!(data["already_running"], true);
    }
}

#[cfg(test)]
mod rknn3_tests {
    use super::*;

    #[test]
    fn should_keep_rknn3_decision_vision_respects_device_and_ram() {
        assert!(!should_keep_rknn3_decision_vision(
            false,
            Some("0001:11:00.0"),
            4096
        ));
        assert!(should_keep_rknn3_decision_vision(
            true,
            Some("0001:11:00.0"),
            512
        ));
        assert!(should_keep_rknn3_decision_vision(
            true,
            Some("native"),
            1800
        ));
        assert!(should_keep_rknn3_decision_vision(
            true,
            Some(" Native "),
            2400
        ));
        assert!(!should_keep_rknn3_decision_vision(
            true,
            Some("native"),
            1799
        ));
    }

    #[test]
    fn discover_rknn3_files_handles_spark_x26_naming_and_rejects_incomplete() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Spark-X2.6-1.7B-65536.rknn"), b"rknn").unwrap();
        std::fs::write(dir.path().join("Spark-X2.6-1.7B-65536.weight"), b"weight").unwrap();
        std::fs::write(dir.path().join("Spark-X2.6-1.7B.tokenizer.gguf"), b"tok").unwrap();
        std::fs::write(dir.path().join("Spark-X2.6-1.7B.embed.bin"), b"emb").unwrap();
        std::fs::write(
            dir.path().join("Spark-X2.6-1.7B-65536.safetensors"),
            b"rope",
        )
        .unwrap();

        let files = discover_rknn3_files(dir.path()).expect("complete rknn3 dir");
        assert_eq!(files.len(), 5);
        assert_eq!(files[0].role, "model");
        assert_eq!(files[1].role, "weight");
        assert_eq!(files[2].role, "tokenizer");
        assert_eq!(files[3].role, "embed");
        assert_eq!(files[4].role, "rope");

        std::fs::remove_file(dir.path().join("Spark-X2.6-1.7B.embed.bin")).unwrap();
        let err = discover_rknn3_files(dir.path()).expect_err("missing embed must fail");
        assert!(err.contains("embed"), "{err}");
    }

    #[test]
    fn discover_rknn3_files_extracts_minicpm_v_vision_and_keeps_llm_distinct() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "vision-native-w8p.rknn",
            "llm-matrix8-w4.rknn",
            "llm-matrix8-w4.weight",
            "llm-matrix8-w4.safetensors",
            "mcv47-text.tokenizer.gguf",
            "mcv47-text.embed.bin",
        ] {
            std::fs::write(dir.path().join(name), b"x").unwrap();
        }
        let files = discover_rknn3_files(dir.path()).expect("minicpm-v rknn3 dir");
        let role_of = |r: &str| {
            files
                .iter()
                .find(|f| f.role == r)
                .map(|f| f.file_name.as_str())
        };
        assert_eq!(role_of("model"), Some("llm-matrix8-w4.rknn"));
        assert_eq!(role_of("vision"), Some("vision-native-w8p.rknn"));
        assert_eq!(role_of("weight"), Some("llm-matrix8-w4.weight"));
        assert_eq!(role_of("tokenizer"), Some("mcv47-text.tokenizer.gguf"));
        assert_eq!(role_of("embed"), Some("mcv47-text.embed.bin"));
        assert_eq!(role_of("rope"), Some("llm-matrix8-w4.safetensors"));
    }

    #[test]
    fn rknn3_companion_role_is_isolated_from_main_model_selection() {
        let dir = tempfile::tempdir().unwrap();
        let pkg = |f: &str, r: &str| ModelPackageFile {
            file_name: f.into(),
            role: r.into(),
            sha256: String::new(),
            url: None,
            hf_repo: None,
            hf_file: None,
            size_bytes: 1,
        };
        let vlm_dir = dir.path().join("minicpm-v-4.7-1b-rk3572");
        std::fs::create_dir_all(&vlm_dir).unwrap();
        for name in [
            "llm.rknn",
            "llm.weight",
            "tok.gguf",
            "emb.bin",
            "vision.rknn",
        ] {
            std::fs::write(vlm_dir.join(name), b"1").unwrap();
        }
        let cat = super::super::catalog::CatalogModel {
            id: "minicpm-v-4.7-1b-rk3572".into(),
            display_name: "MiniCPM-V-4.7-1B (RK3572 NPU)".into(),
            file_name: "llm.rknn".into(),
            sha256: String::new(),
            quant: "w4a16".into(),
            format: MODEL_FORMAT_RKNN3.into(),
            target_hardware: Some(vec!["rk3572".into()]),
            min_runtime: Some("v0.3.0".into()),
            hf_repo: String::new(),
            hf_file: String::new(),
            size_bytes: 5,
            default_ctx: 4096,
            max_ctx: Some(4096),
            default_thinking: false,
            min_ram_mb: 1024,
            notes: String::new(),
            recommended: false,
            temperature: Some(0.1),
            top_p: Some(0.95),
            top_k: Some(40),
            min_p: None,
            repeat_penalty: None,
            mmproj: None,
            role: Some("vlm".into()),
            files: Some(vec![
                pkg("llm.rknn", "model"),
                pkg("llm.weight", "weight"),
                pkg("tok.gguf", "tokenizer"),
                pkg("emb.bin", "embed"),
                pkg("vision.rknn", "vision"),
            ]),
            device_id: Some("native".into()),
        };
        let m = ModelManifest {
            id: cat.id.clone(),
            version: "1.0".into(),
            file_name: "llm.rknn".into(),
            sha256: String::new(),
            quant: "w4a16".into(),
            format: MODEL_FORMAT_RKNN3.into(),
            mmproj: None,
            files: cat.files.clone(),
            device_id: Some("native".into()),
        };
        save_catalog_metadata(dir.path(), &cat).unwrap();
        save_manifest(dir.path(), &m).unwrap();
        assert!(installed_companion(dir.path()).is_some());
        assert!(installed_model_any(dir.path()).is_none());
        assert!(
            installed_model_by_id(dir.path(), &cat.id)
                .unwrap()
                .manifest
                .has_vision_encoder(dir.path())
        );
    }

    #[test]
    fn select_default_model_id_handles_rk1828_pure_rk3572_and_gguf() {
        let mk_rknn = |id: &str, hw: &[&str], role: Option<&str>, recommended: bool| {
            super::super::catalog::CatalogModel {
                id: id.into(),
                display_name: id.into(),
                file_name: "llm.rknn".into(),
                sha256: String::new(),
                quant: "w4a16".into(),
                format: MODEL_FORMAT_RKNN3.into(),
                target_hardware: Some(hw.iter().map(|s| (*s).to_string()).collect()),
                min_runtime: Some("v0.2.0".into()),
                hf_repo: String::new(),
                hf_file: String::new(),
                size_bytes: 1,
                default_ctx: 4096,
                max_ctx: Some(4096),
                default_thinking: false,
                min_ram_mb: 512,
                notes: String::new(),
                recommended,
                temperature: None,
                top_p: None,
                top_k: None,
                min_p: None,
                repeat_penalty: None,
                mmproj: None,
                role: role.map(str::to_string),
                files: None,
                device_id: None,
            }
        };
        let base = vec![
            mk_rknn("sparkx2.6-1.7b-rk1828", &["rk1828"], None, true),
            mk_rknn("minicpm-v-4.7-1b-rk3572", &["rk3572"], Some("vlm"), false),
        ];
        assert_eq!(
            select_default_model_id(
                &base,
                &["rk1828".into(), "rk3572".into(), "rknpu3".into()],
                true
            ),
            Some("sparkx2.6-1.7b-rk1828".to_string())
        );
        assert_eq!(
            select_default_model_id(&base, &["rk3572".into(), "rknpu3".into()], true),
            None
        );
        assert_eq!(
            select_default_model_id(&base, &[], false),
            Some(BUILTIN_MODEL_ID.to_string())
        );

        let with_decision = vec![
            mk_rknn(
                "intern-decision-0.8b-rk3572",
                &["rk3572"],
                Some("decision"),
                true,
            ),
            mk_rknn(
                "intern-decision-0.8b-rk1828",
                &["rk1828"],
                Some("decision"),
                true,
            ),
            mk_rknn("sparkx2.6-1.7b-rk1828", &["rk1828"], None, false),
        ];
        assert_eq!(
            select_default_model_id(&with_decision, &["rk3572".into(), "rknpu3".into()], true),
            None
        );
        assert_eq!(
            select_default_model_id(
                &with_decision,
                &["rk1828".into(), "rk3572".into(), "rknpu3".into()],
                true
            ),
            Some("sparkx2.6-1.7b-rk1828".to_string())
        );
    }

    #[test]
    fn installed_model_any_ignores_decision_and_active_decision_pointer_wins() {
        let dir = std::env::temp_dir().join(format!(
            "neomind-decision-pointer-test-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let write_decision_model = |id: &str| {
            let mdir = dir.join(id);
            std::fs::create_dir_all(&mdir).unwrap();
            let file_name = format!("{id}.gguf");
            std::fs::write(mdir.join(&file_name), b"stub").unwrap();
            let manifest = ModelManifest {
                id: id.to_string(),
                version: "1.0".to_string(),
                file_name: file_name.clone(),
                sha256: "deadbeef".to_string(),
                quant: "Q8_0".to_string(),
                format: MODEL_FORMAT_GGUF.to_string(),
                mmproj: None,
                files: None,
                device_id: None,
            };
            save_manifest(&dir, &manifest).unwrap();
            let cat = super::super::catalog::CatalogModel {
                id: id.to_string(),
                display_name: id.to_string(),
                file_name,
                sha256: "deadbeef".to_string(),
                quant: "Q8_0".to_string(),
                format: MODEL_FORMAT_GGUF.to_string(),
                target_hardware: None,
                min_runtime: None,
                hf_repo: String::new(),
                hf_file: String::new(),
                size_bytes: 4,
                default_ctx: 4096,
                max_ctx: Some(4096),
                default_thinking: false,
                min_ram_mb: 512,
                notes: String::new(),
                recommended: false,
                temperature: None,
                top_p: None,
                top_k: None,
                min_p: None,
                repeat_penalty: None,
                mmproj: None,
                role: Some("decision".to_string()),
                files: None,
                device_id: None,
            };
            save_catalog_metadata(&dir, &cat).unwrap();
        };

        write_decision_model("dec-alpha");
        assert!(
            installed_model_any(&dir).is_none(),
            "decision-only install must never masquerade as a main chat model"
        );

        write_decision_model("dec-beta");
        write_active_decision(&dir, "dec-beta");
        assert_eq!(
            installed_decision_companion(&dir).map(|m| m.manifest.id),
            Some("dec-beta".to_string())
        );
        assert!(is_active_decision_model(&dir, "dec-beta"));
        assert!(!is_active_decision_model(&dir, "dec-alpha"));

        write_active_decision(&dir, "dec-alpha");
        assert_eq!(
            installed_decision_companion(&dir).map(|m| m.manifest.id),
            Some("dec-alpha".to_string())
        );
        assert!(is_active_decision_model(&dir, "dec-alpha"));
        assert!(!is_active_decision_model(&dir, "dec-beta"));

        clear_active_decision(&dir);
        assert!(read_active_decision(&dir).is_none());

        // Explicit disable sentinel prevents silently auto-falling back to a
        // leftover decision model after the active decision model is deleted,
        // until the user explicitly activates/installs another decision model.
        disable_active_decision(&dir);
        assert!(read_active_decision(&dir).is_none());
        assert!(installed_decision_companion(&dir).is_none());
        assert!(!is_active_decision_model(&dir, "dec-alpha"));
        assert!(!is_active_decision_model(&dir, "dec-beta"));

        write_active_decision(&dir, "dec-alpha");
        assert_eq!(
            installed_decision_companion(&dir).map(|m| m.manifest.id),
            Some("dec-alpha".to_string())
        );

        // Stale `.active-decision` pointing at a nonexistent model falls back to
        // an installed decision model; `is_active_decision_model` must agree with
        // that fallback so deleting the live fallback stops its port.
        write_active_decision(&dir, "dec-missing");
        let fallback_id = installed_decision_companion(&dir)
            .expect("stale pointer falls back to remaining decision model")
            .manifest
            .id;
        assert!(is_active_decision_model(&dir, &fallback_id));
        let other_id = if fallback_id == "dec-alpha" {
            "dec-beta"
        } else {
            "dec-alpha"
        };
        assert!(!is_active_decision_model(&dir, other_id));

        // Even when only ONE decision model remains on disk, the `__none__`
        // disable sentinel must keep `is_active_decision_model` false.
        let _ = std::fs::remove_dir_all(dir.join("dec-beta"));
        disable_active_decision(&dir);
        assert!(installed_decision_companion(&dir).is_none());
        assert!(!is_active_decision_model(&dir, "dec-alpha"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn catalog_parses_d1_2b_decision_entry_from_runtimes_shape() {
        let raw = r#"{
            "id": "d1-2b",
            "name": "LiquidAI d1-2B (2B Decision)",
            "file_name": "d1-2b-q8_0.gguf",
            "sha256": "21ae6d9eb6cbb9f5817786b95f3b08f9ea307abef91acc7726ce852c4d7fa687",
            "quant": "q8_0",
            "role": "decision",
            "min_runtime": "b13377",
            "hf_repo": "LiquidAI/d1-2B-GGUF",
            "hf_file": "d1-2B-Q8_0.gguf",
            "size_bytes": 1846242048,
            "default_ctx": 8192,
            "max_ctx": 65536,
            "default_thinking": false,
            "min_ram_mb": 4096,
            "mmproj": {
                "file_name": "mmproj-d1-2b-q8_0.gguf",
                "sha256": "577bf3ff355e0d68c3c6e06897e4aa3554b371114e063aabc8c8839fc2f3eecc",
                "hf_repo": "LiquidAI/d1-2B-GGUF",
                "hf_file": "mmproj-d1-2B-Q8_0.gguf",
                "size_bytes": 203031872
            },
            "notes": "LFM Open License v1.0",
            "recommended": false
        }"#;
        let m: super::super::catalog::CatalogModel = serde_json::from_str(raw).unwrap();
        assert_eq!(m.id, "d1-2b");
        assert_eq!(m.role.as_deref(), Some("decision"));
        assert_eq!(m.min_runtime.as_deref(), Some("b13377"));
        assert_eq!(m.default_ctx, 8192);
        assert!(m.mmproj.is_some());
        assert_eq!(m.sha256.len(), 64);
    }

    #[test]
    fn inherit_registry_decision_recommendations_promotes_d1_2b_when_unset() {
        let mut d3 = builtin_to_catalog(model_def("d1-2b").unwrap());
        d3.id = "vllm-d3-lite".to_string();
        d3.recommended = false;
        let mut d1 = builtin_to_catalog(model_def("d1-2b").unwrap());
        d1.recommended = false;

        let mut list = vec![d3.clone(), d1.clone()];
        inherit_registry_decision_recommendations(&mut list);
        assert!(!list[0].recommended);
        assert!(list[1].recommended);

        // If the remote catalog already recommends another decision model, leave it untouched.
        d3.recommended = true;
        let mut overridden = vec![d3, d1];
        inherit_registry_decision_recommendations(&mut overridden);
        assert!(overridden[0].recommended);
        assert!(!overridden[1].recommended);
    }
}

#[cfg(test)]
mod quant_override_tests {
    use super::*;

    fn cfg_with_quant(q: &str) -> BuiltinConfig {
        BuiltinConfig {
            quant_override: Some(q.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn single_quant_curated_model_keeps_own_source_and_rejects_other_quants() {
        let spark = builtin_to_catalog(model_def("sparkx2.6-1.7b").expect("sparkx2.6-1.7b"));
        assert!(validate_quant_override(&cfg_with_quant("q4_k_m"), &spark).is_ok());
        let (url, sha, file) = resolve_source(&spark);
        assert!(url.contains("XHToken/Spark-X2.6-1.7B-GGUF"), "url: {url}");
        assert!(url.ends_with("Spark-X2.6-1.7B-Q4_K_M.gguf"), "url: {url}");
        assert_eq!(sha, spark.sha256);
        assert_eq!(file, "sparkx2.6-1.7b-q4_k_m.gguf");

        let err = validate_quant_override(&cfg_with_quant("q8_0"), &spark).unwrap_err();
        assert!(
            err.message
                .contains("unsupported quant 'q8_0' for sparkx2.6-1.7b"),
            "got: {}",
            err.message
        );
    }

    // ---- mmproj (vision projector) source resolution ----

    fn qwen_def() -> super::super::catalog::CatalogModel {
        let def = model_def("qwen3.5-4b").expect("registry entry");
        builtin_to_catalog(def)
    }

    /// The projector source is pinned to the model's own repo under its
    /// canonical local name. `resolve_mmproj_source` takes no cfg — the
    /// projector is quant-independent by construction (there is no override
    /// path to drift onto), unlike the text weights above.
    #[test]
    fn mmproj_source_pins_repo_sha_and_local_name() {
        let (url, sha, file) = resolve_mmproj_source(&qwen_def()).expect("qwen mmproj");
        assert_eq!(
            url,
            "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/mmproj-F16.gguf"
        );
        assert_eq!(
            sha,
            "cd88edcf8d031894960bb0c9c5b9b7e1fea6abee02b9f7ce925a00d12891f864"
        );
        assert_eq!(file, "qwen3.5-4b-mmproj-f16.gguf");
    }

    #[test]
    fn mmproj_source_none_for_text_models() {
        let spark = builtin_to_catalog(model_def("sparkx2.6-1.7b").expect("sparkx2.6-1.7b"));
        let lfm3 = builtin_to_catalog(model_def("lfm3-1.7b").expect("lfm3-1.7b"));
        assert!(resolve_mmproj_source(&spark).is_none());
        assert!(resolve_mmproj_source(&lfm3).is_none());
    }

    fn stale_catalog_entry(id: &str) -> super::super::catalog::CatalogModel {
        super::super::catalog::CatalogModel {
            id: id.to_string(),
            display_name: id.to_string(),
            file_name: "x.gguf".to_string(),
            sha256: "deadbeef".to_string(),
            quant: "q4_k_m".to_string(),
            format: "gguf".to_string(),
            target_hardware: None,
            min_runtime: None,
            hf_repo: "r/x".to_string(),
            hf_file: "x.gguf".to_string(),
            size_bytes: 1,
            default_ctx: 32768,
            max_ctx: None,
            default_thinking: false,
            min_ram_mb: 0,
            notes: String::new(),
            recommended: false,
            temperature: None,
            top_p: None,
            top_k: None,
            min_p: None,
            repeat_penalty: None,
            mmproj: None,
            role: None,
            files: None,
            device_id: None,
        }
    }

    /// The remote catalog is the display list while downloads resolve
    /// through the registry — a stale entry must regain the registry's
    /// projector or the wizard hides the vision badge yet downloads it.
    #[test]
    fn stale_catalog_inherits_registry_mmproj_for_display() {
        let mut base = vec![
            stale_catalog_entry("qwen3.5-4b"),
            stale_catalog_entry("some-catalog-only-id"),
        ];
        inherit_registry_mmproj(&mut base);
        assert!(
            base[0].mmproj.is_some(),
            "registry vision model must regain its projector"
        );
        assert!(
            base[1].mmproj.is_none(),
            "catalog-only ids keep the catalog's word (no inheritance source)"
        );
    }

    // ---- vision-companion identity helpers ----

    #[test]
    fn companion_instance_id_roundtrip() {
        assert_eq!(
            companion_instance_id("minicpm-v-4.7-1b"),
            "builtin-vlm-minicpm-v-4.7-1b"
        );
        assert!(is_companion_instance_id("builtin-vlm-minicpm-v-4.7-1b"));
        // The MAIN builtin id must never match the companion prefix — a
        // sloppy prefix check would hide the main chat backend from lists.
        assert!(!is_companion_instance_id(BUILTIN_INSTANCE_ID));
        assert!(!is_companion_instance_id("openai-gpt4o"));
        assert!(!is_companion_instance_id(""));
    }

    #[test]
    fn vlm_role_resolves_from_registry_and_not_from_main_models() {
        assert!(is_vlm_model("minicpm-v-4.7-1b"), "registry companion entry");
        assert!(is_vlm_model("lfm3-vl-2b"), "registry companion entry");
        for id in ["sparkx2.6-1.7b", "sparkx2.6-4b", "lfm3-1.7b", "qwen3.5-4b"] {
            assert!(!is_vlm_model(id), "{id} is a main model");
        }
    }

    #[test]
    fn companion_ram_gate_is_a_plain_floor() {
        assert!(companion_ram_ok(3000, 2500));
        assert!(!companion_ram_ok(2000, 2500));
        assert!(companion_ram_ok(2500, 2500), "exactly enough is enough");
    }

    #[test]
    fn proc_net_tcp_parser_extracts_only_listening_matching_port() {
        // 29375 in hex = 0x72BF; 8080 = 0x1F90
        let sample = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:72BF 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 1409911 1 00000000 100 0 0 10 0
   1: 0100007F:72BF 0100007F:9999 01 00000000:00000000 00:00000000 00000000     0        0 2222222 1 00000000 100 0 0 10 0
   2: 00000000:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 3333333 1 00000000 100 0 0 10 0
   3: 00000000000000000000000001000000:72BF 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000 0 0 4444444 1
   4: 0100007F:72BF 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 0 1
";
        let inodes = parse_proc_net_tcp_listening_inodes(sample, 29375);
        assert!(inodes.contains(&1409911), "IPv4 LISTEN on 29375");
        assert!(inodes.contains(&4444444), "IPv6 LISTEN on 29375");
        assert!(
            !inodes.contains(&2222222),
            "ESTABLISHED state 01 must be ignored"
        );
        assert!(
            !inodes.contains(&3333333),
            "different port 8080 must be ignored"
        );
        assert!(!inodes.contains(&0), "zero inode must be ignored");
        assert_eq!(inodes.len(), 2);
    }

    #[test]
    fn lsof_pid_parser_rejects_busybox_multicolumn_output_and_protects_pid1_and_self() {
        let busybox =
            "1\t/usr/bin/busybox\t0\t/dev/console\n24591\t/opt/neomind/bin/neomind\t0\t/dev/null\n";
        assert!(
            parse_lsof_pid_lines(busybox, 24591).is_empty(),
            "BusyBox multi-column lsof output must be rejected completely"
        );

        let valid = "\n0\n1\n24591\n12345\n12345\n67890\n";
        assert_eq!(
            parse_lsof_pid_lines(valid, 24591),
            vec![12345, 67890],
            "must drop PID 0, PID 1, self PID, and deduplicate valid PIDs"
        );
    }

    #[test]
    fn rknn3_file_url_resolution_supports_hf_repo_and_explicit_url() {
        let sha_a = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let sha_b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let sha_c = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
        let mut cat = stale_catalog_entry("sparkx2.6-1.7b-rk1828");
        cat.format = MODEL_FORMAT_RKNN3.to_string();
        cat.hf_repo = "camthink-ai/Spark-X2.6-1.7B-RKNN3".to_string();
        cat.files = Some(vec![
            ModelPackageFile {
                file_name: "model.rknn".to_string(),
                role: "model".to_string(),
                sha256: sha_a.to_string(),
                url: None,
                hf_repo: None,
                hf_file: None,
                size_bytes: 10,
            },
            ModelPackageFile {
                file_name: "custom.weight".to_string(),
                role: "weight".to_string(),
                sha256: sha_b.to_string(),
                url: None,
                hf_repo: Some("other-org/weights".to_string()),
                hf_file: Some("sub/custom.weight".to_string()),
                size_bytes: 20,
            },
            ModelPackageFile {
                file_name: "direct.bin".to_string(),
                role: "embed".to_string(),
                sha256: sha_c.to_string(),
                url: Some("https://cdn.example.com/direct.bin".to_string()),
                hf_repo: None,
                hf_file: None,
                size_bytes: 30,
            },
        ]);

        let plan = resolve_rknn3_download_plan(&cat).expect("all files have sources");
        assert_eq!(plan.len(), 3);
        assert!(
            plan[0]
                .1
                .ends_with("/camthink-ai/Spark-X2.6-1.7B-RKNN3/resolve/main/model.rknn"),
            "inherited model-level hf_repo: {}",
            plan[0].1
        );
        assert!(
            plan[1]
                .1
                .ends_with("/other-org/weights/resolve/main/sub/custom.weight"),
            "per-file hf_repo/hf_file: {}",
            plan[1].1
        );
        assert_eq!(plan[2].1, "https://cdn.example.com/direct.bin");

        // Loopback HTTP URLs must be allowed for local test/mirror servers, while
        // plain http:// external URLs and missing/short SHA-256 digests are rejected.
        let mut loopback_cat = cat.clone();
        loopback_cat.files.as_mut().unwrap()[2].url =
            Some("http://127.0.0.1:9999/file.bin".to_string());
        assert!(resolve_rknn3_download_plan(&loopback_cat).is_ok());

        let mut bad_http_cat = cat.clone();
        bad_http_cat.files.as_mut().unwrap()[2].url =
            Some("http://cdn.example.com/direct.bin".to_string());
        let err = resolve_rknn3_download_plan(&bad_http_cat).expect_err("plain http must fail");
        assert!(err.contains("https"), "unexpected err: {err}");

        let mut bad_sha_cat = cat.clone();
        bad_sha_cat.files.as_mut().unwrap()[0].sha256.clear();
        let err = resolve_rknn3_download_plan(&bad_sha_cat).expect_err("empty sha256 must fail");
        assert!(err.contains("sha256"), "unexpected err: {err}");

        // Missing both url and hf_repo must fail clearly with import-local guidance.
        cat.hf_repo.clear();
        let err = resolve_rknn3_download_plan(&cat).expect_err("missing url must error");
        assert!(err.contains("import-local"), "unexpected err: {err}");
    }

    #[test]
    fn disk_space_check_rejects_shortfall_and_credits_existing_bytes() {
        let mb = 1024 * 1024;
        // Unknown filesystem -> fail-open
        assert!(check_download_disk_space(None, 2000 * mb, 0).is_ok());
        // Needs remaining (500 MB) + headroom (64 MB) = 564 MB; 500 MB available fails
        let err = check_download_disk_space(Some(500 * mb), 500 * mb, 0)
            .expect_err("shortfall must fail");
        assert!(err.contains("insufficient disk space"), "{err}");
        // Resume with 300 MB already on disk needs only 200 + 64 = 264 MB -> passes
        assert!(check_download_disk_space(Some(500 * mb), 500 * mb, 300 * mb).is_ok());
        // Already complete -> always Ok even when disk is full
        assert!(check_download_disk_space(Some(10 * mb), 500 * mb, 500 * mb).is_ok());
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn rknn3_multi_file_download_end_to_end_via_local_http_and_sha_check() {
        use crate::server::ServerState;
        use axum::{Router, http::StatusCode, response::IntoResponse, routing::get};
        use sha2::{Digest, Sha256};

        let _serial = builtin_llm_test_serial().lock().unwrap();
        let _dl_guard = download_lock().clone().lock_owned().await;
        let _stopped_pin = {
            let prev = std::env::var("NEOMIND_BUILTIN_LLM_STOPPED").ok();
            // SAFETY: Test-scoped environment override serialized within the test harness.
            unsafe { std::env::set_var("NEOMIND_BUILTIN_LLM_STOPPED", "1") };
            struct Reset(Option<String>);
            impl Drop for Reset {
                fn drop(&mut self) {
                    match &self.0 {
                        // SAFETY: Test-scoped environment override serialized within the test harness.
                        Some(v) => unsafe { std::env::set_var("NEOMIND_BUILTIN_LLM_STOPPED", v) },
                        // SAFETY: Test-scoped environment override serialized within the test harness.
                        None => unsafe { std::env::remove_var("NEOMIND_BUILTIN_LLM_STOPPED") },
                    }
                }
            }
            Reset(prev)
        };

        let payloads: Vec<(&str, &str, Vec<u8>)> = vec![
            ("model.rknn", "model", b"RKNN3_GRAPH_BYTES".to_vec()),
            (
                "model.weight",
                "weight",
                b"RKNN3_WEIGHT_BYTES_012345".to_vec(),
            ),
            ("tok.gguf", "tokenizer", b"GGUF_TOKENIZER_BYTES".to_vec()),
            ("embed.bin", "embed", b"EMBED_TABLE_BYTES_XYZ".to_vec()),
            (
                "rope.safetensors",
                "rope",
                b"ROPE_SAFETENSORS_BYTES".to_vec(),
            ),
        ];

        let mut file_map: HashMap<String, Vec<u8>> = HashMap::new();
        for (name, _, bytes) in &payloads {
            file_map.insert((*name).to_string(), bytes.clone());
        }
        let shared_map = Arc::new(file_map);
        let app = Router::new().route(
            "/files/:name",
            get({
                let map = shared_map.clone();
                move |axum::extract::Path(name): axum::extract::Path<String>| {
                    let map = map.clone();
                    async move {
                        match map.get(&name) {
                            Some(b) => (StatusCode::OK, b.clone()).into_response(),
                            None => (StatusCode::NOT_FOUND, Vec::new()).into_response(),
                        }
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let sha_hex = |b: &[u8]| -> String {
            let mut h = Sha256::new();
            h.update(b);
            format!("{:x}", h.finalize())
        };

        let pkg_files: Vec<ModelPackageFile> = payloads
            .iter()
            .map(|(name, role, bytes)| ModelPackageFile {
                file_name: (*name).to_string(),
                role: (*role).to_string(),
                sha256: sha_hex(bytes),
                url: Some(format!("http://{addr}/files/{name}")),
                hf_repo: None,
                hf_file: None,
                size_bytes: bytes.len() as u64,
            })
            .collect();

        let dir = tempfile::tempdir().unwrap();
        let mut state = ServerState::new_for_testing().await;
        state.data_dir = dir.path().to_path_buf();
        let mdir = models_dir(&state.data_dir);

        let mut cat = stale_catalog_entry("minicpm-v-4.7-dl-test");
        cat.file_name = "model.rknn".to_string();
        cat.sha256 = pkg_files[0].sha256.clone();
        cat.quant = "w4a16".to_string();
        cat.format = MODEL_FORMAT_RKNN3.to_string();
        cat.device_id = Some("native".to_string());
        cat.role = Some("vlm".to_string());
        cat.files = Some(pkg_files);
        let plan = resolve_rknn3_download_plan(&cat).expect("plan");

        super::super::download::clear_download_cancel();
        DL_ACTIVE.store(true, Ordering::SeqCst);
        DL_DOWNLOADED.store(0, Ordering::SeqCst);
        DL_TOTAL.store(0, Ordering::SeqCst);
        let active = DownloadActiveGuard;
        let cfg = BuiltinConfig {
            stopped: true,
            ..Default::default()
        };
        run_builtin_download(
            &state,
            &cfg,
            DownloadJob {
                runtime_metadata: cat.clone(),
                model_id: cat.id.clone(),
                dest: mdir.join(&cat.id).join(&cat.file_name),
                url: String::new(),
                sha: cat.sha256.clone(),
                quant: cat.quant.clone(),
                format: MODEL_FORMAT_RKNN3.to_string(),
                mmproj_src: None,
                rknn3_files: plan.clone(),
                companion_role: Some("vlm".to_string()),
            },
            active,
        )
        .await
        .expect("rknn3 multi-file download succeeds");

        let manifest = load_manifest(&mdir, &cat.id)
            .expect("manifest read")
            .expect("manifest present");
        assert!(manifest.is_rknn3());
        assert_eq!(manifest.device_id.as_deref(), Some("native"));
        assert_eq!(manifest.files.as_ref().map(|v| v.len()), Some(5));
        assert!(manifest.all_required_files_exist(&mdir));
        for (name, _, bytes) in &payloads {
            assert_eq!(
                std::fs::read(mdir.join(&cat.id).join(name)).unwrap(),
                *bytes
            );
        }

        // Corrupt SHA on a constituent file must fail and leave no broken manifest.
        let mut bad_cat = cat.clone();
        bad_cat.id = "bad-sha-rk".to_string();
        let mut bad_plan = plan;
        bad_plan[1].0.sha256 = "0".repeat(64);
        super::super::download::clear_download_cancel();
        DL_ACTIVE.store(true, Ordering::SeqCst);
        let bad_active = DownloadActiveGuard;
        let err = run_builtin_download(
            &state,
            &cfg,
            DownloadJob {
                runtime_metadata: bad_cat.clone(),
                model_id: bad_cat.id.clone(),
                dest: mdir.join(&bad_cat.id).join(&bad_cat.file_name),
                url: String::new(),
                sha: bad_cat.sha256.clone(),
                quant: bad_cat.quant.clone(),
                format: MODEL_FORMAT_RKNN3.to_string(),
                mmproj_src: None,
                rknn3_files: bad_plan,
                companion_role: None,
            },
            bad_active,
        )
        .await
        .expect_err("corrupt constituent sha must fail");
        assert!(err.to_string().contains("sha256 mismatch"), "{err}");
        assert!(load_manifest(&mdir, &bad_cat.id).unwrap().is_none());
        assert!(
            !mdir.join(&bad_cat.id).exists(),
            "incomplete rknn3 download directory must be removed on failure"
        );

        srv.abort();
    }

    #[tokio::test]
    async fn stop_and_wait_ports_waits_for_local_listener_release() {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(!port_is_free_local(port));

        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            drop(listener);
        });

        stop_and_wait_ports(&[port]).await;
        assert!(port_is_free_local(port));
    }

    #[test]
    fn transient_startup_exit_matches_only_startup_exit_errors() {
        assert!(is_transient_startup_exit(
            "server unhealthy: llama-server on :29375 exited during startup: exit status: 1 (see server-29375.log beside the binary)"
        ));
        assert!(!is_transient_startup_exit("did not become healthy in 120s"));
        assert!(!is_transient_startup_exit("no manifest"));
    }

    #[test]
    fn macos_effective_available_memory_recovers_from_sysinfo_compressor_underflow() {
        const GIB: u64 = 1024 * 1024 * 1024;
        // Observed 48 GiB Mac with active compressor: sysinfo reported 34.45 GiB used
        // and only 1.56 GiB available despite ~13.55 GiB reclaimable headroom.
        let total = 48 * GIB;
        let used = (34.45 * GIB as f64) as u64;
        let raw_avail = (1.56 * GIB as f64) as u64;

        let mac_avail = effective_available_memory_bytes(total, used, raw_avail, true);
        assert!(mac_avail > 13 * GIB, "got {mac_avail} bytes");
        let capped = super::super::server::cap_ctx_by_ram(
            65_536,
            total,
            mac_avail,
            1_300_000_000,
            24_576,
            0,
        );
        assert_eq!(capped, 65_536);

        // Linux (is_macos=false) continues to trust raw MemAvailable directly.
        let linux_avail = effective_available_memory_bytes(8 * GIB, 5 * GIB, 2 * GIB, false);
        assert_eq!(linux_avail, 2 * GIB);

        // Real macOS OOM (used >= total, raw_available == 0) must return 0, not total RAM.
        assert_eq!(
            effective_available_memory_bytes(48 * GIB, 48 * GIB, 0, true),
            0
        );
        // Purgeable overlap on macOS must clamp at total RAM.
        assert_eq!(
            effective_available_memory_bytes(16 * GIB, 4 * GIB, 20 * GIB, true),
            16 * GIB
        );
    }

    #[test]
    fn companion_config_decouples_main_ctx_and_ngl() {
        let mut cfg = BuiltinConfig {
            ctx: Some(65_536),
            ngl: Some(99),
            vlm_ctx: None,
            vlm_ngl: None,
            vlm_ngl_auto: false,
            ..Default::default()
        };

        let ccfg = build_companion_config(&cfg);
        assert_eq!(ccfg.ctx, None, "companion must not inherit main ctx");
        assert_eq!(ccfg.ngl, None, "companion must not inherit main ngl");

        cfg.vlm_ctx = Some(16_384);
        cfg.vlm_ngl = Some(20);
        let ccfg = build_companion_config(&cfg);
        assert_eq!(ccfg.ctx, Some(16_384));
        assert_eq!(ccfg.ngl, Some(20));

        cfg.vlm_ngl_auto = true;
        let ccfg = build_companion_config(&cfg);
        assert_eq!(ccfg.ngl, None, "vlm_ngl_auto must clear explicit vlm_ngl");
    }

    #[test]
    fn stop_managed_ports_omits_disabled_companions() {
        let mut cfg = BuiltinConfig {
            port: 29475,
            vlm_enabled: true,
            vlm_port: 29485,
            decision_enabled: true,
            decision_port: 29495,
            ..Default::default()
        };
        assert_eq!(stop_managed_ports(&cfg), vec![29475, 29485, 29495]);

        cfg.vlm_enabled = false;
        assert_eq!(stop_managed_ports(&cfg), vec![29475, 29495]);

        cfg.decision_enabled = false;
        assert_eq!(stop_managed_ports(&cfg), vec![29475]);
    }

    #[test]
    fn rknn3_companion_need_mb_respects_native_and_catalog_floor() {
        // External PCIe RK1828 (or unset device_id) runs in card DDR, not host RAM.
        assert_eq!(rknn3_companion_need_mb(Some("0001:11:00.0"), 1536, 1280), 0);
        assert_eq!(rknn3_companion_need_mb(Some("0001:11:00.0"), 0, 1024), 0);
        assert_eq!(rknn3_companion_need_mb(None, 1536, 1280), 0);

        // Native RK3572 honors catalog min_ram_mb when present.
        assert_eq!(rknn3_companion_need_mb(Some("native"), 1152, 1024), 1152);
        assert_eq!(rknn3_companion_need_mb(Some("native"), 1536, 1280), 1536);

        // Native RK3572 falls back to measured defaults when min_ram_mb is missing.
        assert_eq!(rknn3_companion_need_mb(Some("native"), 0, 1024), 1024);
        assert_eq!(rknn3_companion_need_mb(Some(" NATIVE "), 0, 1280), 1280);

        // 4 GB RK3572 coexistence math: VLM (1152) then Decision (1536) pass; tight RAM skips.
        assert!(companion_ram_ok(
            3400,
            rknn3_companion_need_mb(Some("native"), 1152, 1024)
        ));
        assert!(companion_ram_ok(
            2400,
            rknn3_companion_need_mb(Some("native"), 1536, 1280)
        ));
        assert!(!companion_ram_ok(
            900,
            rknn3_companion_need_mb(Some("native"), 1536, 1280)
        ));
    }
}
