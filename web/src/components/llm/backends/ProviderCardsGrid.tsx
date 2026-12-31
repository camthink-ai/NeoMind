import { useTranslation } from 'react-i18next'
import { ChevronRight, Cloud, Download, Server } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { EmptyState } from '@/components/shared'
import { cn } from '@/lib/utils'
import type { UnifiedPluginType } from '@/components/plugins/UniversalPluginConfigDialog'
import type { BackendTypeDefinition, BuiltinLlmStatus, LlmBackendInstance } from '@/types'
import { cloudAiCardType, getLlmProviderInfo, toUnifiedPluginType } from './providerConfig'
import { PROTOCOL_TYPE_IDS } from './types'

interface EmptyBackendsStateProps {
  isAdmin: boolean
  onDownloadBuiltin: () => void
  onAddOwnBackend: () => void
}

export function EmptyBackendsState({
  isAdmin,
  onDownloadBuiltin,
  onAddOwnBackend,
}: EmptyBackendsStateProps) {
  const { t } = useTranslation(['plugins'])
  return (
    <>
      <EmptyState
        title={t('plugins:llm.noBackends')}
        description={t('plugins:llm.noBackendsDesc')}
      />
      {isAdmin && (
        <div className="mt-4 flex flex-col items-stretch justify-center gap-2.5 sm:flex-row sm:flex-wrap sm:items-center">
          <Button
            type="button"
            size="sm"
            onClick={onDownloadBuiltin}
            className="h-auto min-h-11 max-w-full whitespace-normal py-2 text-center leading-snug sm:whitespace-nowrap sm:py-0"
          >
            <Download className="mr-1.5 h-3.5 w-3.5 shrink-0" />
            <span>{t('plugins:llm.emptyStateDownloadBuiltin')}</span>
          </Button>
          <Button
            type="button"
            size="sm"
            variant="outline"
            onClick={onAddOwnBackend}
            className="h-auto min-h-11 max-w-full whitespace-normal py-2 text-center leading-snug sm:whitespace-nowrap sm:py-0"
          >
            <Server className="mr-1.5 h-3.5 w-3.5 shrink-0" />
            <span>{t('plugins:llm.emptyStateAddOwnBackend')}</span>
          </Button>
        </div>
      )}
    </>
  )
}

interface ProviderCardsGridProps {
  backendTypes: BackendTypeDefinition[]
  instances: LlmBackendInstance[]
  activeBackendId: string | null
  builtinStatus: BuiltinLlmStatus | null
  isAdmin: boolean
  getInstancesForType: (typeId: string) => LlmBackendInstance[]
  onSelectType: (type: UnifiedPluginType) => void
  onDownloadBuiltin: () => void
  onAddOwnBackend: () => void
}

export function ProviderCardsGrid({
  backendTypes,
  instances,
  activeBackendId,
  builtinStatus,
  isAdmin,
  getInstancesForType,
  onSelectType,
  onDownloadBuiltin,
  onAddOwnBackend,
}: ProviderCardsGridProps) {
  const { t } = useTranslation(['plugins', 'common'])

  const cloudInstances = instances.filter(
    (i) => !i.is_builtin && i.backend_type !== 'ollama' && i.backend_type !== 'llamacpp'
  )
  const cloudHasActive = cloudInstances.some((i) => i.id === activeBackendId)
  const cloudHasInstances = cloudInstances.length > 0
  const cloudStatusLabel = cloudHasActive
    ? t('plugins:llm.running')
    : cloudHasInstances
      ? t('plugins:llm.configured')
      : t('plugins:llm.notConfigured')

  const activateCloud = () => {
    onSelectType(cloudAiCardType(t))
  }

  return (
    <>
      {/* First-run guidance banner */}
      {isAdmin &&
        instances.length === 0 &&
        builtinStatus &&
        !builtinStatus.installed &&
        !builtinStatus.decision &&
        !(builtinStatus.installed_decision_models?.length) &&
        builtinStatus.server_state !== 'downloading' && (
          <div className="mb-4 rounded-xl border border-border bg-card">
            <div className="p-4">
              <h3 className="text-sm font-semibold text-foreground">
                {t('plugins:llm.firstRunBannerTitle')}
              </h3>
              <p className="mt-1 text-xs leading-relaxed text-muted-foreground sm:text-sm">
                {t('plugins:llm.firstRunBannerDesc')}
              </p>
            </div>
            <div className="flex flex-col gap-2 border-t border-border px-4 py-3 sm:flex-row sm:flex-wrap sm:items-center">
              <Button
                type="button"
                size="sm"
                onClick={onDownloadBuiltin}
                className="h-auto min-h-11 w-full whitespace-normal py-2 text-center leading-snug sm:w-auto sm:whitespace-nowrap sm:py-0"
              >
                <Download className="mr-1.5 h-3.5 w-3.5 shrink-0" />
                <span>{t('plugins:llm.emptyStateDownloadBuiltin')}</span>
              </Button>
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={onAddOwnBackend}
                className="h-auto min-h-11 w-full whitespace-normal py-2 text-center leading-snug sm:w-auto sm:whitespace-nowrap sm:py-0"
              >
                <Server className="mr-1.5 h-3.5 w-3.5 shrink-0" />
                <span>{t('plugins:llm.emptyStateAddOwnBackend')}</span>
              </Button>
            </div>
          </div>
        )}

      {/* Provider Cards Grid — protocol-first: Ollama / llama.cpp / Cloud AI */}
      <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-2 lg:grid-cols-3 pb-8">
        {PROTOCOL_TYPE_IDS.map((pid) => {
          const type = backendTypes.find((b) => b.id === pid)
          if (!type) return null
          const typeInstances = getInstancesForType(type.id)
          const info = getLlmProviderInfo(type.id, t)
          const protocolName = t(`plugins:llm.protocol.${type.id}.name`, {
            defaultValue: info.name,
          })
          const protocolDesc = t(`plugins:llm.protocol.${type.id}.desc`, {
            defaultValue: type.description,
          })
          const hasActive = typeInstances.some((i) => i.id === activeBackendId)
          const hasInstances = typeInstances.length > 0
          const statusLabel = hasActive
            ? t('plugins:llm.running')
            : hasInstances
              ? t('plugins:llm.configured')
              : t('plugins:llm.notConfigured')

          const activate = () => {
            onSelectType(toUnifiedPluginType(type, t))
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
                  <div
                    className={cn(
                      'flex h-10 w-10 shrink-0 items-center justify-center rounded-lg',
                      info.iconBg
                    )}
                  >
                    {info.icon}
                  </div>
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center justify-between gap-2">
                      <span className="truncate text-sm font-medium text-foreground">
                        {protocolName}
                      </span>
                      <span className="inline-flex shrink-0 items-center gap-1.5 text-xs text-muted-foreground">
                        <span
                          className={cn(
                            'h-1.5 w-1.5 rounded-full',
                            hasActive ? 'bg-success' : 'bg-muted-foreground'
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
        <div
          role="button"
          tabIndex={0}
          onClick={activateCloud}
          onKeyDown={(e) => {
            if (e.key === 'Enter' || e.key === ' ') {
              e.preventDefault()
              activateCloud()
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
                        cloudHasActive ? 'bg-success' : 'bg-muted-foreground'
                      )}
                    />
                    <span>{cloudStatusLabel}</span>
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
      </div>
    </>
  )
}
