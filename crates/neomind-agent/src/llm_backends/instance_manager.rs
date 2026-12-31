//! LLM Backend Instance Manager
//!
//! This module provides runtime management of multiple LLM backend instances,
//! supporting dynamic backend switching, connection testing, and runtime caching.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use futures::{Stream, StreamExt};
use neomind_core::llm::backend::{
    BackendCapabilities, BackendId, BackendMetrics, EventStreamChunk, LlmError, LlmInput,
    LlmOutput, LlmRuntime, StreamChunk,
};
use neomind_core::llm::detect_vision_capability;
use neomind_storage::{ConnectionTestResult, LlmBackendInstance, LlmBackendStore, LlmBackendType};

/// Cache TTL for local backend health probes (Ollama, llama.cpp).
const LOCAL_HEALTH_TTL_SECS: u64 = 30;
/// Cache TTL for passive/manual cloud backend health observations.
const CLOUD_HEALTH_TTL_SECS: u64 = 6 * 3600;
/// HTTP timeout for zero-inference local health checks (`/api/tags`, `/health`).
const LOCAL_PROBE_TIMEOUT_SECS: u64 = 2;
/// Maximum time list/get handlers wait inline for stale local probes before
/// returning and letting the background task finish populating the cache.
const LOCAL_PROBE_INLINE_WAIT_MS: u64 = 500;

fn is_local_backend_type(backend_type: &LlmBackendType) -> bool {
    matches!(
        backend_type,
        LlmBackendType::Ollama | LlmBackendType::LlamaCpp
    )
}

/// Classify whether an LLM error reflects backend unavailability / auth failure
/// rather than a per-request payload problem (like context overflow or bad input).
pub(crate) fn is_backend_health_error(err: &LlmError) -> bool {
    match err {
        LlmError::BackendUnavailable(_)
        | LlmError::ModelNotFound(_)
        | LlmError::Network(_)
        | LlmError::Timeout(_)
        | LlmError::Io(_) => true,
        LlmError::Api { status, .. } => {
            *status == 401 || *status == 403 || *status == 404 || *status >= 500
        }
        LlmError::ContextOverflow { .. }
        | LlmError::InvalidInput(_)
        | LlmError::Generation(_)
        | LlmError::Serialization(_)
        | LlmError::Unknown(_) => false,
    }
}

fn local_probe_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(LOCAL_PROBE_TIMEOUT_SECS))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn ollama_tags_contains_model(body: &serde_json::Value, configured_model: &str) -> bool {
    let Some(models) = body.get("models").and_then(|v| v.as_array()) else {
        // Minimal/custom health proxies without a `models` array count as healthy on 200 OK.
        return true;
    };
    let target = configured_model.trim();
    if target.is_empty() {
        return true;
    }
    let target_with_latest = (!target.contains(':')).then(|| format!("{target}:latest"));
    models.iter().any(|entry| {
        ["name", "model"].iter().any(|field| {
            entry
                .get(*field)
                .and_then(|v| v.as_str())
                .map(|candidate| {
                    let c = candidate.trim();
                    c.eq_ignore_ascii_case(target)
                        || target_with_latest
                            .as_deref()
                            .is_some_and(|with_tag| c.eq_ignore_ascii_case(with_tag))
                })
                .unwrap_or(false)
        })
    })
}

async fn probe_local_endpoint(inst: &LlmBackendInstance) -> bool {
    let client = local_probe_client();
    match inst.backend_type {
        LlmBackendType::Ollama => {
            let base = inst
                .endpoint
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("http://localhost:11434")
                .trim_end_matches('/');
            let url = format!("{base}/api/tags");
            match client.get(&url).send().await {
                Ok(resp) if resp.status().is_success() => {
                    match resp.json::<serde_json::Value>().await {
                        Ok(json) => ollama_tags_contains_model(&json, &inst.model),
                        Err(_) => false,
                    }
                }
                _ => false,
            }
        }
        LlmBackendType::LlamaCpp => {
            let trimmed = inst
                .endpoint
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("http://127.0.0.1:8080")
                .trim_end_matches('/');
            let base = trimmed
                .strip_suffix("/v1/systemone")
                .or_else(|| trimmed.strip_suffix("/v1"))
                .unwrap_or(trimmed);
            let url = format!("{base}/health");
            let mut req = client.get(&url);
            if let Some(ref key) = inst.api_key
                && !key.is_empty()
            {
                req = req.bearer_auth(key);
            }
            match req.send().await {
                Ok(resp) => resp.status().is_success(),
                Err(_) => false,
            }
        }
        _ => false,
    }
}

struct ProbeFlightGuard {
    id: String,
    probing_ids: Arc<DashMap<String, ()>>,
}

impl Drop for ProbeFlightGuard {
    fn drop(&mut self) {
        self.probing_ids.remove(&self.id);
    }
}

fn record_health_if_version_matches(
    instances: &DashMap<String, LlmBackendInstance>,
    health_cache: &DashMap<String, (bool, Instant)>,
    id: &str,
    expected_updated_at: i64,
    healthy: bool,
) {
    let still_current = instances
        .get(id)
        .map(|inst| inst.updated_at == expected_updated_at)
        .unwrap_or(false);
    if still_current {
        health_cache.insert(id.to_string(), (healthy, Instant::now()));
    }
}

fn wrap_tracked_stream<T: Send + 'static>(
    id: String,
    expected_updated_at: i64,
    instances: Arc<DashMap<String, LlmBackendInstance>>,
    health_cache: Arc<DashMap<String, (bool, Instant)>>,
    inner: Pin<Box<dyn Stream<Item = Result<T, LlmError>> + Send>>,
) -> Pin<Box<dyn Stream<Item = Result<T, LlmError>> + Send>> {
    Box::pin(futures::stream::unfold(
        (
            inner,
            id,
            expected_updated_at,
            instances,
            health_cache,
            false,
        ),
        |(mut stream, id, expected_updated_at, instances, cache, mut marked_ok)| async move {
            let item = stream.next().await?;
            match &item {
                Ok(_) => {
                    if !marked_ok {
                        record_health_if_version_matches(
                            &instances,
                            &cache,
                            &id,
                            expected_updated_at,
                            true,
                        );
                        marked_ok = true;
                    }
                }
                Err(e) if is_backend_health_error(e) => {
                    record_health_if_version_matches(
                        &instances,
                        &cache,
                        &id,
                        expected_updated_at,
                        false,
                    );
                }
                Err(_) => {}
            }
            Some((
                item,
                (stream, id, expected_updated_at, instances, cache, marked_ok),
            ))
        },
    ))
}

/// Transparent runtime wrapper that updates `health_cache` passively from real
/// LLM requests without issuing synthetic probe traffic. Guards writes with
/// `config_updated_at` so stale in-flight requests cannot poison edited/removed configs.
struct HealthTrackingRuntime {
    id: String,
    config_updated_at: i64,
    inner: Arc<dyn LlmRuntime>,
    instances: Arc<DashMap<String, LlmBackendInstance>>,
    health_cache: Arc<DashMap<String, (bool, Instant)>>,
}

#[async_trait::async_trait]
impl LlmRuntime for HealthTrackingRuntime {
    fn backend_id(&self) -> BackendId {
        self.inner.backend_id()
    }

    fn model_name(&self) -> &str {
        self.inner.model_name()
    }

    fn is_rknn3(&self) -> bool {
        self.inner.is_rknn3()
    }

    async fn is_available(&self) -> bool {
        self.inner.is_available().await
    }

    async fn warmup(&self) -> Result<(), LlmError> {
        self.inner.warmup().await
    }

    async fn generate(&self, input: LlmInput) -> Result<LlmOutput, LlmError> {
        let res = self.inner.generate(input).await;
        match &res {
            Ok(_) => {
                record_health_if_version_matches(
                    &self.instances,
                    &self.health_cache,
                    &self.id,
                    self.config_updated_at,
                    true,
                );
            }
            Err(e) if is_backend_health_error(e) => {
                record_health_if_version_matches(
                    &self.instances,
                    &self.health_cache,
                    &self.id,
                    self.config_updated_at,
                    false,
                );
            }
            Err(_) => {}
        }
        res
    }

    async fn generate_stream(
        &self,
        input: LlmInput,
    ) -> Result<Pin<Box<dyn Stream<Item = StreamChunk> + Send>>, LlmError> {
        match self.inner.generate_stream(input).await {
            Ok(stream) => Ok(wrap_tracked_stream(
                self.id.clone(),
                self.config_updated_at,
                self.instances.clone(),
                self.health_cache.clone(),
                stream,
            )),
            Err(e) => {
                if is_backend_health_error(&e) {
                    record_health_if_version_matches(
                        &self.instances,
                        &self.health_cache,
                        &self.id,
                        self.config_updated_at,
                        false,
                    );
                }
                Err(e)
            }
        }
    }

    async fn generate_stream_events(
        &self,
        input: LlmInput,
    ) -> Result<Pin<Box<dyn Stream<Item = EventStreamChunk> + Send>>, LlmError> {
        match self.inner.generate_stream_events(input).await {
            Ok(stream) => Ok(wrap_tracked_stream(
                self.id.clone(),
                self.config_updated_at,
                self.instances.clone(),
                self.health_cache.clone(),
                stream,
            )),
            Err(e) => {
                if is_backend_health_error(&e) {
                    record_health_if_version_matches(
                        &self.instances,
                        &self.health_cache,
                        &self.id,
                        self.config_updated_at,
                        false,
                    );
                }
                Err(e)
            }
        }
    }

    async fn generate_to_completion(&self, input: LlmInput) -> Result<LlmOutput, LlmError> {
        let res = self.inner.generate_to_completion(input).await;
        match &res {
            Ok(_) => {
                record_health_if_version_matches(
                    &self.instances,
                    &self.health_cache,
                    &self.id,
                    self.config_updated_at,
                    true,
                );
            }
            Err(e) if is_backend_health_error(e) => {
                record_health_if_version_matches(
                    &self.instances,
                    &self.health_cache,
                    &self.id,
                    self.config_updated_at,
                    false,
                );
            }
            Err(_) => {}
        }
        res
    }

    fn max_context_length(&self) -> usize {
        self.inner.max_context_length()
    }

    fn estimate_tokens(&self, text: &str) -> usize {
        self.inner.estimate_tokens(text)
    }

    fn supports_multimodal(&self) -> bool {
        self.inner.supports_multimodal()
    }

    fn replays_reasoning(&self) -> bool {
        self.inner.replays_reasoning()
    }

    fn capabilities(&self) -> BackendCapabilities {
        self.inner.capabilities()
    }

    fn metrics(&self) -> BackendMetrics {
        self.inner.metrics()
    }
}

use super::backends::create_backend;
#[cfg(feature = "llamacpp")]
use super::backends::llamacpp::{LlamaCppConfig, LlamaCppRuntime};
use super::backends::ollama::{OllamaConfig, OllamaRuntime, detect_model_context};

/// Honor an explicitly configured backend `max_context` (anything other than
/// unset `0` or the constructor default `4_096`) while capping against the
/// probed server ceiling and `NEOMIND_MAX_CONTEXT` so a 131K server never
/// silently raises a smaller configured 16K/32K/64K budget.
pub(crate) fn resolve_probed_max_context(
    stored_ctx: usize,
    detected_ctx: usize,
    env_cap: usize,
) -> usize {
    let capped_detected = detected_ctx.min(env_cap);
    if stored_ctx == 0 || stored_ctx == 4_096 {
        capped_detected
    } else {
        stored_ctx.min(capped_detected)
    }
}

/// Update thinking support from `/props` without letting an empty/placeholder
/// `/props` response erase a configured `supports_thinking = true`. When `/props`
/// reports a concrete non-placeholder model name, its detection is authoritative
/// so swapping a server GGUF to a non-thinking model updates cleanly.
#[allow(dead_code)]
pub(crate) fn resolve_llamacpp_thinking_support(
    stored_supports_thinking: bool,
    probed_supports_thinking: bool,
    probed_model_known: bool,
) -> bool {
    if probed_model_known {
        probed_supports_thinking
    } else {
        stored_supports_thinking || probed_supports_thinking
    }
}

/// Builtin `llama-server` / `neomind-rkllm-server` instances are managed by NeoMind
/// itself, so live `/props` `n_ctx` is authoritative and heals any stale cold-catalog
/// fallback (`32_768`) left in storage. External backends retain explicit smaller budgets.
#[allow(dead_code)]
pub(crate) fn resolve_llamacpp_probed_max_context(
    is_builtin: bool,
    stored_ctx: usize,
    detected_ctx: usize,
    env_cap: usize,
) -> usize {
    if is_builtin {
        detected_ctx.min(env_cap)
    } else {
        resolve_probed_max_context(stored_ctx, detected_ctx, env_cap)
    }
}

