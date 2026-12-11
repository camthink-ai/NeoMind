import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useErrorHandler } from '@/hooks/useErrorHandler'
import { confirm } from '@/hooks/use-confirm'
import { toast } from '@/hooks/use-toast'
import {
  ArrowLeft,
  ChevronRight,
  Plus,
  RefreshCw,
  Server,
  Loader2,
  TestTube,
  Edit,
  Trash2,
  Eye,
  Download,
  Zap,
  Cpu,
  BrainCircuit,
  Cloud,
  Settings2,
  AlertTriangle,
  Play,
  Power,
} from 'lucide-react'
import { Button } from '@/components/ui/button'
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select'
import { Input } from '@/components/ui/input'
import { Progress } from '@/components/ui/progress'
import { UnifiedFormDialog } from '@/components/dialog/UnifiedFormDialog'
import { RuntimeUpgradeDialog } from '@/components/llm/RuntimeUpgradeDialog'
import { FormField } from '@/components/ui/field'
import { EmptyState, LoadingState } from '@/components/shared'
import { cn } from '@/lib/utils'
import { api, fetchAPI } from '@/lib/api'
import { useStore } from '@/store'
import { settingsSectionTitle } from '@/pages/settings/SettingsRow'
import { UniversalPluginConfigDialog, API_KEY_MASK, type PluginInstance, type UnifiedPluginType } from '@/components/plugins/UniversalPluginConfigDialog'
import { BuiltinModelWizard } from '@/components/llm/BuiltinModelWizard'
import { CloudAiAddDialog, type CloudAiEditTarget } from '@/components/llm/CloudAiAddDialog'
import { LocalLlmConfigDialog } from '@/components/llm/LocalLlmConfigDialog'
import type {
  LlmBackendInstance,
  BackendTypeDefinition,
  BackendTestResult,
  CreateLlmBackendRequest,
  UpdateLlmBackendRequest,
  PluginConfigSchema,
  BackendCapabilities,
  BuiltinLlmStatus,
  GpuOffloadDecision,
} from '@/types'

type View = 'list' | 'detail'

function formatCompactContext(tokens?: number | null): string | null {
  if (!tokens || tokens <= 0) return null
  if (tokens >= 1_000_000) {
    return `${(tokens / 1_000_000).toFixed(tokens % 1_000_000 === 0 ? 0 : 1)}M`
  }
  if (tokens >= 1000) return `${Math.round(tokens / 1000)}K`
  return String(tokens)
}

/** The Cloud AI card's pseudo-type — one card, two protocol paths; the
 *  add/edit dialogs use the concrete protocol type, never this schema. */
function cloudAiCardType(t: (k: string) => string): UnifiedPluginType {
  return {
    id: 'cloudai',
    type: 'llm_backend',
    name: t('plugins:llm.protocol.cloudai.name'),
    description: t('plugins:llm.protocol.cloudai.desc'),
    icon: <Cloud className="h-4 w-4" strokeWidth={1.75} />,
    color: 'border border-border bg-muted text-muted-foreground',
    config_schema: { type: 'object', properties: {} },
    can_add_multiple: true,
    builtin: false,
    requires_api_key: true,
    supports_streaming: true,
    default_model: '',
    default_endpoint: undefined,
  }
}

interface UnifiedLLMBackendsTabProps {
  onCreateBackend: (data: CreateLlmBackendRequest) => Promise<string>
  onUpdateBackend: (id: string, data: UpdateLlmBackendRequest) => Promise<boolean>
  onDeleteBackend: (id: string) => Promise<boolean>
  onTestBackend: (id: string) => Promise<BackendTestResult>
}

// LLM Provider icon and color config (names are internationalized via getLlmProviderInfo)
const NEUTRAL_PROVIDER_ICON_BG = 'border border-border bg-muted text-muted-foreground'

