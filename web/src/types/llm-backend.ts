// ========== LLM Backend Management Types ==========

export type LlmBackendType =
  | 'ollama'
  | 'openai'
  | 'anthropic'
  | 'google'
  | 'xai'
  | 'llamacpp'
  | 'qwen'
  | 'deepseek'
  | 'glm'
  | 'minimax'

/** Declared `/v1/systemone` decision capabilities. */
export interface DecisionCapabilities {
  /** True when `output_modalities` includes `"decisions"` and NOT `"text"`. */
  decision_only: boolean
  /** True when the decision engine accepts image inputs via top-level `files`. */
  supports_vision: boolean
  /** Maximum context window reported by the runtime, if known. */
  max_ctx?: number | null
  /** Supported decision primitives (e.g. `["noul", "choice", "score"]`). */
  primitives?: string[]
}

export interface BackendCapabilities {
  supports_streaming: boolean
  supports_multimodal: boolean
  /** User-set override for multimodal; when set, auto-detection is skipped. */
  multimodal_user_override?: boolean | null
  /** Provenance of `supports_multimodal`: 'user_override' | 'runtime_api' | 'registry' | 'heuristic' | 'default'. */
  multimodal_source?: string | null
  supports_thinking: boolean
  supports_tools: boolean
  /** Declared `/v1/systemone` decision capabilities (absent for chat/VLM backends). */
  decision?: DecisionCapabilities | null
  max_context: number
  /** Declared reasoning/thinking capabilities (drives the effort UI). */
  reasoning?: ReasoningCapabilities
}

export interface ReasoningCapabilities {
  /** Effort levels this backend can honor. Empty = unknown. */
  supported_efforts?: ThinkingEffort[]
  /** The model's default effort when nothing is set. */
  default_effort?: ThinkingEffort
  /** Whether thinking is mandatory (cannot be turned off). */
  mandatory?: boolean
  /** How the backend controls thinking. */
  control?: 'readonly' | 'boolean' | 'level' | 'effort'
}

export interface LlmBackendInstance {
  id: string
  name: string
  backend_type: LlmBackendType
  endpoint?: string
  model: string
  api_key_configured: boolean
  is_active: boolean
  /** Whether this instance is a built-in (bundled llama-server) — not user-configured. */
  is_builtin?: boolean
  /** `"vlm"` = vision companion, `"decision"` = `/v1/systemone` decision-only engine, null = chat backend. */
  role?: 'vlm' | 'decision' | string | null
  /** Whether the model's thinking cannot be turned off (e.g. LFM2.5); non-chat calls don't force thinking_enabled=false. */
  thinking_is_integral?: boolean
  temperature: number
  top_p: number
  top_k: number
  max_tokens: number
  thinking_enabled: boolean  // Enable thinking/reasoning mode for models that support it
  thinking_effort?: ThinkingEffort  // Unified reasoning effort (preferred over thinking_enabled)
  capabilities: BackendCapabilities
  updated_at: number
  healthy?: boolean  // Health check result (from API)
}

export type ThinkingEffort =
  | 'none'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'

export interface CreateLlmBackendRequest {
  name: string
  backend_type: LlmBackendType
  endpoint?: string
  model: string
  api_key?: string
  temperature?: number
  top_p?: number
  top_k?: number
  thinking_enabled?: boolean  // Enable thinking/reasoning mode for models that support it
  thinking_effort?: ThinkingEffort  // Unified reasoning effort (preferred over thinking_enabled)
  capabilities?: BackendCapabilities  // Model capabilities (from Ollama model detection)
  max_context?: number  // Explicit context window for custom backends (e.g. RKLLM3 -c 16384)
}

export interface UpdateLlmBackendRequest {
  name?: string
  endpoint?: string
  model?: string
  api_key?: string
  /** Protocol switch (openai ↔ anthropic ↔ vendor types). Server re-bases
   *  capabilities on the new type's defaults; same value = no-op. */
  backend_type?: LlmBackendType
  temperature?: number
  top_p?: number
  top_k?: number
  thinking_enabled?: boolean  // Enable thinking/reasoning mode for models that support it
  thinking_effort?: ThinkingEffort  // Unified reasoning effort (preferred over thinking_enabled)
  capabilities?: BackendCapabilities  // Model capabilities (from Ollama model detection)
}