/// Ensure an instance has correct capabilities.
///
/// Synchronizes the stored `supports_multimodal` flag with neomind-core's
/// layered detection (LiteLLM registry → conservative heuristic → false),
/// unless the user has explicitly overridden it via `multimodal_user_override`.
///
/// Resolution order:
/// 1. **User override** (`multimodal_user_override = Some(v)`) — sacred, never touched.
/// 2. **Auto-detection** — layered detector; both upgrades and downgrades are applied.
///
/// `multimodal_source` is set to `"user_override"` when the user has overridden,
/// `"registry"` if the layered detector found the model in LiteLLM, or
/// `"heuristic"` otherwise. Runtime API sources (`/api/show`, `/props`) are
/// tracked separately when the runtime refreshes them.
///
/// Called from two paths: the chat/instance-manager path (on every list/load)
/// and the scheduled-agent runtime path (`get_llm_runtime_for_agent`). The
/// latter loads backends directly from storage, so without this refresh any
/// stale DB row (e.g. `supports_multimodal=true` written by a pre-layered-
/// detection version) would cause text models to be treated as multimodal on
/// the agent path while chat correctly reported them as text-only.
pub(crate) fn ensure_instance_capabilities(mut instance: LlmBackendInstance) -> LlmBackendInstance {
    // User override is sacred — never auto-correct.
    if let Some(user_val) = instance.capabilities.multimodal_user_override {
        if instance.capabilities.supports_multimodal != user_val
            || instance.capabilities.multimodal_source.as_deref() != Some("user_override")
        {
            tracing::info!(
                backend_id = %instance.id,
                model = %instance.model,
                user_override = user_val,
                "Preserving user multimodal override"
            );
            instance.capabilities.supports_multimodal = user_val;
            instance.capabilities.multimodal_source = Some("user_override".to_string());
        }
        return instance;
    }

    // Runtime API detection (Ollama /api/show) is also authoritative — it
    // reflects what the actual model file can do, which is more accurate
    // than name-based heuristic for models like gemma3 (multimodal but not
    // in our heuristic table). Don't downgrade it to a heuristic guess.
    // The background refresh loop will re-query /api/show periodically.
    if instance.capabilities.multimodal_source.as_deref() == Some("runtime_api") {
        return instance;
    }

    // Decision backends derive vision support from `/v1/models` `input_modalities`
    // or RKNN3 package files — never overwrite them with chat-model name heuristics.
    if instance.capabilities.decision.is_some() {
        return instance;
    }

    // No user override, no live runtime probe — sync to layered detection. Both upgrade and downgrade
    // are allowed; the legacy "only upgrade" behavior caused sticky false
    // positives (e.g. qwen3.5:2b-mlx misclassified as multimodal).
    let detected_multimodal = detect_vision_capability(&instance.model);

    if instance.capabilities.supports_multimodal != detected_multimodal {
        // Value changed — must update. Compute new source based on which layer
        // produced the value.
        let source: Option<&str> =
            if neomind_core::llm::registry::lookup_vision(&instance.model).is_some() {
                Some("registry")
            } else if neomind_core::llm::registry::heuristic_vision_match(&instance.model) {
                Some("heuristic")
            } else {
                None
            };
        tracing::info!(
            backend_id = %instance.id,
            backend_type = ?instance.backend_type,
            model = %instance.model,
            old_multimodal = instance.capabilities.supports_multimodal,
            new_multimodal = detected_multimodal,
            source = ?source,
            "Syncing multimodal capability to layered-detected value"
        );
        instance.capabilities.supports_multimodal = detected_multimodal;
        instance.capabilities.multimodal_source = source.map(str::to_string);
    } else if instance.capabilities.multimodal_source.is_none() {
        // Value already correct but source is unset (legacy row from before
        // this field was added). Backfill the source without changing the
        // value. If a previous "runtime_api" source was set, we leave it
        // alone — the value came from a runtime probe and we have no reason
        // to relabel it.
        let source: Option<&str> =
            if neomind_core::llm::registry::lookup_vision(&instance.model).is_some() {
                Some("registry")
            } else if neomind_core::llm::registry::heuristic_vision_match(&instance.model) {
                Some("heuristic")
            } else {
                None
            };
        instance.capabilities.multimodal_source = source.map(str::to_string);
    }
    instance
}

/// LLM backend instance manager
///
/// Manages multiple LLM backend instances with runtime caching,
/// active backend switching, and connection testing.
pub struct LlmBackendInstanceManager {
    /// Storage for persistent configuration
    storage: Arc<LlmBackendStore>,

    /// Cached instances (in-memory) - using DashMap for concurrent access without explicit locking
    instances: Arc<DashMap<String, LlmBackendInstance>>,

    /// Currently active backend ID
    active_id: Arc<RwLock<Option<String>>>,

    /// Runtime cache (LlmRuntime instances) - using DashMap for concurrent access
    runtime_cache: Arc<DashMap<String, Arc<dyn LlmRuntime>>>,

    /// Cached `/v1/systemone` gateways `(cache_key, gateway)` to reuse HTTP keep-alive
    /// pools per instance while keeping `ActiveGatewayRegistry` synchronized across eviction.
    decision_runtime_cache:
        Arc<DashMap<String, (String, Arc<neomind_core::decision::DecisionGateway>)>>,

    /// Health check results cache
    health_cache: Arc<DashMap<String, (bool, Instant)>>,

    /// Single-flight guard for in-flight local health probes
    probing_ids: Arc<DashMap<String, ()>>,
}

impl LlmBackendInstanceManager {
    /// Create a new instance manager
    pub fn new(storage: Arc<LlmBackendStore>) -> Self {
        // Get active backend ID. Do NOT auto-seed a default backend here.
        // On a fresh install with nothing configured, active_id stays None and
        // downstream (get_active_runtime) returns a clear "No active LLM backend
        // configured" error; the UI then prompts the user to add one manually.
        // Previously this force-created a "Default Ollama" placeholder pointing at
        // localhost:11434/ministral-3:3b, which looked configured but never worked
        // on devices without that exact Ollama model installed.
        let active_id = storage.get_active_backend_id().unwrap_or_default();

        // Load instances from storage. No default is created above, so on a fresh
        // install this is empty until the user adds a backend via the UI/API.
        // Apply capability correction to ensure consistency with list_instances/get_instance
        let instances: Vec<(String, LlmBackendInstance)> = storage
            .load_all_instances()
            .unwrap_or_default()
            .into_iter()
            .map(|inst| {
                let corrected = ensure_instance_capabilities(inst);
                (corrected.id.clone(), corrected)
            })
            .collect();

        Self {
            storage,
            instances: Arc::new(DashMap::from_iter(instances)),
            active_id: Arc::new(RwLock::new(active_id)),
            runtime_cache: Arc::new(DashMap::new()),
            decision_runtime_cache: Arc::new(DashMap::new()),
            health_cache: Arc::new(DashMap::new()),
            probing_ids: Arc::new(DashMap::new()),
        }
    }

    /// Get the active backend instance
    pub fn get_active_instance(&self) -> Option<LlmBackendInstance> {
        let active_id = self.active_id.read().ok()?.clone();
        active_id.and_then(|id| {
            self.instances
                .get(&id)
                .map(|item| ensure_instance_capabilities(item.value().clone()))
        })
    }

    /// Get the active runtime (with caching)
    pub async fn get_active_runtime(&self) -> Result<Arc<dyn LlmRuntime>, LlmError> {
        let active_id = {
            let active_id = self.active_id.read().map_err(|_| {
                LlmError::InvalidInput("Failed to acquire active_id read lock".to_string())
            })?;
            active_id.clone()
        };

        let id = active_id.ok_or_else(|| {
            LlmError::InvalidInput("No active LLM backend configured".to_string())
        })?;

        self.get_runtime(&id).await
    }

    /// Get runtime for a specific backend instance
    pub async fn get_runtime(&self, id: &str) -> Result<Arc<dyn LlmRuntime>, LlmError> {
        let id = neomind_core::builtin_llm::manifest::normalize_builtin_instance_id(id);
        // Check cache first - DashMap read is lock-free
        if let Some(runtime) = self.runtime_cache.get(id) {
            return Ok(runtime.clone());
        }

        // Get instance configuration - DashMap read is lock-free
        // Apply capability correction to ensure consistent capabilities
        let instance = self
            .instances
            .get(id)
            .map(|item| ensure_instance_capabilities(item.value().clone()))
            .ok_or_else(|| LlmError::BackendUnavailable(format!("Backend instance {}", id)))?;

        if instance.capabilities.is_decision_only() || id.starts_with("builtin-decision-") {
            return Err(LlmError::InvalidInput(format!(
                "Backend instance {id} is decision-only (/v1/systemone) and cannot be used as a chat/VLM runtime"
            )));
        }

        let config_updated_at = instance.updated_at;

        // Create runtime from instance and wrap it so real LLM calls keep health_cache current.
        let inner_runtime = match self.create_runtime(&instance).await {
            Ok(runtime) => runtime,
            Err(e) => {
                if is_backend_health_error(&e) {
                    record_health_if_version_matches(
                        &self.instances,
                        &self.health_cache,
                        id,
                        config_updated_at,
                        false,
                    );
                }
                return Err(e);
            }
        };
        let runtime: Arc<dyn LlmRuntime> = Arc::new(HealthTrackingRuntime {
            id: id.to_string(),
            config_updated_at,
            inner: inner_runtime,
            instances: self.instances.clone(),
            health_cache: self.health_cache.clone(),
        });

        // Cache the runtime
        self.runtime_cache.insert(id.to_string(), runtime.clone());

        Ok(runtime)
    }

