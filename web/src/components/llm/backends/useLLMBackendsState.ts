import { useCallback, useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useErrorHandler } from '@/hooks/useErrorHandler'
import { confirm } from '@/hooks/use-confirm'
import { toast } from '@/hooks/use-toast'
import { api, fetchAPI } from '@/lib/api'
import { useStore } from '@/store'
import { API_KEY_MASK, type PluginInstance, type UnifiedPluginType } from '@/components/plugins/UniversalPluginConfigDialog'
import type { CloudAiEditTarget } from '@/components/llm/CloudAiAddDialog'
import type {
  BackendCapabilities,
  BackendTypeDefinition,
  BuiltinLlmStatus,
  CreateLlmBackendRequest,
  LlmBackendInstance,
  LlmBackendType,
  SystemOneStatsResponse,
  UpdateLlmBackendRequest,
} from '@/types'
import { cloudAiCardType } from './providerConfig'
import type {
  BackendsView,
  BuiltinAction,
  TestResultEntry,
  UnifiedLLMBackendsTabProps,
} from './types'

export function useLLMBackendsState({
  onCreateBackend,
  onUpdateBackend,
  onDeleteBackend,
  onTestBackend,
}: UnifiedLLMBackendsTabProps) {
  const { t } = useTranslation(['plugins', 'common'])
  const { handleError } = useErrorHandler()
  const handleErrorRef = useRef(handleError)
  handleErrorRef.current = handleError

  const isAdmin = useStore((s) => s.user?.role === 'admin')
  const [view, setView] = useState<BackendsView>('list')
  const [loading, setLoading] = useState(true)
  const [backendTypes, setBackendTypes] = useState<BackendTypeDefinition[]>([])
  const [instances, setInstances] = useState<LlmBackendInstance[]>([])
  const [activeBackendId, setActiveBackendId] = useState<string | null>(null)
  const [selectedType, setSelectedType] = useState<UnifiedPluginType | null>(null)

  const [configDialogOpen, setConfigDialogOpen] = useState(false)
  const [editingInstance, setEditingInstance] = useState<PluginInstance | null>(null)
  const [testResults, setTestResults] = useState<Record<string, TestResultEntry>>({})
  const [testingId, setTestingId] = useState<string | null>(null)
  const [refreshing, setRefreshing] = useState(false)

  const [builtinStatus, setBuiltinStatus] = useState<BuiltinLlmStatus | null>(null)
  const [systemOneStats, setSystemOneStats] = useState<SystemOneStatsResponse | null>(null)
  const [builtinBusyAction, setBuiltinBusyAction] = useState<BuiltinAction | null>(null)
  const builtinBusyActionRef = useRef<BuiltinAction | null>(null)

  const [wizardOpen, setWizardOpen] = useState(false)
  const [runtimeDialogOpen, setRuntimeDialogOpen] = useState(false)
  const [wizardStartInPicker, setWizardStartInPicker] = useState(false)
  const [ctxDialogOpen, setCtxDialogOpen] = useState(false)
  const [vlmDialogOpen, setVlmDialogOpen] = useState(false)
  const [decisionDialogOpen, setDecisionDialogOpen] = useState(false)
  const [cloudAddOpen, setCloudAddOpen] = useState(false)
  const [cloudEditTarget, setCloudEditTarget] = useState<CloudAiEditTarget | null>(null)

  const loadData = useCallback(async (quiet = false) => {
    // quiet = background refresh (e.g. after wizard activation) — skip the
    // page-level skeleton so the wizard stays mounted and can show ready state.
    if (!quiet) setLoading(true)
    try {
      const typesResponse = await fetchAPI<{ types: BackendTypeDefinition[] }>('/llm-backends/types')
      setBackendTypes(typesResponse.types || [])

      const instancesResponse = await fetchAPI<{
        backends: LlmBackendInstance[]
        count: number
        active_id: string | null
      }>('/llm-backends?include_decision=true')
      setInstances(instancesResponse.backends || [])
      setActiveBackendId(instancesResponse.active_id || null)
    } catch (error) {
      handleErrorRef.current(error, { operation: 'Load LLM data', showToast: false })
      setBackendTypes([])
      setInstances([])
      setActiveBackendId(null)
    } finally {
      if (!quiet) setLoading(false)
    }
  }, [])

  useEffect(() => {
    void loadData()
  }, [loadData])

  // Poll the built-in LLM status (and System One gateway state) while the list view is visible.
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
      if (typeof api.getSystemOneStats === 'function') {
        try {
          const stats = await api.getSystemOneStats()
          if (!cancelled) setSystemOneStats(stats)
        } catch {
          // Optional endpoint on older servers — ignore silently.
        }
      }
    }
    void poll()
    const timer = window.setInterval(() => void poll(), 3000)
    return () => {
      cancelled = true
      window.clearInterval(timer)
    }
  }, [view])

  const refreshBuiltinStatus = useCallback(async () => {
    try {
      setBuiltinStatus(await api.getBuiltinLlmStatus())
    } catch {
      setBuiltinStatus(null)
    }
    if (typeof api.getSystemOneStats === 'function') {
      try {
        setSystemOneStats(await api.getSystemOneStats())
      } catch {
        setSystemOneStats(null)
      }
    }
  }, [])

  const getInstancesForType = useCallback(
    (typeId: string) =>
      // Exclude the built-in instance from normal provider card counts/detail.
      instances.filter((i) => i.backend_type === typeId && !i.is_builtin),
    [instances]
  )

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
      await loadData()
      await refreshBuiltinStatus()
      const { fetchCache } = await import('@/lib/utils/async')
      fetchCache.invalidate('llmBackends')
      await useStore.getState().loadBackends()
    } catch (error) {
      handleErrorRef.current(error, { operation: 'Builtin LLM action' })
    } finally {
      builtinBusyActionRef.current = null
      setBuiltinBusyAction(null)
    }
  }

  const handleAddOwnBackend = () => {
    setSelectedType(cloudAiCardType(t))
    setView('detail')
    setCloudEditTarget(null)
    setCloudAddOpen(true)
  }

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

  const handleCreate = async (name: string, config: Record<string, unknown>) => {
    const type = selectedType!
    const data: CreateLlmBackendRequest = {
      name,
      backend_type: type.id as LlmBackendType,
      endpoint: (config.endpoint as string) || type.default_endpoint,
      model: config.model as string,
      api_key: config.api_key as string,
      temperature: config.temperature as number,
      top_p: config.top_p as number,
      top_k: (config.top_k as number) || 20,
      capabilities: config.capabilities as BackendCapabilities | undefined,
    }
    return await onCreateBackend(data)
  }

  const handleUpdate = async (id: string, config: Record<string, unknown>) => {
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

  const handleDelete = async (id: string) => {
    const instance = instances.find((i) => i.id === id)
    const instanceName = instance?.name || instance?.model || id

    const confirmed = await confirm({
      title: t('plugins:llm.deleteBackend', { defaultValue: 'Delete Backend' }),
      description: t('plugins:llm.confirmDelete', {
        name: instanceName,
        defaultValue: `Are you sure you want to delete "${instanceName}"? This action cannot be undone.`,
      }),
      confirmText: t('common:delete', { defaultValue: 'Delete' }),
      cancelText: t('common:cancel', { defaultValue: 'Cancel' }),
      variant: 'destructive',
    })
    if (!confirmed) return

    const success = await onDeleteBackend(id)
    if (success) {
      setInstances((prev) => prev.filter((i) => i.id !== id))
      setTestResults((prev) => {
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

  const handleTest = async (
    id: string
  ): Promise<{ success: boolean; message?: string; error?: string; latency_ms?: number }> => {
    setTestingId(id)
    try {
      const result = await onTestBackend(id)
      const message = result.success
        ? `${t('plugins:llm.latency')}: ${result.latency_ms?.toFixed(0) || '0'}ms`
        : result.error || 'Failed'

      setTestResults((prev) => ({
        ...prev,
        [id]: { success: result.success, message },
      }))
      if (result.success) {
        void loadData(true)
      }
      return result
    } finally {
      setTestingId((prev) => (prev === id ? null : prev))
    }
  }

  return {
    isAdmin,
    view,
    setView,
    loading,
    backendTypes,
    instances,
    activeBackendId,
    selectedType,
    setSelectedType,
    configDialogOpen,
    setConfigDialogOpen,
    editingInstance,
    setEditingInstance,
    testResults,
    setTestResults,
    testingId,
    refreshing,
    builtinStatus,
    systemOneStats,
    builtinBusyAction,
    wizardOpen,
    setWizardOpen,
    runtimeDialogOpen,
    setRuntimeDialogOpen,
    wizardStartInPicker,
    setWizardStartInPicker,
    ctxDialogOpen,
    setCtxDialogOpen,
    vlmDialogOpen,
    setVlmDialogOpen,
    decisionDialogOpen,
    setDecisionDialogOpen,
    cloudAddOpen,
    setCloudAddOpen,
    cloudEditTarget,
    setCloudEditTarget,
    loadData,
    refreshBuiltinStatus,
    getInstancesForType,
    handleBuiltinAction,
    handleAddOwnBackend,
    handleCloudAiSubmit,
    handleCreate,
    handleUpdate,
    handleDelete,
    refreshDetail,
    handleTest,
  }
}
