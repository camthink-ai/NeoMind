import { useCallback, useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { API_KEY_MASK, type PluginInstance } from '@/components/plugins/UniversalPluginConfigDialog'
import { useToast } from '@/hooks/use-toast'
import { useErrorHandler } from '@/hooks/useErrorHandler'
import { extractErrorMessage } from '@/lib/notify'
import { api } from '@/lib/api'
import type { DecisionCapabilities, ThinkingEffort } from '@/types/llm-backend'
import type {
  DetectedCapabilities,
  LlamaCppServerInfo,
  MultimodalOverrideState,
  OllamaModelItem,
  ThinkingEffortState,
} from './types'
import {
  buildLocalLlmSubmitPayload,
  createDefaultCapabilities,
  defaultLocalEndpoint,
  hydrateEditingInstance,
  mergeLlamacppProbeCapabilities,
  mergeOllamaModelCapabilities,
} from './localLlmDialogHelpers'

interface UseLocalLlmDialogStateParams {
  open: boolean
  onOpenChange: (open: boolean) => void
  backendType: 'ollama' | 'llamacpp'
  editingInstance?: PluginInstance | null
  onCreate: (name: string, config: Record<string, unknown>) => Promise<unknown>
  onUpdate: (id: string, config: Record<string, unknown>) => Promise<unknown>
  onRefresh: () => Promise<void>
}

export function useLocalLlmDialogState({
  open,
  onOpenChange,
  backendType,
  editingInstance,
  onCreate,
  onUpdate,
  onRefresh,
}: UseLocalLlmDialogStateParams) {
  const { t } = useTranslation(['plugins', 'common'])
  const { toast } = useToast()
  const { handleError, showSuccess } = useErrorHandler()
  const handleErrorRef = useRef(handleError)
  handleErrorRef.current = handleError

  const isOllama = backendType === 'ollama'
  const isEditing = Boolean(editingInstance)

  const [name, setName] = useState('')
  const [nameDirty, setNameDirty] = useState(false)
  const [nameError, setNameError] = useState<string | null>(null)
  const [endpoint, setEndpoint] = useState(defaultLocalEndpoint(isOllama))

  const [ollamaModels, setOllamaModels] = useState<OllamaModelItem[]>([])
  const [selectedModel, setSelectedModel] = useState('')
  const [loadingModels, setLoadingModels] = useState(false)
  const [ollamaConnected, setOllamaConnected] = useState<boolean | null>(null)

  const [llamacppServerInfo, setLlamacppServerInfo] = useState<LlamaCppServerInfo | null>(null)
  const [loadingLlamacppInfo, setLoadingLlamacppInfo] = useState(false)
  const [llamacppProbeFailed, setLlamacppProbeFailed] = useState(false)
  const [apiKey, setApiKey] = useState('')

  const [temperature, setTemperature] = useState('0.7')
  const [topP, setTopP] = useState('0.9')
  const [topK, setTopK] = useState('20')
  const [advancedOpen, setAdvancedOpen] = useState(false)

  const [detectedCapabilities, setDetectedCapabilities] = useState<DetectedCapabilities>(
    createDefaultCapabilities(isOllama),
  )
  const [capabilitiesProbed, setCapabilitiesProbed] = useState(false)
  const [overrideState, setOverrideState] = useState<MultimodalOverrideState>({
    override: null,
    effective: false,
    source: null,
    pending: false,
  })
  const [thinkingState, setThinkingState] = useState<ThinkingEffortState>({
    effort: 'high',
    pending: false,
  })

  const [saving, setSaving] = useState(false)
  const [submitError, setSubmitError] = useState<string | null>(null)
  const selectedModelRef = useRef('')
  selectedModelRef.current = selectedModel
  const initialEndpointRef = useRef('')
  const initialDecisionRef = useRef<DecisionCapabilities | null>(null)
  const inlinePatchedRef = useRef(false)
  const onRefreshRef = useRef(onRefresh)
  onRefreshRef.current = onRefresh
  const prevOpenKeyRef = useRef<string | null>(null)
  const fetchSeqRef = useRef(0)

  const fetchOllamaModels = useCallback(
    async (targetEndpoint?: string, autoSelectExisting?: string, allowAutoName?: boolean) => {
      const reqId = ++fetchSeqRef.current
      setLoadingModels(true)
      try {
        const response = await api.listOllamaModels(targetEndpoint)
        if (reqId !== fetchSeqRef.current) return
        const list = (response.models || []) as OllamaModelItem[]
        setOllamaModels(list)
        setOllamaConnected(true)

        const currentName = autoSelectExisting || ''
        if (currentName) {
          setSelectedModel(currentName)
          selectedModelRef.current = currentName
          const match = list.find((m) => m.name === currentName)
          if (match) {
            setCapabilitiesProbed(true)
            setDetectedCapabilities((prev) => mergeOllamaModelCapabilities(prev, match))
          } else {
            setCapabilitiesProbed(false)
            if (!isEditing) setDetectedCapabilities(createDefaultCapabilities(true))
          }
        } else if (list.length > 0 && !selectedModelRef.current) {
          const first = list[0]
          setSelectedModel(first.name)
          selectedModelRef.current = first.name
          setCapabilitiesProbed(true)
          setDetectedCapabilities((prev) => mergeOllamaModelCapabilities(prev, first))
          if (allowAutoName) setName((cur) => cur || first.name)
        }
      } catch (err) {
        if (reqId !== fetchSeqRef.current) return
        setOllamaConnected(false)
        setOllamaModels([])
        setCapabilitiesProbed(false)
        if (!isEditing) setDetectedCapabilities(createDefaultCapabilities(true))
        handleErrorRef.current(err as Error, { operation: 'Fetch Ollama models', showToast: false })
      } finally {
        if (reqId === fetchSeqRef.current) setLoadingModels(false)
      }
    },
    [isEditing],
  )

  const fetchLlamacppServerInfo = useCallback(
    async (targetEndpoint?: string, targetApiKey?: string, allowAutoName?: boolean) => {
      const reqId = ++fetchSeqRef.current
      setLoadingLlamacppInfo(true)
      setLlamacppProbeFailed(false)
      const resetAfterFailedProbe = () => {
        setLlamacppServerInfo(null)
        setLlamacppProbeFailed(true)
        setCapabilitiesProbed(false)
        if (!isEditing) {
          setDetectedCapabilities(createDefaultCapabilities(false))
        } else if ((targetEndpoint ?? '').trim() !== initialEndpointRef.current.trim()) {
          setDetectedCapabilities((prev) => ({ ...prev, decision: null }))
        }
      }
      try {
        const cleanKey =
          targetApiKey && targetApiKey !== API_KEY_MASK ? targetApiKey.trim() : undefined
        const response = (await api.listLlamaCppServerInfo(
          targetEndpoint,
          cleanKey || undefined,
        )) as LlamaCppServerInfo
        if (reqId !== fetchSeqRef.current) return
        if (response.status === 'ok') {
          setLlamacppServerInfo(response)
          setCapabilitiesProbed(true)
          setDetectedCapabilities((prev) => mergeLlamacppProbeCapabilities(prev, response))
          if (allowAutoName && response.server?.model_name) {
            setName((cur) => cur || response.server.model_name!)
          }
        } else {
          resetAfterFailedProbe()
        }
      } catch (err) {
        if (reqId !== fetchSeqRef.current) return
        resetAfterFailedProbe()
        handleErrorRef.current(err as Error, {
          operation: 'Fetch llama.cpp server info',
          showToast: false,
        })
      } finally {
        if (reqId === fetchSeqRef.current) setLoadingLlamacppInfo(false)
      }
    },
    [isEditing],
  )

  useEffect(() => {
    const openKey = open ? `${backendType}:${editingInstance?.id ?? 'new'}` : null
    if (openKey === prevOpenKeyRef.current) return
    const wasOpen = prevOpenKeyRef.current !== null
    prevOpenKeyRef.current = openKey
    fetchSeqRef.current += 1
    setLoadingModels(false)
    setLoadingLlamacppInfo(false)
    if (!open) {
      if (wasOpen && inlinePatchedRef.current) {
        inlinePatchedRef.current = false
        void onRefreshRef.current()
      }
      return
    }

    inlinePatchedRef.current = false
    setSubmitError(null)
    setNameError(null)
    setAdvancedOpen(false)
    setLlamacppServerInfo(null)
    setLlamacppProbeFailed(false)
    setOllamaConnected(null)
    // Start unprobed until the live probe succeeds so saving without a live probe
    // omits `capabilities` and lets the backend preserve saved fields or run fresh
    // `/api/show` / model-name inference without stale frontend clobbering.
    setCapabilitiesProbed(false)

    if (editingInstance) {
      const hydrated = hydrateEditingInstance(editingInstance, isOllama)
      initialEndpointRef.current = hydrated.endpoint
      initialDecisionRef.current = hydrated.initialDecision
      setName(editingInstance.name)
      setNameDirty(true)
      setEndpoint(hydrated.endpoint)
      setSelectedModel(hydrated.savedModel)
      setApiKey(hydrated.savedKey)
      setTemperature(hydrated.temperature)
      setTopP(hydrated.topP)
      setTopK(hydrated.topK)
      setDetectedCapabilities(hydrated.detectedCapabilities)
      setOverrideState(hydrated.overrideState)
      setThinkingState(hydrated.thinkingState)

      if (isOllama) {
        void fetchOllamaModels(hydrated.endpoint, hydrated.savedModel, false)
      } else {
        void fetchLlamacppServerInfo(hydrated.endpoint, hydrated.savedKey, false)
      }
    } else {
      const defEp = defaultLocalEndpoint(isOllama)
      initialEndpointRef.current = defEp
      initialDecisionRef.current = null
      setName('')
      setNameDirty(false)
      setEndpoint(defEp)
      setSelectedModel('')
      setOllamaModels([])
      setApiKey('')
      setTemperature('0.7')
      setTopP('0.9')
      setTopK('20')
      setDetectedCapabilities(createDefaultCapabilities(isOllama))
      setOverrideState({ override: null, effective: false, source: null, pending: false })
      setThinkingState({ effort: 'high', pending: false })

      if (isOllama) {
        void fetchOllamaModels(defEp, undefined, true)
      }
    }
  }, [open, editingInstance, backendType, isOllama, fetchOllamaModels, fetchLlamacppServerInfo])

  const handleEndpointChange = (nextEndpoint: string) => {
    setEndpoint(nextEndpoint)
    fetchSeqRef.current += 1
    setLoadingModels(false)
    setLoadingLlamacppInfo(false)
    setCapabilitiesProbed(false)
    setOllamaConnected(null)
    setOllamaModels([])
    setLlamacppServerInfo(null)
    setLlamacppProbeFailed(false)
    if (!isEditing) {
      setDetectedCapabilities(createDefaultCapabilities(isOllama))
    } else {
      const nextMatchesInitial = nextEndpoint.trim() === initialEndpointRef.current.trim()
      setDetectedCapabilities((prev) => ({
        ...prev,
        decision: nextMatchesInitial ? initialDecisionRef.current : null,
      }))
    }
  }

  const applyOllamaModelSelection = (modelName: string, autoFillName: boolean) => {
    setSelectedModel(modelName)
    if (autoFillName && !isEditing && !nameDirty) setName(modelName)
    const found = ollamaModels.find((m) => m.name === modelName)
    if (found) {
      setCapabilitiesProbed(true)
      setDetectedCapabilities({
        supports_streaming: true,
        supports_multimodal: found.supports_multimodal,
        supports_thinking: found.supports_thinking,
        supports_tools: found.supports_tools,
        max_context: found.max_context,
        reasoning: found.reasoning,
      })
      if (isEditing) {
        setOverrideState((prev) => ({
          ...prev,
          effective: prev.override != null ? prev.override : found.supports_multimodal,
        }))
      }
    } else {
      setCapabilitiesProbed(false)
      if (!isEditing) setDetectedCapabilities(createDefaultCapabilities(true))
    }
  }

  const handleOllamaModelChange = (modelName: string) => applyOllamaModelSelection(modelName, true)
  const handleManualOllamaModelChange = (modelName: string) =>
    applyOllamaModelSelection(modelName, false)

  const patchMultimodalOverride = async (value: boolean | null) => {
    if (!editingInstance || overrideState.pending) return
    const prev = overrideState
    setOverrideState({ ...prev, pending: true })
    try {
      const res = await api.updateLlmBackendCapabilitiesOverride(editingInstance.id, {
        multimodal: value,
      })
      setOverrideState({
        override: res.multimodal_user_override,
        effective: res.supports_multimodal,
        source: res.multimodal_source,
        pending: false,
      })
      setDetectedCapabilities((cur) => ({ ...cur, supports_multimodal: res.supports_multimodal }))
      inlinePatchedRef.current = true
      showSuccess(t('plugins:llm.overrideSavedToast'))
    } catch (err) {
      setOverrideState(prev)
      const isNotFound = (err as { status?: number })?.status === 404
      handleErrorRef.current(err as Error, {
        operation: 'Update multimodal override',
        userMessage: isNotFound
          ? t('plugins:llm.backendNotFound')
          : t('plugins:llm.overrideSaveFailed', { message: extractErrorMessage(err) }),
      })
    }
  }

  const patchEffort = async (effort: ThinkingEffort) => {
    if (!editingInstance || thinkingState.pending) return
    const prev = thinkingState
    setThinkingState({ effort, pending: true })
    try {
      await api.updateLlmBackend(editingInstance.id, { thinking_effort: effort })
      setThinkingState({ effort, pending: false })
      inlinePatchedRef.current = true
      showSuccess(t('plugins:llm.thinkingSavedToast'))
    } catch (err) {
      setThinkingState(prev)
      const isNotFound = (err as { status?: number })?.status === 404
      handleErrorRef.current(err as Error, {
        operation: 'Update thinking effort',
        userMessage: isNotFound
          ? t('plugins:llm.backendNotFound')
          : t('plugins:llm.thinkingSaveFailed', { message: extractErrorMessage(err) }),
      })
    }
  }

  const handleSubmit = async () => {
    if (!name.trim()) {
      setNameError(t('plugins:instanceNameRequired', { defaultValue: 'Instance name is required' }))
      return
    }
    setSaving(true)
    setSubmitError(null)
    try {
      const payload = buildLocalLlmSubmitPayload({
        isOllama,
        isEditing,
        endpoint,
        initialEndpoint: initialEndpointRef.current,
        temperature,
        topP,
        topK,
        apiKey,
        selectedModel,
        editingInstance,
        llamacppServerInfo,
        capabilitiesProbed,
        detectedCapabilities,
      })

      if (isEditing && editingInstance) {
        await onUpdate(editingInstance.id, { ...payload, name: name.trim() })
        toast({
          title: t('common:success'),
          description: t('plugins:instanceUpdated', {
            defaultValue: 'Instance updated successfully',
          }),
        })
      } else {
        await onCreate(name.trim(), payload)
        toast({
          title: t('common:success'),
          description: t('plugins:instanceCreated', {
            defaultValue: 'Instance created successfully',
          }),
        })
      }
      inlinePatchedRef.current = false
      onOpenChange(false)
      await onRefresh()
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err)
      setSubmitError(message)
      toast({ title: t('common:failed'), description: message, variant: 'destructive' })
    } finally {
      setSaving(false)
    }
  }

  return {
    isOllama,
    isEditing,
    name,
    setName,
    nameDirty,
    setNameDirty,
    nameError,
    setNameError,
    endpoint,
    endpointChanged: isEditing && endpoint.trim() !== initialEndpointRef.current.trim(),
    setEndpoint: handleEndpointChange,
    ollamaModels,
    selectedModel,
    setSelectedModel: handleManualOllamaModelChange,
    loadingModels,
    ollamaConnected,
    llamacppServerInfo,
    loadingLlamacppInfo,
    llamacppProbeFailed,
    apiKey,
    setApiKey,
    temperature,
    setTemperature,
    topP,
    setTopP,
    topK,
    setTopK,
    advancedOpen,
    setAdvancedOpen,
    detectedCapabilities,
    overrideState,
    thinkingState,
    saving,
    submitError,
    fetchOllamaModels,
    fetchLlamacppServerInfo,
    handleOllamaModelChange,
    patchMultimodalOverride,
    patchEffort,
    handleSubmit,
  }
}