    /// Create a runtime from an instance configuration
    async fn create_runtime(
        &self,
        instance: &LlmBackendInstance,
    ) -> Result<Arc<dyn LlmRuntime>, LlmError> {
        let mut instance = instance.clone();
        // Build config based on backend type
        let runtime: Arc<dyn LlmRuntime> = if matches!(
            instance.backend_type,
            LlmBackendType::Ollama
        ) {
            // For Ollama, create runtime and detect capabilities from /api/show
            let endpoint = instance
                .endpoint
                .as_deref()
                .unwrap_or("http://localhost:11434");

            let config = OllamaConfig::new(&instance.model)
                .with_endpoint(endpoint)
                .with_timeout_secs(env_timeout_secs("OLLAMA_TIMEOUT_SECS", 180));

            let ollama_runtime = OllamaRuntime::new(config)
                .map_err(|e| LlmError::BackendUnavailable(e.to_string()))?;

            // Try to detect capabilities from /api/show endpoint first,
            // fall back to stored capabilities
            let detected = ollama_runtime.fetch_capabilities_from_api().await;

            let (multimodal, thinking, tools, max_ctx) = match &detected {
                Some(caps) => {
                    // Update stored capabilities if detection succeeded and values differ.
                    // CRITICAL: respect user override — only update fields that aren't
                    // explicitly overridden by the user.
                    let user_override = instance.capabilities.multimodal_user_override;
                    // Effective "old" multimodal depends on override
                    let old_multimodal =
                        user_override.unwrap_or(instance.capabilities.supports_multimodal);
                    let multimodal_changed = old_multimodal != caps.supports_multimodal;
                    let cap = std::env::var("NEOMIND_MAX_CONTEXT")
                        .ok()
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(usize::MAX);
                    let effective_ctx = resolve_probed_max_context(
                        instance.capabilities.max_context,
                        caps.max_context,
                        cap,
                    );
                    let other_changed = instance.capabilities.supports_thinking
                        != caps.supports_thinking
                        || instance.capabilities.supports_tools != caps.supports_tools
                        || instance.capabilities.max_context != effective_ctx;
                    if multimodal_changed || other_changed {
                        tracing::info!(
                            backend_id = %instance.id,
                            model = %instance.model,
                            old_ctx = instance.capabilities.max_context,
                            new_ctx = effective_ctx,
                            user_override = ?user_override,
                            "Updated Ollama capabilities from /api/show"
                        );
                        let mut updated = instance.clone();
                        // Only write multimodal if user hasn't overridden it.
                        // If user_override is Some, the override value is authoritative;
                        // we still record source = "runtime_api" so the next refresh
                        // cycle can re-evaluate, but we never overwrite the user's choice.
                        if user_override.is_none() {
                            updated.capabilities.supports_multimodal = caps.supports_multimodal;
                        }
                        updated.capabilities.supports_thinking = caps.supports_thinking;
                        updated.capabilities.supports_tools = caps.supports_tools;
                        updated.capabilities.max_context = effective_ctx;
                        // Always update source to indicate the runtime API was consulted
                        // (but only when there's no user override, since override is authoritative).
                        if user_override.is_none() {
                            updated.capabilities.multimodal_source =
                                Some("runtime_api".to_string());
                        }
                        if let Err(e) = self.storage.save_instance(&updated) {
                            tracing::warn!(
                                error = %e,
                                instance_id = %instance.id,
                                "Failed to persist updated instance capabilities; in-memory value is current but will revert on restart"
                            );
                        }
                        self.instances.insert(instance.id.clone(), updated.clone());
                        instance = updated;
                    }
                    // For runtime override: if user has override, use their value;
                    // otherwise use the /api/show value.
                    let runtime_multimodal = user_override.unwrap_or(caps.supports_multimodal);
                    (
                        runtime_multimodal,
                        caps.supports_thinking,
                        caps.supports_tools,
                        effective_ctx,
                    )
                }
                None => {
                    tracing::debug!(
                        backend_id = %instance.id,
                        "Could not detect Ollama capabilities from /api/show, using stored values"
                    );
                    let caps = &instance.capabilities;
                    // Fallback to name-based context detection if stored value is 0
                    let max_ctx = if caps.max_context > 0 {
                        caps.max_context
                    } else {
                        let detected = detect_model_context(&instance.model);
                        tracing::info!(
                            backend_id = %instance.id,
                            model = %instance.model,
                            detected_context = detected,
                            "Using name-based context detection as fallback"
                        );
                        detected
                    };
                    (
                        caps.supports_multimodal,
                        caps.supports_thinking,
                        caps.supports_tools,
                        max_ctx,
                    )
                }
            };

            let ollama_runtime =
                ollama_runtime.with_capabilities_override(multimodal, thinking, tools, max_ctx);

            Arc::new(ollama_runtime) as Arc<dyn LlmRuntime>
        } else if matches!(instance.backend_type, LlmBackendType::LlamaCpp) {
            #[cfg(feature = "llamacpp")]
            {
                // For llama.cpp, create runtime with proper config and capabilities override
                let mut config = LlamaCppConfig::new(&instance.model)
                    .with_endpoint(
                        instance
                            .endpoint
                            .as_deref()
                            .unwrap_or("http://127.0.0.1:8080"),
                    )
                    .with_timeout_secs(env_timeout_secs("LLAMACPP_TIMEOUT_SECS", 600));

                if let Some(ref key) = instance.api_key {
                    config = config.with_api_key(key);
                }

                let llamacpp_runtime = LlamaCppRuntime::new(config)
                    .map_err(|e| LlmError::BackendUnavailable(e.to_string()))?;

                // Try to detect capabilities from /props endpoint first,
                // fall back to stored capabilities
                let detected = llamacpp_runtime.detect_capabilities().await;

                let (multimodal, thinking, tools, max_ctx, is_rknn3) = match &detected {
                    Some(caps) => {
                        // Update stored capabilities if detection succeeded and values differ.
                        // Respect user override — only update fields that aren't explicitly
                        // overridden by the user. Same pattern as the Ollama path above.
                        let user_override = instance.capabilities.multimodal_user_override;
                        let old_multimodal =
                            user_override.unwrap_or(instance.capabilities.supports_multimodal);
                        let cap = std::env::var("NEOMIND_MAX_CONTEXT")
                            .ok()
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(usize::MAX);
                        let effective_ctx = resolve_llamacpp_probed_max_context(
                            instance.is_builtin,
                            instance.capabilities.max_context,
                            caps.max_context,
                            cap,
                        );
                        let resolved_thinking = resolve_llamacpp_thinking_support(
                            instance.capabilities.supports_thinking,
                            caps.supports_thinking,
                            caps.has_concrete_model_name,
                        );
                        let multimodal_changed = old_multimodal != caps.supports_multimodal;
                        let other_changed = instance.capabilities.max_context != effective_ctx
                            || instance.capabilities.supports_tools != caps.supports_tools
                            || instance.capabilities.supports_thinking != resolved_thinking
                            || instance.is_rknn3 != caps.is_rknn3;
                        if multimodal_changed || other_changed {
                            tracing::info!(
                                backend_id = %instance.id,
                                old_multimodal = instance.capabilities.supports_multimodal,
                                new_multimodal = caps.supports_multimodal,
                                old_ctx = instance.capabilities.max_context,
                                new_ctx = effective_ctx,
                                is_rknn3 = caps.is_rknn3,
                                user_override = ?user_override,
                                "Updated llama.cpp capabilities from /props detection"
                            );
                            let mut updated = instance.clone();
                            if user_override.is_none() {
                                updated.capabilities.supports_multimodal = caps.supports_multimodal;
                                updated.capabilities.multimodal_source =
                                    Some("runtime_api".to_string());
                            }
                            updated.capabilities.supports_thinking = resolved_thinking;
                            updated.capabilities.supports_tools = caps.supports_tools;
                            updated.capabilities.max_context = effective_ctx;
                            updated.is_rknn3 = caps.is_rknn3;
                            if let Err(e) = self.storage.save_instance(&updated) {
                                tracing::warn!(
                                    error = %e,
                                    instance_id = %instance.id,
                                    "Failed to persist updated instance capabilities; in-memory value is current but will revert on restart"
                                );
                            }
                            self.instances.insert(instance.id.clone(), updated.clone());
                            instance = updated;
                        }
                        let runtime_multimodal = user_override.unwrap_or(caps.supports_multimodal);
                        (
                            runtime_multimodal,
                            resolved_thinking,
                            caps.supports_tools,
                            effective_ctx,
                            caps.is_rknn3,
                        )
                    }
                    None => {
                        tracing::debug!(
                            backend_id = %instance.id,
                            is_rknn3 = instance.is_rknn3,
                            "Could not detect llama.cpp capabilities from /props, using stored values"
                        );
                        let caps = &instance.capabilities;
                        (
                            caps.supports_multimodal,
                            caps.supports_thinking,
                            caps.supports_tools,
                            caps.max_context,
                            instance.is_rknn3,
                        )
                    }
                };

                let llamacpp_runtime = llamacpp_runtime
                    .with_capabilities_override(multimodal, thinking, tools, max_ctx)
                    .with_rknn3(is_rknn3);

                Arc::new(llamacpp_runtime) as Arc<dyn LlmRuntime>
            }
            #[cfg(not(feature = "llamacpp"))]
            {
                return Err(LlmError::BackendUnavailable(
                    "llamacpp feature not enabled".to_string(),
                ));
            }
        } else {
            // For cloud backends (OpenAI-compatible providers), construct a
            // CloudRuntime and apply a capabilities override derived from the
            // stored instance — mirroring the Ollama / llama.cpp branches above.
            //
            // This override is REQUIRED. Without it the runtime falls back to
            // the `is_vision_model()` name heuristic, which can disagree with
            // the authoritative stored capabilities and report text-only models
            // (e.g. DeepSeek-V4, Qwen text tiers) as multimodal. The chat then
            // sends `image_url` content parts and the upstream API rejects the
            // request with `unknown variant image_url, expected text`.
            #[cfg(feature = "cloud")]
            {
                use super::backends::openai::{CloudConfig, CloudProvider, CloudRuntime};

                let provider = match instance.backend_type {
                    LlmBackendType::OpenAi => Some(CloudProvider::OpenAI),
                    LlmBackendType::Anthropic => Some(CloudProvider::Anthropic),
                    LlmBackendType::Google => Some(CloudProvider::Google),
                    LlmBackendType::XAi => Some(CloudProvider::Grok),
                    LlmBackendType::Qwen => Some(CloudProvider::Qwen),
                    LlmBackendType::DeepSeek => Some(CloudProvider::DeepSeek),
                    LlmBackendType::GLM => Some(CloudProvider::GLM),
                    LlmBackendType::MiniMax => Some(CloudProvider::MiniMax),
                    // Ollama / LlamaCpp are handled by earlier branches; any
                    // future type falls through to generic construction.
                    _ => None,
                };

                match provider {
                    Some(provider) => {
                        let mut cfg: CloudConfig = serde_json::from_value(serde_json::json!({
                            "base_url": instance.endpoint,
                            "model": instance.model,
                            // api_key is a required non-optional field on CloudConfig.
                            "api_key": instance.api_key.clone().unwrap_or_default(),
                        }))
                        .map_err(|e| LlmError::BackendUnavailable(e.to_string()))?;
                        cfg.provider = provider;
                        // Per-provider timeout override, unified default 300s:
                        // agent executions issue long multi-step calls, and the
                        // implicit serde default (60s) was too tight once this
                        // became the single factory for chat AND agents (M0-2).
                        // A longer timeout only waits longer on hung backends.
                        let timeout_env = match instance.backend_type {
                            LlmBackendType::OpenAi => "OPENAI_TIMEOUT_SECS",
                            LlmBackendType::Anthropic => "ANTHROPIC_TIMEOUT_SECS",
                            LlmBackendType::Google => "GOOGLE_TIMEOUT_SECS",
                            LlmBackendType::XAi => "XAI_TIMEOUT_SECS",
                            LlmBackendType::Qwen => "QWEN_TIMEOUT_SECS",
                            LlmBackendType::DeepSeek => "DEEPSEEK_TIMEOUT_SECS",
                            LlmBackendType::GLM => "GLM_TIMEOUT_SECS",
                            LlmBackendType::MiniMax => "MINIMAX_TIMEOUT_SECS",
                            _ => "",
                        };
                        if !timeout_env.is_empty() {
                            cfg.timeout_secs = env_timeout_secs(timeout_env, 300);
                        }

                        if instance.capabilities.max_context > 0 && cfg.max_context.is_none() {
                            cfg.max_context = Some(instance.capabilities.max_context);
                        }

                        let runtime = CloudRuntime::new(cfg)
                            .map_err(|e| LlmError::BackendUnavailable(e.to_string()))?;

                        // Effective multimodal honors the user override (sacred);
                        // all other capability fields come straight from storage.
                        let caps = &instance.capabilities;
                        let effective_multimodal = caps
                            .multimodal_user_override
                            .unwrap_or(caps.supports_multimodal);
                        let runtime = runtime.with_capabilities_override(
                            effective_multimodal,
                            caps.supports_thinking,
                            caps.supports_tools,
                            caps.max_context,
                        );

                        Arc::new(runtime) as Arc<dyn LlmRuntime>
                    }
                    None => {
                        let config = serde_json::json!({
                            "base_url": instance.endpoint,
                            "model": instance.model,
                            "api_key": instance.api_key,
                        });
                        create_backend(instance.backend_name(), &config)
                            .map_err(|e| LlmError::BackendUnavailable(e.to_string()))?
                    }
                }
            }
            #[cfg(not(feature = "cloud"))]
            {
                let config = serde_json::json!({
                    "base_url": instance.endpoint,
                    "model": instance.model,
                    "api_key": instance.api_key,
                });
                create_backend(instance.backend_name(), &config)
                    .map_err(|e| LlmError::BackendUnavailable(e.to_string()))?
            }
        };

        // Backfill the declared reasoning capabilities from the runtime back
        // into the persisted instance capabilities, so the frontend can render
        // the correct thinking-effort control (ReadOnly vs Boolean vs Level).
        // Best-effort: a stale DB row with no reasoning gets populated; a
        // failure to persist is non-fatal (in-memory value stays current).
        let reasoning = runtime.capabilities().reasoning.clone();
        let stored = instance.capabilities.reasoning.as_ref().map(|r| {
            (
                r.supported_efforts.clone(),
                r.default_effort.clone(),
                r.mandatory,
                r.control.clone(),
            )
        });
        let runtime_tuple = (
            reasoning
                .supported_efforts
                .iter()
                .map(|e| e.as_str().to_string())
                .collect::<Vec<_>>(),
            reasoning.default_effort.map(|e| e.as_str().to_string()),
            reasoning.mandatory,
            match reasoning.control {
                neomind_core::ReasoningControl::ReadOnly => "readonly",
                neomind_core::ReasoningControl::Boolean => "boolean",
                neomind_core::ReasoningControl::Level => "level",
                neomind_core::ReasoningControl::Effort => "effort",
            }
            .to_string(),
        );
        if stored.as_ref() != Some(&runtime_tuple) {
            let mut updated = instance.clone();
            updated.capabilities.reasoning = Some(neomind_storage::ReasoningCapabilities {
                supported_efforts: runtime_tuple.0,
                default_effort: runtime_tuple.1,
                mandatory: runtime_tuple.2,
                control: runtime_tuple.3,
            });
            if let Err(e) = self.storage.save_instance(&updated) {
                tracing::warn!(
                    error = %e,
                    instance_id = %instance.id,
                    "Failed to persist backfilled reasoning capabilities; in-memory value is current"
                );
            }
            self.instances.insert(instance.id.clone(), updated);
        }

        Ok(runtime)
    }

    /// Set the active backend
    pub async fn set_active(&self, id: &str) -> Result<(), LlmError> {
        let id = neomind_core::builtin_llm::manifest::normalize_builtin_instance_id(id);
        // Atomically verify instance exists via DashMap reference guard.
        // Holding the guard prevents concurrent removal until we finish.
        let guard = self
            .instances
            .get(id)
            .ok_or_else(|| LlmError::BackendUnavailable(format!("Backend instance {}", id)))?;
        if guard.capabilities.is_decision_only() {
            return Err(LlmError::InvalidInput(format!(
                "Backend instance {id} is decision-only (/v1/systemone) and cannot be activated for chat"
            )));
        }
        drop(guard);

        // Clear runtime cache when switching
        self.runtime_cache.clear();
        self.decision_runtime_cache.clear();
        neomind_core::decision::clear_instance_shared_gateways();

        // Update storage
        self.storage
            .set_active_backend(id)
            .map_err(|e| LlmError::InvalidInput(e.to_string()))?;

        // Update in-memory state
        let mut active_id = self.active_id.write().map_err(|_| {
            LlmError::InvalidInput("Failed to acquire active_id write lock".to_string())
        })?;
        *active_id = Some(id.to_string());

        Ok(())
    }

    /// Clear the active backend pointer (no backend active afterwards).
    ///
    /// Used when the active backend is being torn down — e.g. the builtin
    /// model's files are deleted, so "active" would point at a dead server.
    pub async fn clear_active(&self) -> Result<(), LlmError> {
        // Clear runtime cache when switching
        self.runtime_cache.clear();
        self.decision_runtime_cache.clear();
        neomind_core::decision::clear_instance_shared_gateways();

        // Update storage
        self.storage
            .clear_active_backend()
            .map_err(|e| LlmError::InvalidInput(e.to_string()))?;

        // Update in-memory state
        let mut active_id = self.active_id.write().map_err(|_| {
            LlmError::InvalidInput("Failed to acquire active_id write lock".to_string())
        })?;
        *active_id = None;

        Ok(())
    }

    /// Add or update an instance
    pub async fn upsert_instance(&self, mut instance: LlmBackendInstance) -> Result<(), LlmError> {
        // Validate
        instance.validate().map_err(LlmError::InvalidInput)?;

        let id = instance.id.clone();
        // Bump updated_at monotonically on edits so stale in-flight HealthTrackingRuntime
        // or probe tasks from the prior config cannot pollute health_cache.
        let prev_updated_at = self.instances.get(&id).map(|i| i.updated_at);
        let now = chrono::Utc::now().timestamp();
        instance.updated_at = match prev_updated_at {
            Some(prev) => now.max(prev.saturating_add(1)),
            None => {
                if instance.updated_at > 0 {
                    instance.updated_at
                } else {
                    now
                }
            }
        };

        // Save to storage
        self.storage
            .save_instance(&instance)
            .map_err(|e| LlmError::InvalidInput(e.to_string()))?;

        // Update in-memory cache - DashMap insert is lock-free
        self.instances.insert(id.clone(), instance);

        // Clear runtime and health caches for this instance so config edits are reflected immediately
        self.runtime_cache.remove(&id);
        self.decision_runtime_cache.remove(&id);
        neomind_core::decision::remove_shared_gateways_for_instance(&id);
        self.health_cache.remove(&id);

        Ok(())
    }

    /// Remove an instance
    pub async fn remove_instance(&self, id: &str) -> Result<(), LlmError> {
        // Cannot remove active backend
        {
            let active_id = self.active_id.read().map_err(|_| {
                LlmError::InvalidInput("Failed to acquire active_id read lock".to_string())
            })?;
            if active_id.as_ref().map(|a| a == id).unwrap_or(false) {
                return Err(LlmError::InvalidInput(
                    "Cannot remove active backend".to_string(),
                ));
            }
        }

        // Remove from storage
        self.storage
            .delete_instance(id)
            .map_err(|e| LlmError::InvalidInput(e.to_string()))?;

        // Update in-memory - DashMap remove is lock-free
        self.instances.remove(id);

        // Clear runtime cache
        self.runtime_cache.remove(id);
        self.decision_runtime_cache.remove(id);
        neomind_core::decision::remove_shared_gateways_for_instance(id);

        // Clear health cache
        self.health_cache.remove(id);

        Ok(())
    }