export interface LlmBackendListResponse {
  backends: LlmBackendInstance[]
  count: number
  active_id: string | null
}

/**
 * Status of the built-in bundled LLM (LFM2.5-2.6B).
 * GET /api/builtin-llm/status
 */
/** One installable builtin model (from GET /api/builtin-llm/models). */
export interface BuiltinModelDef {
  id: string
  name: string
  file_name: string
  quant: string
  size_bytes: number
  default_ctx: number
  /** Native context ceiling — what the UI shows ("supports up to").
   * Absent (older catalogs) → fall back to default_ctx. */
  max_ctx?: number
  /** Recommended minimum AVAILABLE RAM (MB) — install discouraged below. */
  min_ram_mb: number
  /** Whether the host currently has enough available RAM. */
  memory_ok: boolean
  notes: string
  recommended: boolean
  installed: boolean
  /** Ships a vision projector (mmproj) — images work in chat out of the box. */
  vision?: boolean
  /** `"vlm"` = vision companion, `"decision"` = `/v1/systemone` decision companion (own port, never the chat backend). */
  role?: string | null
  /** Locally imported GGUF (open catalog local channel). */
  custom?: boolean
  /** Multi-file package entries (non-GGUF). */
  format?: string
  /** Optional target NPU device override (e.g. "native" or PCIe BDF). */
  device_id?: string | null
  /** SoC/board constraints for hardware-specific formats (e.g.
   * ["rk3588","rk3572"]); absent/empty = runs anywhere the format is
   * supported. Display-only until the eligibility filter ships. */
  target_hardware?: string[]
  /** Minimum llama.cpp runtime tag (e.g. "b11960") — the wizard shows a
   * badge and the download endpoint refuses with guidance while the active
   * runtime is older. Absent = no floor. */
  min_runtime?: string | null
  /** False when host hardware lacks required accelerator (e.g. rknn3 on non-RK host). */
  eligible?: boolean
  ineligible_reason?: string | null

}

/** Last spawn's GPU offload decision, from the backend's vram record —
 * `ngl: null` means no `-ngl` flag was passed (llama-server default /
 * auto-sizing skipped). Served on the status API; the note carries the
 * why (pin / plan arithmetic / skip reason). */
export interface GpuOffloadDecision {
  ngl: number | null
  total_layers: number | null
  free_mib: number | null
  reclaim_mib: number
  ctx: number
  note: string
}


// ---- llama.cpp runtime layer (standalone upgrades) ------------------------

/** One installed/resolvable runtime (bundled binary or a versioned cache dir). */
export interface BuiltinRuntimeEntry {
  variant: string
  tag: string
  source: 'bundled' | 'cache' | 'pin-download'
  path?: string | null
  note?: string | null
}

/** The `runtime` block of GET /api/builtin-llm/status and GET /api/builtin-llm/runtime. */
export interface BuiltinRuntimeInfo {
  active: BuiltinRuntimeEntry
  bundled: { present: boolean; tag: string | null; usable: boolean; path: string | null }
  installed: BuiltinRuntimeEntry[]
  detected_variant: string
  override_variant: string | null
  host_hardware?: string[]
  pin: string
  recommended: { tag: string; notes_zh?: string | null; notes_en?: string | null } | null
  update_available: boolean
  channel: 'ok' | 'unchecked' | 'unreachable'
  channel_error?: string | null
  upgrading: boolean
}

