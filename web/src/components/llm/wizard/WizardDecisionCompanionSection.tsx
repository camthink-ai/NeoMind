import { useTranslation } from 'react-i18next'
import { Download, Loader2, RefreshCw, Scale } from 'lucide-react'
import { Button } from '@/components/ui/button'
import type { BuiltinLlmStatus, BuiltinModelDef } from '@/types'

interface WizardDecisionCompanionSectionProps {
  decisionEntries: BuiltinModelDef[]
  status: BuiltinLlmStatus | null
  getModelName: (m: BuiltinModelDef) => string
  getModelNotes: (m: BuiltinModelDef) => string | undefined
  switchingDecisionId?: string | null
  deletingCompanionId?: string | null
  onSwitchDecisionCompanion?: (id: string) => void
  onDeleteCompanion: (id: string) => void
  onStartCompanionInstall: (id: string) => void
  onOpenImportDecisionLocal?: () => void
  onOpenImportLocal: () => void
  onReloadModels: () => void
}

export function WizardDecisionCompanionSection({
  decisionEntries,
  status,
  getModelName,
  getModelNotes,
  switchingDecisionId,
  deletingCompanionId,
  onSwitchDecisionCompanion,
  onDeleteCompanion,
  onStartCompanionInstall,
  onOpenImportDecisionLocal,
  onOpenImportLocal,
  onReloadModels,
}: WizardDecisionCompanionSectionProps) {
  const { t } = useTranslation(['plugins', 'common'])
  const fallbackInstalledIds =
    decisionEntries.length === 0 && !status?.decision
      ? (status?.installed_decision_models ?? [])
      : []
  const isEmptyCatalog =
    decisionEntries.length === 0 && !status?.decision && fallbackInstalledIds.length === 0
  const openImport = onOpenImportDecisionLocal ?? onOpenImportLocal
  const anyRowBusy = switchingDecisionId != null || deletingCompanionId != null

  return (
    <div className="space-y-2 rounded-lg border border-border bg-muted-30 p-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <Scale className="h-4 w-4 shrink-0 text-muted-foreground" />
          <span className="text-xs font-medium text-foreground">
            {t('plugins:llm.decisionCompanionGroup')}
          </span>
          <span className="text-nano text-muted-foreground">
            {t('plugins:llm.decisionCompanionHint')}
          </span>
        </div>
        {!isEmptyCatalog && (
          <Button
            type="button"
            size="sm"
            variant="ghost"
            data-testid="decision-import-local-btn"
            className="h-6 shrink-0 px-2 text-nano text-muted-foreground hover:text-foreground"
            onClick={openImport}
          >
            {t('plugins:llm.decisionCompanionImportLocal')}
          </Button>
        )}
      </div>
      {decisionEntries.length > 0 ? (
        decisionEntries.map((m) => {
          const isInstalledCompanion = m.installed
          const running = status?.decision?.model_id === m.id && status.decision.running
          const companionName = getModelName(m)
          const isDeleting = deletingCompanionId === m.id
          return (
            <div
              key={m.id}
              className="flex min-w-0 items-center gap-2 overflow-hidden rounded-md border border-border bg-card px-3 py-2"
            >
              <div className="min-w-0 flex-1">
                <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                  <span
                    className="min-w-0 max-w-full truncate text-sm font-medium"
                    title={companionName}
                  >
                    {companionName}
                  </span>
                  {m.recommended && (
                    <span className="shrink-0 rounded-full border border-border bg-muted px-1.5 py-0.5 text-nano font-medium text-foreground">
                      {t('common:llmGuide.recommended')}
                    </span>
                  )}
                  {m.format && m.format !== 'gguf' && (
                    <span className="shrink-0 rounded-full bg-muted px-1.5 py-0.5 text-nano font-mono uppercase text-muted-foreground">
                      {m.format}
                    </span>
                  )}
                  {isInstalledCompanion && (
                    <span className="shrink-0 rounded-full bg-success-light px-1.5 py-0.5 text-nano font-medium text-success">
                      {t('plugins:llm.installed')}
                    </span>
                  )}
                  {running && (
                    <span className="shrink-0 rounded-full bg-muted px-1.5 py-0.5 text-nano font-medium text-foreground">
                      {t('plugins:llm.companionRunning')}
                    </span>
                  )}
                </div>
                <p className="mt-0.5 line-clamp-1 text-xs text-muted-foreground">
                  {m.eligible === false && m.ineligible_reason
                    ? m.ineligible_reason
                    : getModelNotes(m)}
                </p>
              </div>
              {isInstalledCompanion ? (
                <div className="flex shrink-0 items-center gap-1.5">
                  {!running && onSwitchDecisionCompanion && (
                    <Button
                      size="sm"
                      variant="outline"
                      disabled={anyRowBusy}
                      className="h-7 shrink-0 px-2.5 text-xs sm:h-7"
                      onClick={() => onSwitchDecisionCompanion(m.id)}
                    >
                      {switchingDecisionId === m.id ? (
                        <Loader2 className="mr-1 h-3 w-3 animate-spin" />
                      ) : (
                        <RefreshCw className="mr-1 h-3 w-3" />
                      )}
                      {t('plugins:llm.decisionCompanionSwitch')}
                    </Button>
                  )}
                  <Button
                    size="sm"
                    variant="ghost"
                    disabled={anyRowBusy}
                    className="h-7 shrink-0 px-2 text-xs text-destructive hover:text-destructive sm:h-7"
                    onClick={() => onDeleteCompanion(m.id)}
                  >
                    {isDeleting && <Loader2 className="mr-1 h-3 w-3 animate-spin" />}
                    {t('common:delete', 'Delete')}
                  </Button>
                </div>
              ) : (
                <Button
                  size="sm"
                  disabled={m.eligible === false || anyRowBusy}
                  className="h-7 shrink-0 px-3 text-xs sm:h-7"
                  onClick={() => onStartCompanionInstall(m.id)}
                >
                  <Download className="mr-1 h-3 w-3" />
                  {t('plugins:llm.companionInstall')}
                </Button>
              )}
            </div>
          )
        })
      ) : status?.decision ? (
        <div className="flex min-w-0 items-center gap-2 overflow-hidden rounded-md border border-border bg-card px-3 py-2">
          <div className="min-w-0 flex-1">
            <div className="flex min-w-0 flex-wrap items-center gap-1.5">
              <span
                className="min-w-0 max-w-full truncate text-sm font-medium"
                title={status.decision.name}
              >
                {status.decision.name}
              </span>
              <span className="shrink-0 rounded-full bg-success-light px-1.5 py-0.5 text-nano font-medium text-success">
                {t('plugins:llm.installed')}
              </span>
              {status.decision.running && (
                <span className="shrink-0 rounded-full bg-muted px-1.5 py-0.5 text-nano font-medium text-foreground">
                  {t('plugins:llm.companionRunning')}
                </span>
              )}
            </div>
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            {!status.decision.running && onSwitchDecisionCompanion && (
              <Button
                size="sm"
                variant="outline"
                disabled={anyRowBusy}
                className="h-7 shrink-0 px-2.5 text-xs sm:h-7"
                onClick={() => onSwitchDecisionCompanion(status.decision!.model_id)}
              >
                {switchingDecisionId === status.decision.model_id ? (
                  <Loader2 className="mr-1 h-3 w-3 animate-spin" />
                ) : (
                  <RefreshCw className="mr-1 h-3 w-3" />
                )}
                {t('plugins:llm.decisionCompanionSwitch')}
              </Button>
            )}
            <Button
              size="sm"
              variant="ghost"
              disabled={anyRowBusy}
              className="h-7 shrink-0 px-2 text-xs text-destructive hover:text-destructive sm:h-7"
              onClick={() => onDeleteCompanion(status.decision!.model_id)}
            >
              {deletingCompanionId === status.decision.model_id && (
                <Loader2 className="mr-1 h-3 w-3 animate-spin" />
              )}
              {t('common:delete', 'Delete')}
            </Button>
          </div>
        </div>
      ) : fallbackInstalledIds.length > 0 ? (
        fallbackInstalledIds.map((modelId) => (
          <div
            key={modelId}
            className="flex min-w-0 items-center gap-2 overflow-hidden rounded-md border border-border bg-card px-3 py-2"
          >
            <div className="min-w-0 flex-1">
              <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                <span className="min-w-0 max-w-full truncate font-mono text-sm font-medium" title={modelId}>
                  {modelId}
                </span>
                <span className="shrink-0 rounded-full bg-success-light px-1.5 py-0.5 text-nano font-medium text-success">
                  {t('plugins:llm.installed')}
                </span>
              </div>
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              {onSwitchDecisionCompanion && (
                <Button
                  size="sm"
                  variant="outline"
                  disabled={anyRowBusy}
                  className="h-7 shrink-0 px-2.5 text-xs sm:h-7"
                  onClick={() => onSwitchDecisionCompanion(modelId)}
                >
                  {switchingDecisionId === modelId ? (
                    <Loader2 className="mr-1 h-3 w-3 animate-spin" />
                  ) : (
                    <RefreshCw className="mr-1 h-3 w-3" />
                  )}
                  {t('plugins:llm.decisionCompanionSwitch')}
                </Button>
              )}
              <Button
                size="sm"
                variant="ghost"
                disabled={anyRowBusy}
                className="h-7 shrink-0 px-2 text-xs text-destructive hover:text-destructive sm:h-7"
                onClick={() => onDeleteCompanion(modelId)}
              >
                {deletingCompanionId === modelId && (
                  <Loader2 className="mr-1 h-3 w-3 animate-spin" />
                )}
                {t('common:delete', 'Delete')}
              </Button>
            </div>
          </div>
        ))
      ) : (
        <div className="flex flex-col gap-2 rounded-md border border-border bg-card px-3 py-2.5 sm:flex-row sm:items-center sm:justify-between">
          <p className="min-w-0 flex-1 text-xs leading-relaxed text-muted-foreground">
            {t('plugins:llm.decisionCompanionEmptyHint')}
          </p>
          <div className="flex shrink-0 items-center gap-1.5">
            <Button
              size="sm"
              variant="outline"
              data-testid="decision-import-local-btn"
              className="h-7 px-2.5 text-xs sm:h-7"
              onClick={openImport}
            >
              {t('plugins:llm.decisionCompanionImportLocal')}
            </Button>
            <Button
              size="sm"
              variant="ghost"
              className="h-7 px-2 text-xs sm:h-7"
              onClick={onReloadModels}
              title={t('common:refresh', 'Refresh')}
              aria-label={t('common:refresh', 'Refresh')}
            >
              <RefreshCw className="h-3.5 w-3.5" />
            </Button>
          </div>
        </div>
      )}
    </div>
  )
}
