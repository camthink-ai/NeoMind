/**
 * LocalLlmConfigDialog — dedicated add/edit dialog for Ollama & llama.cpp.
 *
 * Matches CloudAiAddDialog's modern monochrome design system (semantic tokens,
 * clean capability rows without rainbow icon colors, single refresh trigger,
 * and collapsible Advanced / Sampling Parameters drawer).
 */

import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import {
  AlignLeft,
  Brain,
  ChevronDown,
  ChevronRight,
  Cpu,
  Eye,
  RefreshCw,
  RotateCcw,
  Server,
  Wrench,
} from 'lucide-react'
import { UnifiedFormDialog } from '@/components/dialog/UnifiedFormDialog'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { FormField } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { PasswordInput } from '@/components/ui/password-input'
import { Switch } from '@/components/ui/switch'
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select'
import { API_KEY_MASK, type PluginInstance } from '@/components/plugins/UniversalPluginConfigDialog'
import { useToast } from '@/hooks/use-toast'
import { useErrorHandler } from '@/hooks/useErrorHandler'
import { extractErrorMessage } from '@/lib/notify'
import { api } from '@/lib/api'
import { cn } from '@/lib/utils'
import type { ReasoningCapabilities, ThinkingEffort } from '@/types/llm-backend'

export interface LocalLlmConfigDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  backendType: 'ollama' | 'llamacpp'
  editingInstance?: PluginInstance | null
  onCreate: (name: string, config: Record<string, unknown>) => Promise<unknown>
  onUpdate: (id: string, config: Record<string, unknown>) => Promise<unknown>
  onRefresh: () => Promise<void>
}

interface OllamaModelItem {
  name: string
  size?: number
  supports_multimodal: boolean
  supports_thinking: boolean
  supports_tools: boolean
  max_context: number
  reasoning?: ReasoningCapabilities
}

interface LlamaCppServerInfo {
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
    max_context: number
  }
}

interface DetectedCapabilities {
  supports_multimodal: boolean
  supports_thinking: boolean
  supports_tools: boolean
  max_context: number
  reasoning?: ReasoningCapabilities
}

function formatBytes(bytes?: number): string | null {
  if (!bytes || bytes <= 0) return null
  const gb = bytes / (1024 * 1024 * 1024)
  if (gb >= 1) return `${gb.toFixed(1)} GB`
  const mb = bytes / (1024 * 1024)
  return `${Math.round(mb)} MB`
}

function formatContextTokens(tokens: number): string {
  if (tokens >= 100000) return `${Math.round(tokens / 1000)}K tokens`
  return `${tokens.toLocaleString()} tokens`
}

function formatSamplingDecimal(value: unknown, fallback: string): string {
  const num = typeof value === 'number' ? value : Number.parseFloat(String(value ?? ''))
  if (!Number.isFinite(num)) return fallback
  return String(Math.round(num * 100) / 100)
}

function formatSamplingInt(value: unknown, fallback: string): string {
  const num = typeof value === 'number' ? value : Number.parseInt(String(value ?? ''), 10)
  if (!Number.isFinite(num)) return fallback
  return String(Math.round(num))
}

function parseFiniteOr(
  raw: string,
  fallback: number,
  opts?: { integer?: boolean; min?: number; max?: number },
): number {
  const n = Number(raw.trim())
  if (!raw.trim() || !Number.isFinite(n)) return fallback
  const val = opts?.integer ? Math.floor(n) : n
  if (opts?.min !== undefined && val < opts.min) return fallback
  if (opts?.max !== undefined && val > opts.max) return fallback
  return val
}