export interface BuiltinLlmStatus {
  /** Whether the model GGUF is present on disk. */
  installed: boolean
  model_id: string | null
  /** Multi-model coexistence: every downloaded model id (files kept across
   * switches) and the one the active-model pointer selects. Switching a
   * downloaded model is instant (restart?model=<id>) — never a re-download. */
  installed_models?: string[]
  /** Installed decision companion model ids on disk (even when currently disabled). */
  installed_decision_models?: string[]
  active_model?: string | null
  /** KV cache quantization of the current spawn. */
  kv_cache?: 'q8_0' | 'f16'
  /** Slot count of the current spawn; null = --parallel omitted (upstream default). */
  parallel?: number | null
  /** GPU offload facts of the main engine's last spawn (null before the
   *  first spawn in the backend process). */
  gpu_offload?: GpuOffloadDecision | null
  /** Registry display name of the installed model (newer backends; the
   * frontend keeps an id→name fallback map for older ones). */
  model_name?: string | null
  /**
   * Derived server state:
   * - `not_configured` — model not downloaded
   * - `downloading`    — background download in progress
   * - `running`        — bundled llama-server healthy on its port
   * - `stopped`        — model present but server not running
   * - `error`          — manifest unreadable
   */
  server_state: 'not_configured' | 'downloading' | 'running' | 'stopped' | 'error'
  /** True when the engine was deliberately stopped via the stop API (vs.
   *  crashed/dead): the UI offers "start" instead of implying self-healing.
   *  Absent on older servers (treat as false). */
  deliberately_stopped?: boolean
  /** Failure reason when `server_state === 'error'` (bootstrap/runtime
   *  download failure) — null otherwise. Newer backends only. */
  error?: string | null
  /** llama.cpp runtime layer (variant/tag/channel) — newer backends only;
   * absent on older servers (treat as feature-missing and hide the row). */
  runtime?: BuiltinRuntimeInfo
  /** Effective context size (override if set, else per-model default). */
  ctx?: number
  /** Explicit override from env / restart API (null = per-model default). */
  ctx_override?: number | null
  /** The installed model's own default context. */
  default_ctx?: number
  /** Feasibility: available RAM ≥ the installed model's minimum. */
  memory_ok?: boolean
  min_ram_mb?: number
  available_ram_mb?: number
  total_ram_mb?: number
  /** Vision companion state — null when not installed or feature off. */
  companion?: {
    model_id: string
    name: string
    port: number
    running: boolean
    ctx?: number | null
    kv_cache?: string
    parallel?: number
    gpu_offload?: GpuOffloadDecision | null
  } | null
  /** Decision companion state (`/v1/systemone`) — null when not installed or feature off. */
  decision?: {
    model_id: string
    name: string
    port: number
    running: boolean
    ctx?: number | null
    parallel?: number
    primitives?: string[]
    supports_vision?: boolean
    gpu_offload?: GpuOffloadDecision | null
  } | null
  downloaded_bytes: number | null
  total_bytes: number | null
}

// ---- System One (`/v1/systemone` / `POST /api/llm/decision`) types --------

export type DecisionQuestion =
  | {
      type: 'noul'
      instructions: string
      criteria?: Record<string, string>
    }
  | {
      type: 'choice'
      instructions: string
      criteria: Record<string, string>
      multiple?: boolean
    }
  | {
      type: 'score'
      instructions: string
      criteria: string[]
    }
  | {
      type: 'number'
      instructions: string
      range: [number, number]
      step?: number
      unit?: string
    }
  | {
      type: 'box'
      instructions: string
    }
  | {
      type: 'boxes'
      instructions: string
      max?: number
    }

export interface DecisionBoundingBox {
  top: number
  bottom: number
  left: number
  right: number
}

export interface DecisionBoxDetection {
  box: DecisionBoundingBox
  found: number
  confidence: number
}

export interface DecisionImage {
  /** Raw base64 payload (or RFC 2397 data URL). */
  data: string
  /** MIME type such as `image/jpeg` or `image/png`. */
  mime_type: string
}

export type DecisionImageInput = string | DecisionImage

export interface DecisionApiRequest {
  backend_id?: string | null
  model?: string | null
  state?: unknown
  questions: Record<string, DecisionQuestion>
  images?: DecisionImageInput[]
  files?: DecisionImageInput[]
  temperature?: number | null
  score_readout?: 'mean' | 'median' | 'argmax' | null
  abstain_below?: number | null
  set_size?: number | null
}

export type DecisionAnswer =
  | {
      type: 'noul'
      noul: number
      /** Unified certainty in `0..=1` (`|2p - 1|`), added by NeoMind gateway. */
      certainty?: number
    }
  | {
      type: 'choice'
      choice?: string
      choices?: string[]
      probabilities?: Record<string, number>
      confidence?: number | null
      certainty?: number
    }
  | {
      type: 'score'
      score: number
      probabilities?: Record<string, number>
      legend?: Record<string, string>
      confidence?: number | null
      certainty?: number
    }
  | {
      type: 'number'
      number: number
      interval?: [number, number] | null
      unit?: string | null
      confidence?: number | null
      certainty?: number
    }
  | {
      type: 'box'
      box: DecisionBoundingBox | null
      found: number
      confidence: number
      certainty?: number
    }
  | {
      type: 'boxes'
      boxes: DecisionBoxDetection[]
      count: number
      at_least: boolean
      presence?: number[]
      certainty?: number
    }

