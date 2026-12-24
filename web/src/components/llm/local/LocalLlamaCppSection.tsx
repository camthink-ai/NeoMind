import { useTranslation } from 'react-i18next'
import { Brain, Eye, Scale, Wrench } from 'lucide-react'
import { Badge } from '@/components/ui/badge'
import { Input } from '@/components/ui/input'
import type { ThinkingEffort } from '@/types/llm-backend'
import { LocalCapabilityRows } from './LocalCapabilityRows'
import {
  formatContextTokens,
  type DetectedCapabilities,
  type LlamaCppServerInfo,
  type MultimodalOverrideState,
  type ThinkingEffortState,
} from './types'

interface LocalLlamaCppSectionProps {
  isEditing: boolean
  isActiveStatus: boolean
  saving: boolean
  llamacppServerInfo: LlamaCppServerInfo | null
  llamacppProbeFailed: boolean
  llamaModelName?: string
  name: string
  nameError: string | null
  detectedCapabilities: DetectedCapabilities
  overrideState: MultimodalOverrideState
  thinkingState: ThinkingEffortState
  onNameChange: (name: string) => void
  onNameDirtyChange: (dirty: boolean) => void
  onClearNameError: () => void
  onPatchMultimodalOverride: (value: boolean | null) => void
  onPatchEffort: (effort: ThinkingEffort) => void
}

export function LocalLlamaCppSection({
  isEditing,
  isActiveStatus,
  saving,
  llamacppServerInfo,
  llamacppProbeFailed,
  llamaModelName,
  name,
  nameError,
  detectedCapabilities,
  overrideState,
  thinkingState,
  onNameChange,
  onNameDirtyChange,
  onClearNameError,
  onPatchMultimodalOverride,
  onPatchEffort,
}: LocalLlamaCppSectionProps) {
  const { t } = useTranslation(['plugins'])

  return (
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
                <LocalCapabilityRows
                  isEditing={isEditing}
                  detectedCapabilities={detectedCapabilities}
                  overrideState={overrideState}
                  thinkingState={thinkingState}
                  onPatchMultimodalOverride={onPatchMultimodalOverride}
                  onPatchEffort={onPatchEffort}
                />
              </div>
            ) : (
              <div className="flex flex-wrap items-center gap-1.5 border-t border-border px-3 py-2">
                {detectedCapabilities.decision && (
                  <span className="inline-flex items-center gap-1.5 rounded-full border border-border bg-card px-2.5 py-0.5 text-[11px] font-medium text-foreground">
                    <Scale className="h-3 w-3 text-muted-foreground" />
                    {t('plugins:llm.capabilityDecision', { defaultValue: 'Decision' })}
                  </span>
                )}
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
            onNameChange(e.target.value)
            onNameDirtyChange(e.target.value.trim().length > 0)
            if (nameError) onClearNameError()
          }}
          placeholder={t('plugins:instanceNamePlaceholder', { defaultValue: 'My Instance' })}
          disabled={saving}
        />
        {nameError && <p className="text-xs text-error">{nameError}</p>}
      </div>
    </>
  )
}