export function LocalLlmConfigDialog({
  open,
  onOpenChange,
  backendType,
  editingInstance,
  onCreate,
  onUpdate,
  onRefresh,
}: LocalLlmConfigDialogProps) {
  const { t } = useTranslation(['plugins', 'common'])
  const { toast } = useToast()
  const { handleError, showSuccess } = useErrorHandler()

  const isOllama = backendType === 'ollama'
  const isEditing = Boolean(editingInstance)

  const [name, setName] = useState('')
  const [nameDirty, setNameDirty] = useState(false)
  const [nameError, setNameError] = useState<string | null>(null)
  const [endpoint, setEndpoint] = useState(
    isOllama ? 'http://localhost:11434' : 'http://127.0.0.1:8080',
  )

  // Ollama state
  const [ollamaModels, setOllamaModels] = useState<OllamaModelItem[]>([])
  const [selectedModel, setSelectedModel] = useState('')
  const [loadingModels, setLoadingModels] = useState(false)
  const [ollamaConnected, setOllamaConnected] = useState<boolean | null>(null)

  // llama.cpp state
  const [llamacppServerInfo, setLlamacppServerInfo] = useState<LlamaCppServerInfo | null>(null)
  const [loadingLlamacppInfo, setLoadingLlamacppInfo] = useState(false)
  const [llamacppProbeFailed, setLlamacppProbeFailed] = useState(false)
  const [apiKey, setApiKey] = useState('')

  // Sampling & Advanced drawer
  const [temperature, setTemperature] = useState('0.7')
  const [topP, setTopP] = useState('0.9')
  const [topK, setTopK] = useState('20')
  const [advancedOpen, setAdvancedOpen] = useState(false)

  // Capabilities & Edit-mode overrides
  const [detectedCapabilities, setDetectedCapabilities] = useState<DetectedCapabilities>({
    supports_multimodal: false,
    supports_thinking: true,
    supports_tools: true,
    max_context: isOllama ? 8192 : 4096,
  })
  const [overrideState, setOverrideState] = useState<{
    override: boolean | null
    effective: boolean
    source: string | null
    pending: boolean
  }>({ override: null, effective: false, source: null, pending: false })
  const [thinkingState, setThinkingState] = useState<{
    effort: ThinkingEffort
    pending: boolean
  }>({ effort: 'high', pending: false })

  const [saving, setSaving] = useState(false)
  const [submitError, setSubmitError] = useState<string | null>(null)
  const selectedModelRef = useRef('')
  selectedModelRef.current = selectedModel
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
            setDetectedCapabilities((prev) => ({
              ...prev,
              supports_multimodal: match.supports_multimodal,
              supports_thinking: match.supports_thinking,
              supports_tools: match.supports_tools,
              max_context: match.max_context,
              reasoning: match.reasoning ?? prev.reasoning,
            }))
          }
        } else if (list.length > 0 && !selectedModelRef.current) {
          const first = list[0]
          setSelectedModel(first.name)
          selectedModelRef.current = first.name
          setDetectedCapabilities((prev) => ({
            ...prev,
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
        handleError(err as Error, { operation: 'Fetch Ollama models', showToast: false })
      } finally {
        if (reqId === fetchSeqRef.current) {
          setLoadingModels(false)
        }
      }
    },
    [handleError],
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
          cleanKey || undefined,
        )) as LlamaCppServerInfo
        if (reqId !== fetchSeqRef.current) return
        setLlamacppServerInfo(response)
        if (response.status === 'ok') {
          setDetectedCapabilities((prev) => ({
            ...prev,
            supports_multimodal: response.capabilities.supports_multimodal,
            supports_thinking: response.capabilities.supports_thinking,
            supports_tools: response.capabilities.supports_tools,
            max_context: response.capabilities.max_context,
          }))
          if (allowAutoName && response.server?.model_name) {
            setName((cur) => cur || response.server.model_name!)
          }
        } else {
          setLlamacppProbeFailed(true)
        }
      } catch (err) {
        if (reqId !== fetchSeqRef.current) return
        setLlamacppProbeFailed(true)
        handleError(err as Error, { operation: 'Fetch llama.cpp server info', showToast: false })
      } finally {
        if (reqId === fetchSeqRef.current) {
          setLoadingLlamacppInfo(false)
        }
      }
    },
    [handleError],
  )

  useEffect(() => {
    const openKey = open ? `${backendType}:${editingInstance?.id ?? 'new'}` : null
    if (openKey === prevOpenKeyRef.current) return
    prevOpenKeyRef.current = openKey
    fetchSeqRef.current += 1
    if (!open) return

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
      const configuredKey = Boolean((editingInstance as { api_key_configured?: boolean }).api_key_configured)
      const savedKey = configuredKey
        ? API_KEY_MASK
        : typeof cfg.api_key === 'string'
          ? cfg.api_key
          : ''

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

      const caps = (editingInstance as { capabilities?: Record<string, unknown> }).capabilities
      if (caps) {
        setDetectedCapabilities({
          supports_multimodal: Boolean(caps.supports_multimodal),
          supports_thinking: Boolean(caps.supports_thinking),
          supports_tools: caps.supports_tools !== undefined ? Boolean(caps.supports_tools) : true,
          max_context: typeof caps.max_context === 'number' ? caps.max_context : isOllama ? 8192 : 4096,
          reasoning: caps.reasoning as ReasoningCapabilities | undefined,
        })
        setOverrideState({
          override: (caps.multimodal_user_override as boolean | null | undefined) ?? null,
          effective: Boolean(caps.supports_multimodal),
          source: (caps.multimodal_source as string | null | undefined) ?? null,
          pending: false,
        })
      } else {
        setOverrideState({ override: null, effective: false, source: null, pending: false })
      }

      const savedEffort = cfg.thinking_effort as ThinkingEffort | undefined
      const savedEnabled = cfg.thinking_enabled
      setThinkingState({
        effort: savedEffort ?? (savedEnabled === false ? 'none' : 'high'),
        pending: false,
      })

      if (isOllama) {
        fetchOllamaModels(ep, savedModel, false)
      } else {
        fetchLlamacppServerInfo(ep, savedKey, false)
      }
    } else {
      const defEp = isOllama ? 'http://localhost:11434' : 'http://127.0.0.1:8080'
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
      setDetectedCapabilities({
        supports_multimodal: false,
        supports_thinking: true,
        supports_tools: true,
        max_context: isOllama ? 8192 : 4096,
      })
      setOverrideState({ override: null, effective: false, source: null, pending: false })
      setThinkingState({ effort: 'high', pending: false })

      if (isOllama) {
        fetchOllamaModels(defEp, undefined, true)
      }
    }
  }, [open, editingInstance, backendType, isOllama, fetchOllamaModels, fetchLlamacppServerInfo])

  const handleOllamaModelChange = (modelName: string) => {
    setSelectedModel(modelName)
    if (!isEditing && !nameDirty) {
      setName(modelName)
    }
    const found = ollamaModels.find((m) => m.name === modelName)
    if (found) {
      setDetectedCapabilities({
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
    }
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
      showSuccess(t('plugins:llm.overrideSavedToast'))
    } catch (err) {
      setOverrideState(prev)
      const isNotFound = (err as { status?: number })?.status === 404
      handleError(err as Error, {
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
      showSuccess(t('plugins:llm.thinkingSavedToast'))
    } catch (err) {
      setThinkingState(prev)
      const isNotFound = (err as { status?: number })?.status === 404
      handleError(err as Error, {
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

      const liveModel =
        !isOllama && llamacppServerInfo?.status === 'ok'
          ? llamacppServerInfo.server.model_name
          : undefined
      const savedModel = editingInstance?.config?.model as string | undefined
      const resolvedModel = isOllama
        ? selectedModel.trim() || savedModel
        : liveModel || savedModel

      const payload: Record<string, unknown> = {
        endpoint: endpoint.trim(),
        temperature: tempVal,
        top_p: topPVal,
        top_k: topKVal,
        capabilities: detectedCapabilities,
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

  const isActiveStatus = editingInstance
    ? editingInstance.status?.connected ??
      editingInstance.status?.active ??
      editingInstance.running ??
      editingInstance.enabled
    : false

  const renderCapRow = (key: string, icon: ReactNode, label: string, right: ReactNode) => (
    <div key={key} className="flex min-h-9 items-center justify-between gap-3 py-1">
      <div className="flex min-w-0 items-center gap-2">
        <span className="shrink-0 text-muted-foreground">{icon}</span>
        <span className="truncate text-xs font-medium text-foreground">{label}</span>
      </div>
      <div className="flex shrink-0 items-center gap-2">{right}</div>
    </div>
  )

  const renderCapabilitySpecRows = () => {
    const rows: ReactNode[] = []

    if (detectedCapabilities.supports_multimodal || (isEditing && overrideState.override != null)) {
      rows.push(
        renderCapRow(
          'vision',
          <Eye className="h-3.5 w-3.5" />,
          t('plugins:llm.capabilityVision'),
          isEditing ? (
            <>
              <span className="text-[11px] text-muted-foreground">
                {overrideState.override != null
                  ? t('plugins:llm.capabilityVisionOverrideLabelText')
                  : t('plugins:llm.capabilityVisionAutoLabel')}
              </span>
              <Switch
                checked={overrideState.effective}
                onCheckedChange={() => patchMultimodalOverride(!overrideState.effective)}
                disabled={overrideState.pending}
                aria-label={t('plugins:llm.capabilityVision')}
              />
              {overrideState.override != null && (
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="h-6 w-6 p-0"
                  onClick={() => patchMultimodalOverride(null)}
                  disabled={overrideState.pending}
                  aria-label={t('plugins:llm.resetToAuto')}
                  title={t('plugins:llm.resetToAuto')}
                >
                  <RotateCcw className="h-3 w-3" />
                </Button>
              )}
            </>
          ) : (
            <Badge variant="outline" className="h-5 px-2 text-[11px] font-medium">
              {t('plugins:llm.capabilityVisionSupported', { defaultValue: 'Supported' })}
            </Badge>
          ),
        ),
      )
    }

    if (detectedCapabilities.supports_thinking) {
      const control = detectedCapabilities.reasoning?.control
      const readOnly = control === 'readonly' || control === undefined
      rows.push(
        renderCapRow(
          'thinking',
          <Brain className="h-3.5 w-3.5" />,
          t('plugins:llm.capabilityThinking'),
          !isEditing || readOnly ? (
            <Badge variant="outline" className="h-5 px-2 text-[11px] font-medium">
              {t('plugins:llm.capabilityThinkingReadOnly', { defaultValue: 'Supported' })}
            </Badge>
          ) : (
            <Select
              value={thinkingState.effort}
              onValueChange={(v) => patchEffort(v as ThinkingEffort)}
              disabled={thinkingState.pending}
            >
              <SelectTrigger className="h-7 w-[124px] text-xs" aria-label={t('plugins:llm.capabilityThinking')}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="none">{t('plugins:llm.effortNone')}</SelectItem>
                {control !== 'boolean' && (
                  <>
                    <SelectItem value="low">{t('plugins:llm.effortLow')}</SelectItem>
                    <SelectItem value="medium">{t('plugins:llm.effortMedium')}</SelectItem>
                  </>
                )}
                <SelectItem value="high">{t('plugins:llm.effortHigh')}</SelectItem>
              </SelectContent>
            </Select>
          ),
        ),
      )
    }

    if (detectedCapabilities.supports_tools) {
      rows.push(
        renderCapRow(
          'tools',
          <Wrench className="h-3.5 w-3.5" />,
          t('plugins:llm.capabilityTools'),
          <Badge variant="outline" className="h-5 px-2 text-[11px] font-medium">
            {t('plugins:llm.capabilityToolsSupported', { defaultValue: 'Supported' })}
          </Badge>,
        ),
      )
    }

    rows.push(
      renderCapRow(
        'context',
        <AlignLeft className="h-3.5 w-3.5" />,
        t('plugins:llm.capabilityContext', { defaultValue: 'Context Window' }),
        <span className="font-mono text-xs tabular-nums text-foreground">
          {formatContextTokens(detectedCapabilities.max_context)}
        </span>,
      ),
    )

    return rows
  }

  const title = isOllama
    ? isEditing
      ? t('plugins:llm.ollamaEditTitle', { defaultValue: 'Edit Ollama Instance' })
      : t('plugins:llm.ollamaAddTitle', { defaultValue: 'Add Ollama Instance' })
    : isEditing
      ? t('plugins:llm.llamacppEditTitle', { defaultValue: 'Edit llama.cpp Server' })
      : t('plugins:llm.llamacppAddTitle', { defaultValue: 'Add llama.cpp Server' })

  const IconComp = isOllama ? Server : Cpu

  const tempPreview = formatSamplingDecimal(temperature, '0.7')
  const topPPreview = formatSamplingDecimal(topP, '0.9')
  const topKPreview = formatSamplingInt(topK, '20')
  const samplingSummary = isOllama
    ? `temp ${tempPreview} · top-p ${topPPreview} · k ${topKPreview}`
    : `${apiKey.trim() ? t('plugins:llm.localApiKeySet', { defaultValue: 'Key set' }) : t('plugins:llm.localNoApiKey', { defaultValue: 'No key' })} · temp ${tempPreview} · top-p ${topPPreview}`

  const llamaModelName =
    (llamacppServerInfo?.status === 'ok' ? llamacppServerInfo.server.model_name : undefined) ||
    (editingInstance?.config?.model as string | undefined)

  return (
    <UnifiedFormDialog
      open={open}
      onOpenChange={onOpenChange}
      title={title}
      icon={
        <span className="inline-flex h-7 w-7 items-center justify-center rounded-md border border-border bg-muted text-foreground">
          <IconComp className="h-4 w-4" />
        </span>
      }
      width="md"
      className="z-[110]"
      isSubmitting={saving}
      onSubmit={handleSubmit}
      submitLabel={
        isEditing
          ? t('common:save', { defaultValue: 'Save' })
          : t('common:create', { defaultValue: 'Create' })
      }
      cancelLabel={t('common:cancel', { defaultValue: 'Cancel' })}
      submitDisabled={saving || !endpoint.trim() || (isOllama && !selectedModel.trim())}
      submitError={submitError}
    >
      <div className="space-y-4">
        {/* Endpoint field */}
        <div className="space-y-1.5">
          <div className="flex items-center justify-between gap-2">
            <label className="text-sm font-medium text-foreground">
              {t('plugins:llm.endpoint')}
            </label>
            {isOllama && ollamaConnected === true && (
              <span className="inline-flex items-center gap-1.5 text-[11px] font-medium text-success">
                <span className="h-1.5 w-1.5 rounded-full bg-success" />
                {t('plugins:llm.localConnectedModels', {
                  count: ollamaModels.length,
                  defaultValue: 'Connected · {{count}} models',
                })}
              </span>
            )}
            {isOllama && ollamaConnected === false && (
              <span className="text-[11px] font-medium text-error">
                {t('plugins:llm.serverUnreachable', { defaultValue: 'Server Unreachable' })}
              </span>
            )}
          </div>

          <div className="flex items-center gap-2">
            <Input
              value={endpoint}
              onChange={(e) => setEndpoint(e.target.value)}
              placeholder={isOllama ? 'http://localhost:11434' : 'http://127.0.0.1:8080'}
              className="flex-1 font-mono text-sm"
              disabled={saving}
            />
            {isOllama ? (
              <Button
                type="button"
                variant="outline"
                size="icon"
                onClick={() => fetchOllamaModels(endpoint, selectedModel, !nameDirty)}
                disabled={saving || !endpoint.trim()}
                aria-label={t('common:refresh', { defaultValue: 'Refresh' })}
                title={t('common:refresh', { defaultValue: 'Refresh' })}
              >
                <RefreshCw className={cn('h-4 w-4', loadingModels && 'animate-spin')} />
              </Button>
            ) : (
              <Button
                type="button"
                variant="outline"
                onClick={() => fetchLlamacppServerInfo(endpoint, apiKey, !nameDirty)}
                disabled={saving || !endpoint.trim()}
                className="shrink-0 gap-1.5 px-3"
              >
                <RefreshCw className={cn('h-3.5 w-3.5', loadingLlamacppInfo && 'animate-spin')} />
                <span>{t('plugins:llm.localDetect', { defaultValue: 'Detect' })}</span>
              </Button>
            )}
          </div>
        </div>

        {/* Ollama: Model + Instance Name */}
        {isOllama && (
          <>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <FormField label={t('plugins:llm.model')}>
                {ollamaModels.length > 0 ? (
                  <Select value={selectedModel} onValueChange={handleOllamaModelChange}>
                    <SelectTrigger className="w-full font-mono text-sm">
                      <SelectValue
                        placeholder={t('plugins:llm.selectModelPlaceholder', {
                          defaultValue: 'Select a model...',
                        })}
                      />
                    </SelectTrigger>
                    <SelectContent>
                      {selectedModel && !ollamaModels.some((m) => m.name === selectedModel) && (
                        <SelectItem value={selectedModel}>
                          <span className="font-mono">{selectedModel}</span>
                        </SelectItem>
                      )}
                      {ollamaModels.map((m) => {
                        const sz = formatBytes(m.size)
                        return (
                          <SelectItem key={m.name} value={m.name}>
                            <span className="flex w-full items-center justify-between gap-2">
                              <span className="font-mono">{m.name}</span>
                              {sz && (
                                <span className="font-mono text-[11px] text-muted-foreground">
                                  {sz}
                                </span>
                              )}
                            </span>
                          </SelectItem>
                        )
                      })}
                    </SelectContent>
                  </Select>
                ) : (
                  <Input
                    value={selectedModel}
                    onChange={(e) => {
                      const v = e.target.value
                      setSelectedModel(v)
                      if (!isEditing && !nameDirty) setName(v)
                    }}
                    placeholder={t('plugins:llm.localModelPlaceholder', {
                      defaultValue: 'e.g. qwen3.5:9b',
                    })}
                    className="font-mono text-sm"
                    disabled={saving}
                  />
                )}
              </FormField>

              <div className="space-y-1.5">
                <div className="flex items-center justify-between gap-2">
                  <label className="text-sm font-medium text-foreground">
                    {t('plugins:instanceName', { defaultValue: 'Instance Name' })}
                    <span className="ml-0.5 text-error">*</span>
                  </label>
                  {isEditing && (
                    <Badge
                      variant={isActiveStatus ? 'default' : 'secondary'}
                      className="h-5 px-1.5 text-[10px]"
                    >
                      {isActiveStatus
                        ? t('plugins:active', { defaultValue: 'Active' })
                        : t('plugins:inactive', { defaultValue: 'Inactive' })}
                    </Badge>
                  )}
                </div>
                <Input
                  value={name}
                  onChange={(e) => {
                    setName(e.target.value)
                    setNameDirty(e.target.value.trim().length > 0)
                    if (nameError) setNameError(null)
                  }}
                  placeholder={t('plugins:instanceNamePlaceholder', { defaultValue: 'My Instance' })}
                  disabled={saving}
                />
                {nameError && <p className="text-xs text-error">{nameError}</p>}
              </div>
            </div>

            {(selectedModel || isEditing) && (
              <div className="divide-y divide-border rounded-lg border border-border bg-muted-30 px-3 py-1">
                {renderCapabilitySpecRows()}
              </div>
            )}
          </>
        )}

        {/* llama.cpp: Live Server Inspection Card + Instance Name */}
        {!isOllama && (
          <>
            <div className="overflow-hidden rounded-lg border border-border bg-muted-30">
              {llamacppServerInfo?.status === 'ok' || llamaModelName ? (
                <>
                  <div className="space-y-1.5 px-3 py-2.5">
                    <div className="flex items-center justify-between gap-2">
                      {llamacppServerInfo?.status === 'ok' ? (
                        <span className="inline-flex items-center gap-1.5 text-[11px] font-medium text-success">
                          <span className="h-1.5 w-1.5 rounded-full bg-success" />
                          {t('plugins:llm.serverConnected', { defaultValue: 'Server Connected' })}
                          {` · ${llamacppServerInfo.health.latency_ms} ms`}
                        </span>
                      ) : llamacppProbeFailed ? (
                        <span className="text-[11px] font-medium text-error">
                          {t('plugins:llm.serverUnreachable', { defaultValue: 'Server Unreachable' })}
                        </span>
                      ) : (
                        <span className="text-[11px] font-medium text-muted-foreground">
                          {t('plugins:llm.saved', { defaultValue: 'Saved' })}
                        </span>
                      )}

                      <span className="font-mono text-[11px] text-muted-foreground">
                        {[
                          llamacppServerInfo?.server.version,
                          llamacppServerInfo?.server.n_ctx
                            ? `${llamacppServerInfo.server.n_ctx.toLocaleString()} ctx`
                            : null,
                          llamacppServerInfo?.server.total_slots
                            ? t('plugins:llm.localSlots', {
                                count: llamacppServerInfo.server.total_slots,
                                defaultValue: '{{count}} slot',
                              })
                            : null,
                        ]
                          .filter(Boolean)
                          .join(' · ')}
                      </span>
                    </div>

                    {llamaModelName && (
                      <div className="truncate font-mono text-xs font-semibold text-foreground">
                        {llamaModelName}
                      </div>
                    )}
                  </div>

                  {isEditing ? (
                    <div className="divide-y divide-border border-t border-border px-3 py-1">
                      {renderCapabilitySpecRows()}
                    </div>
                  ) : (
                    <div className="flex flex-wrap items-center gap-1.5 border-t border-border px-3 py-2">
                      {detectedCapabilities.supports_multimodal && (
                        <span className="inline-flex items-center gap-1.5 rounded-full border border-border bg-card px-2.5 py-0.5 text-[11px] font-medium text-foreground">
                          <Eye className="h-3 w-3 text-muted-foreground" />
                          {t('plugins:llm.capabilityVision')}
                        </span>
                      )}
                      {detectedCapabilities.supports_thinking && (
                        <span className="inline-flex items-center gap-1.5 rounded-full border border-border bg-card px-2.5 py-0.5 text-[11px] font-medium text-foreground">
                          <Brain className="h-3 w-3 text-muted-foreground" />
                          {t('plugins:llm.capabilityThinking')}
                        </span>
                      )}
                      {detectedCapabilities.supports_tools && (
                        <span className="inline-flex items-center gap-1.5 rounded-full border border-border bg-card px-2.5 py-0.5 text-[11px] font-medium text-foreground">
                          <Wrench className="h-3 w-3 text-muted-foreground" />
                          {t('plugins:llm.capabilityTools')}
                        </span>
                      )}
                      <span className="ml-auto font-mono text-[11px] tabular-nums text-muted-foreground">
                        {formatContextTokens(detectedCapabilities.max_context)}
                      </span>
                    </div>
                  )}
                </>
              ) : (
                <div className="px-3 py-2.5 text-xs text-muted-foreground">
                  {llamacppProbeFailed
                    ? t('plugins:llm.serverUnreachable', { defaultValue: 'Server Unreachable' })
                    : t('plugins:llm.clickToDetectModel', {
                        defaultValue: 'Click Detect to inspect the loaded model from the server.',
                      })}
                </div>
              )}
            </div>

            <div className="space-y-1.5">
              <div className="flex items-center justify-between gap-2">
                <label className="text-sm font-medium text-foreground">
                  {t('plugins:instanceName', { defaultValue: 'Instance Name' })}
                  <span className="ml-0.5 text-error">*</span>
                </label>
                {isEditing && (
                  <Badge
                    variant={isActiveStatus ? 'default' : 'secondary'}
                    className="h-5 px-1.5 text-[10px]"
                  >
                    {isActiveStatus
                      ? t('plugins:active', { defaultValue: 'Active' })
                      : t('plugins:inactive', { defaultValue: 'Inactive' })}
                  </Badge>
                )}
              </div>
              <Input
                value={name}
                onChange={(e) => {
                  setName(e.target.value)
                  setNameDirty(e.target.value.trim().length > 0)
                  if (nameError) setNameError(null)
                }}
                placeholder={t('plugins:instanceNamePlaceholder', { defaultValue: 'My Instance' })}
                disabled={saving}
              />
              {nameError && <p className="text-xs text-error">{nameError}</p>}
            </div>
          </>
        )}

        {/* Collapsible Sampling / Advanced parameters */}
        <div className="overflow-hidden rounded-lg border border-border bg-background">
          <button
            type="button"
            aria-expanded={advancedOpen}
            onClick={() => setAdvancedOpen((prev) => !prev)}
            className="flex w-full items-center justify-between gap-3 px-3 py-2.5 text-left text-xs font-medium text-foreground transition-colors hover:bg-muted-30"
          >
            <span className="flex shrink-0 items-center gap-1.5 whitespace-nowrap">
              {advancedOpen ? (
                <ChevronDown className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
              ) : (
                <ChevronRight className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
              )}
              <span>
                {isOllama
                  ? t('plugins:llm.localSamplingParams', { defaultValue: 'Sampling Parameters' })
                  : t('plugins:llm.cloudAdvanced', { defaultValue: 'Advanced' })}
              </span>
            </span>
            <span
              title={samplingSummary}
              className="min-w-0 max-w-[60%] truncate rounded-md border border-border bg-muted px-2 py-0.5 font-mono text-[11px] font-normal tabular-nums text-muted-foreground"
            >
              {samplingSummary}
            </span>
          </button>

          {advancedOpen && (
            <div className="space-y-3 border-t border-border bg-muted-30 px-3 py-3">
              {!isOllama && (
                <FormField label={t('plugins:llm.localApiKeyOptional', { defaultValue: 'API Key (optional)' })}>
                  <PasswordInput
                    value={apiKey}
                    onChange={(e) => setApiKey(e.target.value)}
                    placeholder={
                      isEditing && (editingInstance as { api_key_configured?: boolean })?.api_key_configured
                        ? t('plugins:llm.apiKeyKeepHint')
                        : 'sk-…'
                    }
                    disabled={saving}
                  />
                </FormField>
              )}

              <div className="grid grid-cols-3 gap-2.5">
                <FormField label={t('plugins:llm.localTemperature', { defaultValue: 'Temperature' })}>
                  <Input
                    value={temperature}
                    onChange={(e) => setTemperature(e.target.value)}
                    inputMode="decimal"
                    className="h-8 font-mono text-xs"
                    disabled={saving}
                  />
                </FormField>
                <FormField label={t('plugins:llm.localTopP', { defaultValue: 'Top-P' })}>
                  <Input
                    value={topP}
                    onChange={(e) => setTopP(e.target.value)}
                    inputMode="decimal"
                    className="h-8 font-mono text-xs"
                    disabled={saving}
                  />
                </FormField>
                <FormField label={t('plugins:llm.localTopK', { defaultValue: 'Top-K' })}>
                  <Input
                    value={topK}
                    onChange={(e) => setTopK(e.target.value)}
                    inputMode="numeric"
                    className="h-8 font-mono text-xs"
                    disabled={saving}
                  />
                </FormField>
              </div>
            </div>
          )}
        </div>
      </div>
    </UnifiedFormDialog>
  )
}