    /// Remove an instance even when it is the ACTIVE backend (clearing the
    /// active pointer first). For teardown paths where the backing model is
    /// going away — `remove_instance` refuses to delete the active backend,
    /// which used to leave an orphaned builtin instance (still listed and
    /// selectable in the chat picker) after the model files were deleted.
    pub async fn force_remove_instance(&self, id: &str) -> Result<(), LlmError> {
        let is_active = {
            let active_id = self.active_id.read().map_err(|_| {
                LlmError::InvalidInput("Failed to acquire active_id read lock".to_string())
            })?;
            active_id.as_ref().map(|a| a == id).unwrap_or(false)
        };
        if is_active {
            self.clear_active().await?;
        }
        self.remove_instance(id).await
    }

    /// List all instances
    pub fn list_instances(&self) -> Vec<LlmBackendInstance> {
        self.instances
            .iter()
            .map(|item| ensure_instance_capabilities(item.value().clone()))
            .collect()
    }

    /// Get a specific instance
    pub fn get_instance(&self, id: &str) -> Option<LlmBackendInstance> {
        let id = neomind_core::builtin_llm::manifest::normalize_builtin_instance_id(id);
        self.instances
            .get(id)
            .map(|item| ensure_instance_capabilities(item.value().clone()))
    }

    /// Resolve a `/v1/systemone` decision runtime.
    ///
    /// Priority:
    /// 1. Explicit `preferred_id` (if present and `supports_decision()`).
    /// 2. Non-builtin decision-capable instance.
    /// 3. Builtin decision companion (`builtin-decision-*`).
    pub fn resolve_decision_runtime(
        &self,
        preferred_id: Option<&str>,
    ) -> Option<Arc<dyn neomind_core::decision::DecisionRuntime>> {
        self.resolve_decision_runtime_inner(preferred_id, true)
    }

    /// Read-only inspection helper that ignores `global_enabled` / `runtime_detached`
    /// flags so status endpoints can report the configured model and calibration profile.
    pub fn peek_decision_runtime(
        &self,
        preferred_id: Option<&str>,
    ) -> Option<Arc<dyn neomind_core::decision::DecisionRuntime>> {
        self.resolve_decision_runtime_inner(preferred_id, false)
    }

