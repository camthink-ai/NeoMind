import type { RefObject } from 'react'
import { useTranslation } from 'react-i18next'
import {
  AlertCircle,
  AlertTriangle,
  CheckCircle2,
  Download,
  Eye,
  Info,
  Loader2,
  RefreshCw,
  RotateCcw,
  Scale,
  WifiOff,
} from 'lucide-react'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/utils'
import type { BuiltinLlmStatus, BuiltinModelDef } from '@/types'
import { detectPlatformHint } from './types'
import { isCompanionModelRole } from './useBuiltinWizardState'

interface WizardModelPickerProps {
  models: BuiltinModelDef[]
  modelsLoaded: boolean
  catalogFallback: boolean
  status: BuiltinLlmStatus | null
  selectedModelId: string | null
  alsoInstallCompanionId: string | null
  importBusy: boolean
  importFileRef: RefObject<HTMLInputElement>
  onSelectModel: (id: string) => void
  onAlsoInstallCompanionChange: (id: string | null) => void
  onReloadModels: () => void
  onSwitchModel: (id: string) => void
  onStartDownload: (
    modelId?: string,
    opts?: { queueCompanionId?: string | null }
  ) => void
  onStartCompanionInstall: (id: string) => void
  onDeleteCompanion: (id: string) => void
  onOpenImportLocal: () => void
  onOpenImportDecisionLocal?: () => void
  onUploadFile: (file: File) => void
}

