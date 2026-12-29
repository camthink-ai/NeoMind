import type {
  BackendTestResult,
  BuiltinLlmStatus,
  CreateLlmBackendRequest,
  GpuOffloadDecision,
  UpdateLlmBackendRequest,
} from '@/types'

export type BackendsView = 'list' | 'detail'

export type BuiltinAction = 'download' | 'restart' | 'activate' | 'delete' | 'stop'

export interface BuiltinStatusInfo {
  text: string
  pillClass: string
  percent: number | null
}

export interface TestResultEntry {
  success: boolean
  message: string
}

export interface UnifiedLLMBackendsTabProps {
  onCreateBackend: (data: CreateLlmBackendRequest) => Promise<string>
  onUpdateBackend: (id: string, data: UpdateLlmBackendRequest) => Promise<boolean>
  onDeleteBackend: (id: string) => Promise<boolean>
  onTestBackend: (id: string) => Promise<BackendTestResult>
}

export const PROTOCOL_TYPE_IDS = ['ollama', 'llamacpp'] as const

export const NEUTRAL_PROVIDER_ICON_BG =
  'border border-border bg-muted text-muted-foreground'

/**
 * Builtin-engine ctx presets. 16K is the practical floor for 7-8 GB edge
 * boxes: the NG4520 incident box OOM-killed llama-server roughly every
 * 1-1.5 h at 32K (10 kills over two days) and settled stable at 16K.
 */
export const BUILTIN_CTX_PRESETS = [16384, 32768, 65536, 131072]

export const BUILTIN_MODEL_NAMES: Record<string, string> = {
  'sparkx2.6-1.7b': 'Spark-X2.6-1.7B',
  'sparkx2.6-4b': 'Spark-X2.6-4B',
  'lfm3-1.7b': 'LFM3-1.7B',
  'qwen3.5-4b': 'Qwen3.5-4B',
  'minicpm-v-4.7-1b': 'MiniCPM-V-4.7-1B',
  'lfm3-vl-2b': 'LFM3-VL-2B',
  'minicpm5-2b': 'MiniCPM5-2B',
  'lfm25-2.6b': 'LFM2.5-2.6B',
  'gemma4-e2b': 'Gemma4-E2B',
  'd1-2b': 'LiquidAI d1-2B (2B Decision)',
}

export function formatCompactContext(tokens?: number | null): string | null {
  if (!tokens || tokens <= 0) return null
  if (tokens >= 1_000_000) {
    return `${(tokens / 1_000_000).toFixed(tokens % 1_000_000 === 0 ? 0 : 1)}M`
  }
  if (tokens >= 1000) return `${Math.round(tokens / 1000)}K`
  return String(tokens)
}

export function fmtCtx(n: number | null | undefined): string {
  if (n == null) return '—'
  return n >= 1024 ? `${Math.round(n / 1024)}K` : String(n)
}

export function gpuSeg(g?: GpuOffloadDecision | null): string {
  if (!g || g.ngl == null) return ''
  return ` · GPU ${g.ngl}${g.total_layers != null ? `/${g.total_layers}` : ''}`
}

export function gpuTitle(g?: GpuOffloadDecision | null): string | undefined {
  if (!g) return undefined
  return `${g.note}${g.free_mib != null ? ` — free ${g.free_mib} MiB` : ''}`
}

/**
 * Map the backend `GET /api/builtin-llm/status` response to display text +
 * design-token pill color.
 */
export function getBuiltinStatusInfo(
  status: BuiltinLlmStatus,
  t: (key: string, options?: Record<string, unknown>) => string
): BuiltinStatusInfo {
  const { server_state, downloaded_bytes, total_bytes } = status

  switch (server_state) {
    case 'not_configured':
      return {
        text: t('plugins:llm.builtinNotDownloaded'),
        pillClass: 'border border-border bg-muted text-muted-foreground',
        percent: null,
      }
    case 'downloading': {
      const percent =
        total_bytes && total_bytes > 0 && downloaded_bytes != null
          ? Math.min(100, Math.round((downloaded_bytes / total_bytes) * 100))
          : null
      return {
        text:
          percent != null
            ? t('plugins:llm.builtinDownloading', { percent })
            : t('plugins:llm.builtinDownloadingNoProgress'),
        pillClass: 'border border-border bg-muted text-foreground',
        percent,
      }
    }
    case 'running':
      return {
        text: t('plugins:llm.builtinRunning'),
        pillClass: 'bg-success-light text-success',
        percent: null,
      }
    case 'stopped':
      return {
        text: t('plugins:llm.builtinStopped'),
        pillClass: 'bg-warning-light text-warning',
        percent: null,
      }
    case 'error':
      return {
        text: t('plugins:llm.builtinError'),
        pillClass: 'bg-error-light text-error',
        percent: null,
      }
    default:
      return {
        text: server_state,
        pillClass: 'bg-muted text-muted-foreground',
        percent: null,
      }
  }
}