    fn resolve_decision_runtime_inner(
        &self,
        preferred_id: Option<&str>,
        enforce_policy_gates: bool,
    ) -> Option<Arc<dyn neomind_core::decision::DecisionRuntime>> {
        if enforce_policy_gates
            && (!neomind_core::decision::is_systemone_globally_enabled()
                || neomind_core::decision::is_decision_runtime_detached())
        {
            return None;
        }
        let inst = if let Some(pid) = preferred_id.filter(|s| !s.trim().is_empty()) {
            if let Some(found) = self
                .get_instance(pid)
                .filter(|i| i.capabilities.supports_decision())
            {
                found
            } else if pid.starts_with("builtin-decision-") {
                let mut all = self.list_instances();
                all.sort_by(|a, b| a.id.cmp(&b.id));
                let fallback = all
                    .iter()
                    .find(|i| {
                        i.id.starts_with("builtin-decision-") && i.capabilities.supports_decision()
                    })
                    .cloned()?;
                tracing::warn!(
                    requested_id = %pid,
                    fallback_id = %fallback.id,
                    "Requested built-in decision backend unavailable; falling back to active built-in decision companion"
                );
                fallback
            } else {
                return None;
            }
        } else {
            let mut all = self.list_instances();
            all.sort_by(|a, b| a.id.cmp(&b.id));
            all.iter()
                .find(|i| !i.is_builtin && i.capabilities.supports_decision())
                .or_else(|| {
                    all.iter().find(|i| {
                        i.id.starts_with("builtin-decision-") && i.capabilities.supports_decision()
                    })
                })
                .or_else(|| all.iter().find(|i| i.capabilities.supports_decision()))?
                .clone()
        };
        let is_primary_lookup = preferred_id.is_none_or(|s| s.trim().is_empty());
        let endpoint = inst
            .endpoint
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty())?
            .to_string();
        if let Some(cached) = self.decision_runtime_cache.get(&inst.id) {
            let (ref cache_key, ref gw) = *cached.value();
            neomind_core::decision::ensure_shared_gateway_registered(
                cache_key,
                gw.clone(),
                is_primary_lookup,
            );
            return Some(gw.clone() as Arc<dyn neomind_core::decision::DecisionRuntime>);
        }
        let caps = inst
            .capabilities
            .decision
            .as_ref()
            .map(|d| neomind_core::decision::DecisionCapabilities {
                decision_only: d.decision_only,
                supports_vision: d.supports_vision,
                max_ctx: d.max_ctx,
                primitives: d.primitives.clone(),
            })
            .unwrap_or_default();
        let key_hash = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            inst.api_key.as_deref().unwrap_or("").hash(&mut hasher);
            hasher.finish()
        };
        let cache_key = format!(
            "inst|{}|{}|{}|rknn3={}|u={}|k={:x}",
            inst.id, endpoint, inst.model, inst.is_rknn3, inst.updated_at, key_hash
        );
        let mut cfg = super::backends::systemone::SystemOneConfig::new(endpoint, inst.model);
        cfg.api_key = inst.api_key;
        cfg.max_image_dim = if inst.is_rknn3 {
            384
        } else {
            super::backends::systemone::DEFAULT_SYSTEMONE_MAX_IMAGE_DIM
        };
        cfg.capabilities = caps;
        let raw = super::backends::systemone::SystemOneClient::new(cfg)
            .ok()
            .map(|c| Arc::new(c) as Arc<dyn neomind_core::decision::DecisionRuntime>)?;
        let gw = neomind_core::decision::wrap_with_shared_gateway_arc(
            &cache_key,
            raw,
            is_primary_lookup,
        );
        self.decision_runtime_cache
            .insert(inst.id.clone(), (cache_key, gw.clone()));
        Some(gw as Arc<dyn neomind_core::decision::DecisionRuntime>)
    }

    /// Test connection to a backend instance
    pub async fn test_connection(&self, id: &str) -> Result<ConnectionTestResult, LlmError> {
        let id = neomind_core::builtin_llm::manifest::normalize_builtin_instance_id(id);
        let start = Instant::now();

        // Get instance
        let instance = self
            .get_instance(id)
            .ok_or_else(|| LlmError::BackendUnavailable(format!("Backend instance {}", id)))?;

        let expected_updated_at = instance.updated_at;

        // Decision-only and builtin decision companions do not serve chat
        // completions — test them with a minimal `/v1/systemone` round-trip.
        if instance.capabilities.is_decision_only() || id.starts_with("builtin-decision-") {
            let Some(endpoint) = instance.endpoint.clone().filter(|s| !s.trim().is_empty()) else {
                record_health_if_version_matches(
                    &self.instances,
                    &self.health_cache,
                    id,
                    expected_updated_at,
                    false,
                );
                return Ok(ConnectionTestResult::failed(
                    "Missing endpoint for decision backend".to_string(),
                ));
            };
            let caps = instance
                .capabilities
                .decision
                .as_ref()
                .map(|d| neomind_core::decision::DecisionCapabilities {
                    decision_only: d.decision_only,
                    supports_vision: d.supports_vision,
                    max_ctx: d.max_ctx,
                    primitives: d.primitives.clone(),
                })
                .unwrap_or_default();
            let mut cfg =
                super::backends::systemone::SystemOneConfig::new(endpoint, instance.model.clone());
            cfg.api_key = instance.api_key.clone();
            cfg.capabilities = caps;

            let client = match super::backends::systemone::SystemOneClient::new(cfg) {
                Ok(c) => c,
                Err(e) => {
                    record_health_if_version_matches(
                        &self.instances,
                        &self.health_cache,
                        id,
                        expected_updated_at,
                        false,
                    );
                    return Ok(ConnectionTestResult::failed(e.to_string()));
                }
            };

            let mut questions = neomind_core::decision::IndexMap::new();
            questions.insert(
                "health".to_string(),
                neomind_core::decision::DecisionQuestion::Noul {
                    instructions: "Respond yes.".to_string(),
                    criteria: None,
                },
            );
            let req = neomind_core::decision::DecisionRequest {
                model: if instance.model.trim().is_empty() {
                    None
                } else {
                    Some(instance.model.clone())
                },
                state: serde_json::json!("ping"),
                questions,
                images: vec![],
                temperature: None,
                score_readout: None,
                abstain_below: None,
                set_size: None,
                timeout_ms: None,
                meta: neomind_core::decision::DecisionRequestMeta::default(),
            };

            return match neomind_core::decision::DecisionRuntime::decide(&client, req).await {
                Ok(_) => {
                    let latency = start.elapsed().as_millis() as u64;
                    record_health_if_version_matches(
                        &self.instances,
                        &self.health_cache,
                        id,
                        expected_updated_at,
                        true,
                    );
                    Ok(ConnectionTestResult::success(latency))
                }
                Err(e) => {
                    record_health_if_version_matches(
                        &self.instances,
                        &self.health_cache,
                        id,
                        expected_updated_at,
                        false,
                    );
                    Ok(ConnectionTestResult::failed(e.to_string()))
                }
            };
        }

        // Try to create runtime and test with a simple request
        match self.create_runtime(&instance).await {
            Ok(runtime) => {
                // Test with a minimal input using the new() helper; disable prompt caching so health checks never clobber Slot 0 KV.
                let mut test_input = LlmInput::new("OK");
                test_input.params.cache_prompt = Some(false);

                match runtime.generate(test_input).await {
                    Ok(_) => {
                        let latency = start.elapsed().as_millis() as u64;

                        record_health_if_version_matches(
                            &self.instances,
                            &self.health_cache,
                            id,
                            expected_updated_at,
                            true,
                        );

                        Ok(ConnectionTestResult::success(latency))
                    }
                    Err(e) => {
                        record_health_if_version_matches(
                            &self.instances,
                            &self.health_cache,
                            id,
                            expected_updated_at,
                            false,
                        );

                        Ok(ConnectionTestResult::failed(e.to_string()))
                    }
                }
            }
            Err(e) => {
                record_health_if_version_matches(
                    &self.instances,
                    &self.health_cache,
                    id,
                    expected_updated_at,
                    false,
                );

                Ok(ConnectionTestResult::failed(e.to_string()))
            }
        }
    }

    /// Refresh instances from storage
    pub fn refresh(&self) -> Result<(), LlmError> {
        let instances = self
            .storage
            .load_all_instances()
            .map_err(|e| LlmError::InvalidInput(e.to_string()))?;

        let instances_map: HashMap<String, LlmBackendInstance> = instances
            .into_iter()
            .map(|inst| (inst.id.clone(), inst))
            .collect();

        let active_id = self.storage.get_active_backend_id().unwrap_or_default();

        // Update in-memory state - DashMap clear and insert is lock-free
        self.instances.clear();
        for (k, v) in instances_map {
            self.instances.insert(k, v);
        }

        // Update active_id
        let mut self_active_id = self.active_id.write().map_err(|_| {
            LlmError::InvalidInput("Failed to acquire active_id write lock".to_string())
        })?;
        *self_active_id = active_id;

        Ok(())
    }

    /// Detect capabilities for all llama.cpp backends via /props endpoint.
    /// Call this once at startup to ensure capabilities are up-to-date.
    #[cfg(feature = "llamacpp")]
    pub async fn detect_llamacpp_capabilities(&self) {
        let llamacpp_instances: Vec<LlmBackendInstance> = self
            .instances
            .iter()
            .filter(|item| {
                let inst = item.value();
                matches!(inst.backend_type, LlmBackendType::LlamaCpp)
                    && inst.capabilities.decision.is_none()
                    && !inst.id.starts_with("builtin-decision-")
            })
            .map(|item| item.value().clone())
            .collect();

        for instance in llamacpp_instances {
            let mut config = LlamaCppConfig::new(&instance.model)
                .with_endpoint(
                    instance
                        .endpoint
                        .as_deref()
                        .unwrap_or("http://127.0.0.1:8080"),
                )
                .with_timeout_secs(10);
            if let Some(ref key) = instance.api_key {
                config = config.with_api_key(key);
            }

            let runtime = match LlamaCppRuntime::new(config) {
                Ok(r) => r,
                Err(_) => continue,
            };

            if let Some(caps) = runtime.detect_capabilities().await {
                let user_override = instance.capabilities.multimodal_user_override;
                let old_multimodal =
                    user_override.unwrap_or(instance.capabilities.supports_multimodal);
                let cap = std::env::var("NEOMIND_MAX_CONTEXT")
                    .ok()
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(usize::MAX);
                let effective_ctx = resolve_llamacpp_probed_max_context(
                    instance.is_builtin,
                    instance.capabilities.max_context,
                    caps.max_context,
                    cap,
                );
                let resolved_thinking = resolve_llamacpp_thinking_support(
                    instance.capabilities.supports_thinking,
                    caps.supports_thinking,
                    caps.has_concrete_model_name,
                );
                let needs_runtime_source = user_override.is_none()
                    && instance.capabilities.multimodal_source.as_deref() != Some("runtime_api");
                let changed = old_multimodal != caps.supports_multimodal
                    || needs_runtime_source
                    || instance.capabilities.max_context != effective_ctx
                    || instance.capabilities.supports_tools != caps.supports_tools
                    || instance.capabilities.supports_thinking != resolved_thinking
                    || instance.is_rknn3 != caps.is_rknn3;
                if changed {
                    tracing::info!(
                        backend_id = %instance.id,
                        model = %instance.model,
                        old_multimodal = instance.capabilities.supports_multimodal,
                        new_multimodal = caps.supports_multimodal,
                        old_ctx = instance.capabilities.max_context,
                        new_ctx = effective_ctx,
                        is_rknn3 = caps.is_rknn3,
                        user_override = ?user_override,
                        "Startup: updated llama.cpp capabilities from /props"
                    );
                    let mut updated = instance.clone();
                    if user_override.is_none() {
                        updated.capabilities.supports_multimodal = caps.supports_multimodal;
                        updated.capabilities.multimodal_source = Some("runtime_api".to_string());
                    }
                    updated.capabilities.supports_thinking = resolved_thinking;
                    updated.capabilities.supports_tools = caps.supports_tools;
                    updated.capabilities.max_context = effective_ctx;
                    updated.is_rknn3 = caps.is_rknn3;
                    if let Err(e) = self.storage.save_instance(&updated) {
                        tracing::warn!(
                            error = %e,
                            instance_id = %instance.id,
                            "Failed to persist updated instance capabilities; in-memory value is current but will revert on restart"
                        );
                    }
                    self.instances.insert(instance.id.clone(), updated);
                    self.runtime_cache.remove(&instance.id);
                }
            }
        }
    }

    #[cfg(feature = "llamacpp")]
    /// Auto-register a local llama.cpp backend if a llama-server is reachable.
    ///
    /// Idempotent: skips entirely if a llama.cpp instance already exists, if the
    /// operator opted out (empty endpoint env), or if the endpoint is unreachable.
    /// Called once at startup before `detect_llamacpp_capabilities`, so the freshly
    /// created instance's capabilities are refreshed in the same pass.
    pub async fn auto_register_llamacpp(&self) {
        // Idempotency guard (commit 76bd555a lesson): never seed a backend the
        // user didn't ask for. We only act when the endpoint is provably reachable,
        // but we still never create a second llama.cpp instance.
        let already_exists = self
            .instances
            .iter()
            .any(|item| matches!(item.value().backend_type, LlmBackendType::LlamaCpp));
        if already_exists {
            return;
        }

        // Endpoint: env override lets the Docker companion (http://llama:8080) or a
        // native llama-server (default http://127.0.0.1:8080) be targeted.
        // An empty value = operator opted out of auto-registration.
        let endpoint = std::env::var("NEOMIND_LLAMACPP_AUTOREGISTER_ENDPOINT")
            .unwrap_or_else(|_| "http://127.0.0.1:8080".to_string());
        if endpoint.trim().is_empty() {
            return;
        }
        let endpoint = endpoint.trim().to_string();

        // Probe reachability + detect capabilities in one pass (GET /props).
        // Retry briefly: the server may be up but the model still loading.
        let config = LlamaCppConfig::new("")
            .with_endpoint(&endpoint)
            .with_timeout_secs(10);
        let runtime = match LlamaCppRuntime::new(config) {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e, endpoint = %endpoint, "llama.cpp auto-register: failed to build runtime; skipping");
                return;
            }
        };
        let mut caps = None;
        for attempt in 0..3 {
            caps = runtime.detect_capabilities().await;
            if caps.is_some() {
                break;
            }
            tracing::info!(
                endpoint = %endpoint,
                attempt = attempt + 1,
                "llama.cpp auto-register: server not reachable, retrying"
            );
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
        let caps = match caps {
            Some(c) => c,
            None => {
                tracing::info!(endpoint = %endpoint, "llama.cpp auto-register: server not reachable; skipping");
                return;
            }
        };

        // Build instance. new() gives the LlamaCpp defaults (endpoint
        // http://127.0.0.1:8080, empty model, max_context 4096); we override the
        // endpoint + probed capabilities.
        let id = LlmBackendStore::generate_id("llamacpp");
        let mut instance = LlmBackendInstance::new(
            id.clone(),
            "llama.cpp (auto)".to_string(),
            LlmBackendType::LlamaCpp,
        );
        instance.endpoint = Some(endpoint.clone());
        // Mark multimodal source as runtime API so ensure_instance_capabilities
        // (called by list_instances) doesn't re-derive it from the (empty) model
        // name and clobber the /props result — same provenance as Ollama /api/show.
        instance.capabilities.supports_multimodal = caps.supports_multimodal;
        instance.capabilities.multimodal_source = Some("runtime_api".to_string());
        instance.capabilities.supports_thinking = caps.supports_thinking;
        instance.capabilities.supports_tools = caps.supports_tools;
        // Respect the global context cap, mirroring the Ollama path.
        let cap = std::env::var("NEOMIND_MAX_CONTEXT")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(usize::MAX);
        instance.capabilities.max_context = caps.max_context.min(cap);

        // Persist + insert into the in-memory cache.
        if let Err(e) = self.upsert_instance(instance).await {
            tracing::warn!(error = %e, "llama.cpp auto-register: failed to persist instance; skipping");
            return;
        }

        // Set active ONLY if no active backend exists — never steal active status
        // from a user-configured backend.
        if self.get_active_instance().is_none()
            && let Err(e) = self.set_active(&id).await
        {
            tracing::warn!(error = %e, id = %id, "llama.cpp auto-register: failed to set active");
            return;
        }

        tracing::info!(id = %id, endpoint = %endpoint, "Auto-registered llama.cpp backend");
    }

    #[cfg(not(feature = "llamacpp"))]
    pub async fn auto_register_llamacpp(&self) {}

    #[cfg(not(feature = "llamacpp"))]
    pub async fn detect_llamacpp_capabilities(&self) {}

    /// Get available backend types with their default configurations
    pub fn get_available_types(&self) -> Vec<BackendTypeDefinition> {
        vec![
            BackendTypeDefinition {
                id: "ollama".to_string(),
                name: "Ollama".to_string(),
                description: "Ollama LLM".to_string(),
                default_model: "qwen3.5:4b".to_string(),
                default_endpoint: Some("http://localhost:11434".to_string()),
                requires_api_key: false,
                supports_streaming: true,
                supports_thinking: true,
                supports_multimodal: true,
            },
            BackendTypeDefinition {
                id: "openai".to_string(),
                name: "OpenAI".to_string(),
                description: "OpenAI API".to_string(),
                default_model: "gpt-6-luna".to_string(),
                default_endpoint: Some("https://api.openai.com/v1".to_string()),
                requires_api_key: true,
                supports_streaming: true,
                supports_thinking: false,
                supports_multimodal: true,
            },
            BackendTypeDefinition {
                id: "anthropic".to_string(),
                name: "Anthropic".to_string(),
                description: "Anthropic Claude API".to_string(),
                default_model: "claude-sonnet-5-5".to_string(),
                default_endpoint: Some("https://api.anthropic.com/v1".to_string()),
                requires_api_key: true,
                supports_streaming: true,
                supports_thinking: false,
                supports_multimodal: true,
            },
            BackendTypeDefinition {
                id: "google".to_string(),
                name: "Google".to_string(),
                description: "Google Gemini API".to_string(),
                default_model: "gemini-2.5-flash".to_string(),
                default_endpoint: Some(
                    "https://generativelanguage.googleapis.com/v1beta".to_string(),
                ),
                requires_api_key: true,
                supports_streaming: true,
                supports_thinking: false,
                supports_multimodal: true,
            },
            BackendTypeDefinition {
                id: "xai".to_string(),
                name: "xAI".to_string(),
                description: "xAI Grok API".to_string(),
                default_model: "grok-3-mini".to_string(),
                default_endpoint: Some("https://api.x.ai/v1".to_string()),
                requires_api_key: true,
                supports_streaming: true,
                supports_thinking: false,
                supports_multimodal: false,
            },
            BackendTypeDefinition {
                id: "qwen".to_string(),
                name: "Qwen".to_string(),
                description: "通义千问 API".to_string(),
                default_model: "qwen-plus".to_string(),
                default_endpoint: Some(
                    "https://dashscope.aliyuncs.com/compatible-mode/v1".to_string(),
                ),
                requires_api_key: true,
                supports_streaming: true,
                supports_thinking: false,
                supports_multimodal: true,
            },
            BackendTypeDefinition {
                id: "deepseek".to_string(),
                name: "DeepSeek".to_string(),
                description: "DeepSeek API".to_string(),
                default_model: "deepseek-chat".to_string(),
                default_endpoint: Some("https://api.deepseek.com/v1".to_string()),
                requires_api_key: true,
                supports_streaming: true,
                supports_thinking: true,
                supports_multimodal: false,
            },
            BackendTypeDefinition {
                id: "glm".to_string(),
                name: "GLM".to_string(),
                description: "智谱 GLM API".to_string(),
                default_model: "glm-4.5-flash".to_string(),
                default_endpoint: Some("https://open.bigmodel.cn/api/paas/v4".to_string()),
                requires_api_key: true,
                supports_streaming: true,
                supports_thinking: false,
                supports_multimodal: true,
            },
            BackendTypeDefinition {
                id: "minimax".to_string(),
                name: "MiniMax".to_string(),
                description: "MiniMax API".to_string(),
                default_model: "MiniMax-M2".to_string(),
                default_endpoint: Some("https://api.minimax.chat/v1".to_string()),
                requires_api_key: true,
                supports_streaming: true,
                supports_thinking: false,
                supports_multimodal: false,
            },
            BackendTypeDefinition {
                id: "llamacpp".to_string(),
                name: "llama.cpp".to_string(),
                description: "llama.cpp local LLM inference server".to_string(),
                default_model: String::new(),
                default_endpoint: Some("http://127.0.0.1:8080".to_string()),
                requires_api_key: false,
                supports_streaming: true,
                supports_thinking: true,
                supports_multimodal: true, // Detected at runtime via /props endpoint
            },
        ]
    }

    /// Get configuration schema for a backend type
    pub fn get_config_schema(&self, backend_type: &str) -> serde_json::Value {
        // Sampling params differ by protocol: temperature is supported by
        // every backend; top_p is an OpenAI-compat/Ollama concept and is NOT
        // part of the Anthropic Messages API — hide it there.
        let mut schema = {
            let requires_api_key = matches!(
                backend_type,
                "openai" | "anthropic" | "google" | "xai" | "qwen" | "deepseek" | "glm" | "minimax"
            );

            // Build required fields array - only essential fields are required
            let required: Vec<&str> = vec!["name"]
                .into_iter()
                .chain(if requires_api_key {
                    Some("api_key")
                } else {
                    None
                })
                .collect();

            serde_json::json!({
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "title": "实例ID",
                        "description": "唯一标识符，自动生成",
                    },
                    "name": {
                        "type": "string",
                        "title": "名称",
                        "description": "显示名称",
                    },
                    "backend_type": {
                        "type": "string",
                        "title": "后端类型",
                        "enum": ["ollama", "openai", "anthropic", "google", "xai", "qwen", "deepseek", "glm", "minimax", "llamacpp"],
                        "default": backend_type,
                    },
                    "endpoint": {
                        "type": "string",
                        "title": "API 端点",
                        "format": "uri",
                        "default": match backend_type {
                            "ollama" => "http://localhost:11434",
                            "openai" => "https://api.openai.com/v1",
                            "anthropic" => "https://api.anthropic.com/v1",
                            "google" => "https://generativelanguage.googleapis.com/v1beta",
                            "xai" => "https://api.x.ai/v1",
                            "qwen" => "https://dashscope.aliyuncs.com/compatible-mode/v1",
                            "deepseek" => "https://api.deepseek.com/v1",
                            "glm" => "https://open.bigmodel.cn/api/paas/v4",
                            "minimax" => "https://api.minimax.chat/v1",
                            "llamacpp" => "http://127.0.0.1:8080",
                            _ => "",
                        },
                    },
                    "model": {
                        "type": "string",
                        "title": "Model Name",
                        "description": "The model to use",
                        "default": match backend_type {
                            "ollama" => "qwen3.5:4b",
                            "openai" => "gpt-6-luna",
                            "anthropic" => "claude-sonnet-5-5",
                            "google" => "gemini-2.5-flash",
                            "xai" => "grok-3-mini",
                            "qwen" => "qwen-plus",
                            "deepseek" => "deepseek-chat",
                            "glm" => "glm-4.5-flash",
                            "minimax" => "MiniMax-M2",
                            _ => "",
                        },
                    },
                    "api_key": {
                        "type": "string",
                        "title": "API Key",
                        "description": "Leave blank when editing to keep existing key",
                        "x_secret": true,
                    },
                    "temperature": {
                        "type": "number",
                        "title": "Temperature",
                        "description": "Controls generation randomness (0.0-2.0)",
                        "minimum": 0.0,
                        "maximum": 2.0,
                        "default": 0.7,
                    },
                    "top_p": {
                        "type": "number",
                        "title": "Top-P",
                        "description": "Nucleus sampling parameter (0.0-1.0)",
                        "minimum": 0.0,
                        "maximum": 1.0,
                        "default": 0.9,
                    },
                },
                "required": required,
                "ui_hints": {
                    "field_order": ["name", "endpoint", "model", "api_key", "temperature", "top_p"],
                    "display_names": {
                        "id": "Instance ID",
                        "name": "Display Name",
                        "backend_type": "Backend Type",
                        "endpoint": "API Endpoint",
                        "model": "Model",
                        "api_key": "API Key",
                        "temperature": "Temperature",
                        "top_p": "Top-P",
                    },
                    "placeholders": {
                        "model": match backend_type {
                            "ollama" => "qwen3.5:4b",
                            "openai" => "gpt-6-luna",
                            "anthropic" => "claude-sonnet-5-5",
                            "google" => "gemini-2.5-flash",
                            "xai" => "grok-3-mini",
                            "qwen" => "qwen-plus",
                            "deepseek" => "deepseek-chat",
                            "glm" => "glm-4.5-flash",
                            "minimax" => "MiniMax-M2",
                            _ => "",
                        },
                    }
                }
            })
        };
        if backend_type == "anthropic" {
            if let Some(props) = schema
                .pointer_mut("/properties")
                .and_then(|v| v.as_object_mut())
            {
                props.remove("top_p");
            }
            if let Some(order) = schema
                .pointer_mut("/ui_hints/field_order")
                .and_then(|v| v.as_array_mut())
            {
                order.retain(|s| s != "top_p");
            }
            schema
                .pointer_mut("/ui_hints/display_names")
                .and_then(|v| v.as_object_mut())
                .map(|d| d.remove("top_p"));
        }
        schema
    }

    /// Clear the runtime cache (e.g., after configuration change)
    pub fn clear_cache(&self) {
        self.runtime_cache.clear();
        self.decision_runtime_cache.clear();
        neomind_core::decision::clear_instance_shared_gateways();
    }

    /// Record a health observation for a configured instance.
    pub fn record_health_status(&self, id: &str, healthy: bool) {
        if self.instances.contains_key(id) {
            self.health_cache
                .insert(id.to_string(), (healthy, Instant::now()));
        }
    }

    /// Get health check status (cached, using shorter TTL for local probes and longer TTL for passive cloud observations).
    pub fn get_health_status(&self, id: &str) -> Option<bool> {
        let ttl_secs = self
            .instances
            .get(id)
            .map(|inst| {
                if is_local_backend_type(&inst.backend_type) {
                    LOCAL_HEALTH_TTL_SECS
                } else {
                    CLOUD_HEALTH_TTL_SECS
                }
            })
            .unwrap_or(LOCAL_HEALTH_TTL_SECS);
        self.health_cache
            .get(id)
            .filter(|item| item.value().1.elapsed() < Duration::from_secs(ttl_secs))
            .map(|item| item.value().0)
    }

    /// Probe all visible local backends whose cached health status is missing or
    /// expired. Uses single-flight deduplication per backend ID and waits up to
    /// `LOCAL_PROBE_INLINE_WAIT_MS` inline so unreachable remote hosts never block API reads.
    pub async fn probe_local_health_for_ids(&self, ids: &[String]) {
        use dashmap::mapref::entry::Entry;

        let stale_ttl = Duration::from_secs(LOCAL_HEALTH_TTL_SECS);
        let mut claimed: Vec<(LlmBackendInstance, ProbeFlightGuard)> = Vec::new();

        for id in ids {
            let Some(inst) = self.get_instance(id) else {
                continue;
            };
            if !is_local_backend_type(&inst.backend_type) {
                continue;
            }
            let is_stale = self
                .health_cache
                .get(id)
                .map(|cached| cached.value().1.elapsed() >= stale_ttl)
                .unwrap_or(true);
            if !is_stale {
                continue;
            }
            if let Entry::Vacant(vacant) = self.probing_ids.entry(id.clone()) {
                vacant.insert(());
                let guard = ProbeFlightGuard {
                    id: id.clone(),
                    probing_ids: self.probing_ids.clone(),
                };
                claimed.push((inst, guard));
            }
        }

        if claimed.is_empty() {
            return;
        }

        let instances = self.instances.clone();
        let health_cache = self.health_cache.clone();
        let handle = tokio::spawn(async move {
            futures::future::join_all(claimed.into_iter().map(|(inst, _guard)| {
                let instances = instances.clone();
                let health_cache = health_cache.clone();
                async move {
                    let ok = probe_local_endpoint(&inst).await;
                    record_health_if_version_matches(
                        &instances,
                        &health_cache,
                        &inst.id,
                        inst.updated_at,
                        ok,
                    );
                    drop(_guard);
                }
            }))
            .await;
        });

        let _ =
            tokio::time::timeout(Duration::from_millis(LOCAL_PROBE_INLINE_WAIT_MS), handle).await;
    }

    /// Probe all local backends (Ollama, llama.cpp) whose cached health status
    /// is missing or expired. Runs probes concurrently with a short timeout and
    /// zero LLM inference traffic; cloud backends are untouched.
    pub async fn probe_local_health_if_stale(&self) {
        let all_ids: Vec<String> = self
            .instances
            .iter()
            .map(|item| item.key().clone())
            .collect();
        self.probe_local_health_for_ids(&all_ids).await;
    }

    /// Probe a single local backend if its cached health status is missing or expired.
    pub async fn probe_local_health_for(&self, id: &str) {
        self.probe_local_health_for_ids(&[id.to_string()]).await;
    }
}

