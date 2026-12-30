import { useCallback, useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { API_KEY_MASK, type PluginInstance } from '@/components/plugins/UniversalPluginConfigDialog'
import { useToast } from '@/hooks/use-toast'
import { useErrorHandler } from '@/hooks/useErrorHandler'
import { extractErrorMessage } from '@/lib/notify'
import { api } from '@/lib/api'
import type {
  DecisionCapabilities,
  ReasoningCapabilities,
  ThinkingEffort,
} from '@/types/llm-backend'
import {
  formatSamplingDecimal,
  formatSamplingInt,
  parseFiniteOr,
  type DetectedCapabilities,
  type LlamaCppServerInfo,
  type MultimodalOverrideState,
  type OllamaModelItem,
  type ThinkingEffortState,
} from './types'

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
  const [endpoint, setEndpoint] = useState(
    isOllama ? 'http://localhost:11434' : 'http://127.0.0.1:8080'
  )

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

  const [detectedCapabilities, setDetectedCapabilities] = useState<DetectedCapabilities>({
    supports_streaming: true,
    supports_multimodal: false,
    supports_thinking: true,
    supports_tools: true,
    max_context: isOllama ? 8192 : 4096,
  })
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
            setDetectedCapabilities((prev) => ({
              ...prev,
              supports_streaming: true,
              supports_multimodal: match.supports_multimodal,
              supports_thinking: match.supports_thinking,
              supports_tools: match.supports_tools,
              max_context: match.max_context,
              reasoning: match.reasoning ?? prev.reasoning,
            }))
          } else {
            setCapabilitiesProbed(false)
            if (!isEditing) {
              setDetectedCapabilities({
                supports_streaming: true,
                supports_multimodal: false,
                supports_thinking: true,
                supports_tools: true,
                decision: null,
                max_context: 8192,
              })
            }
          }
        } else if (list.length > 0 && !selectedModelRef.current) {
          const first = list[0]
          setSelectedModel(first.name)
          selectedModelRef.current = first.name
          setCapabilitiesProbed(true)
          setDetectedCapabilities((prev) => ({
            ...prev,
            supports_streaming: true,
            supports_multimodal: first.supports_multimodal,
            supports_thinking: first.supports_thinking,
            supports_tools: first.supports_tools,
            max_context: first.max_context,
            reasoning: first.reasoning ?? prev.reasoning,
          }))
          if (allowAutoName) {
            setName((cur) => cur || first.name)
          }
        }
      } catch (err) {
        if (reqId !== fetchSeqRef.current) return
        setOllamaConnected(false)
        setOllamaModels([])
        setCapabilitiesProbed(false)
        if (!isEditing) {
          setDetectedCapabilities({
            supports_streaming: true,
            supports_multimodal: false,
            supports_thinking: true,
            supports_tools: true,
            decision: null,
            max_context: 8192,
          })
        }
        handleErrorRef.current(err as Error, { operation: 'Fetch Ollama models', showToast: false })
      } finally {
        if (reqId === fetchSeqRef.current) {
          setLoadingModels(false)
        }
      }
    },
    [isEditing]
  )

  const fetchLlamacppServerInfo = useCallback(
    async (targetEndpoint?: string, targetApiKey?: string, allowAutoName?: boolean) => {
      const reqId = ++fetchSeqRef.current
      setLoadingLlamacppInfo(true)
      setLlamacppProbeFailed(false)
      try {
        const cleanKey =
          targetApiKey && targetApiKey !== API_KEY_MASK ? targetApiKey.trim() : undefined
        const response = (await api.listLlamaCppServerInfo(
          targetEndpoint,
          cleanKey || undefined
        )) as LlamaCppServerInfo
        if (reqId !== fetchSeqRef.current) return
        if (response.status === 'ok') {
          setLlamacppServerInfo(response)
          setCapabilitiesProbed(true)
          setDetectedCapabilities((prev) => ({
            ...prev,
            supports_streaming:
              response.capabilities.supports_streaming ??
              !response.capabilities.decision?.decision_only,
            supports_multimodal: response.capabilities.supports_multimodal,
            supports_thinking: response.capabilities.supports_thinking,
            supports_tools: response.capabilities.supports_tools,
            decision: response.capabilities.decision ?? null,
            max_context: response.capabilities.max_context,
          }))
          if (allowAutoName && response.server?.model_name) {
            setName((cur) => cur || response.server.model_name!)
          }
        } else {
          setLlamacppServerInfo(null)
          setLlamacppProbeFailed(true)
          setCapabilitiesProbed(false)
          if (!isEditing) {
            setDetectedCapabilities({
              supports_streaming: true,
              supports_multimodal: false,
              supports_thinking: true,
              supports_tools: true,
              decision: null,
              max_context: 4096,
            })
          } else if ((targetEndpoint ?? '').trim() !== initialEndpointRef.current.trim()) {
            setDetectedCapabilities((prev) => ({ ...prev, decision: null }))
          }
        }
      } catch (err) {
        if (reqId !== fetchSeqRef.current) return
        setLlamacppServerInfo(null)
        setLlamacppProbeFailed(true)
        setCapabilitiesProbed(false)
        if (!isEditing) {
          setDetectedCapabilities({
            supports_streaming: true,
            supports_multimodal: false,
            supports_thinking: true,
            supports_tools: true,
            decision: null,
            max_context: 4096,
          })
        } else if ((targetEndpoint ?? '').trim() !== initialEndpointRef.current.trim()) {
          setDetectedCapabilities((prev) => ({ ...prev, decision: null }))
        }
        handleErrorRef.current(err as Error, {
          operation: 'Fetch llama.cpp server info',
          showToast: false,
        })
      } finally {
        if (reqId === fetchSeqRef.current) {
          setLoadingLlamacppInfo(false)
        }
      }
    },
    [isEditing]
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

    if (editingInstance) {
      const cfg = (editingInstance.config || {}) as Record<string, unknown>
      const ep =
        typeof cfg.endpoint === 'string' && cfg.endpoint
          ? cfg.endpoint
          : isOllama
            ? 'http://localhost:11434'
            : 'http://127.0.0.1:8080'
      const savedModel = typeof cfg.model === 'string' ? cfg.model : ''
      const configuredKey = Boolean(
        (editingInstance as { api_key_configured?: boolean }).api_key_configured
      )
      const savedKey = configuredKey
        ? API_KEY_MASK
        : typeof cfg.api_key === 'string'
          ? cfg.api_key
          : ''

      initialEndpointRef.current = ep
      setName(editingInstance.name)
      setNameDirty(true)
      setEndpoint(ep)
      setSelectedModel(savedModel)
      setApiKey(savedKey)
      setTemperature(formatSamplingDecimal(cfg.temperature, '0.7'))
      setTopP(formatSamplingDecimal(cfg.top_p, '0.9'))
      setTopK(formatSamplingInt(cfg.top_k, '20'))
      setLlamacppServerInfo(null)
      setLlamacppProbeFailed(false)
      setOllamaConnected(null)

      // Start unprobed until the live probe succeeds so saving without a live probe
      // omits `capabilities` and lets the backend preserve saved fields or run fresh
      // `/api/show` / model-name inference without stale frontend clobbering.
      setCapabilitiesProbed(false)
      const caps = (editingInstance as { capabilities?: Record<string, unknown> }).capabilities
      if (caps) {
        const savedDecision = (caps.decision as DecisionCapabilities | null | undefined) ?? null
        initialDecisionRef.current = savedDecision
        setDetectedCapabilities({
          supports_streaming:
            caps.supports_streaming !== undefined
              ? Boolean(caps.supports_streaming)
              : !savedDecision?.decision_only,
          supports_multimodal: Boolean(caps.supports_multimodal),
          supports_thinking: Boolean(caps.supports_thinking),
          supports_tools: caps.supports_tools !== undefined ? Boolean(caps.supports_tools) : true,
          decision: savedDecision,
          max_context:
            typeof caps.max_context === 'number' ? caps.max_context : isOllama ? 8192 : 4096,
          reasoning: caps.reasoning as ReasoningCapabilities | undefined,
        })
        setOverrideState({
          override: (caps.multimodal_user_override as boolean | null | undefined) ?? null,
          effective: Boolean(caps.supports_multimodal),
          source: (caps.multimodal_source as string | null | undefined) ?? null,
          pending: false,
        })
      } else {
        initialDecisionRef.current = null
        setDetectedCapabilities({
          supports_streaming: true,
          supports_multimodal: false,
          supports_thinking: true,
          supports_tools: true,
          decision: null,
          max_context: isOllama ? 8192 : 4096,
        })
        setOverrideState({ override: null, effective: false, source: null, pending: false })
      }

      const savedEffort = cfg.thinking_effort as ThinkingEffort | undefined
      const savedEnabled = cfg.thinking_enabled
      setThinkingState({
        effort: savedEffort ?? (savedEnabled === false ? 'none' : 'high'),
        pending: false,
      })

      if (isOllama) {
        void fetchOllamaModels(ep, savedModel, false)
      } else {
        void fetchLlamacppServerInfo(ep, savedKey, false)
      }
    } else {
      const defEp = isOllama ? 'http://localhost:11434' : 'http://127.0.0.1:8080'
      initialEndpointRef.current = defEp
      initialDecisionRef.current = null
      setName('')
      setNameDirty(false)
      setEndpoint(defEp)
      setSelectedModel('')
      setOllamaModels([])
      setOllamaConnected(null)
      setLlamacppServerInfo(null)
      setLlamacppProbeFailed(false)
      setApiKey('')
      setTemperature('0.7')
      setTopP('0.9')
      setTopK('20')
      setCapabilitiesProbed(false)
      setDetectedCapabilities({
        supports_streaming: true,
        supports_multimodal: false,
        supports_thinking: true,
        supports_tools: true,
        decision: null,
        max_context: isOllama ? 8192 : 4096,
      })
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
      setDetectedCapabilities({
        supports_streaming: true,
        supports_multimodal: false,
        supports_thinking: true,
        supports_tools: true,
        decision: null,
        max_context: isOllama ? 8192 : 4096,
      })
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
    if (autoFillName && !isEditing && !nameDirty) {
      setName(modelName)
    }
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
      // Unprobed manual model name (e.g. typed before pull): clear stale probe
      // state so create omits `capabilities` and backend infers from model name.
      setCapabilitiesProbed(false)
      if (!isEditing) {
        setDetectedCapabilities({
          supports_streaming: true,
          supports_multimodal: false,
          supports_thinking: true,
          supports_tools: true,
          decision: null,
          max_context: 8192,
        })
      }
    }
  }

  const handleOllamaModelChange = (modelName: string) => {
    applyOllamaModelSelection(modelName, true)
  }

  const handleManualOllamaModelChange = (modelName: string) => {
    applyOllamaModelSelection(modelName, false)
  }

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
      const tempVal = parseFiniteOr(temperature, 0.7, { min: 0, max: 2 })
      const topPVal = parseFiniteOr(topP, 0.9, { min: 0, max: 1 })
      const topKVal = parseFiniteOr(topK, 20, { integer: true, min: 0 })

      const keyProvided =
        apiKey.trim() && apiKey !== API_KEY_MASK ? apiKey.trim() : undefined

      const endpointChanged =
        isEditing && endpoint.trim() !== initialEndpointRef.current.trim()
      const liveModel =
        !isOllama && llamacppServerInfo?.status === 'ok'
          ? llamacppServerInfo.server.model_name
          : undefined
      const savedModel =
        !endpointChanged || isOllama
          ? (editingInstance?.config?.model as string | undefined)
          : undefined
      const resolvedModel = isOllama
        ? selectedModel.trim() || savedModel
        : liveModel || savedModel

      const payload: Record<string, unknown> = {
        endpoint: isEditing && !endpointChanged ? initialEndpointRef.current : endpoint.trim(),
        temperature: tempVal,
        top_p: topPVal,
        top_k: topKVal,
        // Send capabilities ONLY after a live probe succeeded for the current endpoint/model.
        // Omitting capabilities on unprobed creates/edits lets the backend preserve existing
        // fields or run fresh `/api/show` / model-name inference without stale overwrites.
        ...(capabilitiesProbed ? { capabilities: detectedCapabilities } : {}),
        ...(resolvedModel ? { model: resolvedModel } : {}),
        ...(!isOllama && keyProvided ? { api_key: keyProvided } : {}),
      }

      if (isEditing && editingInstance) {
        await onUpdate(editingInstance.id, {
          ...payload,
          name: name.trim(),
        })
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
      toast({
        title: t('common:failed'),
        description: message,
        variant: 'destructive',
      })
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
