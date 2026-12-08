/**
 * BuiltinModelWizard — first-run guide for the bundled LFM2.5-2.6B model.
 *
 * A full-screen dialog (per DESIGN_SPEC: FullScreenDialog, never raw Dialog)
 * that walks a user through downloading + activating the built-in model:
 *
 *   idle        → model info + 「开始下载」
 *   downloading → progress bar (sourced from status polling today)
 *   activating  → brief spinner while POST /api/builtin-llm/activate runs
 *   ready       → 「已就绪」(+ restart engine when the bundled server is down)
 *   error       → error message + retry
 *
 * # Progress source
 * Live `ModelDownloadProgress` events over the WS/SSE event stream feed the
 * small `progress` state below (Task 15). That event type is in NO
 * `is_*_event()` category, so it is received on the unfiltered 'all' stream
 * rather than the 'llm' category. `GET /api/builtin-llm/status` polling remains
 * as a fallback/resume source (e.g. the socket was disconnected when the
 * download started). The view reads ONLY the small `progress` state below, so
 * the render is independent of which source supplied it.
 */

import { useCallback, useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  FullScreenDialog,
  FullScreenDialogHeader,
  FullScreenDialogContent,
  FullScreenDialogMain,
  FullScreenDialogFooter,
} from '@/components/automation/dialog'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { UnifiedFormDialog } from '@/components/dialog/UnifiedFormDialog'
import { cn } from '@/lib/utils'
import { fetchCache } from '@/lib/utils/async'
import { Progress } from '@/components/ui/progress'
import {
  AlertCircle,
  BrainCircuit,
  Info,
  CheckCircle2,
  Eye,
  RefreshCw,
  Download,
  HardDrive,
  Loader2,
  Power,
  RotateCcw,
  WifiOff,
  Zap,
  AlertTriangle,
} from 'lucide-react'
import { notifySuccess } from '@/lib/notify'
import { api, isTauriEnv } from '@/lib/api'
import { useEvents } from '@/hooks/useEvents'
import type { ModelDownloadProgressEvent } from '@/lib/events'
import type { BuiltinLlmStatus, BuiltinModelDef } from '@/types'

/**
 * Platform-specific runtime guidance for the download wizard.
 *
 * The runtime download only happens where no bundled llama-server exists
 * (bare server installs / dev) — the Tauri desktop ships one, so hints are
 * desktop-hidden. Browser access == server deployment, exactly the audience
 * that needs the CUDA/Jetson pointers.
 */
type PlatformHintKey = 'platformHintLinux' | 'platformHintLinuxArm' | 'platformHintWindows' | null

function detectPlatformHint(): PlatformHintKey {
  if (typeof navigator === 'undefined' || isTauriEnv()) return null
  const platform = navigator.platform || ''
  const ua = navigator.userAgent
  if (/Win/i.test(platform) || /Windows/.test(ua)) {
    // Windows CUDA hint is x64-only (win-cuda asset); ARM64 Windows runs CPU.
    return /arm64|aarch64/i.test(platform) ? null : 'platformHintWindows'
  }
  if (/Mac/.test(platform) || /Macintosh/.test(ua)) return null // Metal just works
  if (/Linux/.test(ua) || /Linux/i.test(platform)) {
    return /arm64|aarch64/i.test(platform + ' ' + ua)
      ? 'platformHintLinuxArm'
      : 'platformHintLinux'
  }
  return null
}

const STATUS_POLL_MS = 2000
/** Error text that smells like a restricted/unreachable network — guides the
 * user toward mirrors or the offline import path instead of a blind retry. */
const NETWORK_ERROR_RE = /dns|timed? out|timeout|connection|connect|refused|unreachable|tls|proxy|network/i

type WizardPhase = 'loading' | 'idle' | 'downloading' | 'starting' | 'activating' | 'ready' | 'error'

type RetryAction = 'download' | 'activate' | 'restart'

/** Small, isolated progress state — the single source the view reads. */
interface DownloadProgressState {
  percent: number | null
  downloadedBytes: number
  totalBytes: number | null
}

interface BuiltinModelWizardProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  /** Whether an active backend exists that is NOT the builtin — suppresses auto-activate. */
  hasActiveBackend?: boolean
  /** Whether the builtin is currently the active backend. */
  isBuiltinActive?: boolean
  /** Called after the builtin backend is successfully activated (parent refreshes). */
  onActivated?: () => void
  /** Open directly at the model picker (切换模型 entry) instead of the
   *  ready screen — the card's switch button uses this. */
  startInPicker?: boolean
}

function extractErrorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

function calcPercent(downloaded: number | null, total: number | null): number | null {
  if (total && total > 0 && downloaded != null) {
    return Math.min(100, Math.round((downloaded / total) * 100))
  }
  return null
}

function InfoTile({ icon, label, value }: { icon: React.ReactNode; label: string; value: string }) {
  return (
    <div className="rounded-lg border border-border bg-card p-3">
      <div className="flex items-center gap-1.5 text-muted-foreground">
        {icon}
        <span className="text-xs">{label}</span>
      </div>
      <p className="mt-1.5 text-sm font-medium text-foreground leading-snug">{value}</p>
    </div>
  )
}