/// Backend type definition
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BackendTypeDefinition {
    /// Type identifier (e.g., "ollama", "openai")
    pub id: String,

    /// Display name
    pub name: String,

    /// Description
    pub description: String,

    /// Default model name
    pub default_model: String,

    /// Default endpoint URL
    pub default_endpoint: Option<String>,

    /// Whether API key is required
    pub requires_api_key: bool,

    /// Supports streaming
    pub supports_streaming: bool,

    /// Supports thinking output
    pub supports_thinking: bool,

    /// Supports multimodal input
    pub supports_multimodal: bool,
}

// =====================================================================
// Background capability refresh
// =====================================================================

/// How often the background refresh task re-queries runtime APIs.
const CAPABILITY_REFRESH_INTERVAL_SECS: u64 = 3600; // 1 hour

impl LlmBackendInstanceManager {
    /// Refresh capabilities for all Ollama (and llama.cpp, when supported)
    /// instances by re-querying their runtime APIs.
    ///
    /// Skips instances whose `multimodal_user_override` is set — those are
    /// sacred. Both upgrade AND downgrade are applied based on what the
    /// runtime reports.
    pub async fn refresh_all_capabilities(&self) {
        let snapshots: Vec<LlmBackendInstance> = self
            .instances
            .iter()
            .map(|item| item.value().clone())
            .collect();

        let mut updated = 0usize;
        for inst in snapshots {
            // Skip user-overridden instances.
            if inst.capabilities.multimodal_user_override.is_some() {
                continue;
            }

            let new_caps = match inst.backend_type {
                LlmBackendType::Ollama => match self.query_ollama_capabilities(&inst).await {
                    Some(c) => c,
                    None => continue, // API unavailable, skip silently
                },
                _ => continue, // Cloud/llama.cpp handled elsewhere or static
            };

            let new_multimodal = new_caps.supports_multimodal;

            // Skip if nothing actually changed — avoids spurious writes &
            // runtime-cache invalidations on every refresh tick.
            if inst.capabilities.supports_multimodal == new_multimodal {
                continue;
            }

            // Re-fetch the current instance from the in-memory map. The
            // `query_ollama_capabilities` call above awaited network I/O, during
            // which the user may have PUT-edited any field on this backend
            // (name, endpoint, model, api_key, ...). Writing back the stale
            // `inst` snapshot would silently revert those edits. Merge ONLY
            // the refreshed capability fields onto the latest snapshot.
            let Some(mut current) = self
                .instances
                .get(&inst.id)
                .map(|item| item.value().clone())
            else {
                // Instance was removed while we were querying Ollama.
                continue;
            };

            // Skip if user just set an override while we were waiting.
            if current.capabilities.multimodal_user_override.is_some() {
                continue;
            }

            tracing::info!(
                backend_id = %current.id,
                backend_type = ?current.backend_type,
                model = %current.model,
                old_multimodal = current.capabilities.supports_multimodal,
                new_multimodal,
                source = "runtime_api",
                "Refreshed capabilities from runtime API"
            );
            current.capabilities.supports_multimodal = new_multimodal;
            current.capabilities.multimodal_source = Some("runtime_api".to_string());
            current.updated_at = chrono::Utc::now().timestamp();

            // Persist back to storage.
            if let Err(e) = self.storage.save_instance(&current) {
                tracing::warn!(
                    backend_id = %current.id,
                    error = %e,
                    "Failed to persist refreshed capability"
                );
            }
            // Update in-memory map.
            self.instances.insert(current.id.clone(), current);
            updated += 1;
        }

        if updated > 0 {
            tracing::info!(
                updated = updated,
                "Background capability refresh completed with updates"
            );
            // Invalidate the runtime cache so the next `get_active_runtime()`
            // rebuilds a runtime with the refreshed capabilities. Without this,
            // a cached OllamaRuntime would keep its old `capabilities_override`
            // and the running session would see stale vision capability.
            self.runtime_cache.clear();
            self.decision_runtime_cache.clear();
            neomind_core::decision::clear_instance_shared_gateways();
            // Also clear health cache to force re-evaluation.
            self.health_cache.clear();
        }
    }

    /// Query an Ollama instance's `/api/show` to determine current
    /// multimodal capability. Returns `None` if the API is unavailable.
    /// Returns the full `ModelCapability` so the caller can refresh every
    /// runtime-detected field in one pass without re-querying.
    async fn query_ollama_capabilities(
        &self,
        inst: &LlmBackendInstance,
    ) -> Option<super::backends::ollama::ModelCapability> {
        use super::backends::ollama::{OllamaConfig, OllamaRuntime};

        let config = OllamaConfig::new(&inst.model)
            .with_endpoint(inst.endpoint.as_deref().unwrap_or("http://localhost:11434"));
        let runtime = OllamaRuntime::new(config).ok()?;
        runtime.fetch_capabilities_from_api().await
    }

    /// Spawn background tasks that warm up local health checks and periodically
    /// refresh runtime-detected capabilities. Detached — runs for the process lifetime.
    pub fn start_capability_refresh_loop(self: &Arc<Self>) {
        let warmup_manager = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            warmup_manager.probe_local_health_if_stale().await;
        });

        let manager = self.clone();
        tokio::spawn(async move {
            // Wait an initial 60s after startup before the first refresh,
            // so we don't pound the backend during boot.
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            loop {
                manager.refresh_all_capabilities().await;
                tokio::time::sleep(std::time::Duration::from_secs(
                    CAPABILITY_REFRESH_INTERVAL_SECS,
                ))
                .await;
            }
        });
    }
}

/// Global singleton for the instance manager
static INSTANCE_MANAGER: OnceLock<RwLock<Option<Arc<LlmBackendInstanceManager>>>> = OnceLock::new();

