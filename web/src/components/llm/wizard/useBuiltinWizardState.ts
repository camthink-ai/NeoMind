import { useCallback, useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { notifySuccess } from '@/lib/notify'
import { useStore } from '@/store'
import { fetchCache } from '@/lib/utils/async'
import { api } from '@/lib/api'
import { useEvents } from '@/hooks/useEvents'
import type { ModelDownloadProgressEvent } from '@/lib/events'
import type { BuiltinLlmStatus, BuiltinModelDef } from '@/types'
import {
  calcPercent,
  extractErrorMessage,
  isCompanionModelRole,
  selectPreferredMainModel,
  STATUS_POLL_MS,
  type DownloadProgressState,
  type RetryAction,
  type WizardPhase,
} from './types'
import { useWizardCompanionActions } from './useWizardCompanionActions'
import { useWizardLocalImport } from './useWizardLocalImport'

export { isCompanionModelRole, selectPreferredMainModel }

interface UseBuiltinWizardStateParams {
  open: boolean
  hasActiveBackend: boolean
  isBuiltinActive: boolean
  startInPicker: boolean
  onActivated?: () => void
  onModelsChanged?: () => void
}

export function useBuiltinWizardState({
  open,
  hasActiveBackend,
  isBuiltinActive,
  startInPicker,
  onActivated,
  onModelsChanged,
}: UseBuiltinWizardStateParams) {
  const { t } = useTranslation(['plugins', 'common'])
  const onActivatedRef = useRef(onActivated)
  onActivatedRef.current = onActivated
  const onModelsChangedRef = useRef(onModelsChanged)
  onModelsChangedRef.current = onModelsChanged

  const [phase, setPhase] = useState<WizardPhase>('loading')
  const [status, setStatus] = useState<BuiltinLlmStatus | null>(null)
  const [models, setModels] = useState<BuiltinModelDef[]>([])
  const [modelsLoaded, setModelsLoaded] = useState(false)
  const [catalogFallback, setCatalogFallback] = useState(false)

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
  const browsingPickerRef = useRef(open && startInPicker)
  const queuedCompanionIdRef = useRef<string | null>(null)
  const downloadingModelIdRef = useRef<string | null>(null)
  const downloadingIsCompanionRef = useRef(false)
  const lastFailedModelIdRef = useRef<string | null>(null)
  const launchingDownloadRef = useRef(false)
  const refreshedAfterDownloadRef = useRef(false)
  const downloadSessionRef = useRef(0)

  const resetDownloadTracking = useCallback(() => {
    queuedCompanionIdRef.current = null
    downloadingModelIdRef.current = null
    downloadingIsCompanionRef.current = false
  }, [])

  const failWith = useCallback(
    (action: RetryAction, error: unknown, modelId?: string | null) => {
      const targetId = modelId !== undefined ? modelId : downloadingModelIdRef.current
      lastFailedModelIdRef.current = targetId ?? null
      downloadFailedRef.current = true
      resetDownloadTracking()
      setRetryAction(action)
      setErrorMsg(extractErrorMessage(error))
      setPhase('error')
    },
    [resetDownloadTracking],
  )

  const handleActivate = useCallback(async () => {
    if (activatedRef.current) return
    activatedRef.current = true
    downloadFailedRef.current = false
    setPhase('activating')
    setErrorMsg(null)
    try {
      await api.activateBuiltinLlm()
      setPhase('ready')
      onActivatedRef.current?.()
    } catch (error) {
      activatedRef.current = false
      failWith('activate', error, null)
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
      resetDownloadTracking()
      lastFailedModelIdRef.current = null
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
        resetDownloadTracking()
        setPhase('idle')
      } else if (d.status === 'error') {
        lastFailedModelIdRef.current = downloadingModelIdRef.current
        resetDownloadTracking()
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

  const syncBackendStores = useCallback(() => {
    fetchCache.invalidate('llmBackends')
    reloadModels()
    onModelsChangedRef.current?.()
    void useStore.getState().loadBackends?.()
  }, [reloadModels])

  const localImport = useWizardLocalImport({
    setStatus,
    onModelsChangedRef,
    reloadModels,
    failWith,
  })

  const {
    switchingDecisionId,
    deletingCompanionId,
    switchDecisionCompanion,
    deleteCompanionModel,
  } = useWizardCompanionActions({
    setStatus,
    setModels,
    setCatalogFallback,
    setErrorMsg,
    setPhase,
    browsingPickerRef,
    downloadFailedRef,
    onModelsChangedRef,
    failWith,
  })

  const handleStartDownload = useCallback(
    async (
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
      const isCompanion = isCompanionModelRole(targetDef?.role)
      setDownloadingModelName(
        targetDef
          ? t(`plugins:llm.models.${targetDef.id}.name`, { defaultValue: targetDef.name })
          : null,
      )
      downloadSessionRef.current += 1
      downloadingModelIdRef.current = modelId ?? null
      downloadingIsCompanionRef.current = isCompanion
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
          resetDownloadTracking()
          const fresh = await api.getBuiltinLlmStatus()
          setStatus(fresh)
          syncBackendStores()
          if (isCompanion || res.companion) {
            browsingPickerRef.current = true
            setPhase('idle')
          }
          return
        }
      } catch (error) {
        failWith('download', error, modelId ?? null)
      } finally {
        launchingDownloadRef.current = false
      }
    },
    [models, t, failWith, resetDownloadTracking, syncBackendStores],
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
      lastFailedModelIdRef.current = downloadingModelIdRef.current
      resetDownloadTracking()
      downloadFailedRef.current = true
      setRetryAction('download')
      setErrorMsg((e) => e ?? t('plugins:llm.builtinDownloadFailed'))
      setPhase('error')
      return
    }

    // Companion install (decision or VLM) — MUST run BEFORE `if (s.installed)`
    // so downloading a companion while a main builtin model is already installed
    // waits for the companion engine (never skipping to main ready or hijacking
    // the active Cloud/Ollama chat backend), and a companion-only install never
    // lands on the main-model "Activate Now" CTA that 404s without a main model.
    if (sawDownloadingRef.current && (downloadingIsCompanionRef.current || !s.installed)) {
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
        if (!s.deliberately_stopped && Date.now() - completedAtRef.current < 90_000) {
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
          syncBackendStores()
          notifySuccess(t('plugins:llm.builtinImported', { name: companion.name || companion.model_id }))
        }
        sawDownloadingRef.current = false
        resetDownloadTracking()
        browsingPickerRef.current = true
        setPhase('idle')
        return
      }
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
      if (sawDownloadingRef.current && s.server_state === 'running' && !refreshedAfterDownloadRef.current) {
        refreshedAfterDownloadRef.current = true
        syncBackendStores()
      }
      if (sawDownloadingRef.current && !activatedRef.current && s.server_state === 'running' && !hasActiveBackend) {
        void handleActivate()
        return
      }
      setPhase('ready')
      return
    }

    if (!downloadFailedRef.current) {
      setPhase('idle')
    }
  }, [status, open, hasActiveBackend, handleActivate, handleStartDownload, syncBackendStores, resetDownloadTracking, t])

  const handleSwitchModel = async (modelId: string) => {
    downloadFailedRef.current = false
    setErrorMsg(null)
    try {
      setPhase('starting')
      await api.switchBuiltinModel(modelId)
      fetchCache.invalidate('llmBackends')
      setStatus(await api.getBuiltinLlmStatus())
      onModelsChangedRef.current?.()
      setPhase('ready')
    } catch (error) {
      failWith('download', error, modelId)
    }
  }

  const handleRestartEngine = async () => {
    downloadFailedRef.current = false
    setErrorMsg(null)
    try {
      await api.restartBuiltinLlm()
      setStatus(await api.getBuiltinLlmStatus())
      onModelsChangedRef.current?.()
    } catch (error) {
      failWith('restart', error, null)
    }
  }

  const handleRetry = () => {
    if (retryAction === 'activate') {
      void handleActivate()
    } else if (retryAction === 'restart') {
      void handleRestartEngine()
    } else if (retryAction === 'switch-decision' && lastFailedModelIdRef.current) {
      void switchDecisionCompanion(lastFailedModelIdRef.current)
    } else {
      void handleStartDownload(lastFailedModelIdRef.current ?? undefined)
    }
  }

  const cancelDownload = () => {
    resetDownloadTracking()
    api.cancelModelDownload().catch(() => {})
  }

  const enterModelPicker = () => {
    downloadFailedRef.current = false
    browsingPickerRef.current = true
    setErrorMsg(null)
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
    ...localImport,
    selectedModelId,
    setSelectedModelId,
    alsoInstallCompanionId,
    setAlsoInstallCompanionId,
    switchingDecisionId,
    deletingCompanionId,
    downloadingModelName,
    errorMsg,
    progress,
    shownModel,
    readyActivated,
    engineStopped,
    reloadModels,
    handleStartDownload,
    handleActivate,
    handleSwitchModel,
    handleRestartEngine,
    handleRetry,
    deleteCompanionModel,
    cancelDownload,
    enterModelPicker,
    startCompanionInstall,
    switchDecisionCompanion,
  }
}
