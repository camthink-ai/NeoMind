import { useCallback, useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { fetchCache } from '@/lib/utils/async'
import { notifySuccess } from '@/lib/notify'
import { api } from '@/lib/api'
import { useEvents } from '@/hooks/useEvents'
import type { ModelDownloadProgressEvent } from '@/lib/events'
import type { BuiltinLlmStatus, BuiltinModelDef } from '@/types'
import {
  calcPercent,
  extractErrorMessage,
  STATUS_POLL_MS,
  type DownloadProgressState,
  type RetryAction,
  type WizardPhase,
} from './types'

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

interface UseBuiltinWizardStateParams {
  open: boolean
  hasActiveBackend: boolean
  isBuiltinActive: boolean
  startInPicker: boolean
  onActivated?: () => void
}

export function useBuiltinWizardState({
  open,
  hasActiveBackend,
  isBuiltinActive,
  startInPicker,
  onActivated,
}: UseBuiltinWizardStateParams) {
  const { t } = useTranslation(['plugins', 'common'])
  const onActivatedRef = useRef(onActivated)
  onActivatedRef.current = onActivated

  const [phase, setPhase] = useState<WizardPhase>('loading')
  const [status, setStatus] = useState<BuiltinLlmStatus | null>(null)
  const [models, setModels] = useState<BuiltinModelDef[]>([])
  const [modelsLoaded, setModelsLoaded] = useState(false)
  const [catalogFallback, setCatalogFallback] = useState(false)
  const [importBusy, setImportBusy] = useState(false)
  const [importLocalOpen, setImportLocalOpen] = useState(false)
  const [importLocalPath, setImportLocalPath] = useState('')
  const [importLocalRole, setImportLocalRole] = useState<'main' | 'vlm' | 'decision'>('main')
  const importFileRef = useRef<HTMLInputElement>(null)

  const [selectedModelId, setSelectedModelId] = useState<string | null>(null)
  const [alsoInstallCompanionId, setAlsoInstallCompanionId] = useState<string | null>(null)
  const [downloadingModelName, setDownloadingModelName] = useState<string | null>(null)
  const [errorMsg, setErrorMsg] = useState<string | null>(null)
  const [retryAction, setRetryAction] = useState<RetryAction>('download')
  const [progress, setProgress] = useState<DownloadProgressState>({
    percent: null,
    downloadedBytes: 0,
    totalBytes: null,
  })

  const activatedRef = useRef(false)
  const sawDownloadingRef = useRef(false)
  const downloadFailedRef = useRef(false)
  const wsProgressAtRef = useRef(0)
  const completedAtRef = useRef(0)
  const browsingPickerRef = useRef(false)
  const queuedCompanionIdRef = useRef<string | null>(null)
  const downloadingModelIdRef = useRef<string | null>(null)
  const launchingDownloadRef = useRef(false)
  const refreshedAfterDownloadRef = useRef(false)
  const downloadSessionRef = useRef(0)

  const failWith = useCallback((action: RetryAction, error: unknown) => {
    queuedCompanionIdRef.current = null
    downloadingModelIdRef.current = null
    setRetryAction(action)
    setErrorMsg(extractErrorMessage(error))
    setPhase('error')
  }, [])

  const handleActivate = useCallback(async () => {
    if (activatedRef.current) return
    activatedRef.current = true
    setPhase('activating')
    setErrorMsg(null)
    try {
      await api.activateBuiltinLlm()
      setPhase('ready')
      onActivatedRef.current?.()
    } catch (error) {
      activatedRef.current = false
      failWith('activate', error)
    }
  }, [failWith])

  // Reset per-open-session state during render on prop change to avoid flashing old phase.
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
      downloadingModelIdRef.current = null
      launchingDownloadRef.current = false
      refreshedAfterDownloadRef.current = false
      setAlsoInstallCompanionId(null)
      setDownloadingModelName(null)
      setErrorMsg(null)
      setPhase(startInPicker ? 'idle' : status?.installed ? 'ready' : 'loading')
    }
  }

  useEvents({
    category: 'all',
    eventTypes: ['ModelDownloadProgress'],
    enabled: open,
    onEvent: (event) => {
      if (event.type !== 'ModelDownloadProgress') return
      const d = (event as ModelDownloadProgressEvent).data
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
        setProgress({
          percent: 100,
          downloadedBytes: d.downloaded ?? 0,
          totalBytes: d.total ?? null,
        })
      } else if (d.status === 'cancelled') {
        queuedCompanionIdRef.current = null
        downloadingModelIdRef.current = null
        setPhase('idle')
      } else if (d.status === 'error') {
        queuedCompanionIdRef.current = null
        downloadingModelIdRef.current = null
        downloadFailedRef.current = true
        setRetryAction('download')
        setErrorMsg(d.error ?? t('plugins:llm.builtinDownloadFailed'))
        setPhase('error')
      }
    },
  })

  useEffect(() => {
    if (!open) return
    let cancelled = false
    const poll = async () => {
      const session = downloadSessionRef.current
      try {
        const s = await api.getBuiltinLlmStatus()
        if (!cancelled && session === downloadSessionRef.current) setStatus(s)
      } catch {
        // Keep last good status on transient poll failure.
      }
    }
    void poll()
    api
      .getBuiltinModels()
      .then((r) => {
        setModelsLoaded(true)
        setModels(r.models)
        setCatalogFallback(r.catalog_fallback === true)
        const preferred = selectPreferredMainModel(r.models, r.default_model_id)
        if (preferred) setSelectedModelId(preferred.id)
      })
      .catch(() => {
        setModelsLoaded(true)
      })
    const timer = window.setInterval(() => void poll(), STATUS_POLL_MS)
    return () => {
      cancelled = true
      window.clearInterval(timer)
    }
  }, [open])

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

  const openImportLocalModal = useCallback(() => {
    setImportLocalRole('main')
    setImportLocalPath('')
    setImportLocalOpen(true)
  }, [])

  const openImportDecisionLocalModal = useCallback(() => {
    setImportLocalRole('decision')
    setImportLocalPath('')
    setImportLocalOpen(true)
  }, [])

  const confirmImportLocalModel = useCallback(async () => {
    const trimmed = importLocalPath.trim()
    if (!trimmed) return
    setImportBusy(true)
    try {
      const r = await api.importBuiltinModelLocal(trimmed, { role: importLocalRole })
      notifySuccess(t('plugins:llm.builtinImported', { name: r.name }))
      setImportLocalOpen(false)
      setImportLocalPath('')
      api.getBuiltinLlmStatus().then(setStatus).catch(() => {})
      onActivatedRef.current?.()
      reloadModels()
    } catch (e) {
      failWith('download', e)
    } finally {
      setImportBusy(false)
    }
  }, [importLocalPath, importLocalRole, t, reloadModels, failWith])

  const uploadModelFile = useCallback(
    async (file: File) => {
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
    },
    [t, reloadModels, failWith]
  )

  const handleStartDownload = useCallback(
    async (
      modelId?: string,
      opts?: { queueCompanionId?: string | null; retryOnBusy?: boolean }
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
          : null
      )
      downloadSessionRef.current += 1
      downloadingModelIdRef.current = modelId ?? null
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
    },
    [models, t, failWith]
  )

  useEffect(() => {
    if (!open || !status) return
    const s = status

    if (s.server_state === 'downloading') {
      sawDownloadingRef.current = true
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
      queuedCompanionIdRef.current = null
      downloadFailedRef.current = true
      setRetryAction('download')
      setErrorMsg((e) => e ?? t('plugins:llm.builtinDownloadFailed'))
      setPhase('error')
      return
    }

    if (s.installed) {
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
      if (
        sawDownloadingRef.current &&
        !activatedRef.current &&
        s.server_state === 'running' &&
        !hasActiveBackend
      ) {
        void handleActivate()
        return
      }
      setPhase('ready')
      return
    }

    // Companion-only install (no main builtin model installed): track companion
    // startup and refresh the model catalog + backend cache once ready so the
    // picker immediately shows Installed/Running without activating chat.
    if (sawDownloadingRef.current) {
      if (browsingPickerRef.current || launchingDownloadRef.current) return
      const targetId = downloadingModelIdRef.current
      const companion = targetId
        ? s.decision?.model_id === targetId
          ? s.decision
          : s.companion?.model_id === targetId
            ? s.companion
            : null
        : (s.decision ?? s.companion)
      if (!companion && targetId) {
        if (completedAtRef.current === 0) completedAtRef.current = Date.now()
        if (Date.now() - completedAtRef.current < 90_000) {
          setPhase('starting')
          return
        }
      }
      if (companion) {
        if (completedAtRef.current === 0) completedAtRef.current = Date.now()
        setProgress({
          percent: 100,
          downloadedBytes: s.downloaded_bytes ?? 0,
          totalBytes: s.total_bytes,
        })
        if (
          !companion.running &&
          !s.deliberately_stopped &&
          Date.now() - completedAtRef.current < 90_000
        ) {
          setPhase('starting')
          return
        }
        if (!refreshedAfterDownloadRef.current) {
          refreshedAfterDownloadRef.current = true
          fetchCache.invalidate('llmBackends')
          reloadModels()
        }
        downloadingModelIdRef.current = null
        setPhase('ready')
        return
      }
    }

    if (!downloadFailedRef.current) {
      setPhase('idle')
    }
  }, [status, open, hasActiveBackend, handleActivate, handleStartDownload, reloadModels, t])

  const handleSwitchModel = async (modelId: string) => {
    setErrorMsg(null)
    try {
      setPhase('starting')
      await api.switchBuiltinModel(modelId)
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
    } catch (error) {
      failWith('restart', error)
    }
  }

  const handleRetry = () => {
    if (retryAction === 'activate') void handleActivate()
    else if (retryAction === 'restart') void handleRestartEngine()
    else void handleStartDownload()
  }

  const deleteCompanionModel = async (modelId: string) => {
    try {
      await api.deleteBuiltinLlmModel(modelId)
      setStatus(await api.getBuiltinLlmStatus())
      const r = await api.getBuiltinModels()
      setModels(r.models)
    } catch {
      // Ignore errors from delete retry.
    }
  }

  const cancelDownload = () => {
    queuedCompanionIdRef.current = null
    api.cancelModelDownload().catch(() => {})
  }

  const enterModelPicker = () => {
    browsingPickerRef.current = true
    setPhase('idle')
  }

  const startCompanionInstall = (modelId: string) => {
    queuedCompanionIdRef.current = null
    void handleStartDownload(modelId)
  }

  const shownModel = models.find((m) => m.id === (status?.model_id ?? selectedModelId))
  const readyActivated = activatedRef.current || isBuiltinActive
  const engineStopped = status?.server_state === 'stopped'

  return {
    phase,
    status,
    models,
    modelsLoaded,
    catalogFallback,
    importBusy,
    importLocalOpen,
    setImportLocalOpen,
    importLocalPath,
    setImportLocalPath,
    importLocalRole,
    setImportLocalRole,
    importFileRef,
    selectedModelId,
    setSelectedModelId,
    alsoInstallCompanionId,
    setAlsoInstallCompanionId,
    downloadingModelName,
    shownModel,
    errorMsg,
    progress,
    readyActivated,
    engineStopped,
    reloadModels,
    openImportLocalModal,
    openImportDecisionLocalModal,
    confirmImportLocalModel,
    uploadModelFile,
    handleStartDownload,
    handleSwitchModel,
    handleActivate,
    handleRestartEngine,
    handleRetry,
    deleteCompanionModel,
    cancelDownload,
    enterModelPicker,
    startCompanionInstall,
  }
}