/// Read a per-backend timeout (seconds) from an environment variable.
///
/// Single source for runtime construction timeouts. The agent-side copy of
/// this logic lived in `ai_agent/executor/llm_runtime.rs` and was removed
/// when the factories unified (M0-2) — new producers must not reintroduce
/// per-site timeout parsing.
fn env_timeout_secs(env_var: &str, default: u64) -> u64 {
    std::env::var(env_var)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

/// Get or create the global instance manager
pub fn get_instance_manager() -> Result<Arc<LlmBackendInstanceManager>, LlmError> {
    // Ensure the RwLock is initialized (only once)
    let rwlock = INSTANCE_MANAGER.get_or_init(|| RwLock::new(None));

    // Fast path: already initialized, read lock allows concurrent access
    {
        let guard = rwlock.read().map_err(|_| {
            LlmError::InvalidInput("Failed to acquire instance manager read lock".to_string())
        })?;
        if let Some(ref manager) = *guard {
            return Ok(manager.clone());
        }
    }

    // Slow path: initialize with write lock
    let mut guard = rwlock.write().map_err(|_| {
        LlmError::InvalidInput("Failed to acquire instance manager write lock".to_string())
    })?;
    // Check again in case another thread initialized while we waited
    if let Some(ref manager) = *guard {
        return Ok(manager.clone());
    }

    // Use a separate database file to avoid conflicts with settings store
    // The settings store uses data/settings.redb, so we use data/llm_backends.redb
    let backend_store = LlmBackendStore::open(neomind_core::paths::store_path("llm_backends.redb"))
        .map_err(|e| LlmError::InvalidInput(format!("Failed to open backend store: {}", e)))?;

    let manager = Arc::new(LlmBackendInstanceManager::new(backend_store));
    // Start the background capability-refresh loop (runtime API re-query).
    // Detached — runs for the process lifetime.
    manager.start_capability_refresh_loop();
    *guard = Some(manager.clone());
    Ok(manager)
}

/// Return the already-installed process-global instance manager without lazily
/// opening `data/llm_backends.redb` on disk.
pub fn try_get_instance_manager() -> Option<Arc<LlmBackendInstanceManager>> {
    let rwlock = INSTANCE_MANAGER.get()?;
    let guard = rwlock.read().ok()?;
    guard.as_ref().cloned()
}

/// Install a specific process-global instance manager, replacing any existing
/// one.
///
/// `get_instance_manager()` lazily opens the real `data/llm_backends.redb`;
/// tests that need a hermetic manager (and production code that must guarantee
/// which store backs the singleton) can install one here. The global is read by
/// e.g. `LlmInterface::active_thinking_is_integral`, which must resolve the
/// ACTIVE instance in production where per-interface managers are absent.
pub fn set_instance_manager(manager: Arc<LlmBackendInstanceManager>) {
    let rwlock = INSTANCE_MANAGER.get_or_init(|| RwLock::new(None));
    let mut guard = rwlock
        .write()
        .map_err(|_| ())
        .expect("instance manager write lock");
    *guard = Some(manager);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_backend_type_definition() {
        let types = [BackendTypeDefinition {
            id: "ollama".to_string(),
            name: "Ollama".to_string(),
            description: "本地 Ollama".to_string(),
            default_model: "qwen3.5:4b".to_string(),
            default_endpoint: Some("http://localhost:11434".to_string()),
            requires_api_key: false,
            supports_streaming: true,
            supports_thinking: true,
            supports_multimodal: true,
        }];

        let json = serde_json::to_string(&types[0]).unwrap();
        assert!(json.contains("ollama"));
    }

    #[test]
    fn test_config_schema_generation() {
        let manager = LlmBackendInstanceManager::new(LlmBackendStore::open(":memory:").unwrap());

        let schema = manager.get_config_schema("ollama");
        assert_eq!(schema["type"], "object");
        assert!(schema["properties"].is_object());
    }

    /// Regression test for the "LLM tool-calling produced malformed output"
    /// incident (2026-06-23): a DeepSeek backend stored
    /// `supports_multimodal=true` from a legacy row was used verbatim by the
    /// scheduled-agent runtime path, causing the executor to strip the vision
    /// tool and ship `image_url` parts to a text-only API. The agent runtime
    /// path now refreshes capabilities via this function — verify the refresh
    /// actually downgrades a stale text model back to text-only.
    #[test]
    fn test_ensure_instance_capabilities_refreshes_stale_text_model() {
        use neomind_storage::{BackendCapabilities, LlmBackendInstance, LlmBackendType};

        let stale_text_model = LlmBackendInstance {
            id: "test-stale-text-only".to_string(),
            name: "Stale text-only pin".to_string(),
            backend_type: LlmBackendType::OpenAi,
            endpoint: Some("https://api.openai.com".to_string()),
            // gpt-3.5-turbo: frozen-in-time model, text-only in every
            // registry snapshot to date. The OLD pin (deepseek-chat, moved
            // from deepseek-v4-flash) broke twice on upstream refreshes
            // granting vision — the test now derives its expectation from
            // the registry itself, so data changes can no longer break it
            // (the strict refresh-to-false path stays covered while the
            // data says text-only, which is the durable case for 3.5).
            model: "gpt-3.5-turbo".to_string(),
            api_key: Some("sk-test".to_string()),
            is_active: true,
            is_builtin: false,
            is_rknn3: false,
            thinking_is_integral: false,
            temperature: 0.7,
            top_p: 1.0,
            max_tokens: 4096,
            top_k: 0,
            thinking_enabled: false,
            thinking_effort: None,
            capabilities: BackendCapabilities {
                supports_streaming: true,
                // Stale on purpose: DB says multimodal, the layered
                // detection must correct it.
                supports_multimodal: true,
                multimodal_user_override: None,
                multimodal_source: None,
                supports_thinking: false,
                supports_tools: true,
                decision: None,
                max_context: 128000,
                reasoning: None,
            },
            updated_at: 0,
        };

        let expected = detect_vision_capability(&stale_text_model.model);
        let refreshed = ensure_instance_capabilities(stale_text_model);
        assert_eq!(
            refreshed.capabilities.supports_multimodal, expected,
            "refresh must converge to the layered detection's own truth for the pinned model"
        );
        if !expected {
            // The regression path this test exists for: a stale
            // supports_multimodal=true must be DOWNGRADED so the agent path
            // does not ship image parts to a text API.
            assert!(
                !refreshed.capabilities.supports_multimodal,
                "stale supports_multimodal=true must refresh to false for a text-only pin"
            );
        }
    }

    /// User override must win over auto-detection even when the stored
    /// `supports_multimodal` value disagrees with the model name.
    #[test]
    fn test_ensure_instance_capabilities_respects_user_override() {
        use neomind_storage::{BackendCapabilities, LlmBackendInstance, LlmBackendType};

        let overridden_text_model = LlmBackendInstance {
            id: "test-deepseek-override".to_string(),
            name: "DeepSeek (user override)".to_string(),
            backend_type: LlmBackendType::DeepSeek,
            endpoint: Some("https://api.deepseek.com".to_string()),
            model: "deepseek-chat".to_string(),
            api_key: None,
            is_active: true,
            is_builtin: false,
            is_rknn3: false,
            thinking_is_integral: false,
            temperature: 0.7,
            top_p: 1.0,
            max_tokens: 4096,
            top_k: 0,
            thinking_enabled: false,
            thinking_effort: None,
            capabilities: BackendCapabilities {
                supports_streaming: true,
                // Wrong vs. detection, but user override is sacred.
                supports_multimodal: true,
                multimodal_user_override: Some(true),
                multimodal_source: Some("user_override".to_string()),
                supports_thinking: false,
                supports_tools: true,
                decision: None,
                max_context: 128000,
                reasoning: None,
            },
            updated_at: 0,
        };

        let refreshed = ensure_instance_capabilities(overridden_text_model);
        assert!(
            refreshed.capabilities.supports_multimodal,
            "user override=true must be respected even when detection would return false"
        );
        assert_eq!(
            refreshed.capabilities.multimodal_source.as_deref(),
            Some("user_override"),
        );
    }

    /// Open a throwaway store at a unique temp path. The store layer keeps a
    /// process-global singleton keyed by path, so distinct paths yield isolated
    /// databases — ":memory:" would be shared across tests and leak instances.
    fn test_store(tag: &str) -> Arc<LlmBackendStore> {
        crate::prune_stale_temp_entries("neomind-test-", std::time::Duration::from_secs(3600));
        let path =
            std::env::temp_dir().join(format!("neomind-test-{}-{}.redb", tag, std::process::id()));
        let _ = std::fs::remove_file(&path);
        LlmBackendStore::open(&path).expect("open test store")
    }

    // ==== auto_register_llamacpp ====

    #[cfg(feature = "llamacpp")]
    #[tokio::test]
    #[serial_test::serial]
    async fn test_auto_register_llamacpp_skips_when_unreachable() {
        let manager = LlmBackendInstanceManager::new(test_store("skips-unreach"));
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe {
            std::env::set_var(
                "NEOMIND_LLAMACPP_AUTOREGISTER_ENDPOINT",
                "http://127.0.0.1:9",
            )
        }; // refused
        manager.auto_register_llamacpp().await;
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::remove_var("NEOMIND_LLAMACPP_AUTOREGISTER_ENDPOINT") };
        assert!(
            manager.list_instances().is_empty(),
            "unreachable server must not create a backend"
        );
    }

    #[cfg(feature = "llamacpp")]
    #[tokio::test]
    #[serial_test::serial]
    async fn test_auto_register_llamacpp_is_idempotent() {
        let manager = LlmBackendInstanceManager::new(test_store("is-idempotent"));
        manager
            .upsert_instance(LlmBackendInstance::new(
                "llamacpp_existing".into(),
                "Existing".into(),
                LlmBackendType::LlamaCpp,
            ))
            .await
            .unwrap();
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe {
            std::env::set_var(
                "NEOMIND_LLAMACPP_AUTOREGISTER_ENDPOINT",
                "http://127.0.0.1:9",
            )
        };
        manager.auto_register_llamacpp().await;
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::remove_var("NEOMIND_LLAMACPP_AUTOREGISTER_ENDPOINT") };
        assert_eq!(
            manager.list_instances().len(),
            1,
            "existing instance must not be duplicated"
        );
    }

    #[cfg(feature = "llamacpp")]
    #[tokio::test]
    #[serial_test::serial]
    async fn test_auto_register_llamacpp_opt_out_with_empty_endpoint() {
        let manager = LlmBackendInstanceManager::new(test_store("opt-out"));
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_LLAMACPP_AUTOREGISTER_ENDPOINT", "") }; // empty → opt out
        manager.auto_register_llamacpp().await;
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::remove_var("NEOMIND_LLAMACPP_AUTOREGISTER_ENDPOINT") };
        assert!(manager.list_instances().is_empty());
    }

    #[cfg(feature = "llamacpp")]
    #[tokio::test]
    #[serial_test::serial]
    async fn test_auto_register_llamacpp_creates_active_backend() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let props = r#"{"default_generation_settings":{"n_ctx":16384},
            "model_alias":"gemma-4-E2B_q4_0-it",
            "modalities":{"vision":true,"audio":false},
            "chat_template_caps":{"supports_tool_calls":true,"supports_tools":true,
                "supports_parallel_tool_calls":true,"supports_system_role":true}}"#;
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let body = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    props.len(),
                    props
                );
                let _ = socket.write_all(body.as_bytes()).await;
            }
        });

        let manager = LlmBackendInstanceManager::new(test_store("auto-reg"));
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe {
            std::env::set_var(
                "NEOMIND_LLAMACPP_AUTOREGISTER_ENDPOINT",
                format!("http://{}", addr),
            )
        };
        manager.auto_register_llamacpp().await;
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::remove_var("NEOMIND_LLAMACPP_AUTOREGISTER_ENDPOINT") };
        server.abort();

        let instances = manager.list_instances();
        assert_eq!(
            instances.len(),
            1,
            "reachable server must create one backend"
        );
        let inst = &instances[0];
        assert!(matches!(inst.backend_type, LlmBackendType::LlamaCpp));
        assert_eq!(inst.capabilities.max_context, 16384);
        assert!(
            inst.capabilities.supports_multimodal,
            "mmproj reports vision=true"
        );
        assert!(inst.capabilities.supports_tools);
        assert!(
            manager.get_active_instance().is_some(),
            "no active backend → auto-registered instance must be active"
        );
    }

    // ==== force_remove_instance ====

    #[tokio::test]
    async fn test_remove_instance_refuses_active_backend() {
        let manager = LlmBackendInstanceManager::new(test_store("rm-active-refused"));
        manager
            .upsert_instance(LlmBackendInstance::new(
                "builtin-x".into(),
                "Builtin".into(),
                LlmBackendType::LlamaCpp,
            ))
            .await
            .unwrap();
        manager.set_active("builtin-x").await.unwrap();

        let err = manager
            .remove_instance("builtin-x")
            .await
            .expect_err("plain remove must refuse the active backend");
        assert!(err.to_string().contains("active"));

        assert!(
            manager.get_instance("builtin-x").is_some(),
            "refused remove must leave the instance in place"
        );
    }

    #[tokio::test]
    async fn test_force_remove_instance_removes_active_backend() {
        // Regression for the orphaned-builtin bug: deleting the builtin model
        // while it was the active backend left the instance listed (and
        // selectable in the chat picker) forever, because remove_instance's
        // active-protection failure was swallowed by the delete handler.
        let manager = LlmBackendInstanceManager::new(test_store("force-rm-active"));
        manager
            .upsert_instance(LlmBackendInstance::new(
                "builtin-x".into(),
                "Builtin".into(),
                LlmBackendType::LlamaCpp,
            ))
            .await
            .unwrap();
        manager.set_active("builtin-x").await.unwrap();

        manager.force_remove_instance("builtin-x").await.unwrap();

        assert!(
            manager.get_instance("builtin-x").is_none(),
            "force remove must delete the instance even when active"
        );
        assert!(
            manager.get_active_instance().is_none(),
            "force remove must clear the active pointer"
        );
    }

    #[test]
    fn resolve_probed_max_context_respects_explicit_budget_and_upgrades_defaults() {
        // Unset (0) or default (4096) adopts probed server window capped by env_cap.
        assert_eq!(resolve_probed_max_context(0, 131_072, usize::MAX), 131_072);
        assert_eq!(
            resolve_probed_max_context(4_096, 131_072, usize::MAX),
            131_072
        );
        assert_eq!(resolve_probed_max_context(4_096, 131_072, 65_536), 65_536);

        // Explicit configured budget stays bounded below a larger server window,
        // and still respects a tighter server/env ceiling if detected < stored.
        assert_eq!(
            resolve_probed_max_context(16_384, 131_072, usize::MAX),
            16_384
        );
        assert_eq!(
            resolve_probed_max_context(65_536, 131_072, usize::MAX),
            65_536
        );
        assert_eq!(resolve_probed_max_context(65_536, 8_192, usize::MAX), 8_192);
        assert_eq!(resolve_probed_max_context(65_536, 131_072, 32_768), 32_768);
    }

    #[test]
    fn resolve_llamacpp_probed_max_context_heals_builtin_and_preserves_external() {
        // Builtin adopts live /props n_ctx (heals stale 32K fallback -> 128K)
        assert_eq!(
            resolve_llamacpp_probed_max_context(true, 32_768, 131_072, usize::MAX),
            131_072
        );
        // Still honors NEOMIND_MAX_CONTEXT cap
        assert_eq!(
            resolve_llamacpp_probed_max_context(true, 32_768, 131_072, 65_536),
            65_536
        );
        // External backend keeps explicit smaller configured budget
        assert_eq!(
            resolve_llamacpp_probed_max_context(false, 32_768, 131_072, usize::MAX),
            32_768
        );
    }

    #[test]
    fn resolve_llamacpp_thinking_support_never_clobbers_stored_true() {
        // Unknown/placeholder /props model preserves stored true
        assert!(resolve_llamacpp_thinking_support(true, false, false));
        assert!(resolve_llamacpp_thinking_support(true, true, false));
        assert!(resolve_llamacpp_thinking_support(false, true, false));
        assert!(!resolve_llamacpp_thinking_support(false, false, false));
        // Concrete /props model allows model swap update (e.g. Qwen3 -> Llama-3.1)
        assert!(!resolve_llamacpp_thinking_support(true, false, true));
        assert!(resolve_llamacpp_thinking_support(false, true, true));
    }

    #[test]
    fn is_backend_health_error_distinguishes_reachability_from_request_errors() {
        assert!(is_backend_health_error(&LlmError::Network(
            "connection refused".into()
        )));
        assert!(is_backend_health_error(&LlmError::Timeout(30)));
        assert!(is_backend_health_error(&LlmError::BackendUnavailable(
            "down".into()
        )));
        assert!(is_backend_health_error(&LlmError::ModelNotFound(
            "missing".into()
        )));
        assert!(is_backend_health_error(&LlmError::Api {
            status: 401,
            body: "unauthorized".into(),
        }));
        assert!(is_backend_health_error(&LlmError::Api {
            status: 503,
            body: "bad gateway".into(),
        }));

        // Request-specific errors do NOT mean the backend is offline.
        assert!(!is_backend_health_error(&LlmError::ContextOverflow {
            prompt_tokens: 9000,
            max_context: 4096,
        }));
        assert!(!is_backend_health_error(&LlmError::InvalidInput(
            "bad param".into()
        )));
        assert!(!is_backend_health_error(&LlmError::Api {
            status: 429,
            body: "rate limited".into(),
        }));
        assert!(!is_backend_health_error(&LlmError::Api {
            status: 400,
            body: "bad request".into(),
        }));
    }

    struct StubRuntime {
        mode: std::sync::Mutex<u8>,
    }

    #[async_trait::async_trait]
    impl LlmRuntime for StubRuntime {
        fn backend_id(&self) -> BackendId {
            BackendId::new("stub")
        }

        fn model_name(&self) -> &str {
            "stub-model"
        }

        async fn generate(&self, _input: LlmInput) -> Result<LlmOutput, LlmError> {
            match *self.mode.lock().unwrap() {
                0 => Ok(LlmOutput {
                    text: "ok".into(),
                    finish_reason: neomind_core::llm::backend::FinishReason::Stop,
                    usage: None,
                    thinking: None,
                    tool_calls: None,
                }),
                1 => Err(LlmError::Network("timeout".into())),
                _ => Err(LlmError::ContextOverflow {
                    prompt_tokens: 100,
                    max_context: 64,
                }),
            }
        }

        async fn generate_stream(
            &self,
            _input: LlmInput,
        ) -> Result<Pin<Box<dyn Stream<Item = StreamChunk> + Send>>, LlmError> {
            match *self.mode.lock().unwrap() {
                0 => Ok(Box::pin(futures::stream::iter(vec![Ok((
                    "hi".to_string(),
                    false,
                ))]))),
                1 => Err(LlmError::Network("refused".into())),
                _ => Ok(Box::pin(futures::stream::iter(vec![Err(
                    LlmError::Network("mid-stream drop".into()),
                )]))),
            }
        }

        fn max_context_length(&self) -> usize {
            4096
        }
    }

    #[tokio::test]
    async fn health_tracking_runtime_records_success_and_health_errors_passively() {
        let manager = LlmBackendInstanceManager::new(test_store("health-tracking"));
        let mut cloud =
            LlmBackendInstance::new("cloud-a".into(), "Cloud".into(), LlmBackendType::OpenAi);
        cloud.api_key = Some("sk-test".into());
        manager.upsert_instance(cloud).await.unwrap();

        let stub = Arc::new(StubRuntime {
            mode: std::sync::Mutex::new(0),
        });
        let tracked = HealthTrackingRuntime {
            id: "cloud-a".into(),
            config_updated_at: manager.get_instance("cloud-a").unwrap().updated_at,
            inner: stub.clone(),
            instances: manager.instances.clone(),
            health_cache: manager.health_cache.clone(),
        };

        // Initially untested.
        assert_eq!(manager.get_health_status("cloud-a"), None);

        // Successful generate marks online.
        tracked.generate(LlmInput::new("hi")).await.unwrap();
        assert_eq!(manager.get_health_status("cloud-a"), Some(true));

        // ContextOverflow leaves online status intact.
        *stub.mode.lock().unwrap() = 2;
        assert!(tracked.generate(LlmInput::new("hi")).await.is_err());
        assert_eq!(manager.get_health_status("cloud-a"), Some(true));

        // Network error marks offline.
        *stub.mode.lock().unwrap() = 1;
        assert!(tracked.generate(LlmInput::new("hi")).await.is_err());
        assert_eq!(manager.get_health_status("cloud-a"), Some(false));

        // Stream success recovers back to online; mid-stream Network drops to offline.
        *stub.mode.lock().unwrap() = 0;
        let chunks: Vec<_> = tracked
            .generate_stream(LlmInput::new("hi"))
            .await
            .unwrap()
            .collect()
            .await;
        assert_eq!(chunks.len(), 1);
        assert_eq!(manager.get_health_status("cloud-a"), Some(true));

        *stub.mode.lock().unwrap() = 2;
        let err_chunks: Vec<_> = tracked
            .generate_stream(LlmInput::new("hi"))
            .await
            .unwrap()
            .collect()
            .await;
        assert!(err_chunks[0].is_err());
        assert_eq!(manager.get_health_status("cloud-a"), Some(false));

        // Config update clears cached health AND blocks stale in-flight runtime write-back.
        let mut updated = manager.get_instance("cloud-a").unwrap();
        updated.model = "gpt-4o-mini".into();
        manager.upsert_instance(updated).await.unwrap();
        assert_eq!(manager.get_health_status("cloud-a"), None);

        *stub.mode.lock().unwrap() = 0;
        tracked.generate(LlmInput::new("stale ok")).await.unwrap();
        assert_eq!(
            manager.get_health_status("cloud-a"),
            None,
            "stale HealthTrackingRuntime must not pollute updated instance health"
        );
    }

    struct FlagStubRuntime(bool);

    #[async_trait::async_trait]
    impl LlmRuntime for FlagStubRuntime {
        fn backend_id(&self) -> BackendId {
            BackendId::new("flag-stub")
        }

        fn model_name(&self) -> &str {
            "flag-stub-model"
        }

        fn is_rknn3(&self) -> bool {
            self.0
        }

        async fn generate(&self, _input: LlmInput) -> Result<LlmOutput, LlmError> {
            unreachable!("not exercised in is_rknn3 forwarding test")
        }

        async fn generate_stream(
            &self,
            _input: LlmInput,
        ) -> Result<Pin<Box<dyn Stream<Item = StreamChunk> + Send>>, LlmError> {
            unreachable!("not exercised in is_rknn3 forwarding test")
        }

        fn max_context_length(&self) -> usize {
            4096
        }
    }

    #[test]
    fn health_tracking_runtime_forwards_is_rknn3() {
        let manager = LlmBackendInstanceManager::new(test_store("health-tracking-rknn3"));
        let make_tracked = |flag: bool| HealthTrackingRuntime {
            id: "builtin".into(),
            config_updated_at: 1,
            inner: Arc::new(FlagStubRuntime(flag)),
            instances: manager.instances.clone(),
            health_cache: manager.health_cache.clone(),
        };

        assert!(make_tracked(true).is_rknn3());
        assert!(!make_tracked(false).is_rknn3());
    }

    async fn spawn_mock_http_server(
        status_line: &'static str,
        body: &'static str,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 512];
                    let _ = sock.read(&mut buf).await;
                    let resp = format!(
                        "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://{}", addr), handle)
    }

    #[tokio::test]
    async fn probe_local_health_probes_local_endpoints_models_and_skips_cloud() {
        let (ollama_url, h1) = spawn_mock_http_server(
            "200 OK",
            r#"{"models":[{"name":"llama3:latest"},{"name":"other:7b"}]}"#,
        )
        .await;
        let (llama_err_url, h2) = spawn_mock_http_server("503 Service Unavailable", r#"{}"#).await;

        let manager = LlmBackendInstanceManager::new(test_store("probe-local-health"));

        // Ollama instance whose base model matches `llama3:latest`
        let mut ollama_ok = LlmBackendInstance::new(
            "local-ollama-ok".into(),
            "Local Ollama".into(),
            LlmBackendType::Ollama,
        );
        ollama_ok.model = "llama3".into();
        ollama_ok.endpoint = Some(ollama_url.clone());
        manager.upsert_instance(ollama_ok).await.unwrap();

        // Ollama instance whose configured model was removed even though daemon returns 200 OK
        let mut ollama_missing = LlmBackendInstance::new(
            "local-ollama-missing".into(),
            "Missing Model".into(),
            LlmBackendType::Ollama,
        );
        ollama_missing.model = "qwen3:32b".into();
        ollama_missing.endpoint = Some(ollama_url);
        manager.upsert_instance(ollama_missing).await.unwrap();

        let mut llamacpp = LlmBackendInstance::new(
            "local-llama".into(),
            "Local Llama".into(),
            LlmBackendType::LlamaCpp,
        );
        llamacpp.endpoint = Some(llama_err_url);
        manager.upsert_instance(llamacpp).await.unwrap();

        let mut cloud = LlmBackendInstance::new(
            "cloud-openai".into(),
            "Cloud OpenAI".into(),
            LlmBackendType::OpenAi,
        );
        cloud.api_key = Some("sk-test".into());
        manager.upsert_instance(cloud).await.unwrap();

        // Only probe visible subset — leaves `local-ollama-missing` untouched until requested.
        manager
            .probe_local_health_for_ids(&["local-ollama-ok".into(), "local-llama".into()])
            .await;

        assert_eq!(manager.get_health_status("local-ollama-ok"), Some(true));
        assert_eq!(manager.get_health_status("local-llama"), Some(false));
        assert_eq!(manager.get_health_status("local-ollama-missing"), None);
        assert_eq!(manager.get_health_status("cloud-openai"), None);

        // Now probe missing-model instance and verify it catches missing model tag.
        manager.probe_local_health_for("local-ollama-missing").await;
        assert_eq!(
            manager.get_health_status("local-ollama-missing"),
            Some(false)
        );

        h1.abort();
        h2.abort();
    }

    #[test]
    fn ollama_tags_matching_and_empty_endpoint_guards() {
        let json = serde_json::json!({
            "models": [
                { "name": "qwen3.5:9b" },
                { "name": "llama3.2:latest" }
            ]
        });
        assert!(ollama_tags_contains_model(&json, "qwen3.5:9b"));
        assert!(ollama_tags_contains_model(&json, "llama3.2"));
        assert!(!ollama_tags_contains_model(&json, "mistral:7b"));
        assert!(ollama_tags_contains_model(
            &serde_json::json!({}),
            "anything"
        ));
    }

    #[tokio::test]
    async fn fast_local_probe_records_health_before_slow_peer_finishes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (fast_url, h_fast) = spawn_mock_http_server("200 OK", r#"{}"#).await;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let slow_addr = listener.local_addr().unwrap();
        let h_slow = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 512];
                    let _ = sock.read(&mut buf).await;
                    tokio::time::sleep(Duration::from_millis(850)).await;
                    let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}";
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let manager = LlmBackendInstanceManager::new(test_store("fast-vs-slow"));

        let mut fast = LlmBackendInstance::new(
            "fast-llama".into(),
            "Fast Llama".into(),
            LlmBackendType::LlamaCpp,
        );
        fast.endpoint = Some(fast_url);
        manager.upsert_instance(fast).await.unwrap();

        let mut slow = LlmBackendInstance::new(
            "slow-llama".into(),
            "Slow Llama".into(),
            LlmBackendType::LlamaCpp,
        );
        slow.endpoint = Some(format!("http://{}", slow_addr));
        manager.upsert_instance(slow).await.unwrap();

        manager
            .probe_local_health_for_ids(&["fast-llama".into(), "slow-llama".into()])
            .await;

        // Fast peer finished well before 500ms inline wait cutoff and wrote immediately.
        assert_eq!(manager.get_health_status("fast-llama"), Some(true));
        // Slow peer (850ms) is still in flight at 500ms, then finishes in background.
        assert_eq!(manager.get_health_status("slow-llama"), None);

        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(manager.get_health_status("slow-llama"), Some(true));

        h_fast.abort();
        h_slow.abort();
    }

    #[tokio::test]
    async fn legacy_builtin_instance_id_resolves_to_builtin_llm() {
        use neomind_core::builtin_llm::manifest::{
            BUILTIN_INSTANCE_ID, LEGACY_BUILTIN_INSTANCE_ID,
        };

        let manager = LlmBackendInstanceManager::new(test_store("legacy-alias"));
        let mut inst = LlmBackendInstance::new(
            BUILTIN_INSTANCE_ID.into(),
            "Bundled LLM".into(),
            LlmBackendType::LlamaCpp,
        );
        inst.is_builtin = true;
        inst.endpoint = Some("http://127.0.0.1:29999".into());
        manager.upsert_instance(inst).await.unwrap();

        let fetched = manager
            .get_instance(LEGACY_BUILTIN_INSTANCE_ID)
            .expect("legacy builtin ID must resolve to canonical builtin-llm");
        assert_eq!(fetched.id, BUILTIN_INSTANCE_ID);

        manager
            .set_active(LEGACY_BUILTIN_INSTANCE_ID)
            .await
            .expect("set_active accepts legacy alias");
        assert_eq!(
            manager.get_active_instance().map(|i| i.id).as_deref(),
            Some(BUILTIN_INSTANCE_ID)
        );
    }

    #[tokio::test]
    async fn get_runtime_rejects_decision_only_and_resolve_is_deterministic() {
        let manager = LlmBackendInstanceManager::new(test_store("decision-guards"));

        let mut dec_b = LlmBackendInstance::new(
            "ext-decision-b".into(),
            "Decision B".into(),
            LlmBackendType::LlamaCpp,
        );
        dec_b.endpoint = Some("http://127.0.0.1:29991".into());
        dec_b.model = "model-b".into();
        dec_b.capabilities.decision = Some(neomind_storage::llm_backends::DecisionCapabilities {
            decision_only: true,
            supports_vision: true,
            max_ctx: Some(4096),
            primitives: vec!["noul".into()],
        });
        dec_b.capabilities.supports_multimodal = true;
        manager.upsert_instance(dec_b).await.unwrap();

        let mut dec_a = LlmBackendInstance::new(
            "ext-decision-a".into(),
            "Decision A".into(),
            LlmBackendType::LlamaCpp,
        );
        dec_a.endpoint = Some("http://127.0.0.1:29992".into());
        dec_a.model = "model-a".into();
        dec_a.capabilities.decision = Some(neomind_storage::llm_backends::DecisionCapabilities {
            decision_only: true,
            supports_vision: false,
            max_ctx: Some(4096),
            primitives: vec!["noul".into()],
        });
        manager.upsert_instance(dec_a).await.unwrap();

        let mut builtin_dec = LlmBackendInstance::new(
            "builtin-decision-test".into(),
            "Builtin Decision".into(),
            LlmBackendType::LlamaCpp,
        );
        builtin_dec.is_builtin = true;
        builtin_dec.endpoint = Some("http://127.0.0.1:29993".into());
        manager.upsert_instance(builtin_dec).await.unwrap();

        assert!(matches!(
            manager.get_runtime("ext-decision-b").await,
            Err(LlmError::InvalidInput(_))
        ));
        assert!(matches!(
            manager.get_runtime("builtin-decision-test").await,
            Err(LlmError::InvalidInput(_))
        ));

        let resolved = manager
            .resolve_decision_runtime(None)
            .expect("should resolve deterministic external decision instance");
        assert_eq!(resolved.model_name(), "model-a");

        // Stale builtin-decision-* ID falls back to the active builtin decision companion.
        let mut builtin_dec_caps = LlmBackendInstance::new(
            "builtin-decision-d1-2b".into(),
            "d1-2b".into(),
            LlmBackendType::LlamaCpp,
        );
        builtin_dec_caps.is_builtin = true;
        builtin_dec_caps.endpoint = Some("http://127.0.0.1:29994".into());
        builtin_dec_caps.model = "d1-2b".into();
        builtin_dec_caps.capabilities.decision =
            Some(neomind_storage::llm_backends::DecisionCapabilities {
                decision_only: true,
                supports_vision: true,
                max_ctx: Some(8192),
                primitives: vec!["noul".into(), "choice".into(), "score".into()],
            });
        manager.upsert_instance(builtin_dec_caps).await.unwrap();

        let fallback = manager
            .resolve_decision_runtime(Some("builtin-decision-vllm-d3-lite"))
            .expect("stale builtin-decision-* ID should fall back to active builtin companion");
        assert_eq!(fallback.model_name(), "d1-2b");

        // Unknown non-builtin IDs still fail closed.
        assert!(
            manager
                .resolve_decision_runtime(Some("external-missing-id"))
                .is_none()
        );
    }
}
