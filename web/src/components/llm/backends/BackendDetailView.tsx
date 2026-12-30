import type { Dispatch, SetStateAction } from 'react'
import { useTranslation } from 'react-i18next'
import {
  ArrowLeft,
  Edit,
  Loader2,
  Plus,
  RefreshCw,
  Settings2,
  TestTube,
  Trash2,
} from 'lucide-react'
import { Button } from '@/components/ui/button'
import { EmptyState } from '@/components/shared'
import { cn } from '@/lib/utils'
import { settingsSectionTitle } from '@/pages/settings/SettingsRow'
import {
  UniversalPluginConfigDialog,
  type PluginInstance,
  type UnifiedPluginType,
} from '@/components/plugins/UniversalPluginConfigDialog'
import { CloudAiAddDialog, type CloudAiEditTarget } from '@/components/llm/CloudAiAddDialog'
import { LocalLlmConfigDialog } from '@/components/llm/LocalLlmConfigDialog'
import type {
  BackendCapabilities,
  BackendTypeDefinition,
  CreateLlmBackendRequest,
  LlmBackendInstance,
} from '@/types'
import { getLlmProviderInfo, toPluginInstance, toUnifiedPluginType } from './providerConfig'
import {
  formatCompactContext,
  NEUTRAL_PROVIDER_ICON_BG,
  type TestResultEntry,
} from './types'

interface BackendDetailViewProps {
  selectedType: UnifiedPluginType
  backendTypes: BackendTypeDefinition[]
  instances: LlmBackendInstance[]
  activeBackendId: string | null
  isAdmin: boolean
  refreshing: boolean
  testingId: string | null
  testResults: Record<string, TestResultEntry>
  setTestResults: Dispatch<SetStateAction<Record<string, TestResultEntry>>>
  configDialogOpen: boolean
  setConfigDialogOpen: (open: boolean) => void
  editingInstance: PluginInstance | null
  setEditingInstance: (instance: PluginInstance | null) => void
  cloudAddOpen: boolean
  setCloudAddOpen: (open: boolean) => void
  cloudEditTarget: CloudAiEditTarget | null
  setCloudEditTarget: (target: CloudAiEditTarget | null) => void
  getInstancesForType: (typeId: string) => LlmBackendInstance[]
  onBack: () => void
  onRefresh: () => void
  onReloadData: (quiet?: boolean) => Promise<void>
  onCloudAiSubmit: (data: CreateLlmBackendRequest, editingId?: string) => Promise<void>
  onCreate: (name: string, config: Record<string, unknown>) => Promise<string>
  onUpdate: (id: string, config: Record<string, unknown>) => Promise<void>
  onDelete: (id: string) => Promise<void>
  onTest: (
    id: string
  ) => Promise<{ success: boolean; message?: string; error?: string; latency_ms?: number }>
  onOpenDecisionSettings?: (instance: LlmBackendInstance) => void
}

