import { useTranslation } from 'react-i18next'
import type {
  BuiltinLlmStatus,
  LlmBackendInstance,
  SystemOneStatsResponse,
} from '@/types'
import { fmtCtx, gpuTitle } from './types'

interface DecisionRuntimeCardsProps {
  showExternalCard: boolean
  showBuiltinCard: boolean
  externalDecisionInstance?: LlmBackendInstance | null
  builtinStatus: BuiltinLlmStatus | null
  stats: SystemOneStatsResponse | null
  globalDisabled: boolean
  runtimeDetached: boolean
  busy: boolean
  testing: boolean
  testMs: number | null
  onCloseForNavigation: () => void
  onOpenWizardPicker?: () => void
  onConnectExternalDecision?: () => void
}

export function DecisionRuntimeCards({
  showExternalCard,
  showBuiltinCard,
  externalDecisionInstance,
  builtinStatus,
  stats,
  globalDisabled,
  runtimeDetached,
  busy,
  testing,
  testMs,
  onCloseForNavigation,
  onOpenWizardPicker,
  onConnectExternalDecision,
}: DecisionRuntimeCardsProps) {
  const { t } = useTranslation(['plugins'])

  // Only fall back to `stats.runtime` when it describes the focused external instance
  // (or when no explicit external instance object exists), preventing instance A's
  // probed capabilities from leaking onto unprobed instance B.
  const statsMatchesExternal =
    !externalDecisionInstance || stats?.runtime?.model === externalDecisionInstance.model
  const externalSupportsVision =
    externalDecisionInstance?.capabilities?.decision?.supports_vision ??
    (statsMatchesExternal ? (stats?.runtime?.supports_vision ?? null) : null)
  const externalPrimitives =
    externalDecisionInstance?.capabilities?.decision?.primitives ??
    (statsMatchesExternal ? (stats?.runtime?.primitives ?? []) : [])
  const externalActive =
    !globalDisabled && !runtimeDetached && stats?.runtime?.active !== false

  const builtinSupportsVision =
    builtinStatus?.decision?.supports_vision ??
    (!externalDecisionInstance ? (stats?.runtime?.supports_vision ?? null) : null)

  return (
    <>
      {showExternalCard && (
        <div
          data-testid="decision-external-card"
          className="space-y-2 rounded-lg border border-border bg-muted-20 p-3 text-xs"
        >
          <div className="flex items-center justify-between gap-2">
            <span className="min-w-0 truncate font-medium text-foreground">
              {externalDecisionInstance?.name ||
                externalDecisionInstance?.model ||
                stats?.runtime?.model ||
                t('plugins:llm.decisionCompanionLabel')}
            </span>
            <span className="inline-flex shrink-0 items-center gap-1.5 rounded border border-border bg-card px-2 py-0.5 text-mini font-medium text-foreground">
              <span
                className={`h-1.5 w-1.5 rounded-full ${
                  externalActive ? 'bg-success' : 'bg-muted-foreground'
                }`}
              />
              {globalDisabled
                ? t('plugins:llm.decisionCompanionStatusBypassed')
                : runtimeDetached
                  ? t('plugins:llm.decisionCompanionStatusDetached')
                  : t('plugins:llm.decisionCompanionExternalBadge')}
            </span>
          </div>
          {(externalDecisionInstance?.model || stats?.runtime?.model) && (
            <div className="flex items-center justify-between gap-2 text-muted-foreground">
              <span>{t('plugins:llm.model', { defaultValue: 'Model' })}</span>
              <span className="truncate font-mono text-mini text-foreground">
                {externalDecisionInstance?.model || stats?.runtime?.model}
              </span>
            </div>
          )}
          {externalDecisionInstance?.endpoint && (
            <div className="flex items-center justify-between gap-2 text-muted-foreground">
              <span>{t('plugins:llm.decisionCompanionEndpoint')}</span>
              <span className="truncate font-mono text-mini text-foreground">
                {externalDecisionInstance.endpoint}
              </span>
            </div>
          )}
          {externalSupportsVision != null && (
            <div className="flex items-center justify-between gap-2 text-muted-foreground">
              <span>{t('plugins:llm.decisionCompanionVision')}</span>
              <span
                data-testid="decision-vision-status"
                className="inline-flex items-center rounded border border-border bg-card px-1.5 py-0.5 text-mini font-medium text-foreground"
              >
                {externalSupportsVision
                  ? t('plugins:llm.decisionCompanionVisionReady')
                  : t('plugins:llm.decisionCompanionVisionTextOnly')}
              </span>
            </div>
          )}
          {externalPrimitives.length > 0 && (
            <div className="flex items-center justify-between gap-2 text-muted-foreground">
              <span>{t('plugins:llm.decisionCompanionPrimitives')}</span>
              <span className="truncate font-mono text-mini text-foreground">
                {externalPrimitives.join(' · ')}
              </span>
            </div>
          )}
          {(testMs != null || onOpenWizardPicker || onConnectExternalDecision) && (
            <div className="flex flex-wrap items-center justify-between gap-2 border-t border-border pt-2">
              {testMs != null ? (
                <span className="font-mono text-xs text-muted-foreground">
                  {t('plugins:llm.decisionCompanionTestOk', { ms: testMs })}
                </span>
              ) : (
                <span />
              )}
              <div className="flex items-center gap-3">
                {onConnectExternalDecision && (
                  <button
                    type="button"
                    disabled={busy || testing}
                    className="text-xs font-medium text-muted-foreground underline-offset-4 hover:text-foreground hover:underline disabled:opacity-50"
                    onClick={() => {
                      onCloseForNavigation()
                      onConnectExternalDecision()
                    }}
                  >
                    {t('plugins:llm.decisionCompanionConnectExternal')}
                  </button>
                )}
                {onOpenWizardPicker && (
                  <button
                    type="button"
                    disabled={busy || testing}
                    className="text-xs font-medium text-muted-foreground underline-offset-4 hover:text-foreground hover:underline disabled:opacity-50"
                    onClick={() => {
                      onCloseForNavigation()
                      onOpenWizardPicker()
                    }}
                  >
                    {t('plugins:llm.decisionCompanionManageModels')}
                  </button>
                )}
              </div>
            </div>
          )}
        </div>
      )}

      {showBuiltinCard && builtinStatus?.decision && (
        <div className="space-y-2 rounded-lg border border-border bg-muted-20 p-3 text-xs">
          <div className="flex items-center justify-between gap-2">
            <span className="min-w-0 truncate font-medium text-foreground">
              {builtinStatus.decision.name}
            </span>
            <span className="inline-flex shrink-0 items-center gap-1.5 rounded border border-border bg-card px-2 py-0.5 text-mini font-medium text-foreground">
              <span
                className={`h-1.5 w-1.5 rounded-full ${
                  builtinStatus.decision.running && !globalDisabled && !runtimeDetached
                    ? 'bg-success'
                    : 'bg-muted-foreground'
                }`}
              />
              {globalDisabled
                ? t('plugins:llm.decisionCompanionStatusBypassed')
                : runtimeDetached
                  ? t('plugins:llm.decisionCompanionStatusDetached')
                  : builtinStatus.decision.running
                    ? t('plugins:llm.decisionCompanionStatusRunning')
                    : t('plugins:llm.decisionCompanionStatusStopped')}
            </span>
          </div>
          <div className="flex items-center justify-between gap-2 text-muted-foreground">
            <span>{t('plugins:llm.decisionCompanionEndpoint')}</span>
            <span className="truncate font-mono text-mini text-foreground">
              http://127.0.0.1:{builtinStatus.decision.port}/v1/systemone
            </span>
          </div>
          {builtinStatus.decision.ctx != null && (
            <div className="flex items-center justify-between gap-2 text-muted-foreground">
              <span>{t('plugins:llm.companionCtxLabel')}</span>
              <span className="font-mono text-mini text-foreground">
                {fmtCtx(builtinStatus.decision.ctx)}
              </span>
            </div>
          )}
          {builtinSupportsVision != null && (
            <div className="flex items-center justify-between gap-2 text-muted-foreground">
              <span>{t('plugins:llm.decisionCompanionVision')}</span>
              <span
                data-testid="decision-vision-status"
                className="inline-flex items-center rounded border border-border bg-card px-1.5 py-0.5 text-mini font-medium text-foreground"
              >
                {builtinSupportsVision
                  ? t('plugins:llm.decisionCompanionVisionReady')
                  : t('plugins:llm.decisionCompanionVisionTextOnly')}
              </span>
            </div>
          )}
          {builtinStatus.decision.primitives && builtinStatus.decision.primitives.length > 0 && (
            <div className="flex items-center justify-between gap-2 text-muted-foreground">
              <span>{t('plugins:llm.decisionCompanionPrimitives')}</span>
              <span className="truncate font-mono text-mini text-foreground">
                {builtinStatus.decision.primitives.join(' · ')}
              </span>
            </div>
          )}
          {gpuTitle(builtinStatus.decision.gpu_offload) && (
            <div className="flex items-center justify-between gap-2 text-muted-foreground">
              <span>{t('plugins:llm.builtinNgl')}</span>
              <span className="truncate font-mono text-mini text-foreground">
                {gpuTitle(builtinStatus.decision.gpu_offload)}
              </span>
            </div>
          )}
          {((testMs != null && !showExternalCard) || onOpenWizardPicker) && (
            <div className="flex items-center justify-between gap-2 border-t border-border pt-2">
              {testMs != null && !showExternalCard ? (
                <span className="font-mono text-xs text-muted-foreground">
                  {t('plugins:llm.decisionCompanionTestOk', { ms: testMs })}
                </span>
              ) : (
                <span />
              )}
              {onOpenWizardPicker && (
                <button
                  type="button"
                  disabled={busy || testing}
                  className="text-xs font-medium text-muted-foreground underline-offset-4 hover:text-foreground hover:underline disabled:opacity-50"
                  onClick={() => {
                    onCloseForNavigation()
                    onOpenWizardPicker()
                  }}
                >
                  {t('plugins:llm.decisionCompanionManageModels')}
                </button>
              )}
            </div>
          )}
        </div>
      )}
    </>
  )
}
