import { API_KEY_MASK, type PluginInstance } from '@/components/plugins/UniversalPluginConfigDialog'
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

export function defaultLocalEndpoint(isOllama: boolean): string {
  return isOllama ? 'http://localhost:11434' : 'http://127.0.0.1:8080'
}

export function createDefaultCapabilities(isOllama: boolean): DetectedCapabilities {
  return {
    supports_streaming: true,
    supports_multimodal: false,
    supports_thinking: true,
    supports_tools: true,
    decision: null,
    max_context: isOllama ? 8192 : 4096,
  }
}

export function mergeOllamaModelCapabilities(
  prev: DetectedCapabilities,
  model: OllamaModelItem,
): DetectedCapabilities {
  return {
    ...prev,
    supports_streaming: true,
    supports_multimodal: model.supports_multimodal,
    supports_thinking: model.supports_thinking,
    supports_tools: model.supports_tools,
    max_context: model.max_context,
    reasoning: model.reasoning ?? prev.reasoning,
  }
}

export function mergeLlamacppProbeCapabilities(
  prev: DetectedCapabilities,
  response: LlamaCppServerInfo,
): DetectedCapabilities {
  return {
    ...prev,
    supports_streaming:
      response.capabilities.supports_streaming ??
      !response.capabilities.decision?.decision_only,
    supports_multimodal: response.capabilities.supports_multimodal,
    supports_thinking: response.capabilities.supports_thinking,
    supports_tools: response.capabilities.supports_tools,
    decision: response.capabilities.decision ?? null,
    max_context: response.capabilities.max_context,
  }
}

export interface HydratedEditingState {
  endpoint: string
  savedModel: string
  savedKey: string
  temperature: string
  topP: string
  topK: string
  initialDecision: DecisionCapabilities | null
  detectedCapabilities: DetectedCapabilities
  overrideState: MultimodalOverrideState
  thinkingState: ThinkingEffortState
}

export function hydrateEditingInstance(
  editingInstance: PluginInstance,
  isOllama: boolean,
): HydratedEditingState {
  const cfg = (editingInstance.config || {}) as Record<string, unknown>
  const endpoint =
    typeof cfg.endpoint === 'string' && cfg.endpoint
      ? cfg.endpoint
      : defaultLocalEndpoint(isOllama)
  const savedModel = typeof cfg.model === 'string' ? cfg.model : ''
  const configuredKey = Boolean(
    (editingInstance as { api_key_configured?: boolean }).api_key_configured,
  )
  const savedKey = configuredKey
    ? API_KEY_MASK
    : typeof cfg.api_key === 'string'
      ? cfg.api_key
      : ''

  const caps = (editingInstance as { capabilities?: Record<string, unknown> }).capabilities
  let initialDecision: DecisionCapabilities | null = null
  let detectedCapabilities: DetectedCapabilities
  let overrideState: MultimodalOverrideState

  if (caps) {
    initialDecision = (caps.decision as DecisionCapabilities | null | undefined) ?? null
    detectedCapabilities = {
      supports_streaming:
        caps.supports_streaming !== undefined
          ? Boolean(caps.supports_streaming)
          : !initialDecision?.decision_only,
      supports_multimodal: Boolean(caps.supports_multimodal),
      supports_thinking: Boolean(caps.supports_thinking),
      supports_tools: caps.supports_tools !== undefined ? Boolean(caps.supports_tools) : true,
      decision: initialDecision,
      max_context:
        typeof caps.max_context === 'number' ? caps.max_context : isOllama ? 8192 : 4096,
      reasoning: caps.reasoning as ReasoningCapabilities | undefined,
    }
    overrideState = {
      override: (caps.multimodal_user_override as boolean | null | undefined) ?? null,
      effective: Boolean(caps.supports_multimodal),
      source: (caps.multimodal_source as string | null | undefined) ?? null,
      pending: false,
    }
  } else {
    detectedCapabilities = createDefaultCapabilities(isOllama)
    overrideState = { override: null, effective: false, source: null, pending: false }
  }

  const savedEffort = cfg.thinking_effort as ThinkingEffort | undefined
  const savedEnabled = cfg.thinking_enabled
  const thinkingState: ThinkingEffortState = {
    effort: savedEffort ?? (savedEnabled === false ? 'none' : 'high'),
    pending: false,
  }

  return {
    endpoint,
    savedModel,
    savedKey,
    temperature: formatSamplingDecimal(cfg.temperature, '0.7'),
    topP: formatSamplingDecimal(cfg.top_p, '0.9'),
    topK: formatSamplingInt(cfg.top_k, '20'),
    initialDecision,
    detectedCapabilities,
    overrideState,
    thinkingState,
  }
}

export function buildLocalLlmSubmitPayload(params: {
  isOllama: boolean
  isEditing: boolean
  endpoint: string
  initialEndpoint: string
  temperature: string
  topP: string
  topK: string
  apiKey: string
  selectedModel: string
  editingInstance?: PluginInstance | null
  llamacppServerInfo: LlamaCppServerInfo | null
  capabilitiesProbed: boolean
  detectedCapabilities: DetectedCapabilities
}): Record<string, unknown> {
  const {
    isOllama,
    isEditing,
    endpoint,
    initialEndpoint,
    temperature,
    topP,
    topK,
    apiKey,
    selectedModel,
    editingInstance,
    llamacppServerInfo,
    capabilitiesProbed,
    detectedCapabilities,
  } = params

  const tempVal = parseFiniteOr(temperature, 0.7, { min: 0, max: 2 })
  const topPVal = parseFiniteOr(topP, 0.9, { min: 0, max: 1 })
  const topKVal = parseFiniteOr(topK, 20, { integer: true, min: 0 })

  const keyProvided = apiKey.trim() && apiKey !== API_KEY_MASK ? apiKey.trim() : undefined

  const endpointChanged = isEditing && endpoint.trim() !== initialEndpoint.trim()
  const liveModel =
    !isOllama && llamacppServerInfo?.status === 'ok'
      ? llamacppServerInfo.server.model_name
      : undefined
  const savedModel =
    !endpointChanged || isOllama
      ? (editingInstance?.config?.model as string | undefined)
      : undefined
  const resolvedModel = isOllama ? selectedModel.trim() || savedModel : liveModel || savedModel

  return {
    endpoint: isEditing && !endpointChanged ? initialEndpoint : endpoint.trim(),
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
}