const LLM_PROVIDER_CONFIG: Record<string, {
  icon: React.ReactNode
  iconBg: string
}> = {
  ollama: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  openai: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  anthropic: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  google: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  xai: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  qwen: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  deepseek: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  glm: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  minimax: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  llamacpp: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  cloudai: {
    icon: <Cloud className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
}

/**
 * Get LLM provider info with internationalized name
 */
function getLlmProviderInfo(providerType: string, t: (key: string) => string) {
  const config = LLM_PROVIDER_CONFIG[providerType] || LLM_PROVIDER_CONFIG.ollama
  const i18nKey = `common:llm.providers.${providerType}`

  return {
    name: t(i18nKey),
    icon: config.icon,
    iconBg: config.iconBg,
  }
}

// Protocol-first backend types. The old UI surfaced every vendor as a card
// (openai/qwen/deepseek/glm/xai/minimax/...) — they are all just endpoint +
// key + model. Collapse to four protocol entries; other vendors are reached
// through Cloud AI → OpenAI-compatible (any /v1 endpoint: OpenRouter, Qwen
// dashscope compat, etc.).
const PROTOCOL_TYPE_IDS = ['ollama', 'llamacpp'] as const
// Cloud AI is one card whose protocol paths (OpenAI-compatible / Anthropic)
// are chosen inside it — other vendors ride the OpenAI path via their
// compatible endpoint.
const _CLOUD_AI_PROTOCOLS = ['openai', 'anthropic'] as const

// Built-in bundled LLM (LFM2.5-2.6B) card actions.
type BuiltinAction = 'download' | 'restart' | 'activate' | 'delete' | 'stop'

interface BuiltinStatusInfo {
  text: string
  pillClass: string
  percent: number | null
}

/**
 * Map the backend `GET /api/builtin-llm/status` response to display text +
 * design-token pill color. `downloading` renders a percentage when the server
 * reported a total, otherwise an indeterminate "下载中" label.
 */
function getBuiltinStatusInfo(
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

// Fields to exclude from config schema (managed by the system)
const EXCLUDED_LLM_CONFIG_FIELDS = ['id', 'name', 'backend_type']

/**
 * Convert BackendTypeDefinition to UnifiedPluginType
 */
function toUnifiedPluginType(type: BackendTypeDefinition, t: (key: string) => string): UnifiedPluginType {
  const info = getLlmProviderInfo(type.id, t)

  // Filter out system-managed fields from config schema
  const configSchema = type.config_schema as any
  const filteredSchema: PluginConfigSchema = configSchema
    ? {
        type: 'object' as const,
        properties: Object.fromEntries(
          Object.entries(configSchema.properties || {})
            .filter(([key]) => !EXCLUDED_LLM_CONFIG_FIELDS.includes(key as string))
            .map(([key, prop]) => {
              const typedProp = prop as any
              // Convert x_secret to secret for the form builder
              return [key, {
                ...typedProp,
                secret: typedProp.x_secret || typedProp.secret || false,
              }]
            })
        ) as any,
        required: (configSchema.required || []).filter(
          (field: string) => !EXCLUDED_LLM_CONFIG_FIELDS.includes(field)
        ),
        ui_hints: configSchema.ui_hints || undefined,
      }
    : {
        type: 'object',
        properties: {},
        required: [],
        ui_hints: undefined,
      }

  return {
    id: type.id,
    type: 'llm_backend',
    name: type.name,
    description: type.description,
    icon: info.icon,
    color: info.iconBg,
    config_schema: filteredSchema,
    can_add_multiple: true,
    builtin: false,
    requires_api_key: type.requires_api_key,
    supports_streaming: type.supports_streaming,
    default_model: type.default_model,
    default_endpoint: type.default_endpoint,
  }
}

/**
 * Convert LlmBackendInstance to PluginInstance
 */
function toPluginInstance(instance: LlmBackendInstance, activeId: string | null): PluginInstance {
  return {
    id: instance.id,
    name: instance.name,
    plugin_type: instance.backend_type,
    enabled: true,
    running: instance.id === activeId,
    config: {
      endpoint: instance.endpoint,
      model: instance.model,
      // Note: api_key is not returned by the API for security
      temperature: instance.temperature,
      top_p: instance.top_p,
      top_k: instance.top_k,
      max_tokens: instance.max_tokens,
      // Include capabilities so they can be accessed in the dialog
      capabilities: instance.capabilities,
      // Pass thinking_enabled + thinking_effort so the dialog can read them
      // back in edit mode. Mutated via direct PATCH (not the form Save),
      // mirroring the multimodal override pattern.
      thinking_enabled: instance.thinking_enabled,
      thinking_effort: instance.thinking_effort,
    },
    status: {
      active: instance.id === activeId,
    },
    // Store capabilities at top level for easier access
    capabilities: instance.capabilities,
    // Whether a key is stored on the server (the key itself is never
    // returned) — drives the edit form's "leave blank to keep" hint.
    api_key_configured: instance.api_key_configured,
  }
}

// Builtin-engine ctx presets. 16K is the practical floor for 7-8 GB edge
// boxes: the NG4520 incident box OOM-killed llama-server roughly every
// 1-1.5 h at 32K (10 kills over two days) and settled stable at 16K.
const BUILTIN_CTX_PRESETS = [16384, 32768, 65536, 131072]


export function UnifiedLLMBackendsTab({
  onCreateBackend,
  onUpdateBackend,
  onDeleteBackend,
  onTestBackend,
}: UnifiedLLMBackendsTabProps) {
  const { t } = useTranslation(['plugins', 'common'])
  const { handleError } = useErrorHandler()
  const isAdmin = useStore((s) => s.user?.role === 'admin')
  const [view, setView] = useState<View>('list')
  const [loading, setLoading] = useState(true)
  const [backendTypes, setBackendTypes] = useState<BackendTypeDefinition[]>([])
  const [instances, setInstances] = useState<LlmBackendInstance[]>([])
  const [activeBackendId, setActiveBackendId] = useState<string | null>(null)
  const [selectedType, setSelectedType] = useState<UnifiedPluginType | null>(null)

  // Config dialog state
  const [configDialogOpen, setConfigDialogOpen] = useState(false)
  const [editingInstance, setEditingInstance] = useState<PluginInstance | null>(null)
  const [testResults, setTestResults] = useState<Record<string, { success: boolean; message: string }>>({})
  const [testingId, setTestingId] = useState<string | null>(null)
  const [refreshing, setRefreshing] = useState(false)

  // Built-in LLM card state (polled from /api/builtin-llm/status)
  const [builtinStatus, setBuiltinStatus] = useState<BuiltinLlmStatus | null>(null)
  const [builtinBusyAction, setBuiltinBusyAction] = useState<BuiltinAction | null>(null)
  const builtinBusyActionRef = useRef<BuiltinAction | null>(null)

  // First-run wizard (empty-state strong guidance)
  const [wizardOpen, setWizardOpen] = useState(false)
  const [runtimeDialogOpen, setRuntimeDialogOpen] = useState(false)
  // The card's 切换模型 button opens the wizard straight at the model
  // picker; first-run CTAs (banner / empty state) use the default entry.
  const [wizardStartInPicker, setWizardStartInPicker] = useState(false)
  // Builtin engine-settings dialog (ctx today; port and friends later).
  const [ctxDialogOpen, setCtxDialogOpen] = useState(false)
  const [vlmDialogOpen, setVlmDialogOpen] = useState(false)
  const [vlmDialogInput, setVlmDialogInput] = useState<number | null>(null)
  const [vlmKvInput, setVlmKvInput] = useState<'q8_0' | 'f16'>('q8_0')
  const [vlmDialogSaving, setVlmDialogSaving] = useState(false)
  const [vlmDialogError, setVlmDialogError] = useState<string | null>(null)
  const [ctxDialogInput, setCtxDialogInput] = useState<number | null>(null)
  // Engine knobs exposed alongside ctx (1.2.1): slot count and KV quant.
  const [parallelInput, setParallelInput] = useState<number | 'auto'>('auto')
  const [kvInput, setKvInput] = useState<'q8_0' | 'f16'>('q8_0')
  // Free-form ctx + GPU-layer pin: the restart API accepts any
  // 1024..=1,048,576 ctx and ngl/vlm_ngl=auto|N — the preset Select alone
  // could not express either (256K, 4096, a pin inherited from env, …).
  const [ctxCustomMode, setCtxCustomMode] = useState(false)
  const [ctxCustomText, setCtxCustomText] = useState('')
  const [nglMode, setNglMode] = useState<'auto' | 'custom'>('auto')
  const [nglText, setNglText] = useState('')
  const [vlmCustomMode, setVlmCustomMode] = useState(false)
  const [vlmCustomText, setVlmCustomText] = useState('')
  const [vlmNglMode, setVlmNglMode] = useState<'auto' | 'custom'>('auto')
  const [vlmNglText, setVlmNglText] = useState('')
  const [ctxDialogSaving, setCtxDialogSaving] = useState(false)
  const [ctxDialogError, setCtxDialogError] = useState<string | null>(null)
  const [cloudAddOpen, setCloudAddOpen] = useState(false)
  // Non-null → the add dialog is in edit mode for that instance.
  const [cloudEditTarget, setCloudEditTarget] = useState<CloudAiEditTarget | null>(null)

  useEffect(() => {
    loadData()
  }, [])

  const loadData = async (quiet = false) => {
    // quiet = background refresh (e.g. after wizard activation) — skip the
    // page-level skeleton so the wizard stays mounted and can show 已就绪.
    if (!quiet) setLoading(true)
    try {
      const typesResponse = await fetchAPI<{ types: BackendTypeDefinition[] }>('/llm-backends/types')
      setBackendTypes(typesResponse.types || [])

      const instancesResponse = await fetchAPI<{
        backends: LlmBackendInstance[]
        count: number
        active_id: string | null
      }>('/llm-backends')
      setInstances(instancesResponse.backends || [])
      setActiveBackendId(instancesResponse.active_id || null)
    } catch (error) {
      handleError(error, { operation: 'Load LLM data', showToast: false })
      setBackendTypes([])
      setInstances([])
      setActiveBackendId(null)
    } finally {
      if (!quiet) setLoading(false)
    }
  }

  const getInstancesForType = (typeId: string) => {
    // The built-in instance is managed by its own card (top of the list view);
    // exclude it from the provider card's count/detail so it isn't editable
    // through the normal llamacpp instance flow.
    return instances.filter(i => i.backend_type === typeId && !i.is_builtin)
  }

  // Poll the built-in LLM status while the list view is visible (the builtin
  // card lives there). Stops on unmount / detail view. A failed fetch means
  // the server has no /api/builtin-llm/* endpoints → hide the card.
  useEffect(() => {
    if (view !== 'list') return
    let cancelled = false
    const poll = async () => {
      try {
        const data = await api.getBuiltinLlmStatus()
        if (!cancelled) setBuiltinStatus(data)
      } catch {
        if (!cancelled) setBuiltinStatus(null)
      }
    }
    poll()
    const timer = window.setInterval(poll, 3000)
    return () => {
      cancelled = true
      window.clearInterval(timer)
    }
  }, [view])

  const refreshBuiltinStatus = async () => {
    try {
      setBuiltinStatus(await api.getBuiltinLlmStatus())
    } catch {
      setBuiltinStatus(null)
    }
  }

  const _openTypeDetail = (typeId: string) => {
    const type = backendTypes.find((b) => b.id === typeId)
    if (type) {
      setSelectedType(toUnifiedPluginType(type, t))
      setView('detail')
    }
  }

  const handleBuiltinAction = async (action: BuiltinAction) => {
    if (builtinBusyActionRef.current) return
    if (action === 'delete') {
      const confirmed = await confirm({
        title: t('plugins:llm.builtinDelete', { defaultValue: 'Delete Model' }),
        description: t('plugins:llm.builtinConfirmDelete'),
        confirmText: t('common:delete', { defaultValue: 'Delete' }),
        cancelText: t('common:cancel', { defaultValue: 'Cancel' }),
        variant: 'destructive',
      })
      if (!confirmed) return
    }
    if (action === 'stop') {
      // Non-destructive but disruptive: chats pointed at the builtin model
      // fail while it is off, and it stays off until deliberately started.
      const confirmed = await confirm({
        title: t('plugins:llm.builtinStopConfirmTitle', { defaultValue: 'Stop the builtin engine?' }),
        description: t('plugins:llm.builtinStopConfirmDesc'),
        confirmText: t('plugins:llm.builtinStop', { defaultValue: 'Stop' }),
        cancelText: t('common:cancel', { defaultValue: 'Cancel' }),
      })
      if (!confirmed) return
    }

    builtinBusyActionRef.current = action
    setBuiltinBusyAction(action)
    try {
      let successMsg: string | null = null
      switch (action) {
        case 'download': {
          const res = await api.downloadBuiltinLlm()
          successMsg = res.started
            ? t('plugins:llm.builtinDownloadStarted')
            : t('plugins:llm.builtinDownloadInProgress')
          break
        }
        case 'restart':
          await api.restartBuiltinLlm()
          // The same endpoint doubles as START after a deliberate stop.
          successMsg = builtinStatus?.deliberately_stopped
            ? t('plugins:llm.builtinStarted')
            : t('plugins:llm.builtinRestarted')
          break
        case 'stop':
          await api.stopBuiltinLlm()
          successMsg = t('plugins:llm.builtinStopped')
          break
        case 'activate':
          await api.activateBuiltinLlm()
          successMsg = t('plugins:llm.builtinActivated')
          break
        case 'delete':
          await api.deleteBuiltinLlmModel()
          successMsg = t('plugins:llm.builtinDeleted')
          break
      }
      if (successMsg) toast({ title: successMsg })
      // Refresh the backend list (instance appears/disappears, active flips)
      // and the builtin status after each action.
      await loadData()
      await refreshBuiltinStatus()
      // The chat model picker reads the STORE's llmBackends (10s fetchCache
      // guarded) — after delete/activate the global list/activeId must be
      // invalidated + reloaded too, or the removed model stays selectable.
      const { fetchCache } = await import('@/lib/utils/async')
      fetchCache.invalidate('llmBackends')
      await useStore.getState().loadBackends()
    } catch (error) {
      handleError(error, { operation: 'Builtin LLM action' })
    } finally {
      builtinBusyActionRef.current = null
      setBuiltinBusyAction(null)
    }
  }

  // "添加自己的 API 后端" — the empty-state secondary CTA. `backendTypes` is
  // empty (a rare fallback), so there is no server-provided type to pick from.
  // Construct a generic OpenAI-compatible type inline and open the unified
  // config dialog directly (the backend accepts openai + a custom endpoint).
  const handleAddOwnBackend = () => {
    // "Add your own API backend" = the Cloud AI card (protocol chooser:
    // OpenAI-compatible / Anthropic). Navigate INTO the card view first —
    // same as clicking the card — so the user learns where these backends
    // live and can manage them later — then open the add dialog directly
    // (no lost click: add still takes one press).
    setSelectedType(cloudAiCardType(t))
    setView('detail')
    setCloudEditTarget(null)
    setCloudAddOpen(true)
  }

  // Cloud AI create/edit — backend_type derived from the protocol pick
  // (edit mode: also how the type is switched). The tab keeps its own
  // `instances` state (separate from the store slice), so refresh it after
  // the mutation or the card won't update until the settings dialog is
  // reopened.
  const handleCloudAiSubmit = async (data: CreateLlmBackendRequest, editingId?: string) => {
    if (editingId) {
      const ok = await onUpdateBackend(editingId, data)
      if (!ok) {
        throw new Error(useStore.getState().error || 'Failed to update backend')
      }
    } else {
      await onCreateBackend(data)
    }
    await loadData(true)
  }

  // Handle create instance
  const handleCreate = async (name: string, config: Record<string, unknown>) => {
    const type = selectedType!
    const data: CreateLlmBackendRequest = {
      name,
      backend_type: type.id as any,
      endpoint: config.endpoint as string || type.default_endpoint,
      model: config.model as string,
      api_key: config.api_key as string,
      temperature: config.temperature as number,
      top_p: config.top_p as number,
      top_k: config.top_k as number || 20,  // Default to 20 for faster responses
      capabilities: config.capabilities as BackendCapabilities | undefined,
    }
    return await onCreateBackend(data)
  }

  // Handle update instance
  const handleUpdate = async (id: string, config: Record<string, unknown>) => {
    // api_key: the API never returns it, so the edit form prefills with the
    // API_KEY_MASK sentinel when a key is stored. Both the untouched mask
    // and an empty value mean "keep the existing key" — omit the field so
    // the backend's `if let Some` skips it.
    const apiKeyProvided =
      typeof config.api_key === 'string' &&
      config.api_key.trim() &&
      config.api_key !== API_KEY_MASK
        ? config.api_key
        : undefined
    const data: UpdateLlmBackendRequest = {
      name: config.name as string,
      endpoint: config.endpoint as string,
      model: config.model as string,
      ...(apiKeyProvided ? { api_key: apiKeyProvided } : {}),
      temperature: config.temperature as number,
      top_p: config.top_p as number,
      top_k: config.top_k as number,
      capabilities: config.capabilities as BackendCapabilities | undefined,
    }
    const ok = await onUpdateBackend(id, data)
    if (!ok) {
      throw new Error(useStore.getState().error || 'Failed to update backend')
    }
  }

  // Handle delete instance
  const handleDelete = async (id: string) => {
    // Find instance name for confirmation
    const instance = instances.find(i => i.id === id)
    const instanceName = instance?.name || instance?.model || id

    // Confirm deletion using project's confirm dialog
    const confirmed = await confirm({
      title: t('plugins:llm.deleteBackend', { defaultValue: 'Delete Backend' }),
      description: t('plugins:llm.confirmDelete', { name: instanceName, defaultValue: `Are you sure you want to delete "${instanceName}"? This action cannot be undone.` }),
      confirmText: t('common:delete', { defaultValue: 'Delete' }),
      cancelText: t('common:cancel', { defaultValue: 'Cancel' }),
      variant: 'destructive',
    })
    if (!confirmed) return

    const success = await onDeleteBackend(id)
    if (success) {
      // Update local state immediately
      setInstances(prev => prev.filter(i => i.id !== id))
      // Clear test result
      setTestResults(prev => {
        const next = { ...prev }
        delete next[id]
        return next
      })
    }
  }

  const refreshDetail = async () => {
    setRefreshing(true)
    try {
      await loadData(true)
    } finally {
      setRefreshing(false)
    }
  }

  // Handle test connection
  const handleTest = async (id: string): Promise<{ success: boolean; message?: string; error?: string; latency_ms?: number }> => {
    setTestingId(id)
    try {
      const result = await onTestBackend(id)
      const message = result.success
        ? `${t('plugins:llm.latency')}: ${result.latency_ms?.toFixed(0) || '0'}ms`
        : (result.error || 'Failed')

      setTestResults(prev => ({
        ...prev,
        [id]: { success: result.success, message },
      }))
      return result
    } finally {
      setTestingId(prev => (prev === id ? null : prev))
    }
  }

  if (loading) {
    return <LoadingState variant="page" text={t('common:loading')} />
  }

  // ========== LIST VIEW ==========
  if (view === 'list') {
    // Built-in bundled LLM card (top of the list, above the provider grid).
    const builtinInstance = instances.find(i => i.is_builtin)
    const builtinIsActive = !!builtinInstance && builtinInstance.id === activeBackendId
    // Context sizes read as buckets, not ledger numbers: "128K" beats
    // "131,072" at a glance in a card this dense.
    const fmtCtx = (n: number | null | undefined) =>
      n == null ? '—' : n >= 1024 ? `${Math.round(n / 1024)}K` : String(n)
    // GPU offload facts of the last spawn: a compact "GPU 8/34" rides the
    // engine row (hidden when no flag was passed); the decision's why
    // (pin / budget arithmetic / skip reason) rides the row's hover title.
    const gpuSeg = (g?: GpuOffloadDecision | null) =>
      g && g.ngl != null
        ? ` · GPU ${g.ngl}${g.total_layers != null ? `/${g.total_layers}` : ''}`
        : ''
    const gpuTitle = (g?: GpuOffloadDecision | null) =>
      g ? `${g.note}${g.free_mib != null ? ` — free ${g.free_mib} MiB` : ''}` : undefined
    const BUILTIN_MODEL_NAMES: Record<string, string> = {
      'minicpm5-2b': 'MiniCPM5-2B',
      'lfm25-2.6b': 'LFM2.5-2.6B',
      'qwen3.5-4b': 'Qwen3.5-4B',
      'gemma4-e2b': 'Gemma4-E2B',
    }
    // Prefer the registry-provided name; the map is the fallback for older
    // backends that don't return model_name.
    const installedModelName = builtinStatus?.model_name
      ? builtinStatus.model_name
      : builtinStatus?.model_id
        ? (BUILTIN_MODEL_NAMES[builtinStatus.model_id] ?? builtinStatus.model_id)
        : null
    const builtinInfo = builtinStatus ? getBuiltinStatusInfo(builtinStatus, t) : null
    const builtinCard = builtinStatus && builtinInfo ? (
      <div className="mb-4 rounded-xl border border-border bg-card p-4 space-y-3">
          {/* ── Top Row: Identity + Primary Actions (eliminates heavy bottom toolbar) */}
          <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
            <div className="flex min-w-0 items-center gap-3">
              <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-lg border border-border bg-muted text-muted-foreground">
                <BrainCircuit className="h-4 w-4" strokeWidth={1.75} />
              </div>
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-2">
                  <h3 className="truncate text-sm font-semibold text-foreground">
                    {installedModelName ?? t('plugins:llm.builtinTitle')}
                  </h3>
                  {builtinStatus.installed && builtinStatus.server_state !== 'downloading' ? (
                    <span className="inline-flex shrink-0 items-center gap-1.5 rounded border border-border bg-muted px-2 py-0.5 text-[11px] font-medium text-foreground">
                      <span
                        className={cn(
                          'h-1.5 w-1.5 rounded-full',
                          builtinStatus.server_state === 'running'
                            ? 'bg-success'
                            : builtinStatus.deliberately_stopped
                              ? 'bg-warning'
                              : 'bg-muted-foreground',
                        )}
                      />
                      <span>
                        {builtinStatus.server_state === 'running'
                          ? (builtinIsActive ? t('plugins:llm.active') : t('plugins:llm.companionRunning'))
                          : builtinStatus.deliberately_stopped
                            ? t('plugins:llm.builtinStopped')
                            : t('plugins:llm.companionStopped')}
                      </span>
                    </span>
                  ) : (
                    <span
                      className={cn(
                        'inline-flex h-5 shrink-0 items-center gap-1 rounded px-2 text-[11px] font-medium',
                        builtinInfo.pillClass,
                      )}
                    >
                      {builtinInfo.text}
                    </span>
                  )}
                </div>
                <p className="mt-0.5 truncate text-xs text-muted-foreground">
                  {t('plugins:llm.builtinDesc')}
                </p>
              </div>
            </div>

            {/* Inline Actions — Admin only */}
            {isAdmin && builtinStatus.server_state !== 'downloading' && (
              <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                {!builtinStatus.installed ? (
                  <Button
                    size="sm"
                    onClick={() => {
                      setWizardStartInPicker(true)
                      setWizardOpen(true)
                    }}
                    disabled={!!builtinBusyAction}
                  >
                    <Download className="mr-1.5 h-3.5 w-3.5" />
                    {t('plugins:llm.builtinDownload')}
                  </Button>
                ) : (
                  <>
                    <Button
                      size="sm"
                      variant="outline"
                      onClick={() => {
                        setWizardStartInPicker(true)
                        setWizardOpen(true)
                      }}
                      disabled={!!builtinBusyAction}
                    >
                      {t('plugins:llm.switchModel')}
                    </Button>
                    {builtinStatus.deliberately_stopped ? (
                      <Button
                        size="sm"
                        onClick={() => handleBuiltinAction('restart')}
                        disabled={!!builtinBusyAction}
                      >
                        {builtinBusyAction === 'restart'
                          ? <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />
                          : <Play className="mr-1.5 h-3.5 w-3.5" />}
                        {t('plugins:llm.builtinStart')}
                      </Button>
                    ) : (
                      <Button
                        size="sm"
                        variant="outline"
                        onClick={() => handleBuiltinAction('stop')}
                        disabled={!!builtinBusyAction || builtinStatus.server_state !== 'running'}
                      >
                        {builtinBusyAction === 'stop'
                          ? <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />
                          : <Power className="mr-1.5 h-3.5 w-3.5" />}
                        {t('plugins:llm.builtinStop')}
                      </Button>
                    )}
                    {!builtinIsActive && (
                      <Button
                        size="sm"
                        onClick={() => handleBuiltinAction('activate')}
                        disabled={!!builtinBusyAction || builtinStatus.server_state !== 'running'}
                      >
                        {builtinBusyAction === 'activate'
                          ? <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />
                          : <Zap className="mr-1.5 h-3.5 w-3.5" />}
                        {t('plugins:llm.builtinActivate')}
                      </Button>
                    )}
                    <Button
                      size="icon-sm"
                      variant="ghost"
                      title={t('plugins:llm.builtinDelete')}
                      aria-label={t('plugins:llm.builtinDelete')}
                      className="text-muted-foreground hover:bg-error-light hover:text-error"
                      onClick={() => handleBuiltinAction('delete')}
                      disabled={!!builtinBusyAction}
                    >
                      {builtinBusyAction === 'delete'
                        ? <Loader2 className="h-3.5 w-3.5 animate-spin" />
                        : <Trash2 className="h-3.5 w-3.5" />}
                    </Button>
                  </>
                )}
              </div>
            )}
          </div>

          {/* Alerts / Download Progress */}
          {builtinStatus.server_state === 'downloading' && (
            <div className="space-y-1.5 rounded-lg border border-border bg-muted-20 p-3">
              <Progress value={builtinInfo.percent ?? 0} className="h-1.5" />
              <p className="text-xs text-muted-foreground">{builtinInfo.text}</p>
            </div>
          )}
          {builtinStatus.server_state === 'error' && builtinStatus.error && (
            <div className="flex items-start gap-2 rounded-lg border border-error bg-error-light px-3 py-2 text-error">
              <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
              <span className="min-w-0 flex-1 text-xs leading-snug break-words [overflow-wrap:anywhere]" title={builtinStatus.error}>
                {t('plugins:llm.builtinEngineError', { message: builtinStatus.error })}
              </span>
            </div>
          )}
          {builtinStatus.installed && builtinStatus.memory_ok === false && (
            <div className="flex items-start gap-2 rounded-lg border border-warning bg-warning-light px-3 py-2 text-warning">
              <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
              <span className="text-xs leading-snug">
                {t('plugins:llm.builtinMemLowInstalled', {
                  min: (() => {
                    const minMb = builtinStatus.min_ram_mb ?? 0
                    return minMb >= 1024 && minMb % 1024 === 0
                      ? (minMb / 1024).toFixed(0)
                      : (minMb / 1024).toFixed(1)
                  })(),
                  avail: ((builtinStatus.available_ram_mb ?? 0) / 1024).toFixed(1),
                })}
              </span>
            </div>
          )}

          {/* ── Compact Metadata Strip: subtle inline chips for Engine / Vision / Runtime */}
          {((builtinStatus.installed && builtinStatus.server_state !== 'downloading') || builtinStatus.runtime) && (
            <div className="flex flex-wrap items-center gap-2 border-t border-glass-border pt-2.5 text-xs">
              {builtinStatus.installed && builtinStatus.server_state !== 'downloading' && (
                <button
                  type="button"
                  disabled={!isAdmin || !!builtinBusyAction}
                  title={`${t('plugins:llm.builtinEngineSettings')} · ${gpuTitle(builtinStatus.gpu_offload) ?? ''}`}
                  onClick={() => {
                    if (!isAdmin) return
                    const cur = builtinStatus.ctx_override ?? builtinStatus.ctx ?? builtinStatus.default_ctx ?? 32768
                    const presets = BUILTIN_CTX_PRESETS
                    const onPreset = presets.includes(cur)
                    setCtxCustomMode(!onPreset)
                    setCtxCustomText(onPreset ? '' : String(cur))
                    setCtxDialogInput(onPreset ? cur : null)
                    const gpu = builtinStatus.gpu_offload
                    const gpuPinned = gpu?.ngl != null && (gpu.note ?? '').includes('pinned')
                    setNglMode(gpuPinned ? 'custom' : 'auto')
                    setNglText(gpuPinned ? String(gpu!.ngl) : '')
                    setParallelInput(builtinStatus.parallel == null ? 'auto' : (builtinStatus.parallel as number))
                    setKvInput(builtinStatus.kv_cache === 'f16' ? 'f16' : 'q8_0')
                    setCtxDialogOpen(true)
                  }}
                  className="inline-flex h-7 min-h-0 max-w-full items-center gap-1.5 rounded-lg border border-border bg-muted-20 px-2.5 text-muted-foreground transition-colors hover:bg-muted-30 hover:text-foreground disabled:cursor-default disabled:opacity-75 disabled:hover:bg-muted-20 disabled:hover:text-muted-foreground"
                >
                  <span className="font-medium text-foreground">{t('plugins:llm.builtinMainEngine')}</span>
                  <span className="truncate font-mono text-[11px]">
                    ctx {fmtCtx(builtinStatus.ctx ?? builtinStatus.default_ctx)}
                    {builtinStatus.kv_cache && ` · ${builtinStatus.kv_cache}`}
                    {gpuSeg(builtinStatus.gpu_offload)}
                  </span>
                  {isAdmin && <Settings2 className="h-3 w-3 shrink-0 opacity-65" />}
                </button>
              )}

              {builtinStatus.installed && builtinStatus.server_state !== 'downloading' && builtinStatus.companion && (
                <button
                  type="button"
                  disabled={!isAdmin}
                  title={`${t('plugins:llm.companionSettings')} · ${builtinStatus.companion.name}`}
                  onClick={() => {
                    if (!isAdmin) return
                    const cur = builtinStatus.companion?.ctx ?? 32768
                    const onPreset = BUILTIN_CTX_PRESETS.includes(cur)
                    setVlmCustomMode(!onPreset)
                    setVlmCustomText(onPreset ? '' : String(cur))
                    setVlmDialogInput(onPreset ? cur : null)
                    const gpu = builtinStatus.companion?.gpu_offload
                    const gpuPinned = gpu?.ngl != null && (gpu.note ?? '').includes('pinned')
                    setVlmNglMode(gpuPinned ? 'custom' : 'auto')
                    setVlmNglText(gpuPinned ? String(gpu!.ngl) : '')
                    setVlmKvInput('q8_0')
                    setVlmDialogOpen(true)
                  }}
                  className="inline-flex h-7 min-h-0 max-w-full items-center gap-1.5 rounded-lg border border-border bg-muted-20 px-2.5 text-muted-foreground transition-colors hover:bg-muted-30 hover:text-foreground disabled:cursor-default disabled:opacity-75 disabled:hover:bg-muted-20 disabled:hover:text-muted-foreground"
                >
                  <span
                    className={cn(
                      'h-1.5 w-1.5 shrink-0 rounded-full',
                      builtinStatus.companion.running ? 'bg-success' : 'bg-muted-foreground',
                    )}
                  />
                  <span className="font-medium text-foreground">{t('plugins:llm.companionLabel')}</span>
                  <span className="max-w-[140px] truncate font-mono text-[11px]">
                    {builtinStatus.companion.name}
                  </span>
                  {isAdmin && <Settings2 className="h-3 w-3 shrink-0 opacity-65" />}
                </button>
              )}

              {builtinStatus.runtime && (
                <button
                  type="button"
                  disabled={!isAdmin}
                  title={builtinStatus.runtime.active.path ?? t('plugins:llm.runtimeSettings')}
                  onClick={() => {
                    if (!isAdmin) return
                    setRuntimeDialogOpen(true)
                  }}
                  className="inline-flex h-7 min-h-0 max-w-full items-center gap-1.5 rounded-lg border border-border bg-muted-20 px-2.5 text-muted-foreground transition-colors hover:bg-muted-30 hover:text-foreground disabled:cursor-default disabled:opacity-75 disabled:hover:bg-muted-20 disabled:hover:text-muted-foreground"
                >
                  <span className="font-medium text-foreground">{t('plugins:llm.runtimeLabel')}</span>
                  <span className="truncate font-mono text-[11px]">
                    {(builtinStatus.runtime.override_variant ?? builtinStatus.runtime.detected_variant).toUpperCase()} · {builtinStatus.runtime.active.tag}
                  </span>
                  {builtinStatus.runtime.upgrading ? (
                    <Loader2 className="h-3 w-3 shrink-0 animate-spin" />
                  ) : isAdmin && builtinStatus.runtime.update_available ? (
                    <span className="rounded-full bg-primary px-1.5 py-0.5 text-[10px] font-medium leading-none text-primary-foreground">
                      {t('plugins:llm.runtimeUpdateBadge')}
                    </span>
                  ) : isAdmin ? (
                    <Settings2 className="h-3 w-3 shrink-0 opacity-65" />
                  ) : null}
                </button>
              )}
            </div>
          )}
      </div>
    ) : null

    // Runtime upgrade dialog (opened from the runtime row / its badge).
    const runtimeDialogElement = (
      <RuntimeUpgradeDialog
        open={runtimeDialogOpen}
        onClose={() => setRuntimeDialogOpen(false)}
        runtime={builtinStatus?.runtime ?? null}
        onChanged={() => { void refreshBuiltinStatus() }}
      />
    )

    // First-run wizard. Mounted in the list view so it survives the
    // empty-state ↔ provider-grid branch switch (a quiet reload after
    // activation may finally populate backendTypes). open={false} hides it.


    const wizardElement = (
      <BuiltinModelWizard
        open={wizardOpen}
        onOpenChange={setWizardOpen}
        startInPicker={wizardStartInPicker}
        hasActiveBackend={!!activeBackendId && !builtinIsActive}
        isBuiltinActive={builtinIsActive}
        onActivated={() => {
          // Activation may have created/updated the builtin instance and
          // flipped the active id — refresh the slice-backed lists quietly
          // (no loading skeleton) so the wizard stays mounted for 已就绪.
          loadData(true)
          refreshBuiltinStatus()
        }}
      />
    )

    // Empty state when no backend types are available — strong guidance:
    // primary CTA opens the first-run wizard for the built-in model, secondary
    // CTA lets the user wire up their own OpenAI-compatible API backend.
    if (backendTypes.length === 0) {
      return (
        <>
          {/* No builtinCard here — the CTA buttons below already pitch the
              built-in model; stacking both was the duplicate CTA users saw. */}
          <EmptyState
            title={t('plugins:llm.noBackends')}
            description={t('plugins:llm.noBackendsDesc')}
          />
          {isAdmin && (
            <div className="mt-2 flex flex-col items-center gap-3">
              <Button size="lg" onClick={() => {
                setWizardStartInPicker(false)
                setWizardOpen(true)
              }}>
                <Download className="mr-2 h-4 w-4" />
                {t('plugins:llm.emptyStateDownloadBuiltin')}
              </Button>
              <Button variant="secondary" onClick={handleAddOwnBackend}>
                <Server className="mr-2 h-4 w-4" />
                {t('plugins:llm.emptyStateAddOwnBackend')}
              </Button>
            </div>
          )}
        {wizardElement}
        {runtimeDialogElement}
        {/* This branch returns early — the shared dialogs below must be
            duplicated here, or "Add your own API backend" sets state for a
            dialog that is never mounted (click does nothing). */}
        <CloudAiAddDialog
          open={cloudAddOpen}
          onOpenChange={(open) => {
            setCloudAddOpen(open)
            if (!open) setCloudEditTarget(null)
          }}
          onSubmit={handleCloudAiSubmit}
          editing={cloudEditTarget}
        />
        </>
      )
    }

    return (
      <>
        {/* While the first-run banner below is pitching the built-in model,
            don't also render the builtin card — that duplication (two
            download CTAs on one screen) is what fresh users saw. Once
            installed, the banner disappears and the card takes over as the
            persistent status/management surface. */}
        {!(builtinStatus && !builtinStatus.installed && instances.length === 0) && builtinCard}

        {/* First-run guidance (non-empty type grid): no backend configured AND
            the built-in model not yet installed → prominent CTA into the
            first-run wizard (spec §7). Deliberately a banner, not an auto-open,
            to avoid surprising the user. Gated on builtinStatus being present
            so servers without the /api/builtin-llm endpoints never show it. */}
        {isAdmin && instances.length === 0 && builtinStatus && !builtinStatus.installed && (
          <div className="mb-4 rounded-xl border border-border bg-card p-5">
            <div className="flex flex-col items-start gap-4 sm:flex-row sm:items-center">
              <div className="flex h-12 w-12 shrink-0 items-center justify-center rounded-xl border border-border bg-muted text-muted-foreground">
                <Cpu className="h-5 w-5" />
              </div>
              <div className="min-w-0 flex-1">
                <h3 className="text-base font-semibold text-foreground">
                  {t('plugins:llm.firstRunBannerTitle')}
                </h3>
                <p className="mt-1 text-sm text-muted-foreground leading-relaxed">
                  {t('plugins:llm.firstRunBannerDesc')}
                </p>
              </div>
              <div className="flex flex-wrap items-center gap-2 shrink-0">
                <Button onClick={() => {
                  setWizardStartInPicker(false)
                  setWizardOpen(true)
                }}>
                  <Download className="mr-2 h-4 w-4" />
                  {t('plugins:llm.emptyStateDownloadBuiltin')}
                </Button>
                <Button variant="secondary" onClick={handleAddOwnBackend}>
                  <Server className="mr-2 h-4 w-4" />
                  {t('plugins:llm.emptyStateAddOwnBackend')}
                </Button>
              </div>
            </div>
          </div>
        )}

        {/* Provider Cards Grid — protocol-first: Ollama / llama.cpp / Cloud AI
            (OpenAI-compatible, Anthropic). All other vendors ride the
            OpenAI-compatible path via their endpoint. */}
        <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-2 lg:grid-cols-3 pb-8">
          {PROTOCOL_TYPE_IDS.map((pid) => {
            const type = backendTypes.find((b) => b.id === pid)
            if (!type) return null
            const typeInstances = getInstancesForType(type.id)
            const info = getLlmProviderInfo(type.id, t)
            // Protocol label overrides the raw vendor name (Cloud AI buckets).
            const protocolName = t(`plugins:llm.protocol.${type.id}.name`, { defaultValue: info.name })
            const protocolDesc = t(`plugins:llm.protocol.${type.id}.desc`, { defaultValue: type.description })
            const hasActive = typeInstances.some(i => i.id === activeBackendId)
            const hasInstances = typeInstances.length > 0
            const statusLabel = hasActive
              ? t('plugins:llm.running')
              : hasInstances
                ? t('plugins:llm.configured')
                : t('plugins:llm.notConfigured')

            const activate = () => {
              setSelectedType(toUnifiedPluginType(type, t))
              setView('detail')
            }

            return (
              <div
                key={pid}
                role="button"
                tabIndex={0}
                onClick={activate}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' || e.key === ' ') {
                    e.preventDefault()
                    activate()
                  }
                }}
                className="flex flex-col justify-between rounded-xl border border-border bg-card transition-colors hover:bg-muted-30 cursor-pointer"
              >
                <div className="p-4">
                  <div className="flex items-start gap-3">
                    <div className={cn('flex h-10 w-10 shrink-0 items-center justify-center rounded-lg', info.iconBg)}>
                      {info.icon}
                    </div>
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center justify-between gap-2">
                        <span className="truncate text-sm font-medium text-foreground">{protocolName}</span>
                        <span className="inline-flex shrink-0 items-center gap-1.5 text-xs text-muted-foreground">
                          <span
                            className={cn(
                              'h-1.5 w-1.5 rounded-full',
                              hasActive ? 'bg-success' : 'bg-muted-foreground',
                            )}
                          />
                          <span>{statusLabel}</span>
                        </span>
                      </div>
                      <p className="mt-1 line-clamp-2 text-xs leading-relaxed text-muted-foreground">
                        {protocolDesc}
                      </p>
                    </div>
                  </div>
                </div>

                <div className="flex h-11 items-center justify-between gap-2 border-t border-border px-4">
                  <span className="truncate text-xs text-muted-foreground">
                    {t('plugins:llm.instancesCount', { count: typeInstances.length })}
                  </span>
                  <span className="inline-flex shrink-0 items-center gap-1 text-xs font-medium text-foreground">
                    <span>{t('plugins:llm.manage')}</span>
                    <ChevronRight className="h-3.5 w-3.5 text-muted-foreground" />
                  </span>
                </div>
              </div>
            )
          })}

          {/* Cloud AI — one card; the add dialog picks the protocol path. */}
          {(() => {
            const cloudInstances = instances.filter(
              i => !i.is_builtin && i.backend_type !== 'ollama' && i.backend_type !== 'llamacpp'
            )
            const hasActive = cloudInstances.some(i => i.id === activeBackendId)
            const hasInstances = cloudInstances.length > 0
            const statusLabel = hasActive
              ? t('plugins:llm.running')
              : hasInstances
                ? t('plugins:llm.configured')
                : t('plugins:llm.notConfigured')

            const activate = () => {
              setSelectedType(cloudAiCardType(t))
              setView('detail')
            }

            return (
              <div
                role="button"
                tabIndex={0}
                onClick={activate}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' || e.key === ' ') {
                    e.preventDefault()
                    activate()
                  }
                }}
                className="flex flex-col justify-between rounded-xl border border-border bg-card transition-colors hover:bg-muted-30 cursor-pointer"
              >
                <div className="p-4">
                  <div className="flex items-start gap-3">
                    <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-lg border border-border bg-muted text-muted-foreground">
                      <Cloud className="h-4 w-4" strokeWidth={1.75} />
                    </div>
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center justify-between gap-2">
                        <span className="truncate text-sm font-medium text-foreground">
                          {t('plugins:llm.protocol.cloudai.name')}
                        </span>
                        <span className="inline-flex shrink-0 items-center gap-1.5 text-xs text-muted-foreground">
                          <span
                            className={cn(
                              'h-1.5 w-1.5 rounded-full',
                              hasActive ? 'bg-success' : 'bg-muted-foreground',
                            )}
                          />
                          <span>{statusLabel}</span>
                        </span>
                      </div>
                      <p className="mt-1 line-clamp-2 text-xs leading-relaxed text-muted-foreground">
                        {t('plugins:llm.protocol.cloudai.desc')}
                      </p>
                    </div>
                  </div>
                </div>

                <div className="flex h-11 items-center justify-between gap-2 border-t border-border px-4">
                  <span className="truncate text-xs text-muted-foreground">
                    {t('plugins:llm.instancesCount', { count: cloudInstances.length })}
                  </span>
                  <span className="inline-flex shrink-0 items-center gap-1 text-xs font-medium text-foreground">
                    <span>{t('plugins:llm.manage')}</span>
                    <ChevronRight className="h-3.5 w-3.5 text-muted-foreground" />
                  </span>
                </div>
              </div>
            )
          })()}
        </div>
          {/* Builtin engine settings (ctx) */}
        <UnifiedFormDialog
          open={ctxDialogOpen}
          onOpenChange={(o) => { setCtxDialogOpen(o); if (!o) setCtxDialogError(null) }}
          title={t('plugins:llm.builtinEngineSettings')}
          icon={<BrainCircuit className="h-5 w-5 text-muted-foreground" />}
          className="z-[110]"
          isSubmitting={ctxDialogSaving}
          onSubmit={async () => {
            // Preset pick or free-form value — both funnel through the same
            // backend validation range (1024..=1M).
            const v = ctxCustomMode ? Number(ctxCustomText) : ctxDialogInput
            if (v == null || !Number.isFinite(v) || v < 1024 || v > 1_048_576) {
              setCtxDialogError(t('plugins:llm.builtinCtxInvalid'))
              return
            }
            if (nglMode === 'custom') {
              const pin = Number(nglText)
              if (nglText.trim() === '' || !Number.isInteger(pin) || pin < 0 || pin > 65_535) {
                setCtxDialogError(t('plugins:llm.builtinNglInvalid'))
                return
              }
            }
            const ngl: number | 'auto' = nglMode === 'custom' ? Number(nglText) : 'auto'
            setCtxDialogSaving(true)
            setCtxDialogError(null)
            try {
              await api.restartBuiltinLlm({ ctx: v, parallel: parallelInput, kv: kvInput, ngl })
              toast({ title: t('plugins:llm.builtinEngineApplied') })
              setCtxDialogOpen(false)
              await refreshBuiltinStatus()
              await loadData(true)
              // The builtin instance's max_context changed — the chat header
              // (Context X/Y) reads the STORE's llmBackends, which is also
              // 10s-fetchCache guarded. Invalidate + reload or the display
              // stays stale until a window-focus refetch.
              const { fetchCache } = await import('@/lib/utils/async')
              fetchCache.invalidate('llmBackends')
              await useStore.getState().loadBackends()
            } catch (e) {
              setCtxDialogError(e instanceof Error ? e.message : String(e))
            } finally {
              setCtxDialogSaving(false)
            }
          }}
          submitLabel={t('plugins:llm.builtinCtxApply')}
          submitDisabled={ctxDialogSaving}
          submitError={ctxDialogError ?? undefined}
          footerPrefix={
            // Reset lives in the footer, left of Apply (operator muscle
            // memory); resets all three engine knobs to product defaults.
            builtinStatus != null &&
            (builtinStatus.ctx_override != null ||
              builtinStatus.parallel == null ||
              builtinStatus.parallel !== 1 ||
              builtinStatus.kv_cache === 'f16') ? (
              <Button
                size="sm"
                variant="ghost"
                type="button"
                disabled={ctxDialogSaving}
                onClick={async () => {
                  setCtxDialogSaving(true)
                  try {
                    await api.restartBuiltinLlm({
                      ctx: builtinStatus.default_ctx!,
                      parallel: 1,
                      kv: 'q8_0',
                      ngl: 'auto',
                    })
                    toast({ title: t('plugins:llm.builtinCtxReset') })
                    setCtxDialogOpen(false)
                    setCtxDialogInput(null)
                    await refreshBuiltinStatus()
                    await loadData(true)
                    const { fetchCache } = await import('@/lib/utils/async')
                    fetchCache.invalidate('llmBackends')
                    await useStore.getState().loadBackends()
                  } catch (e) {
                    setCtxDialogError(e instanceof Error ? e.message : String(e))
                  } finally {
                    setCtxDialogSaving(false)
                  }
                }}
              >
                {t('plugins:llm.builtinCtxResetBtn')}
              </Button>
            ) : undefined
          }
        >
          <div className="space-y-4">
            <FormField label={t('plugins:llm.builtinCtx')} helpText={t('plugins:llm.builtinCtxHelp')}>
              <Select
                value={ctxCustomMode ? 'custom' : String(ctxDialogInput ?? '')}
                onValueChange={(v) => {
                  if (v === 'custom') {
                    // Seed the input with the current value so switching to
                    // custom mode never starts from a blank.
                    if (ctxCustomText === '') setCtxCustomText(String(ctxDialogInput ?? ''))
                    setCtxCustomMode(true)
                  } else {
                    setCtxCustomMode(false)
                    setCtxDialogInput(Number(v))
                  }
                }}
              >
                <SelectTrigger className="w-full font-mono">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {BUILTIN_CTX_PRESETS.map((n) => {
                    const def = builtinStatus?.default_ctx ?? 32768
                    return (
                      <SelectItem key={n} value={String(n)}>
                        {(n / 1024).toFixed(0)}K{n === def ? ` · ${t('plugins:llm.builtinCtxDefault')}` : ''}
                      </SelectItem>
                    )
                  })}
                  <SelectItem value="custom">
                    {ctxCustomMode && ctxCustomText
                      ? `${t('plugins:llm.builtinCtxCustom')} · ${(Number(ctxCustomText) / 1024).toFixed(1)}K`
                      : t('plugins:llm.builtinCtxCustom')}
                  </SelectItem>
                </SelectContent>
              </Select>
              {ctxCustomMode && (
                <Input
                  type="number"
                  min={1024}
                  max={1_048_576}
                  step={1024}
                  value={ctxCustomText}
                  onChange={(e) => setCtxCustomText(e.target.value)}
                  className="mt-2 font-mono"
                  placeholder="1024 – 1048576"
                />
              )}
            </FormField>
            <FormField label={t('plugins:llm.builtinParallel')} helpText={t('plugins:llm.builtinParallelHelp')}>
              <Select
                value={String(parallelInput)}
                onValueChange={(v) => setParallelInput(v === 'auto' ? 'auto' : Number(v))}
              >
                <SelectTrigger className="w-full font-mono">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="auto">{t('plugins:llm.builtinParallelAuto')}</SelectItem>
                  {[1, 2, 4].map((n) => (
                    <SelectItem key={n} value={String(n)}>{String(n)}</SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FormField>
            <FormField label={t('plugins:llm.builtinKv')} helpText={t('plugins:llm.builtinKvHelp')}>
              <Select value={kvInput} onValueChange={(v) => setKvInput(v as 'q8_0' | 'f16')}>
                <SelectTrigger className="w-full font-mono">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="q8_0">q8_0</SelectItem>
                  <SelectItem value="f16">f16</SelectItem>
                </SelectContent>
              </Select>
            </FormField>
            <FormField label={t('plugins:llm.builtinNgl')} helpText={t('plugins:llm.builtinNglHelp')}>
              <Select
                value={nglMode}
                onValueChange={(v) => {
                  const mode = v as 'auto' | 'custom'
                  setNglMode(mode)
                  if (mode === 'custom' && nglText === '' && builtinStatus?.gpu_offload?.ngl != null) {
                    setNglText(String(builtinStatus.gpu_offload.ngl))
                  }
                }}
              >
                <SelectTrigger className="w-full font-mono">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="auto">{t('plugins:llm.builtinNglAuto')}</SelectItem>
                  <SelectItem value="custom">{t('plugins:llm.builtinNglCustom')}</SelectItem>
                </SelectContent>
              </Select>
              {nglMode === 'custom' && (
                <Input
                  type="number"
                  min={0}
                  max={65_535}
                  value={nglText}
                  onChange={(e) => setNglText(e.target.value)}
                  className="mt-2 font-mono"
                  placeholder="0 – 65535"
                />
              )}
            </FormField>
          </div>
        </UnifiedFormDialog>

        {/* Companion engine settings — same dialog pattern as the main
            engine settings above (ctx presets + KV). */}
        <UnifiedFormDialog
          open={vlmDialogOpen}
          onOpenChange={(o) => { setVlmDialogOpen(o); if (!o) setVlmDialogError(null) }}
          title={t('plugins:llm.companionSettings')}
          icon={<Eye className="h-5 w-5 text-muted-foreground" />}
          className="z-[110]"
          isSubmitting={vlmDialogSaving}
          onSubmit={async () => {
            const v = vlmCustomMode ? Number(vlmCustomText) : vlmDialogInput
            if (v == null || !Number.isFinite(v) || v < 1024 || v > 1_048_576) {
              setVlmDialogError(t('plugins:llm.builtinCtxInvalid'))
              return
            }
            if (vlmNglMode === 'custom') {
              const pin = Number(vlmNglText)
              if (vlmNglText.trim() === '' || !Number.isInteger(pin) || pin < 0 || pin > 65_535) {
                setVlmDialogError(t('plugins:llm.builtinNglInvalid'))
                return
              }
            }
            const vlmNgll: number | 'auto' = vlmNglMode === 'custom' ? Number(vlmNglText) : 'auto'
            setVlmDialogSaving(true)
            setVlmDialogError(null)
            try {
              await api.restartBuiltinLlm({ vlm_ctx: v, vlm_kv: vlmKvInput, vlm_ngl: vlmNgll })
              toast({ title: t('plugins:llm.builtinEngineApplied') })
              setVlmDialogOpen(false)
              await refreshBuiltinStatus()
            } catch (e) {
              setVlmDialogError(e instanceof Error ? e.message : String(e))
            } finally {
              setVlmDialogSaving(false)
            }
          }}
          submitLabel={t('plugins:llm.companionApply')}
          submitDisabled={vlmDialogSaving}
          submitError={vlmDialogError ?? undefined}
        >
          <div className="space-y-4">
            <FormField label={t('plugins:llm.builtinCtx')} helpText={t('plugins:llm.builtinCtxHelp')}>
              <Select
                value={vlmCustomMode ? 'custom' : String(vlmDialogInput ?? '')}
                onValueChange={(v) => {
                  if (v === 'custom') {
                    if (vlmCustomText === '') setVlmCustomText(String(vlmDialogInput ?? ''))
                    setVlmCustomMode(true)
                  } else {
                    setVlmCustomMode(false)
                    setVlmDialogInput(Number(v))
                  }
                }}
              >
                <SelectTrigger className="w-full font-mono">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {BUILTIN_CTX_PRESETS.map((n) => (
                    <SelectItem key={n} value={String(n)}>
                      {(n / 1024).toFixed(0)}K
                    </SelectItem>
                  ))}
                  <SelectItem value="custom">
                    {vlmCustomMode && vlmCustomText
                      ? `${t('plugins:llm.builtinCtxCustom')} · ${(Number(vlmCustomText) / 1024).toFixed(1)}K`
                      : t('plugins:llm.builtinCtxCustom')}
                  </SelectItem>
                </SelectContent>
              </Select>
              {vlmCustomMode && (
                <Input
                  type="number"
                  min={1024}
                  max={1_048_576}
                  step={1024}
                  value={vlmCustomText}
                  onChange={(e) => setVlmCustomText(e.target.value)}
                  className="mt-2 font-mono"
                  placeholder="1024 – 1048576"
                />
              )}
            </FormField>
            <FormField label={t('plugins:llm.builtinKv')} helpText={t('plugins:llm.builtinKvHelp')}>
              <Select value={vlmKvInput} onValueChange={(v) => setVlmKvInput(v as 'q8_0' | 'f16')}>
                <SelectTrigger className="w-full font-mono">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="q8_0">q8_0</SelectItem>
                  <SelectItem value="f16">f16</SelectItem>
                </SelectContent>
              </Select>
            </FormField>
            <FormField label={t('plugins:llm.builtinNgl')} helpText={t('plugins:llm.builtinNglHelp')}>
              <Select
                value={vlmNglMode}
                onValueChange={(v) => {
                  const mode = v as 'auto' | 'custom'
                  setVlmNglMode(mode)
                  if (mode === 'custom' && vlmNglText === '' && builtinStatus?.companion?.gpu_offload?.ngl != null) {
                    setVlmNglText(String(builtinStatus.companion.gpu_offload.ngl))
                  }
                }}
              >
                <SelectTrigger className="w-full font-mono">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="auto">{t('plugins:llm.builtinNglAuto')}</SelectItem>
                  <SelectItem value="custom">{t('plugins:llm.builtinNglCustom')}</SelectItem>
                </SelectContent>
              </Select>
              {vlmNglMode === 'custom' && (
                <Input
                  type="number"
                  min={0}
                  max={65_535}
                  value={vlmNglText}
                  onChange={(e) => setVlmNglText(e.target.value)}
                  className="mt-2 font-mono"
                  placeholder="0 – 65535"
                />
              )}
            </FormField>
          </div>
        </UnifiedFormDialog>

        {wizardElement}
        {runtimeDialogElement}
      </>
    )
  }

  // ========== DETAIL VIEW ==========
  if (view === 'detail' && selectedType) {
    const typeId = selectedType.id || 'ollama'
    // Cloud AI groups both protocol paths (OpenAI-compatible + Anthropic).
    const isCloudAi = typeId === 'cloudai'
    // Include legacy vendor-typed instances too (qwen/deepseek/glm/xai/…
    // created before the protocol-first refactor) — they are all cloud
    // endpoints and their cards no longer exist.
    const typeInstances = isCloudAi
      ? instances.filter(i => !i.is_builtin && i.backend_type !== 'ollama' && i.backend_type !== 'llamacpp')
      : getInstancesForType(typeId)
    const info = getLlmProviderInfo(typeId, t)
    // 'cloudai' is a synthetic type — its display name/icon come from the
    // card the user clicked, not from the per-vendor i18n key.
    const displayName = isCloudAi ? selectedType.name : info.name
    const displayIcon = isCloudAi ? selectedType.icon : info.icon
    const displayIconBg = isCloudAi ? NEUTRAL_PROVIDER_ICON_BG : info.iconBg
    // Editing inside Cloud AI needs the concrete protocol type (its config
    // schema + per-type dialog behavior) — the synthetic 'cloudai' type has
    // no schema. Resolve from the instance's backend_type; also covers
    // legacy vendor instances.
    const dialogPluginType = (() => {
      if (!isCloudAi || !editingInstance) return selectedType
      const concrete = backendTypes.find(b => b.id === editingInstance.plugin_type)
      return concrete ? toUnifiedPluginType(concrete, t) : selectedType
    })()
    const pluginInstances = typeInstances.map(i => toPluginInstance(i, activeBackendId))

    return (
      <div className="space-y-6 pb-8">
        {/* Compact navigation & identity header */}
        <div className="space-y-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <button
              type="button"
              onClick={() => setView('list')}
              className="inline-flex items-center gap-1.5 text-xs font-medium text-muted-foreground transition-colors hover:text-foreground"
            >
              <ArrowLeft className="h-3.5 w-3.5" />
              <span>{t('plugins:llm.back')}</span>
            </button>

            <div className="flex items-center gap-2">
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={refreshing}
                onClick={refreshDetail}
              >
                <RefreshCw className={cn('mr-1.5 h-3.5 w-3.5', refreshing && 'animate-spin')} />
                <span>{t('plugins:llm.refresh')}</span>
              </Button>
              {isAdmin && (
                <Button
                  type="button"
                  size="sm"
                  onClick={() => {
                    setEditingInstance(null)
                    if (isCloudAi) {
                      setCloudAddOpen(true)
                    } else {
                      setConfigDialogOpen(true)
                    }
                  }}
                >
                  <Plus className="mr-1.5 h-3.5 w-3.5" />
                  <span>{t('plugins:llm.addInstance')}</span>
                </Button>
              )}
            </div>
          </div>

          <div className="flex items-center gap-3">
            <div className={cn('flex h-10 w-10 shrink-0 items-center justify-center rounded-lg', displayIconBg)}>
              {displayIcon}
            </div>
            <div className="min-w-0 flex-1">
              <h3 className="text-base font-semibold text-foreground">
                {displayName}
              </h3>
              {selectedType.description && (
                <p className="mt-0.5 text-xs text-muted-foreground">
                  {selectedType.description}
                </p>
              )}
            </div>
          </div>
        </div>

        {/* Instances grouped list */}
        <section>
          <h3 className={settingsSectionTitle}>
            {t('plugins:llm.instances')} ({pluginInstances.length})
          </h3>

          <div className="rounded-xl border border-border bg-card divide-y divide-border">
            {pluginInstances.length === 0 ? (
              <div className="py-10 px-4">
                {isAdmin ? (
                  <EmptyState
                    icon="device"
                    title={t('plugins:llm.noInstanceYet', { name: displayName })}
                    description={t('plugins:llm.configureToStart', { name: displayName })}
                    action={{
                      label: t('plugins:llm.addInstance2', { name: displayName }),
                      icon: <Plus className="h-4 w-4" />,
                      onClick: () => {
                        setEditingInstance(null)
                        if (isCloudAi) {
                          setCloudAddOpen(true)
                        } else {
                          setConfigDialogOpen(true)
                        }
                      },
                    }}
                  />
                ) : (
                  <EmptyState
                    title={t('plugins:llm.noInstanceYet', { name: displayName })}
                    description={t('plugins:llm.configureToStart', { name: displayName })}
                  />
                )}
              </div>
            ) : (
              pluginInstances.map((instance) => {
                const isActive = instance.id === activeBackendId
                const testResult = testResults[instance.id]
                const protocolLabel = t(`plugins:llm.protocol.${instance.plugin_type}.name`, {
                  defaultValue: getLlmProviderInfo(instance.plugin_type, t).name,
                })
                const caps = instance.capabilities as BackendCapabilities | undefined
                const ctxLabel = formatCompactContext(caps?.max_context)

                return (
                  <div key={instance.id} className="px-4 py-3.5 sm:px-5 space-y-2.5">
                    <div className="flex items-start justify-between gap-3">
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-2 min-w-0">
                          <span className="truncate text-sm font-medium text-foreground">
                            {instance.name}
                          </span>
                          {isCloudAi && (
                            <span className="shrink-0 rounded border border-border bg-background px-1.5 py-0.5 text-[11px] leading-none text-muted-foreground">
                              {protocolLabel}
                            </span>
                          )}
                          {isActive && (
                            <span className="inline-flex shrink-0 items-center gap-1 rounded border border-border bg-muted px-1.5 py-0.5 text-[11px] leading-none text-foreground">
                              <span className="h-1.5 w-1.5 rounded-full bg-success" />
                              <span>{t('plugins:llm.active')}</span>
                            </span>
                          )}
                        </div>

                        <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-0.5 font-mono text-xs text-muted-foreground min-w-0">
                          <span className="truncate text-foreground" title={String(instance.config?.model || '-')}>
                            {(instance.config?.model as string) || '-'}
                          </span>
                          {instance.config?.endpoint != null && String(instance.config.endpoint).trim() !== '' && (
                            <>
                              <span aria-hidden="true">·</span>
                              <span className="truncate" title={String(instance.config.endpoint)}>
                                {String(instance.config.endpoint)}
                              </span>
                            </>
                          )}
                        </div>

                        {caps && (ctxLabel || caps.supports_multimodal || caps.supports_thinking || caps.supports_tools) && (
                          <div className="mt-2 flex flex-wrap items-center gap-1.5 text-[11px]">
                            {ctxLabel && (
                              <span className="rounded border border-border bg-muted px-1.5 py-0.5 font-mono font-medium leading-none text-foreground">
                                {ctxLabel}
                              </span>
                            )}
                            {caps.supports_multimodal && (
                              <span className="rounded bg-muted px-1.5 py-0.5 leading-none text-muted-foreground">
                                {t('plugins:llm.cloudCapVision', { defaultValue: 'Vision' })}
                              </span>
                            )}
                            {caps.supports_thinking && (
                              <span className="rounded bg-muted px-1.5 py-0.5 leading-none text-muted-foreground">
                                {t('plugins:llm.cloudCapThinking', { defaultValue: 'Thinking' })}
                              </span>
                            )}
                            {caps.supports_tools && (
                              <span className="rounded bg-muted px-1.5 py-0.5 leading-none text-muted-foreground">
                                {t('plugins:llm.cloudCapTools', { defaultValue: 'Tools' })}
                              </span>
                            )}
                          </div>
                        )}
                      </div>

                      {isAdmin && (
                        <div className="flex shrink-0 items-center gap-1">
                          <Button
                            type="button"
                            variant="ghost"
                            size="icon"
                            className="h-8 w-8 sm:h-8 sm:w-8"
                            disabled={testingId === instance.id}
                            aria-label={t('plugins:testConnection')}
                            title={t('plugins:testConnection')}
                            onClick={() => handleTest(instance.id)}
                          >
                            {testingId === instance.id ? (
                              <Loader2 className="h-4 w-4 animate-spin" />
                            ) : (
                              <TestTube className="h-4 w-4" />
                            )}
                          </Button>
                          <Button
                            type="button"
                            variant="ghost"
                            size="icon"
                            className="h-8 w-8 sm:h-8 sm:w-8"
                            aria-label={t('plugins:edit')}
                            title={t('plugins:edit')}
                            onClick={() => {
                              if (isCloudAi) {
                                setCloudEditTarget({
                                  id: instance.id,
                                  name: instance.name,
                                  backend_type: instance.plugin_type,
                                  endpoint: String(instance.config?.endpoint ?? ''),
                                  model: String(instance.config?.model ?? ''),
                                  api_key_configured: !!(instance as { api_key_configured?: boolean }).api_key_configured,
                                })
                                setCloudAddOpen(true)
                              } else {
                                setEditingInstance(instance)
                                setConfigDialogOpen(true)
                              }
                            }}
                          >
                            <Edit className="h-4 w-4" />
                          </Button>
                          <Button
                            type="button"
                            variant="ghost"
                            size="icon"
                            className="h-8 w-8 sm:h-8 sm:w-8 text-error hover:bg-error-light hover:text-error"
                            aria-label={t('plugins:delete')}
                            title={t('plugins:delete')}
                            onClick={() => handleDelete(instance.id)}
                          >
                            <Trash2 className="h-4 w-4" />
                          </Button>
                        </div>
                      )}
                    </div>

                    {testResult && (
                      <div
                        title={testResult.message}
                        className={cn(
                          'min-w-0 max-h-28 overflow-y-auto rounded-lg border px-3 py-2 text-xs leading-relaxed whitespace-pre-wrap break-words [overflow-wrap:anywhere]',
                          testResult.success
                            ? 'border-border bg-muted text-foreground'
                            : 'border-error-light bg-error-light text-error',
                        )}
                      >
                        {testResult.message}
                      </div>
                    )}
                  </div>
                )
              })
            )}
          </div>
        </section>

        {/* Unified Config Dialog */}

        <CloudAiAddDialog
          open={cloudAddOpen}
          onOpenChange={(open) => {
            setCloudAddOpen(open)
            if (!open) setCloudEditTarget(null)
          }}
          onSubmit={handleCloudAiSubmit}
          editing={cloudEditTarget}
        />
        {(selectedType?.id === 'ollama' || selectedType?.id === 'llamacpp') ? (
          <LocalLlmConfigDialog
            open={configDialogOpen}
            onOpenChange={(open) => {
              setConfigDialogOpen(open)
              if (!open) {
                setEditingInstance(null)
                setTestResults({})
              }
            }}
            backendType={selectedType.id as 'ollama' | 'llamacpp'}
            editingInstance={editingInstance}
            onCreate={handleCreate}
            onUpdate={handleUpdate}
            onRefresh={async () => {
              await loadData()
            }}
          />
        ) : (
          <UniversalPluginConfigDialog
            open={configDialogOpen}
            onOpenChange={(open) => {
              setConfigDialogOpen(open)
              if (!open) {
                setEditingInstance(null)
                setTestResults({})
              }
            }}
            pluginType={dialogPluginType}
            instances={pluginInstances}
            editingInstance={editingInstance}
            onCreate={handleCreate}
            onUpdate={handleUpdate}
            onDelete={handleDelete}
            onTest={handleTest}
            onRefresh={loadData}
            testResults={testResults}
            setTestResults={setTestResults}
          />
        )}
      </div>
    )
  }

  return null
}