export function BackendDetailView({
  selectedType,
  backendTypes,
  instances,
  activeBackendId,
  isAdmin,
  refreshing,
  testingId,
  testResults,
  setTestResults,
  configDialogOpen,
  setConfigDialogOpen,
  editingInstance,
  setEditingInstance,
  cloudAddOpen,
  setCloudAddOpen,
  cloudEditTarget,
  setCloudEditTarget,
  getInstancesForType,
  onBack,
  onRefresh,
  onReloadData,
  onCloudAiSubmit,
  onCreate,
  onUpdate,
  onDelete,
  onTest,
  onOpenDecisionSettings,
}: BackendDetailViewProps) {
  const { t } = useTranslation(['plugins', 'common'])

  const typeId = selectedType.id || 'ollama'
  const isCloudAi = typeId === 'cloudai'
  const typeInstances = isCloudAi
    ? instances.filter(
        (i) => !i.is_builtin && i.backend_type !== 'ollama' && i.backend_type !== 'llamacpp'
      )
    : getInstancesForType(typeId)
  const info = getLlmProviderInfo(typeId, t)
  const displayName = isCloudAi ? selectedType.name : info.name
  const displayIcon = isCloudAi ? selectedType.icon : info.icon
  const displayIconBg = isCloudAi ? NEUTRAL_PROVIDER_ICON_BG : info.iconBg

  const dialogPluginType = (() => {
    if (!isCloudAi || !editingInstance) return selectedType
    const concrete = backendTypes.find((b) => b.id === editingInstance.plugin_type)
    return concrete ? toUnifiedPluginType(concrete, t) : selectedType
  })()

  const pluginInstances = typeInstances.map((i) => toPluginInstance(i, activeBackendId))

  const openAddDialog = () => {
    setEditingInstance(null)
    if (isCloudAi) {
      setCloudAddOpen(true)
    } else {
      setConfigDialogOpen(true)
    }
  }

  return (
    <div className="space-y-6 pb-8">
      {/* Compact navigation & identity header */}
      <div className="space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <button
            type="button"
            onClick={onBack}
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
              onClick={onRefresh}
            >
              <RefreshCw className={cn('mr-1.5 h-3.5 w-3.5', refreshing && 'animate-spin')} />
              <span>{t('plugins:llm.refresh')}</span>
            </Button>
            {isAdmin && (
              <Button type="button" size="sm" onClick={openAddDialog}>
                <Plus className="mr-1.5 h-3.5 w-3.5" />
                <span>{t('plugins:llm.addInstance')}</span>
              </Button>
            )}
          </div>
        </div>

        <div className="flex items-center gap-3">
          <div
            className={cn(
              'flex h-10 w-10 shrink-0 items-center justify-center rounded-lg',
              displayIconBg
            )}
          >
            {displayIcon}
          </div>
          <div className="min-w-0 flex-1">
            <h3 className="text-base font-semibold text-foreground">{displayName}</h3>
            {selectedType.description && (
              <p className="mt-0.5 text-xs text-muted-foreground">{selectedType.description}</p>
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
                    onClick: openAddDialog,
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
              const isDecisionOnly =
                instance.role === 'decision' || Boolean(caps?.decision?.decision_only)
              const supportsDecision = Boolean(caps?.decision)
              const ctxLabel = formatCompactContext(caps?.max_context)

              return (
                <div key={instance.id} className="px-4 py-3.5 sm:px-5 space-y-2.5">
                  <div className="flex items-start justify-between gap-3">
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2 min-w-0">
                        <span className="truncate text-sm font-medium text-foreground">
                          {instance.name}
                        </span>
                        {isDecisionOnly && (
                          <span className="shrink-0 rounded border border-border bg-muted px-1.5 py-0.5 text-[11px] leading-none text-foreground">
                            {t('plugins:llm.roleDecisionOnly', { defaultValue: 'Decision only' })}
                          </span>
                        )}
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
                        <span
                          className="truncate text-foreground"
                          title={String(instance.config?.model || '-')}
                        >
                          {(instance.config?.model as string) || '-'}
                        </span>
                        {instance.config?.endpoint != null &&
                          String(instance.config.endpoint).trim() !== '' && (
                            <>
                              <span aria-hidden="true">·</span>
                              <span
                                className="truncate"
                                title={String(instance.config.endpoint)}
                              >
                                {String(instance.config.endpoint)}
                              </span>
                            </>
                          )}
                      </div>

                      {caps &&
                        (ctxLabel ||
                          caps.supports_multimodal ||
                          caps.supports_thinking ||
                          caps.supports_tools ||
                          supportsDecision) && (
                          <div className="mt-2 flex flex-wrap items-center gap-1.5 text-[11px]">
                            {ctxLabel && (
                              <span className="rounded border border-border bg-muted px-1.5 py-0.5 font-mono font-medium leading-none text-foreground">
                                {ctxLabel}
                              </span>
                            )}
                            {supportsDecision && (
                              <span
                                className="rounded bg-muted px-1.5 py-0.5 leading-none text-muted-foreground"
                                title={caps.decision?.primitives?.join(', ') || undefined}
                              >
                                {t('plugins:llm.cloudCapDecision', { defaultValue: 'Decision' })}
                              </span>
                            )}
                            {supportsDecision &&
                              caps.decision?.primitives &&
                              caps.decision.primitives.some(
                                (p) => p !== 'noul' && p !== 'choice' && p !== 'score',
                              ) && (
                                <span className="rounded bg-muted px-1.5 py-0.5 font-mono leading-none text-muted-foreground">
                                  {caps.decision.primitives
                                    .filter((p) => p !== 'noul' && p !== 'choice' && p !== 'score')
                                    .join(' · ')}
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
                        {supportsDecision && onOpenDecisionSettings && (
                          <Button
                            type="button"
                            variant="ghost"
                            size="icon"
                            className="h-8 w-8 sm:h-8 sm:w-8"
                            data-testid={`decision-settings-${instance.id}`}
                            aria-label={t('plugins:llm.decisionCompanionSettings')}
                            title={t('plugins:llm.decisionCompanionSettings')}
                            onClick={() => {
                              const raw = typeInstances.find((i) => i.id === instance.id)
                              if (raw) onOpenDecisionSettings(raw)
                            }}
                          >
                            <Settings2 className="h-4 w-4" />
                          </Button>
                        )}
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon"
                          className="h-8 w-8 sm:h-8 sm:w-8"
                          disabled={testingId === instance.id}
                          aria-label={t('plugins:testConnection')}
                          title={t('plugins:testConnection')}
                          onClick={() => onTest(instance.id)}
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
                                api_key_configured: Boolean(
                                  (instance as { api_key_configured?: boolean }).api_key_configured
                                ),
                                max_context:
                                  typeof caps?.max_context === 'number' && caps.max_context > 0
                                    ? caps.max_context
                                    : undefined,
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
                          onClick={() => onDelete(instance.id)}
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
                          : 'border-error-light bg-error-light text-error'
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

      <CloudAiAddDialog
        open={cloudAddOpen}
        onOpenChange={(open) => {
          setCloudAddOpen(open)
          if (!open) setCloudEditTarget(null)
        }}
        onSubmit={onCloudAiSubmit}
        editing={cloudEditTarget}
      />

      {selectedType?.id === 'ollama' || selectedType?.id === 'llamacpp' ? (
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
          onCreate={onCreate}
          onUpdate={onUpdate}
          onRefresh={async () => {
            await onReloadData()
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
          onCreate={onCreate}
          onUpdate={onUpdate}
          onDelete={onDelete}
          onTest={onTest}
          onRefresh={() => onReloadData()}
          testResults={testResults}
          setTestResults={setTestResults}
        />
      )}
    </div>
  )
}