export function BuiltinModelWizard({
  open,
  onOpenChange,
  hasActiveBackend = false,
  isBuiltinActive = false,
  onActivated,
  startInPicker = false,
}: BuiltinModelWizardProps) {
  const { t } = useTranslation(['plugins', 'common'])

  const [phase, setPhase] = useState<WizardPhase>('loading')
  const [status, setStatus] = useState<BuiltinLlmStatus | null>(null)
  const [models, setModels] = useState<BuiltinModelDef[]>([])
  // Whether a models fetch has ever settled — the empty picker shows a
  // loading spinner (not the no-models default state) until then, so the
  // first open doesn't flash the retry placeholder before the list lands.
  const [modelsLoaded, setModelsLoaded] = useState(false)
  const [catalogFallback, setCatalogFallback] = useState(false)
  const [importBusy, setImportBusy] = useState(false)
  const importFileRef = useRef<HTMLInputElement | null>(null)
  const [selectedModelId, setSelectedModelId] = useState<string | null>(null)
  const [alsoInstallCompanionId, setAlsoInstallCompanionId] = useState<string | null>(null)
  const [downloadingModelName, setDownloadingModelName] = useState<string | null>(null)
  // Model the ready-phase tiles describe: the installed one, else selection.
  const shownModel = models.find((m) => m.id === (status?.model_id ?? selectedModelId))
  const [errorMsg, setErrorMsg] = useState<string | null>(null)
  const [retryAction, setRetryAction] = useState<RetryAction>('download')
  const [progress, setProgress] = useState<DownloadProgressState>({
    percent: null,
    downloadedBytes: 0,
    totalBytes: null,
  })

  // Guards against double-activation within one open session.
  const activatedRef = useRef(false)
  const sawDownloadingRef = useRef(false)
  // Set when a download failure is surfaced (WS error event or server_state
  // 'error'). Prevents the status poll from silently resetting the wizard to
  // idle after a failed download leaves the manifest unwritten (not_configured).
  const downloadFailedRef = useRef(false)
  // Timestamp of the last live WS progress event — the poll fills progress gaps
  // only when this is stale (Task 15).
  const wsProgressAtRef = useRef(0)
  // When the download completed (WS 'complete' / 100% poll) — bounds the
  // 'starting' phase so a permanently failed spawn can't spin forever.
  const completedAtRef = useRef(0)
  // True while the user explicitly chose 切换模型 and is browsing the model
  // picker. The status poll re-runs the phase-derivation effect every 2s and
  // would otherwise yank an installed model's user straight back to 'ready'
  // before they can pick another one.
  const browsingPickerRef = useRef(false)
  const queuedCompanionIdRef = useRef<string | null>(null)
  const launchingDownloadRef = useRef(false)
  const refreshedAfterDownloadRef = useRef(false)
  // Monotonic download-session counter. Incremented on every download click;
  // in-flight status polls stamp the session they started under and their
  // responses are dropped when a NEWER session exists. Without this, a poll
  // that left before the click can land right after it and render the stale
  // pre-download snapshot — e.g. installed models report downloaded=total
  // (100%), which used to flash the bar 100% → 0% at re-download.
  const downloadSessionRef = useRef(0)

  const failWith = (action: RetryAction, error: unknown) => {
    queuedCompanionIdRef.current = null
    setRetryAction(action)
    setErrorMsg(extractErrorMessage(error))
    setPhase('error')
  }

  const handleActivate = useCallback(async () => {
    if (activatedRef.current) return
    activatedRef.current = true
    setPhase('activating')
    setErrorMsg(null)
    try {
      await api.activateBuiltinLlm()
      setPhase('ready')
      onActivated?.()
    } catch (error) {
      // Allow retry on failure.
      activatedRef.current = false
      failWith('activate', error)
    }
  }, [onActivated])

  // Reset per-open-session state DURING RENDER (the "adjust state on prop
  // change" pattern) — an effect runs after the first paint, so the dialog
  // used to flash one frame of the previous close-time phase (e.g. the
  // 已就绪 screen) before flipping to the picker. If the model is already
  // installed when the wizard reopens, jump straight to ready instead of
  // re-downloading — unless the switch-model entry asked for the picker
  // directly.
  const [prevOpen, setPrevOpen] = useState(open)
  if (open !== prevOpen) {
    setPrevOpen(open)
    if (open) {
      activatedRef.current = false
      sawDownloadingRef.current = false
      downloadFailedRef.current = false
      browsingPickerRef.current = startInPicker
      wsProgressAtRef.current = 0
      queuedCompanionIdRef.current = null
      launchingDownloadRef.current = false
      refreshedAfterDownloadRef.current = false
      setAlsoInstallCompanionId(null)
      setDownloadingModelName(null)
      setErrorMsg(null)
      setPhase(startInPicker ? 'idle' : status?.installed ? 'ready' : 'loading')
    }
  }

  // Live download progress over WS/SSE (Task 15). ModelDownloadProgress is in
  // NO is_*_event() category, so the 'llm' category filter would never deliver
  // it — subscribe on the unfiltered 'all' stream and client-filter to this
  // type (the 'all' connection is shared, so this adds no extra socket). The
  // status poll below remains a fallback/resume source.
  useEvents({
    category: 'all',
    eventTypes: ['ModelDownloadProgress'],
    enabled: open,
    onEvent: (event) => {
      if (event.type !== 'ModelDownloadProgress') return
      const d = (event as ModelDownloadProgressEvent).data
      // total/error are Option on the backend: total serializes as null when
      // unknown and error is null/absent on success — tolerate both.
      if (d.status === 'downloading') {
        sawDownloadingRef.current = true
        wsProgressAtRef.current = Date.now()
        setProgress({
          percent: calcPercent(d.downloaded, d.total),
          downloadedBytes: d.downloaded ?? 0,
          totalBytes: d.total ?? null,
        })
        setPhase('downloading')
      } else if (d.status === 'complete') {
        completedAtRef.current = Date.now()
        // Show 100% immediately; the poll observes installed + running and
        // drives the ready / auto-activate transition.
        setProgress({
          percent: 100,
          downloadedBytes: d.downloaded ?? 0,
          totalBytes: d.total ?? null,
        })
      } else if (d.status === 'cancelled') {
        // User-cancelled: back to the picker. The partial file is kept
        // server-side (resume on re-download of the same model).
        queuedCompanionIdRef.current = null
        setPhase('idle')
      } else if (d.status === 'error') {
        // Mid-download failure: surface it NOW. The poll reports not_configured
        // (manifest unwritten), so without this branch the wizard would sit in
        // downloading with frozen progress then silently reset to idle.
        queuedCompanionIdRef.current = null
        downloadFailedRef.current = true
        setRetryAction('download')
        setErrorMsg(d.error ?? t('plugins:llm.builtinDownloadFailed'))
        setPhase('error')
      }
    },
  })

  // Poll status while open — fallback/resume source for progress (e.g. the
  // socket was disconnected when the download started) and the authority for
  // phase transitions (installed/running/error).
  useEffect(() => {
    if (!open) return
    let cancelled = false
    const poll = async () => {
      // Stamp the session this request belongs to; a response that lands
      // after a newer download click is a stale pre-click snapshot — apply
      // it and the wizard renders the old state (100% flash / ready bounce).
      const session = downloadSessionRef.current
      try {
        const s = await api.getBuiltinLlmStatus()
        if (!cancelled && session === downloadSessionRef.current) setStatus(s)
      } catch {
        // Transient poll failure: keep the last good status rather than
        // flipping the wizard into error (a download may be mid-flight).
      }
    }
    poll()
    api
      .getBuiltinModels()
      .then((r) => {
        setModelsLoaded(true)
        setModels(r.models)
        setCatalogFallback(r.catalog_fallback === true)
        // Pre-select: already-installed → recommended & eligible → eligible default → first eligible.
        const eligibleModels = r.models.filter((m) => m.eligible !== false)
        const preferred =
          r.models.find((m) => m.installed) ??
          eligibleModels.find((m) => m.recommended) ??
          eligibleModels.find((m) => m.id === r.default_model_id) ??
          eligibleModels[0] ??
          r.models[0]
        if (preferred) setSelectedModelId(preferred.id)
      })
      .catch(() => {
        // Transient — surface the retry state only after the fetch has
        // actually settled; until then the picker keeps its loading look.
        setModelsLoaded(true)
      })
    const timer = window.setInterval(poll, STATUS_POLL_MS)
    return () => {
      cancelled = true
      window.clearInterval(timer)
    }
  }, [open])

  // Re-fetch the model list (the empty state's retry button — the list is
  // otherwise fetched once per wizard open).
  const reloadModels = useCallback(() => {
    setModelsLoaded(false)
    api
      .getBuiltinModels()
      .then((r) => {
        setModelsLoaded(true)
        setModels(r.models)
        setCatalogFallback(r.catalog_fallback === true)
      })
      .catch(() => {
        setModelsLoaded(true)
      })
  }, [])

  const [importLocalOpen, setImportLocalOpen] = useState(false)
  const [importLocalPath, setImportLocalPath] = useState('')

  // Offline paths: import a GGUF already on the server, or upload one. Both
  // run the shared validated pipeline (GGUF header check, rollback on spawn
  // failure) and leave the engine running on the imported model.
  const importLocalModel = useCallback(() => {
    setImportLocalPath('')
    setImportLocalOpen(true)
  }, [])

  const confirmImportLocalModel = useCallback(async () => {
    const trimmed = importLocalPath.trim()
    if (!trimmed) return
    setImportBusy(true)
    try {
      const r = await api.importBuiltinModelLocal(trimmed)
      notifySuccess(t('plugins:llm.builtinImported', { name: r.name }))
      setImportLocalOpen(false)
      setImportLocalPath('')
      reloadModels()
    } catch (e) {
      failWith('download', e)
    } finally {
      setImportBusy(false)
    }
  }, [importLocalPath, t, reloadModels])

  const uploadModelFile = useCallback(async (file: File) => {
    setImportBusy(true)
    try {
      const r = await api.uploadBuiltinModel(file)
      notifySuccess(t('plugins:llm.builtinImported', { name: r.name }))
      reloadModels()
    } catch (e) {
      failWith('download', e)
    } finally {
      setImportBusy(false)
    }
  }, [t, reloadModels])

  // Open-catalog local channel: register a local GGUF (path on the server's
  // filesystem — the desktop app shares the host FS). On success the model
  // is installed + spawned; refresh the picker and select it.
  const handleStartDownload = useCallback(async (
    modelId?: string,
    opts?: { queueCompanionId?: string | null; retryOnBusy?: boolean },
  ) => {
    setErrorMsg(null)
    downloadFailedRef.current = false
    browsingPickerRef.current = false
    if (opts?.queueCompanionId !== undefined) {
      queuedCompanionIdRef.current = opts.queueCompanionId
    }
    const targetDef = models.find((m) => m.id === modelId)
    setDownloadingModelName(
      targetDef
        ? t(`plugins:llm.models.${targetDef.id}.name`, { defaultValue: targetDef.name })
        : null,
    )
    downloadSessionRef.current += 1
    completedAtRef.current = 0
    refreshedAfterDownloadRef.current = false
    launchingDownloadRef.current = true
    setProgress({ percent: null, downloadedBytes: 0, totalBytes: null })
    sawDownloadingRef.current = true
    setPhase('downloading')
    try {
      let res = await api.downloadBuiltinLlm(modelId)
      if (res.already_running && opts?.retryOnBusy) {
        for (let attempt = 0; attempt < 3 && res.already_running; attempt++) {
          await new Promise((r) => window.setTimeout(r, 600))
          res = await api.downloadBuiltinLlm(modelId)
        }
      }
      // Already-installed model: the server declines to re-run the download
      // (which used to cycle a fake "downloading 0%" ceremony). Jump straight
      // to ready — a true re-download is delete-model + download. Fetch
      // status directly so the ready transition is immediate, not poll-lagged.
      if (res.already_installed) {
        sawDownloadingRef.current = false
        fetchCache.invalidate('llmBackends')
        setStatus(await api.getBuiltinLlmStatus())
        return
      }
    } catch (error) {
      failWith('download', error)
    } finally {
      launchingDownloadRef.current = false
    }
  }, [models, t])

  // Derive phase + progress from the polled status.
  useEffect(() => {
    if (!open || !status) return
    const s = status

    if (s.server_state === 'downloading') {
      sawDownloadingRef.current = true
      // WS delivers live progress; only fall back to the poll when WS has been
      // silent (e.g. it wasn't connected when the download started) so a fresh
      // WS value is not clobbered by a slightly older poll snapshot.
      if (Date.now() - wsProgressAtRef.current > STATUS_POLL_MS) {
        setProgress({
          percent: calcPercent(s.downloaded_bytes, s.total_bytes),
          downloadedBytes: s.downloaded_bytes ?? 0,
          totalBytes: s.total_bytes,
        })
      }
      setPhase('downloading')
      return
    }

    if (s.server_state === 'error') {
      // Manifest read failed / server reports an error state. The poll has no
      // error message field, so surface a generic message (a specific one from
      // the live WS error event, if any, is preserved via downloadFailedRef).
      queuedCompanionIdRef.current = null
      downloadFailedRef.current = true
      setRetryAction('download')
      setErrorMsg((e) => e ?? t('plugins:llm.builtinDownloadFailed'))
      setPhase('error')
      return
    }

    if (s.installed) {
      // User is browsing the picker (switch model) or a chained companion
      // download is mid-launch — don't bounce back to 'ready'.
      if (browsingPickerRef.current || launchingDownloadRef.current) return
      if (completedAtRef.current === 0) completedAtRef.current = Date.now()
      setProgress({
        percent: 100,
        downloadedBytes: s.downloaded_bytes ?? 0,
        totalBytes: s.total_bytes,
      })
      if (
        sawDownloadingRef.current &&
        !activatedRef.current &&
        s.server_state !== 'running' &&
        !s.deliberately_stopped &&
        Date.now() - completedAtRef.current < 90_000
      ) {
        setPhase('starting')
        return
      }
      if (
        sawDownloadingRef.current &&
        s.server_state === 'running' &&
        queuedCompanionIdRef.current
      ) {
        const nextCompanionId = queuedCompanionIdRef.current
        queuedCompanionIdRef.current = null
        setAlsoInstallCompanionId(null)
        void handleStartDownload(nextCompanionId, { retryOnBusy: true })
        return
      }
      if (
        sawDownloadingRef.current &&
        s.server_state === 'running' &&
        !refreshedAfterDownloadRef.current
      ) {
        refreshedAfterDownloadRef.current = true
        reloadModels()
      }
      // 下载完成自动激活 — but only when nothing else is active ("有后端不抢")
      // and only when the bundled server is actually running (activating a
      // stopped server would point chat at a dead endpoint).
      if (sawDownloadingRef.current && !activatedRef.current && s.server_state === 'running' && !hasActiveBackend) {
        void handleActivate()
        return
      }
      setPhase('ready')
      return
    }

    // not_configured / stopped: a failed download leaves the manifest unwritten,
    // so the poll reports not_configured — never clobber an error the WS already
    // surfaced back into idle.
    if (!downloadFailedRef.current) {
      setPhase('idle')
    }
  }, [status, open, hasActiveBackend, handleActivate, handleStartDownload, reloadModels, t])

  // Multi-model coexistence: switching to an already-downloaded model is
  // pointer + respawn (seconds, zero bytes re-downloaded) — never the old
  // "download & replace" path that deleted the other model's files.
  const handleSwitchModel = async (modelId: string) => {
    setErrorMsg(null)
    try {
      setPhase('starting')
      await api.switchBuiltinModel(modelId)
      // The chat header's model dropdown caches the backend list (10s
      // fetchCache) — the switch is fast enough that returning to chat
      // lands inside that window and shows the OLD model name. Invalidate.
      fetchCache.invalidate('llmBackends')
      setStatus(await api.getBuiltinLlmStatus())
      setPhase('ready')
    } catch (error) {
      setPhase('idle')
      failWith('download', error)
    }
  }

  const handleRestartEngine = async () => {
    setErrorMsg(null)
    try {
      await api.restartBuiltinLlm()
      // The poll observes running → auto-activate (when allowed) or ready.
    } catch (error) {
      failWith('restart', error)
    }
  }

  const handleRetry = () => {
    if (retryAction === 'activate') void handleActivate()
    else if (retryAction === 'restart') void handleRestartEngine()
    else void handleStartDownload()
  }

  const close = () => onOpenChange(false)

  const readyActivated = activatedRef.current || isBuiltinActive
  const engineStopped = status?.server_state === 'stopped'

  return (
    // Nested inside SettingsDialog's z-[100] overlay → z-[110] (DESIGN_SPEC
    // "Nested Dialog inside FullScreenDialog MUST use z-[110]").
    <FullScreenDialog open={open} onOpenChange={onOpenChange} zIndex={110}>
      <FullScreenDialogHeader
        title={t('plugins:llm.builtinWizardTitle')}
        onClose={close}
      />
      <FullScreenDialogContent>
        <FullScreenDialogMain className="p-4 md:p-6">
          <div className="mx-auto w-full max-w-3xl space-y-6">
            {/* Model identity */}
            <div className="flex items-start gap-3">
              <div className="flex items-center justify-center h-12 w-12 rounded-xl shrink-0 bg-accent-indigo-light text-accent-indigo">
                <BrainCircuit className="h-6 w-6" />
              </div>
              <div className="min-w-0 flex-1">
                <h2 className="text-lg font-semibold text-foreground">
                  {t('plugins:llm.builtinTitle')}
                </h2>
                <p className="mt-1 text-sm text-muted-foreground leading-relaxed">
                  {t('plugins:llm.builtinWizardIntro')}
                </p>
              </div>
            </div>

            {/* Model info: size / context / offline — values come from the
                installed/selected model def, not static copy (hardware speed
                claims were dropped: edge tok/s vary 20x, a number misleads). */}
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <InfoTile
                icon={<HardDrive className="h-4 w-4" />}
                label={t('plugins:llm.builtinWizardSizeLabel')}
                value={
                  shownModel
                    ? `${(shownModel.size_bytes / 1e9).toFixed(1)}GB · ${shownModel.quant}`
                    : t('plugins:llm.builtinWizardSizeValue')
                }
              />
              <InfoTile
                icon={<Zap className="h-4 w-4" />}
                label={t('plugins:llm.builtinWizardCtxLabel')}
                value={
                  shownModel
                    ? `${Math.round((shownModel.max_ctx ?? shownModel.default_ctx) / 1024)}K context`
                    : ''
                }
              />
              <InfoTile
                icon={<WifiOff className="h-4 w-4" />}
                label={t('plugins:llm.builtinWizardOfflineLabel')}
                value={t('plugins:llm.builtinWizardOfflineValue')}
              />
            </div>

            {/* Phase body */}
            {phase === 'loading' && (
              <div className="flex items-center justify-center gap-2 py-8 text-muted-foreground">
                <Loader2 className="h-5 w-5 animate-spin" />
                <span className="text-sm">{t('common:loading')}</span>
              </div>
            )}

            {phase === 'idle' && (
              <div className="space-y-3 rounded-lg border border-border bg-card p-5">
                <p className="text-sm text-muted-foreground leading-relaxed">
                  {t('plugins:llm.builtinWizardIdleHint')}
                </p>
                {(() => {
                  // Static per session — compute once, no reactive need.
                  const hint = detectPlatformHint()
                  return hint ? (
                    <div className="flex items-start gap-1.5 rounded-md bg-muted-30 px-2.5 py-2">
                      <Info className="h-3.5 w-3.5 shrink-0 mt-0.5 text-muted-foreground" />
                      <span className="text-mini leading-snug text-muted-foreground">
                        {t(`plugins:llm.${hint}`)}
                      </span>
                    </div>
                  ) : null
                })()}
                {/* Model picker — one builtin model at a time; pick then
                    download (installed model is marked and pre-selected).
                    Vision companions (role=vlm) group apart: they run
                    alongside the main model, never replace it. */}
                {catalogFallback && models.length > 0 && (
                  <div className="flex items-center gap-1.5 rounded bg-warning-light px-2 py-1 text-xs text-warning">
                    <WifiOff className="h-3.5 w-3.5 shrink-0" />
                    {t('plugins:llm.builtinCatalogFallback')}
                  </div>
                )}
                <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                  {models.length === 0 && (
                    <div className="col-span-full flex flex-col items-center gap-2 py-2 text-xs text-muted-foreground">
                      {modelsLoaded ? (
                        <>
                          <span>{t('plugins:llm.builtinWizardNoModels')}</span>
                          <Button size="sm" variant="outline" onClick={reloadModels}>
                            <RotateCcw className="mr-1.5 h-3.5 w-3.5" />
                            {t('common:retry')}
                          </Button>
                        </>
                      ) : (
                        <>
                          <Loader2 className="h-4 w-4 animate-spin" />
                          <span>{t('common:loading')}</span>
                        </>
                      )}
                    </div>
                  )}
                  {models.filter((m) => m.role !== 'vlm').map((m) => {
                    const selected = selectedModelId === m.id
                    // Display copy is i18n'd on the frontend (fall back to the
                    // backend's notes for non-i18n API consumers).
                    const modelName = t(`plugins:llm.models.${m.id}.name`, { defaultValue: m.name })
                    const modelNotes = t(`plugins:llm.models.${m.id}.notes`, { defaultValue: m.notes })
                    return (
                      <button
                        key={m.id}
                        onClick={() => setSelectedModelId(m.id)}
                        className={cn(
                          'flex w-full min-w-0 flex-col items-start gap-2 overflow-hidden rounded-lg border p-3 text-left transition-colors',
                          selected
                            ? 'border-primary bg-primary-light'
                            : 'border-border hover:border-primary'
                        )}
                      >
                        <div className="flex w-full min-w-0 flex-wrap items-center gap-1.5">
                          <span
                            className="min-w-0 max-w-full truncate text-sm font-medium"
                            title={modelName}
                          >
                            {modelName}
                          </span>
                          {m.format && m.format !== 'gguf' && (
                            <span className="shrink-0 rounded-full bg-muted px-1.5 py-0.5 text-nano font-mono uppercase text-muted-foreground">
                              {m.format}
                            </span>
                          )}
                          {m.vision && (
                            <span
                              className="flex shrink-0 items-center gap-1 rounded-full bg-info-light px-1.5 py-0.5 text-nano font-medium text-info"
                              title={t('plugins:llm.builtinVisionHint')}
                            >
                              <Eye className="h-3 w-3" />
                              {t('plugins:llm.builtinVision')}
                            </span>
                          )}
                          {m.recommended && (
                            <span className="shrink-0 rounded-full bg-primary px-1.5 py-0.5 text-nano font-medium text-primary-foreground">
                              {t('common:llmGuide.recommended')}
                            </span>
                          )}
                          {m.custom && (
                            <span className="shrink-0 rounded-full bg-muted px-1.5 py-0.5 text-nano font-medium text-muted-foreground">
                              {t('plugins:llm.customModel')}
                            </span>
                          )}
                        </div>
                        {/* Fixed 2-line description: capped AND floored so
                            every card is exactly the same height regardless
                            of notes length (one-liners would otherwise make
                            shorter cards in the same grid row). */}
                        <p className="w-full min-h-10 line-clamp-2 text-xs text-muted-foreground leading-relaxed">
                          {modelNotes}
                        </p>
                        <div className="mt-auto flex w-full flex-wrap items-center gap-2">
                          <span className="text-xs text-muted-foreground">
                            {(m.size_bytes / 1e9).toFixed(1)} GB · {m.quant}
                          </span>
                          {m.installed && (
                            <span className="rounded-full bg-success-light px-1.5 py-0.5 text-nano font-medium text-success">
                              {t('plugins:llm.installed')}
                            </span>
                          )}
                        </div>
                        {m.eligible === false && m.ineligible_reason && (
                          <div className="flex items-start gap-1.5 rounded-md bg-muted px-2 py-1 text-muted-foreground">
                            <AlertCircle className="h-3.5 w-3.5 shrink-0 mt-0.5" />
                            <span className="text-mini leading-snug">{m.ineligible_reason}</span>
                          </div>
                        )}
                        {m.memory_ok === false && m.eligible !== false && (
                          <div className="flex items-start gap-1.5 rounded-md bg-warning-light px-2 py-1.5 text-warning">
                            <AlertTriangle className="h-3.5 w-3.5 shrink-0 mt-0.5" />
                            <span className="text-mini leading-snug">
                              {t('plugins:llm.builtinMemLow', {
                                min: (() => {
                                  const minMb = m.min_ram_mb
                                  return minMb >= 1024 && minMb % 1024 === 0
                                    ? (minMb / 1024).toFixed(0)
                                    : (minMb / 1024).toFixed(1)
                                })(),
                              })}
                            </span>
                          </div>
                        )}
                      </button>
                    )
                  })}
                </div>

                {/* Vision companion: runs alongside the main model to see
                    images; the main CTA below never applies to it (a
                    companion is never "active"). A vision-capable MAIN
                    model makes it redundant — collapse to a one-line hint
                    unless one is already installed (state/delete stay
                    reachable). */}
                {(() => {
                  const vlmEntries = models.filter((m) => m.role === 'vlm')
                  if (vlmEntries.length === 0) return null
                  const selMainHasVision =
                    models.find((m) => m.id === selectedModelId && m.role !== 'vlm')
                      ?.vision === true
                  const companionInstalled = vlmEntries.some((m) => m.installed)
                  if (selMainHasVision && !companionInstalled) {
                    return (
                      <div className="flex items-center gap-1.5 rounded-lg bg-muted-30 px-3 py-2 text-xs text-muted-foreground">
                        <Eye className="h-3.5 w-3.5 shrink-0 text-info" />
                        {t('plugins:llm.companionNotNeeded')}
                      </div>
                    )
                  }
                  return (
                  <div className="space-y-2 rounded-lg border border-border bg-muted-30 p-3">
                    <div className="flex items-center gap-2">
                      <Eye className="h-4 w-4 text-info" />
                      <span className="text-xs font-medium text-foreground">
                        {t('plugins:llm.companionGroup')}
                      </span>
                      <span className="text-nano text-muted-foreground">
                        {t('plugins:llm.companionHint')}
                      </span>
                    </div>
                    {models
                      .filter((m) => m.role === 'vlm')
                      .map((m) => {
                        const isInstalledCompanion = m.installed
                        const running = status?.companion?.model_id === m.id && status.companion.running
                        const companionName = t(`plugins:llm.models.${m.id}.name`, { defaultValue: m.name })
                        return (
                          <div
                            key={m.id}
                            className="flex min-w-0 items-center gap-2 overflow-hidden rounded-md border border-border bg-card px-3 py-2"
                          >
                            <div className="min-w-0 flex-1">
                              <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                                <span
                                  className="min-w-0 max-w-full truncate text-sm font-medium"
                                  title={companionName}
                                >
                                  {companionName}
                                </span>
                                {m.format && m.format !== 'gguf' && (
                                  <span className="shrink-0 rounded-full bg-muted px-1.5 py-0.5 text-nano font-mono uppercase text-muted-foreground">
                                    {m.format}
                                  </span>
                                )}
                                {isInstalledCompanion && (
                                  <span className="shrink-0 rounded-full bg-success-light px-1.5 py-0.5 text-nano font-medium text-success">
                                    {t('plugins:llm.installed')}
                                  </span>
                                )}
                                {running && (
                                  <span className="shrink-0 rounded-full bg-info-light px-1.5 py-0.5 text-nano font-medium text-info">
                                    {t('plugins:llm.companionRunning')}
                                  </span>
                                )}
                              </div>
                              <p className="mt-0.5 line-clamp-1 text-xs text-muted-foreground">
                                {m.eligible === false && m.ineligible_reason
                                  ? m.ineligible_reason
                                  : t(`plugins:llm.models.${m.id}.notes`, { defaultValue: m.notes })}
                              </p>
                            </div>
                            {isInstalledCompanion ? (
                              <Button
                                size="sm"
                                variant="ghost"
                                className="h-7 shrink-0 px-2 text-xs text-destructive hover:text-destructive sm:h-7"
                                onClick={() => {
                                  api
                                    .deleteBuiltinLlmModel(m.id)
                                    .then(async () => {
                                      // Refresh BOTH surfaces: status drives the running pill, the
                                      // models list drives the installed badge — updating only one
                                      // left the card showing a deleted companion until reopen.
                                      setStatus(await api.getBuiltinLlmStatus())
                                      const r = await api.getBuiltinModels()
                                      setModels(r.models)
                                    })
                                    .catch(() => {})
                                }}
                              >
                                {t('common:delete', 'Delete')}
                              </Button>
                            ) : (
                              <div className="flex shrink-0 items-center gap-2">
                                {!models.find((c) => c.id === selectedModelId && c.role !== 'vlm')?.installed && (
                                  <label className="inline-flex cursor-pointer select-none items-center gap-1.5 text-xs text-muted-foreground">
                                    <input
                                      type="checkbox"
                                      className="h-3.5 w-3.5 rounded border-border accent-primary"
                                      checked={alsoInstallCompanionId === m.id}
                                      disabled={m.eligible === false}
                                      onChange={(e) =>
                                        setAlsoInstallCompanionId(e.target.checked ? m.id : null)
                                      }
                                    />
                                    <span>{t('plugins:llm.companionInclude')}</span>
                                  </label>
                                )}
                                <Button
                                  size="sm"
                                  disabled={m.eligible === false}
                                  className="h-7 px-3 text-xs sm:h-7"
                                  onClick={() => {
                                    queuedCompanionIdRef.current = null
                                    void handleStartDownload(m.id)
                                  }}
                                >
                                  <Download className="mr-1 h-3 w-3" />
                                  {t('plugins:llm.companionInstall')}
                                </Button>
                              </div>
                            )}
                          </div>
                        )
                      })}
                  </div>
                  )
                })()}

                {(() => {
                  // Three states per SELECTED model (the old check —
                  // "any model installed?" — showed 下载并替换 for an
                  // already-downloaded model, sending users down the
                  // delete-and-redownload path that no longer exists).
                  const sel = models.find((m) => m.id === selectedModelId)
                  const activeId = status?.active_model ?? status?.model_id
                  const effectiveQueueCompanionId =
                    sel?.vision !== true &&
                    alsoInstallCompanionId &&
                    models.some(
                      (m) =>
                        m.id === alsoInstallCompanionId &&
                        m.role === 'vlm' &&
                        !m.installed &&
                        m.eligible !== false,
                    )
                      ? alsoInstallCompanionId
                      : null
                  if (sel?.installed && sel.id === activeId) {
                    return (
                      <Button size="lg" className="w-full" disabled>
                        <CheckCircle2 className="mr-2 h-4 w-4" />
                        {t('plugins:llm.builtinActiveNow')}
                      </Button>
                    )
                  }
                  if (sel?.installed) {
                    return (
                      <Button size="lg" className="w-full" onClick={() => handleSwitchModel(sel.id)}>
                        <RefreshCw className="mr-2 h-4 w-4" />
                        {t('plugins:llm.builtinSwitchCta')}
                      </Button>
                    )
                  }
                  return (
                    <div className="space-y-2">
                      <Button
                        size="lg"
                        className="w-full"
                        disabled={!selectedModelId || sel?.eligible === false}
                        onClick={() =>
                          handleStartDownload(selectedModelId ?? undefined, {
                            queueCompanionId: effectiveQueueCompanionId,
                          })
                        }
                      >
                        <Download className="mr-2 h-4 w-4" />
                        {effectiveQueueCompanionId
                          ? t('plugins:llm.builtinWizardStartWithCompanion')
                          : t('plugins:llm.builtinWizardStart')}
                      </Button>
                      {/* Offline paths — the network-restricted escape hatch:
                          import a GGUF already on the server, or upload one. */}
                      <div className="flex items-center justify-center gap-3 text-xs">
                        <button
                          className="text-muted-foreground underline-offset-2 hover:underline disabled:opacity-50"
                          disabled={importBusy}
                          onClick={() => void importLocalModel()}
                        >
                          {t('plugins:llm.builtinImportLocal')}
                        </button>
                        <span className="text-border">·</span>
                        <button
                          className="text-muted-foreground underline-offset-2 hover:underline disabled:opacity-50"
                          disabled={importBusy}
                          onClick={() => importFileRef.current?.click()}
                        >
                          {importBusy
                            ? t('plugins:llm.builtinImportBusy')
                            : t('plugins:llm.builtinImportUpload')}
                        </button>
                        <input
                          ref={importFileRef}
                          type="file"
                          accept=".gguf"
                          className="hidden"
                          onChange={(e) => {
                            const f = e.target.files?.[0]
                            e.target.value = ''
                            if (f) void uploadModelFile(f)
                          }}
                        />
                      </div>
                    </div>
                  )
                })()}
              </div>
            )}

            {phase === 'downloading' && (
              <div className="space-y-3 rounded-lg border border-border bg-card p-5">
                <div className="flex items-center justify-between gap-3">
                  <span className="text-sm font-medium text-foreground">
                    {downloadingModelName ? `${downloadingModelName} · ` : ''}
                    {progress.percent != null
                      ? t('plugins:llm.builtinDownloading', { percent: progress.percent })
                      : t('plugins:llm.builtinDownloadingNoProgress')}
                  </span>
                  <div className="flex items-center gap-2">
                    <Download className="h-4 w-4 shrink-0 text-muted-foreground" />
                    <Button
                      size="sm"
                      variant="ghost"
                      className="h-7 px-2 text-xs sm:h-7"
                      onClick={() => {
                        queuedCompanionIdRef.current = null
                        api.cancelModelDownload().catch(() => {})
                      }}
                    >
                      {t('common:cancel', 'Cancel')}
                    </Button>
                  </div>
                </div>
                <Progress value={progress.percent ?? 0} />
                <p className="text-xs text-muted-foreground">
                  {t('plugins:llm.builtinWizardDownloadingHint')}
                </p>
              </div>
            )}

            {phase === 'starting' && (
              <div className="flex items-center justify-center gap-2 py-8 text-muted-foreground">
                <Loader2 className="h-5 w-5 animate-spin" />
                <span className="text-sm">{t('plugins:llm.builtinWizardStarting')}</span>
              </div>
            )}

            {phase === 'activating' && (
              <div className="flex items-center justify-center gap-2 py-8 text-muted-foreground">
                <Loader2 className="h-5 w-5 animate-spin" />
                <span className="text-sm">{t('plugins:llm.builtinWizardActivating')}</span>
              </div>
            )}

            {phase === 'ready' && (
              <div className="space-y-4 rounded-lg border border-border bg-card p-5">
                <div className="flex items-start gap-3">
                  <CheckCircle2 className="h-6 w-6 shrink-0 text-success" />
                  <div className="min-w-0 flex-1">
                    <h3 className="text-base font-semibold text-foreground">
                      {t('plugins:llm.builtinWizardReady')}
                    </h3>
                    <p className="mt-1 text-sm text-muted-foreground leading-relaxed">
                      {readyActivated
                        ? t('plugins:llm.builtinWizardReadyDesc')
                        : t('plugins:llm.builtinWizardReadyNotActive')}
                    </p>
                  </div>
                </div>
                {engineStopped && (
                  <div className="flex items-center justify-between gap-3 rounded-md bg-warning-light px-3 py-2 text-warning">
                    <span className="text-xs font-medium">
                      {t('plugins:llm.builtinWizardEngineStopped')}
                    </span>
                    <Button size="sm" variant="outline" onClick={handleRestartEngine}>
                      <RotateCcw className="mr-1.5 h-3.5 w-3.5" />
                      {t('plugins:llm.builtinWizardRestartEngine')}
                    </Button>
                  </div>
                )}
                {!readyActivated && !engineStopped && (
                  <Button size="lg" className="w-full" onClick={handleActivate}>
                    <Power className="mr-2 h-4 w-4" />
                    {t('plugins:llm.builtinWizardActivate')}
                  </Button>
                )}
              </div>
            )}

            {phase === 'error' && (
              <div className="space-y-4 rounded-lg border border-error-light bg-error-light px-4 py-3">
                <div className="flex items-start gap-3">
                  <AlertCircle className="h-5 w-5 shrink-0 text-error" />
                  <div className="min-w-0 flex-1">
                    <h3 className="text-sm font-semibold text-error">
                      {t('plugins:llm.builtinWizardErrorTitle')}
                    </h3>
                    {errorMsg && (
                      <p className="mt-1 text-xs text-muted-foreground break-words">
                        {t('plugins:llm.builtinWizardErrorDesc', { message: errorMsg })}
                      </p>
                    )}
                    {errorMsg && NETWORK_ERROR_RE.test(errorMsg) && (
                      <p className="mt-1.5 flex items-center gap-1.5 text-xs text-warning">
                        <WifiOff className="h-3.5 w-3.5 shrink-0" />
                        {t('plugins:llm.builtinNetworkHint')}
                      </p>
                    )}
                  </div>
                </div>
                <Button size="lg" className="w-full" variant="secondary" onClick={handleRetry}>
                  <RotateCcw className="mr-2 h-4 w-4" />
                  {t('common:retry')}
                </Button>
              </div>
            )}
          </div>
        </FullScreenDialogMain>
      </FullScreenDialogContent>

      <FullScreenDialogFooter>
        {phase === 'ready' ? (
          <>
            <Button
              variant="ghost"
              size="sm"
              onClick={() => {
                browsingPickerRef.current = true
                setPhase('idle')
              }}
              className="gap-1.5"
            >
              <Download className="h-3.5 w-3.5" />
              {t('plugins:llm.switchModel')}
            </Button>
            <Button onClick={close}>{t('common:done')}</Button>
          </>
        ) : (
          <Button variant="ghost" onClick={close}>
            {t('common:skip')}
          </Button>
        )}
      </FullScreenDialogFooter>
      <UnifiedFormDialog
        open={importLocalOpen}
        onOpenChange={setImportLocalOpen}
        title={t('plugins:llm.builtinImportLocal', 'Import local GGUF')}
        width="sm"
        isSubmitting={importBusy}
        submitDisabled={!importLocalPath.trim()}
        onSubmit={confirmImportLocalModel}
      >
        <div className="space-y-2">
          <p className="text-sm text-muted-foreground leading-relaxed">
            {t('plugins:llm.builtinImportLocalPrompt')}
          </p>
          <Input
            autoFocus
            value={importLocalPath}
            onChange={(e) => setImportLocalPath(e.target.value)}
            placeholder="/path/to/model.gguf"
            onKeyDown={(e) => {
              if (e.key === 'Enter' && importLocalPath.trim() && !importBusy) {
                e.preventDefault()
                confirmImportLocalModel()
              }
            }}
          />
        </div>
      </UnifiedFormDialog>
    </FullScreenDialog>
  )
}