export interface DecisionUsage {
  input_tokens: number
  output_tokens: number
}

export interface DecisionApiResponse {
  id?: string | null
  model: string
  answers: Record<string, DecisionAnswer>
  usage?: DecisionUsage | null
  latency_ms: number
}

export interface BackendTypeDefinition {
  id: string
  name: string
  description: string
  default_model: string
  default_endpoint?: string
  requires_api_key: boolean
  supports_streaming: boolean
  supports_thinking: boolean
  supports_multimodal: boolean
  config_schema?: Record<string, unknown>  // JSON Schema for configuration
}

export interface BackendTestResult {
  success: boolean
  latency_ms?: number
  error?: string
}

export interface LlmBackendStats {
  total_backends: number
  active_backends: number
  by_type: Record<string, number>
  total_requests: number
  successful_requests: number
  failed_requests: number
  average_latency_ms: number
}

// ========== Device Adapter Types ==========
// Similar to LLM backend types, device adapters are now dynamically loaded

export interface AdapterType {
  id: string  // e.g., "mqtt", "webhook"
  name: string  // e.g., "MQTT", "HTTP (Polling)", "Webhook"
  description: string
  icon: string  // Icon name for lucide-react
  icon_bg: string  // Tailwind CSS classes for icon background
  mode: 'push' | 'pull' | 'hybrid'  // Connection mode
  can_add_multiple: boolean  // Whether multiple instances can be created
  builtin: boolean  // Whether this is a built-in adapter
}

/**
 * Request to validate LLM backend
 */
export interface ValidateLlmRequest {
  backend_id?: string
  model?: string
  test_prompt?: string
}

/**
 * Response from LLM validation
 */
export interface ValidateLlmResponse {
  valid: boolean
  backend_name?: string
  model?: string
  error?: string
  response_time_ms?: number
}

// ---- System One telemetry & pillar config (`GET /api/stats/systemone`) ----

export interface SystemOneRuntimeStatus {
  configured: boolean
  active?: boolean
  model: string | null
  supports_vision: boolean
  decision_only: boolean
  primitives: string[]
}

export interface SystemOnePillarConfig {
  mode: 'off' | 'shadow' | 'active' | 'auto' | string
  threshold: number
  timeout_ms: number
}

export interface DecisionPillarStats {
  calls: number
  applied: number
  skipped: number
  errors: number
  total_latency_ms: number
  avg_latency_ms: number
  p50_latency_ms?: number
  p95_latency_ms?: number
  action_counts: Record<string, number>
}

export interface DecisionTraceEntry {
  timestamp_ms: number
  pillar: string
  model?: string
  action: string
  applied: boolean
  latency_ms: number
  confidence?: number
}

export interface DecisionTelemetrySnapshot {
  total_calls: number
  total_applied: number
  total_skipped: number
  total_errors: number
  avg_latency_ms: number
  by_pillar: Record<string, DecisionPillarStats>
  recent: DecisionTraceEntry[]
}

export interface SystemOnePillarOverride {
  mode?: string
  threshold?: number
  timeout_ms?: number
}

export interface SystemOneGatewayStats {
  global_enabled: boolean
  runtime_detached: boolean
  circuit_state: 'closed' | 'open' | 'half_open'
  consecutive_failures: number
  trip_count: number
  fast_rejected_total: number
  load_shed_total: number
  cache_hits: number
  cache_misses: number
  cache_entries: number
  fused_requests_total: number
  in_flight_total: number
  in_flight_p2: number
  calibration_profile: string
  pillars_override?: Record<string, SystemOnePillarOverride>
  digest_pending_count?: number
}

export interface SystemOnePolicyUpdate {
  global_enabled?: boolean
  runtime_detached?: boolean
  reset_circuit_breaker?: boolean
  clear_cache?: boolean
  flush_outreach_digest?: boolean
  pillars?: Record<string, SystemOnePillarOverride>
}

export interface SystemOneStatsResponse {
  runtime: SystemOneRuntimeStatus
  telemetry: DecisionTelemetrySnapshot
  pillars_config?: Record<string, SystemOnePillarConfig>
  gateway?: SystemOneGatewayStats
  digest_pending_count?: number
  digest_flushed?: boolean
}

