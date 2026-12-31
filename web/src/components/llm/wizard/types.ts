import { isTauriEnv } from '@/lib/api'
import type { BuiltinModelDef } from '@/types'

export type PlatformHintKey =
  | 'platformHintLinux'
  | 'platformHintLinuxArm'
  | 'platformHintWindows'
  | null

export type WizardPhase =
  | 'loading'
  | 'idle'
  | 'downloading'
  | 'starting'
  | 'activating'
  | 'ready'
  | 'error'

export type RetryAction = 'download' | 'activate' | 'restart' | 'switch-decision'

export interface DownloadProgressState {
  percent: number | null
  downloadedBytes: number
  totalBytes: number | null
}

export interface BuiltinModelWizardProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  /** Whether an active backend exists that is NOT the builtin — suppresses auto-activate. */
  hasActiveBackend?: boolean
  /** Whether the builtin is currently the active backend. */
  isBuiltinActive?: boolean
  /** Called after the main builtin chat backend is successfully activated (may close wizard). */
  onActivated?: () => void
  /** Called after any model/companion install, switch, import, or delete (refresh parent without closing). */
  onModelsChanged?: () => void
  /** Open directly at the model picker (switch model entry) instead of the ready screen. */
  startInPicker?: boolean
}

export const STATUS_POLL_MS = 2000

/**
 * Error text that smells like a restricted/unreachable network — guides the
 * user toward mirrors or the offline import path instead of a blind retry.
 */
export const NETWORK_ERROR_RE =
  /dns|timed? out|timeout|connection|connect|refused|unreachable|tls|proxy|network/i

export function detectPlatformHint(): PlatformHintKey {
  if (typeof navigator === 'undefined' || isTauriEnv()) return null
  const platform = navigator.platform || ''
  const ua = navigator.userAgent
  if (/Win/i.test(platform) || /Windows/.test(ua)) {
    return /arm64|aarch64/i.test(platform) ? null : 'platformHintWindows'
  }
  if (/Mac/.test(platform) || /Macintosh/.test(ua)) return null
  if (/Linux/.test(ua) || /Linux/i.test(platform)) {
    return /arm64|aarch64/i.test(platform + ' ' + ua)
      ? 'platformHintLinuxArm'
      : 'platformHintLinux'
  }
  return null
}

export function extractErrorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

export function calcPercent(downloaded: number | null, total: number | null): number | null {
  if (total && total > 0 && downloaded != null) {
    return Math.min(100, Math.round((downloaded / total) * 100))
  }
  return null
}

/** True for non-chat companion catalog entries (`vlm` or `decision`). */
export function isCompanionModelRole(role?: string | null): boolean {
  return role === 'vlm' || role === 'decision'
}

/** Pick the initial main-model selection for the wizard, never choosing a companion model. */
export function selectPreferredMainModel(
  models: BuiltinModelDef[],
  defaultModelId?: string | null,
): BuiltinModelDef | undefined {
  const mainModels = models.filter((m) => !isCompanionModelRole(m.role))
  const eligibleModels = mainModels.filter((m) => m.eligible !== false)
  return (
    mainModels.find((m) => m.installed) ??
    eligibleModels.find((m) => m.recommended) ??
    eligibleModels.find((m) => m.id === defaultModelId) ??
    eligibleModels[0] ??
    mainModels[0] ??
    models[0]
  )
}