export function WizardModelPicker({
  models,
  modelsLoaded,
  catalogFallback,
  status,
  selectedModelId,
  alsoInstallCompanionId,
  importBusy,
  importFileRef,
  onSelectModel,
  onAlsoInstallCompanionChange,
  onReloadModels,
  onSwitchModel,
  onStartDownload,
  onStartCompanionInstall,
  onDeleteCompanion,
  onOpenImportLocal,
  onOpenImportDecisionLocal,
  onUploadFile,
}: WizardModelPickerProps) {
  const { t } = useTranslation(['plugins', 'common'])
  const modelLabels = t('plugins:llm.models', { returnObjects: true }) as
    | Record<string, { name?: string; notes?: string }>
    | undefined
  const getModelName = (m: BuiltinModelDef) =>
    (modelLabels && typeof modelLabels === 'object' ? modelLabels[m.id]?.name : undefined) || m.name
  const getModelNotes = (m: BuiltinModelDef) =>
    (modelLabels && typeof modelLabels === 'object' ? modelLabels[m.id]?.notes : undefined) || m.notes
  const hint = detectPlatformHint()
  const vlmEntries = models.filter((m) => m.role === 'vlm')
  const decisionEntries = models.filter((m) => m.role === 'decision')
  const selMainHasVision =
    models.find((m) => m.id === selectedModelId && !isCompanionModelRole(m.role))?.vision === true
  const companionInstalled = vlmEntries.some((m) => m.installed)

  const sel = models.find((m) => m.id === selectedModelId)
  const activeId = status?.active_model ?? status?.model_id
  const canQueueCompanion =
    Boolean(sel) &&
    !sel?.installed &&
    !selMainHasVision &&
    !companionInstalled
  const effectiveQueueCompanionId =
    canQueueCompanion &&
    alsoInstallCompanionId &&
    models.some(
      (m) =>
        m.id === alsoInstallCompanionId &&
        m.role === 'vlm' &&
        !m.installed &&
        m.eligible !== false
    )
      ? alsoInstallCompanionId
      : null
  const visibleVlmEntries = selMainHasVision
    ? vlmEntries.filter((m) => m.installed)
    : vlmEntries

  return (
    <div className="space-y-3 rounded-lg border border-border bg-card p-5">
      <p className="text-sm text-muted-foreground leading-relaxed">
        {t('plugins:llm.builtinWizardIdleHint')}
      </p>
      {hint && (
        <div className="flex items-start gap-1.5 rounded-md bg-muted-30 px-2.5 py-2">
          <Info className="h-3.5 w-3.5 shrink-0 mt-0.5 text-muted-foreground" />
          <span className="text-mini leading-snug text-muted-foreground">
            {t(`plugins:llm.${hint}`)}
          </span>
        </div>
      )}
      {catalogFallback && models.length > 0 && (
        <div className="flex items-center gap-1.5 rounded bg-warning-light px-2 py-1 text-xs text-warning">
          <WifiOff className="h-3.5 w-3.5 shrink-0" />
          {t('plugins:llm.builtinCatalogFallback')}
        </div>
      )}

      <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
        {models.length === 0 && (
          <div className="col-span-full flex flex-col items-center gap-2 py-2 text-xs text-muted-foreground">
            {modelsLoaded ? (
              <>
                <span>{t('plugins:llm.builtinWizardNoModels')}</span>
                <Button size="sm" variant="outline" onClick={onReloadModels}>
                  <RotateCcw className="mr-1.5 h-3.5 w-3.5" />
                  {t('common:retry')}
                </Button>
              </>
            ) : (
              <>
                <Loader2 className="h-4 w-4 animate-spin" />
                <span>{t('common:loading')}</span>
              </>
            )}
          </div>
        )}
        {models
          .filter((m) => !isCompanionModelRole(m.role))
          .map((m) => {
            const selected = selectedModelId === m.id
            const modelName = getModelName(m)
            const modelNotes = getModelNotes(m)
            return (
              <button
                key={m.id}
                onClick={() => onSelectModel(m.id)}
                className={cn(
                  'flex w-full min-w-0 flex-col items-start gap-2 overflow-hidden rounded-lg border p-3 text-left transition-colors',
                  selected
                    ? 'border-primary bg-primary-light'
                    : 'border-border hover:border-primary'
                )}
              >
                <div className="flex w-full min-w-0 flex-wrap items-center gap-1.5">
                  <span className="min-w-0 max-w-full truncate text-sm font-medium" title={modelName}>
                    {modelName}
                  </span>
                  {m.format && m.format !== 'gguf' && (
                    <span className="shrink-0 rounded-full bg-muted px-1.5 py-0.5 text-nano font-mono uppercase text-muted-foreground">
                      {m.format}
                    </span>
                  )}
                  {m.vision && (
                    <span
                      className="flex shrink-0 items-center gap-1 rounded-full bg-info-light px-1.5 py-0.5 text-nano font-medium text-info"
                      title={t('plugins:llm.builtinVisionHint')}
                    >
                      <Eye className="h-3 w-3" />
                      {t('plugins:llm.builtinVision')}
                    </span>
                  )}
                  {m.recommended && (
                    <span className="shrink-0 rounded-full bg-primary px-1.5 py-0.5 text-nano font-medium text-primary-foreground">
                      {t('common:llmGuide.recommended')}
                    </span>
                  )}
                  {m.custom && (
                    <span className="shrink-0 rounded-full bg-muted px-1.5 py-0.5 text-nano font-medium text-muted-foreground">
                      {t('plugins:llm.customModel')}
                    </span>
                  )}
                </div>
                <p className="w-full min-h-10 line-clamp-2 text-xs text-muted-foreground leading-relaxed">
                  {modelNotes}
                </p>
                <div className="mt-auto flex w-full flex-wrap items-center gap-2">
                  <span className="text-xs text-muted-foreground">
                    {(m.size_bytes / 1e9).toFixed(1)} GB · {m.quant}
                  </span>
                  {m.installed && (
                    <span className="rounded-full bg-success-light px-1.5 py-0.5 text-nano font-medium text-success">
                      {t('plugins:llm.installed')}
                    </span>
                  )}
                </div>
                {m.eligible === false && m.ineligible_reason && (
                  <div className="flex items-start gap-1.5 rounded-md bg-muted px-2 py-1 text-muted-foreground">
                    <AlertCircle className="h-3.5 w-3.5 shrink-0 mt-0.5" />
                    <span className="text-mini leading-snug">{m.ineligible_reason}</span>
                  </div>
                )}
                {m.memory_ok === false && m.eligible !== false && (
                  <div className="flex items-start gap-1.5 rounded-md bg-warning-light px-2 py-1.5 text-warning">
                    <AlertTriangle className="h-3.5 w-3.5 shrink-0 mt-0.5" />
                    <span className="text-mini leading-snug">
                      {t('plugins:llm.builtinMemLow', {
                        min: (() => {
                          const minMb = m.min_ram_mb
                          return minMb >= 1024 && minMb % 1024 === 0
                            ? (minMb / 1024).toFixed(0)
                            : (minMb / 1024).toFixed(1)
                        })(),
                      })}
                    </span>
                  </div>
                )}
              </button>
            )
          })}
      </div>

      {/* Vision companion */}
      {vlmEntries.length > 0 &&
        (selMainHasVision && !companionInstalled ? (
          <div className="flex items-center gap-1.5 rounded-lg bg-muted-30 px-3 py-2 text-xs text-muted-foreground">
            <Eye className="h-3.5 w-3.5 shrink-0 text-info" />
            {t('plugins:llm.companionNotNeeded')}
          </div>
        ) : (
          <div className="space-y-2 rounded-lg border border-border bg-muted-30 p-3">
            <div className="flex items-center gap-2">
              <Eye className="h-4 w-4 text-info" />
              <span className="text-xs font-medium text-foreground">
                {t('plugins:llm.companionGroup')}
              </span>
              <span className="text-nano text-muted-foreground">
                {t('plugins:llm.companionHint')}
              </span>
            </div>
            {selMainHasVision && (
              <p className="text-xs text-muted-foreground">
                {t('plugins:llm.companionNotNeeded')}
              </p>
            )}
            {visibleVlmEntries.map((m) => {
              const isInstalledCompanion = m.installed
              const running = status?.companion?.model_id === m.id && status.companion.running
              const companionName = getModelName(m)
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
                        <span className="shrink-0 rounded-full bg-info-light px-1.5 py-0.5 text-nano font-medium text-info">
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
                    <Button
                      size="sm"
                      variant="ghost"
                      className="h-7 shrink-0 px-2 text-xs text-destructive hover:text-destructive sm:h-7"
                      onClick={() => onDeleteCompanion(m.id)}
                    >
                      {t('common:delete', 'Delete')}
                    </Button>
                  ) : (
                    <div className="flex shrink-0 items-center gap-2">
                      {canQueueCompanion && (
                        <label className="inline-flex cursor-pointer select-none items-center gap-1.5 text-xs text-muted-foreground">
                          <input
                            type="checkbox"
                            className="h-3.5 w-3.5 rounded border-border accent-primary"
                            checked={alsoInstallCompanionId === m.id}
                            disabled={m.eligible === false}
                            onChange={(e) =>
                              onAlsoInstallCompanionChange(e.target.checked ? m.id : null)
                            }
                          />
                          <span>{t('plugins:llm.companionInclude')}</span>
                        </label>
                      )}
                      <Button
                        size="sm"
                        disabled={m.eligible === false}
                        className="h-7 px-3 text-xs sm:h-7"
                        onClick={() => onStartCompanionInstall(m.id)}
                      >
                        <Download className="mr-1 h-3 w-3" />
                        {t('plugins:llm.companionInstall')}
                      </Button>
                    </div>
                  )}
                </div>
              )
            })}
          </div>
        ))}

      {/* Decision companion (/v1/systemone) */}
      {modelsLoaded && (
        <div className="space-y-2 rounded-lg border border-border bg-muted-30 p-3">
          <div className="flex items-center gap-2">
            <Scale className="h-4 w-4 text-muted-foreground" />
            <span className="text-xs font-medium text-foreground">
              {t('plugins:llm.decisionCompanionGroup')}
            </span>
            <span className="text-nano text-muted-foreground">
              {t('plugins:llm.decisionCompanionHint')}
            </span>
          </div>
          {decisionEntries.length > 0 ? (
            decisionEntries.map((m) => {
              const isInstalledCompanion = m.installed
              const running = status?.decision?.model_id === m.id && status.decision.running
              const companionName = getModelName(m)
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
                    <Button
                      size="sm"
                      variant="ghost"
                      className="h-7 shrink-0 px-2 text-xs text-destructive hover:text-destructive sm:h-7"
                      onClick={() => onDeleteCompanion(m.id)}
                    >
                      {t('common:delete', 'Delete')}
                    </Button>
                  ) : (
                    <Button
                      size="sm"
                      disabled={m.eligible === false}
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
              <Button
                size="sm"
                variant="ghost"
                className="h-7 shrink-0 px-2 text-xs text-destructive hover:text-destructive sm:h-7"
                onClick={() => onDeleteCompanion(status.decision!.model_id)}
              >
                {t('common:delete', 'Delete')}
              </Button>
            </div>
          ) : (
            <div className="flex flex-col gap-2 rounded-md border border-border bg-card px-3 py-2.5 sm:flex-row sm:items-center sm:justify-between">
              <p className="min-w-0 flex-1 text-xs leading-relaxed text-muted-foreground">
                {t('plugins:llm.decisionCompanionEmptyHint')}
              </p>
              <div className="flex shrink-0 items-center gap-1.5">
                <Button
                  size="sm"
                  variant="outline"
                  className="h-7 px-2.5 text-xs sm:h-7"
                  onClick={() => (onOpenImportDecisionLocal ?? onOpenImportLocal)()}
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
      )}

      {sel?.installed && sel.id === activeId ? (
        <Button size="lg" className="w-full" disabled>
          <CheckCircle2 className="mr-2 h-4 w-4" />
          {t('plugins:llm.builtinActiveNow')}
        </Button>
      ) : sel?.installed ? (
        <Button size="lg" className="w-full" onClick={() => onSwitchModel(sel.id)}>
          <RefreshCw className="mr-2 h-4 w-4" />
          {t('plugins:llm.builtinSwitchCta')}
        </Button>
      ) : (
        <div className="space-y-2">
          <Button
            size="lg"
            className="w-full"
            disabled={!selectedModelId || sel?.eligible === false}
            onClick={() =>
              onStartDownload(selectedModelId ?? undefined, {
                queueCompanionId: effectiveQueueCompanionId,
              })
            }
          >
            <Download className="mr-2 h-4 w-4" />
            {effectiveQueueCompanionId
              ? t('plugins:llm.builtinWizardStartWithCompanion')
              : t('plugins:llm.builtinWizardStart')}
          </Button>
          <div className="flex items-center justify-center gap-3 text-xs">
            <button
              className="text-muted-foreground underline-offset-2 hover:underline disabled:opacity-50"
              disabled={importBusy}
              onClick={onOpenImportLocal}
            >
              {t('plugins:llm.builtinImportLocal')}
            </button>
            <span className="text-border">·</span>
            <button
              className="text-muted-foreground underline-offset-2 hover:underline disabled:opacity-50"
              disabled={importBusy}
              onClick={() => importFileRef.current?.click()}
            >
              {importBusy ? t('plugins:llm.builtinImportBusy') : t('plugins:llm.builtinImportUpload')}
            </button>
            <input
              ref={importFileRef}
              type="file"
              accept=".gguf"
              className="hidden"
              onChange={(e) => {
                const f = e.target.files?.[0]
                e.target.value = ''
                if (f) onUploadFile(f)
              }}
            />
          </div>
        </div>
      )}
    </div>
  )
}
