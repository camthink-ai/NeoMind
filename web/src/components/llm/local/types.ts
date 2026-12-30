import type {
  DecisionCapabilities,
  ReasoningCapabilities,
  ThinkingEffort,
} from '@/types/llm-backend'

export interface OllamaModelItem {
  name: string
  size?: number
  supports_multimodal: boolean
  supports_thinking: boolean
  supports_tools: boolean
  max_context: number
  reasoning?: ReasoningCapabilities
}

export interface LlamaCppServerInfo {
  status: string
  health: { status: string; latency_ms: number }
  server: {
    model_name?: string
    n_ctx?: number
    total_slots?: number
    version?: string
  }
  capabilities: {
    supports_streaming: boolean
    supports_multimodal: boolean
    supports_thinking: boolean
    supports_tools: boolean
    decision?: DecisionCapabilities | null
    max_context: number
  }
}

export interface DetectedCapabilities {
  supports_streaming: boolean
  supports_multimodal: boolean
  supports_thinking: boolean
  supports_tools: boolean
  decision?: DecisionCapabilities | null
  max_context: number
  reasoning?: ReasoningCapabilities
}

export interface MultimodalOverrideState {
  override: boolean | null
  effective: boolean
  source: string | null
  pending: boolean
}

export interface ThinkingEffortState {
  effort: ThinkingEffort
  pending: boolean
}

export function formatBytes(bytes?: number): string | null {
  if (!bytes || bytes <= 0) return null
  const gb = bytes / (1024 * 1024 * 1024)
  if (gb >= 1) return `${gb.toFixed(1)} GB`
  const mb = bytes / (1024 * 1024)
  return `${Math.round(mb)} MB`
}

export function formatContextTokens(tokens: number): string {
  if (tokens >= 100000) return `${Math.round(tokens / 1000)}K tokens`
  return `${tokens.toLocaleString()} tokens`
}

export function formatSamplingDecimal(value: unknown, fallback: string): string {
  const num = typeof value === 'number' ? value : Number.parseFloat(String(value ?? ''))
  if (!Number.isFinite(num)) return fallback
  return String(Math.round(num * 100) / 100)
}

export function formatSamplingInt(value: unknown, fallback: string): string {
  const num = typeof value === 'number' ? value : Number.parseInt(String(value ?? ''), 10)
  if (!Number.isFinite(num)) return fallback
  return String(Math.round(num))
}

export function parseFiniteOr(
  raw: string,
  fallback: number,
  opts?: { integer?: boolean; min?: number; max?: number }
): number {
  const n = Number(raw.trim())
  if (!raw.trim() || !Number.isFinite(n)) return fallback
  const val = opts?.integer ? Math.floor(n) : n
  if (opts?.min !== undefined && val < opts.min) return fallback
  if (opts?.max !== undefined && val > opts.max) return fallback
  return val
}
