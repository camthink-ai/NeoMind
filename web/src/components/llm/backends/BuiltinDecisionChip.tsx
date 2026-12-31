import { useTranslation } from 'react-i18next'
import { Download, Settings2 } from 'lucide-react'
import { cn } from '@/lib/utils'
import type { BuiltinLlmStatus, LlmBackendInstance, SystemOneStatsResponse } from '@/types'
import { fmtCtx } from './types'

interface BuiltinDecisionChipProps {
  builtinStatus: BuiltinLlmStatus
  externalDecisionInstance?: LlmBackendInstance | null
  systemOneStats?: SystemOneStatsResponse | null
  isAdmin: boolean
  disabled: boolean
  chipClassName: string
  onOpenDecisionSettings: () => void
  onOpenWizardPicker: () => void
}

/**
 * Decision Companion chip in BuiltinLlmSection footer.
 * Mirrors backend `resolve_decision_runtime(None)` priority:
 * external decision instance → builtin decision companion → env-only runtime → inactive / not installed.
 */
export function BuiltinDecisionChip({
  builtinStatus,
  externalDecisionInstance,
  systemOneStats,
  isAdmin,
  disabled,
  chipClassName,
  onOpenDecisionSettings,
  onOpenWizardPicker,
}: BuiltinDecisionChipProps) {
  const { t } = useTranslation(['plugins'])
  const gatewayInactive =
    systemOneStats?.gateway?.global_enabled === false ||
    systemOneStats?.gateway?.runtime_detached === true

  if (externalDecisionInstance) {
    const label = externalDecisionInstance.name || externalDecisionInstance.model
    const active = !gatewayInactive && externalDecisionInstance.healthy !== false
    return (
      <button
        type="button"
        disabled={!isAdmin || disabled}
        title={`${t('plugins:llm.decisionCompanionSettings')} · ${label}`}
        onClick={() => {
          if (isAdmin) onOpenDecisionSettings()
        }}
        className={chipClassName}
      >
        <span
          className={cn(
            'h-1.5 w-1.5 shrink-0 rounded-full',
            active ? 'bg-success' : 'bg-muted-foreground',
          )}
        />
        <span className="font-medium text-foreground">
          {t('plugins:llm.decisionCompanionLabel')}
        </span>
        <span className="max-w-[140px] truncate font-mono text-mini">{label}</span>
        {isAdmin && <Settings2 className="h-3 w-3 shrink-0 opacity-65" />}
      </button>
    )
  }

  if (builtinStatus.decision) {
    const dec = builtinStatus.decision
    const active = dec.running && !gatewayInactive
    return (
      <button
        type="button"
        disabled={!isAdmin || disabled}
        title={`${t('plugins:llm.decisionCompanionSettings')} · ${dec.name} (:${dec.port}${dec.ctx ? `, ctx ${fmtCtx(dec.ctx)}` : ''})`}
        onClick={() => {
          if (isAdmin) onOpenDecisionSettings()
        }}
        className={chipClassName}
      >
        <span
          className={cn(
            'h-1.5 w-1.5 shrink-0 rounded-full',
            active ? 'bg-success' : 'bg-muted-foreground',
          )}
        />
        <span className="font-medium text-foreground">
          {t('plugins:llm.decisionCompanionLabel')}
        </span>
        <span className="max-w-[140px] truncate font-mono text-mini">{dec.name}</span>
        {isAdmin && <Settings2 className="h-3 w-3 shrink-0 opacity-65" />}
      </button>
    )
  }

  if (systemOneStats?.runtime?.configured) {
    const label =
      systemOneStats.runtime.model || t('plugins:llm.decisionCompanionExternalBadge')
    const active = Boolean(systemOneStats.runtime.active) && !gatewayInactive
    return (
      <button
        type="button"
        disabled={!isAdmin || disabled}
        title={`${t('plugins:llm.decisionCompanionSettings')} · ${label}`}
        onClick={() => {
          if (isAdmin) onOpenDecisionSettings()
        }}
        className={chipClassName}
      >
        <span
          className={cn(
            'h-1.5 w-1.5 shrink-0 rounded-full',
            active ? 'bg-success' : 'bg-muted-foreground',
          )}
        />
        <span className="font-medium text-foreground">
          {t('plugins:llm.decisionCompanionLabel')}
        </span>
        <span className="max-w-[140px] truncate font-mono text-mini">{label}</span>
        {isAdmin && <Settings2 className="h-3 w-3 shrink-0 opacity-65" />}
      </button>
    )
  }

  if (!isAdmin) return null

  const disabledCount = builtinStatus.installed_decision_models?.length ?? 0
  return (
    <button
      type="button"
      disabled={disabled}
      title={
        disabledCount > 0
          ? t('plugins:llm.decisionCompanionDisabledHint')
          : t('plugins:llm.decisionCompanionSetupHint')
      }
      onClick={onOpenWizardPicker}
      className={chipClassName}
    >
      <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-muted-foreground/50" />
      <span className="font-medium text-foreground">
        {t('plugins:llm.decisionCompanionLabel')}
      </span>
      <span className="font-mono text-mini">
        {disabledCount > 0
          ? t('plugins:llm.decisionCompanionDisabled', { count: disabledCount })
          : t('plugins:llm.decisionCompanionNotInstalled')}
      </span>
      {disabledCount > 0 ? (
        <Settings2 className="h-3 w-3 shrink-0 opacity-65" />
      ) : (
        <Download className="h-3 w-3 shrink-0 opacity-65" />
      )}
    </button>
  )
}
