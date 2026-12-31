import { useTranslation } from 'react-i18next'
import {
  AlertTriangle,
  Download,
  Loader2,
  Play,
  Power,
  RotateCw,
  Settings2,
  Trash2,
  Zap,
} from 'lucide-react'
import { Button, IconButton } from '@/components/ui/button'
import { Progress } from '@/components/ui/progress'
import { cn } from '@/lib/utils'
import { formatStorageBytes } from '@/lib/utils/format'
import type { BuiltinLlmStatus, LlmBackendInstance } from '@/types'
import {
  BUILTIN_MODEL_NAMES,
  fmtCtx,
  getBuiltinStatusInfo,
  gpuSeg,
  gpuTitle,
  type BuiltinAction,
} from './types'

interface BuiltinLlmSectionProps {
  builtinStatus: BuiltinLlmStatus
  externalDecisionInstance?: LlmBackendInstance | null
  builtinIsActive: boolean
  isAdmin: boolean
  builtinBusyAction: BuiltinAction | null
  onAction: (action: BuiltinAction) => void
  onOpenWizardPicker: () => void
  onOpenWizardProgress: () => void
  onOpenMainEngineSettings: () => void
  onOpenCompanionSettings: () => void
  onOpenDecisionSettings: () => void
  onOpenRuntimeDialog: () => void
}

const CHIP_BUTTON_CLASS =
  'inline-flex min-h-8 max-w-full items-center gap-1.5 rounded-lg border border-border bg-muted-20 px-2.5 py-1 text-muted-foreground transition-colors hover:bg-muted-30 hover:text-foreground disabled:cursor-default disabled:opacity-75 disabled:hover:bg-muted-20 disabled:hover:text-muted-foreground sm:min-h-7'

export function BuiltinLlmSection({
  builtinStatus,
  externalDecisionInstance,
  builtinIsActive,
  isAdmin,
  builtinBusyAction,
  onAction,
  onOpenWizardPicker,
  onOpenWizardProgress,
  onOpenMainEngineSettings,
  onOpenCompanionSettings,
  onOpenDecisionSettings,
  onOpenRuntimeDialog,
}: BuiltinLlmSectionProps) {
  const { t } = useTranslation(['plugins', 'common'])

  const installedModelName = builtinStatus.model_name
    ? builtinStatus.model_name
    : builtinStatus.model_id
      ? (BUILTIN_MODEL_NAMES[builtinStatus.model_id] ?? builtinStatus.model_id)
      : null

  const builtinInfo = getBuiltinStatusInfo(builtinStatus, t)
  const isDownloading = builtinStatus.server_state === 'downloading'
  const isRunning = builtinStatus.server_state === 'running'
  const isError = builtinStatus.server_state === 'error'
  const hasFeedback =
    isDownloading ||
    (isError && !!builtinStatus.error) ||
    (builtinStatus.installed && builtinStatus.memory_ok === false)
  const hasFooter =
    (builtinStatus.installed && !isDownloading) ||
    (!isDownloading && (!!builtinStatus.decision || !!externalDecisionInstance || isAdmin)) ||
    !!builtinStatus.runtime

  const downloadedBytes = builtinStatus.downloaded_bytes
  const totalBytes = builtinStatus.total_bytes
  const hasByteProgress =
    downloadedBytes != null &&
    ((totalBytes != null && totalBytes > 0) || downloadedBytes > 0)

  return (
    <div className="mb-4 rounded-xl border border-border bg-card">
      {/* Header zone: Identity + Actions */}
      <div className="flex flex-col gap-3 p-4 lg:flex-row lg:items-start lg:justify-between">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <h3 className="text-sm font-semibold text-foreground">
              {installedModelName ?? t('plugins:llm.builtinTitle')}
            </h3>
            {installedModelName && (
              <span className="inline-flex shrink-0 items-center rounded border border-border bg-muted px-1.5 py-0.5 text-mini font-medium text-muted-foreground">
                {t('plugins:llm.builtinBadge')}
              </span>
            )}
            {builtinStatus.installed && !isDownloading ? (
              isError ? (
                <span className="inline-flex shrink-0 items-center gap-1.5 rounded border border-error-light bg-error-light px-2 py-0.5 text-mini font-medium text-error">
                  <span className="h-1.5 w-1.5 rounded-full bg-error" />
                  <span>{t('plugins:llm.builtinError')}</span>
                </span>
              ) : (
                <span className="inline-flex shrink-0 items-center gap-1.5 rounded border border-border bg-muted px-2 py-0.5 text-mini font-medium text-foreground">
                  <span
                    className={cn(
                      'h-1.5 w-1.5 rounded-full',
                      isRunning
                        ? 'bg-success'
                        : builtinStatus.deliberately_stopped
                          ? 'bg-warning'
                          : 'bg-muted-foreground'
                    )}
                  />
                  <span>
                    {isRunning
                      ? builtinIsActive
                        ? t('plugins:llm.active')
                        : t('plugins:llm.builtinRunning')
                      : builtinStatus.deliberately_stopped
                        ? t('plugins:llm.builtinStopped')
                        : t('plugins:llm.builtinEngineStopped')}
                  </span>
                </span>
              )
            ) : (
              <span
                className={cn(
                  'inline-flex shrink-0 items-center gap-1 rounded px-2 py-0.5 text-mini font-medium tabular-nums',
                  builtinInfo.pillClass
                )}
              >
                {builtinInfo.text}
              </span>
            )}
          </div>
          <p className="mt-1 text-xs leading-relaxed text-muted-foreground">
            {builtinStatus.installed
              ? t('plugins:llm.builtinInstalledDesc')
              : t('plugins:llm.builtinDesc')}
          </p>
        </div>

        {/* Inline Actions — Admin only */}
        {isAdmin && (
          <div className="flex flex-wrap items-center gap-1.5 lg:shrink-0 lg:pt-0.5">
            {isDownloading ? (
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={onOpenWizardProgress}
              >
                {t('plugins:llm.builtinViewDetails')}
              </Button>
            ) : !builtinStatus.installed ? (
              <Button
                type="button"
                size="sm"
                onClick={onOpenWizardPicker}
                disabled={!!builtinBusyAction}
              >
                <Download className="mr-1.5 h-3.5 w-3.5" />
                {t('plugins:llm.builtinDownload')}
              </Button>
            ) : (
              <>
                {isRunning ? (
                  <>
                    {!builtinIsActive && (
                      <Button
                        type="button"
                        size="sm"
                        onClick={() => onAction('activate')}
                        disabled={!!builtinBusyAction}
                      >
                        {builtinBusyAction === 'activate' ? (
                          <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />
                        ) : (
                          <Zap className="mr-1.5 h-3.5 w-3.5" />
                        )}
                        {t('plugins:llm.builtinActivate')}
                      </Button>
                    )}
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      onClick={onOpenWizardPicker}
                      disabled={!!builtinBusyAction}
                    >
                      {t('plugins:llm.switchModel')}
                    </Button>
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      onClick={() => onAction('stop')}
                      disabled={!!builtinBusyAction}
                    >
                      {builtinBusyAction === 'stop' ? (
                        <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />
                      ) : (
                        <Power className="mr-1.5 h-3.5 w-3.5" />
                      )}
                      {t('plugins:llm.builtinStop')}
                    </Button>
                  </>
                ) : (
                  <>
                    <Button
                      type="button"
                      size="sm"
                      onClick={() => onAction('restart')}
                      disabled={!!builtinBusyAction}
                    >
                      {builtinBusyAction === 'restart' ? (
                        <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />
                      ) : builtinStatus.deliberately_stopped ? (
                        <Play className="mr-1.5 h-3.5 w-3.5" />
                      ) : (
                        <RotateCw className="mr-1.5 h-3.5 w-3.5" />
                      )}
                      {builtinStatus.deliberately_stopped
                        ? t('plugins:llm.builtinStart')
                        : t('plugins:llm.builtinRestart')}
                    </Button>
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      onClick={onOpenWizardPicker}
                      disabled={!!builtinBusyAction}
                    >
                      {t('plugins:llm.switchModel')}
                    </Button>
                  </>
                )}
                <IconButton
                  type="button"
                  size="sm"
                  title={t('plugins:llm.builtinDelete')}
                  aria-label={t('plugins:llm.builtinDelete')}
                  className="hover:bg-error-light hover:text-error"
                  onClick={() => onAction('delete')}
                  disabled={!!builtinBusyAction}
                >
                  {builtinBusyAction === 'delete' ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Trash2 className="h-3.5 w-3.5" />
                  )}
                </IconButton>
              </>
            )}
          </div>
        )}
      </div>

      {/* Middle feedback zone: Download progress / Errors / Low-memory warning */}
      {hasFeedback && (
        <div className="space-y-2.5 px-4 pb-3">
          {isDownloading && (
            <div className="space-y-1.5 rounded-lg border border-border bg-muted-20 p-3">
              <Progress value={builtinInfo.percent ?? 0} className="h-1.5" />
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground tabular-nums">
                <span>{t('plugins:llm.builtinWizardDownloadingHint')}</span>
                {hasByteProgress && (
                  <span className="shrink-0 font-mono">
                    {totalBytes && totalBytes > 0
                      ? `${formatStorageBytes(downloadedBytes)} / ${formatStorageBytes(totalBytes)}`
                      : formatStorageBytes(downloadedBytes)}
                  </span>
                )}
              </div>
            </div>
          )}
          {isError && builtinStatus.error && (
            <div className="flex items-start gap-2 rounded-lg border border-error-light bg-error-light px-3 py-2 text-error">
              <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
              <span
                className="min-w-0 flex-1 text-xs leading-snug break-words [overflow-wrap:anywhere]"
                title={builtinStatus.error}
              >
                {t('plugins:llm.builtinEngineError', { message: builtinStatus.error })}
              </span>
            </div>
          )}
          {builtinStatus.installed && builtinStatus.memory_ok === false && (
            <div className="flex items-start gap-2 rounded-lg border border-warning-light bg-warning-light px-3 py-2 text-warning">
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
        </div>
      )}

      {/* Footer metadata strip: subtle inline chips for Engine / Vision / Runtime */}
      {hasFooter && (
        <div className="flex flex-wrap items-center gap-2 border-t border-border px-4 py-2.5 text-xs">
          {builtinStatus.installed && !isDownloading && (
            <button
              type="button"
              disabled={!isAdmin || !!builtinBusyAction}
              title={[
                t('plugins:llm.builtinEngineSettings'),
                gpuTitle(builtinStatus.gpu_offload),
              ]
                .filter(Boolean)
                .join(' · ')}
              onClick={() => {
                if (isAdmin) onOpenMainEngineSettings()
              }}
              className={CHIP_BUTTON_CLASS}
            >
              <span className="font-medium text-foreground">
                {t('plugins:llm.builtinMainEngine')}
              </span>
              <span className="truncate font-mono text-mini">
                ctx {fmtCtx(builtinStatus.ctx ?? builtinStatus.default_ctx)}
                {builtinStatus.kv_cache && ` · ${builtinStatus.kv_cache}`}
                {gpuSeg(builtinStatus.gpu_offload)}
              </span>
              {isAdmin && <Settings2 className="h-3 w-3 shrink-0 opacity-65" />}
            </button>
          )}

          {builtinStatus.installed && !isDownloading && builtinStatus.companion && (
            <button
              type="button"
              disabled={!isAdmin}
              title={`${t('plugins:llm.companionSettings')} · ${builtinStatus.companion.name}`}
              onClick={() => {
                if (isAdmin) onOpenCompanionSettings()
              }}
              className={CHIP_BUTTON_CLASS}
            >
              <span
                className={cn(
                  'h-1.5 w-1.5 shrink-0 rounded-full',
                  builtinStatus.companion.running ? 'bg-success' : 'bg-muted-foreground'
                )}
              />
              <span className="font-medium text-foreground">
                {t('plugins:llm.companionLabel')}
              </span>
              <span className="max-w-[140px] truncate font-mono text-mini">
                {builtinStatus.companion.name}
              </span>
              {isAdmin && <Settings2 className="h-3 w-3 shrink-0 opacity-65" />}
            </button>
          )}

          {!isDownloading && builtinStatus.decision && (
            <button
              type="button"
              disabled={!isAdmin || !!builtinBusyAction}
              title={`${t('plugins:llm.decisionCompanionSettings')} · ${builtinStatus.decision.name} (:${builtinStatus.decision.port}${builtinStatus.decision.ctx ? `, ctx ${fmtCtx(builtinStatus.decision.ctx)}` : ''})`}
              onClick={() => {
                if (isAdmin) onOpenDecisionSettings()
              }}
              className={CHIP_BUTTON_CLASS}
            >
              <span
                className={cn(
                  'h-1.5 w-1.5 shrink-0 rounded-full',
                  builtinStatus.decision.running ? 'bg-success' : 'bg-muted-foreground'
                )}
              />
              <span className="font-medium text-foreground">
                {t('plugins:llm.decisionCompanionLabel')}
              </span>
              <span className="max-w-[140px] truncate font-mono text-mini">
                {builtinStatus.decision.name}
              </span>
              {isAdmin && <Settings2 className="h-3 w-3 shrink-0 opacity-65" />}
            </button>
          )}

          {!isDownloading && !builtinStatus.decision && externalDecisionInstance && (
            <button
              type="button"
              disabled={!isAdmin || !!builtinBusyAction}
              title={`${t('plugins:llm.decisionCompanionSettings')} · ${externalDecisionInstance.name || externalDecisionInstance.model}`}
              onClick={() => {
                if (isAdmin) onOpenDecisionSettings()
              }}
              className={CHIP_BUTTON_CLASS}
            >
              <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-success" />
              <span className="font-medium text-foreground">
                {t('plugins:llm.decisionCompanionLabel')}
              </span>
              <span className="max-w-[140px] truncate font-mono text-mini">
                {externalDecisionInstance.name || externalDecisionInstance.model}
              </span>
              {isAdmin && <Settings2 className="h-3 w-3 shrink-0 opacity-65" />}
            </button>
          )}

          {!isDownloading && !builtinStatus.decision && !externalDecisionInstance && isAdmin && (() => {
            const disabledCount = builtinStatus.installed_decision_models?.length ?? 0
            return (
              <button
                type="button"
                disabled={!!builtinBusyAction}
                title={
                  disabledCount > 0
                    ? t('plugins:llm.decisionCompanionDisabledHint')
                    : t('plugins:llm.decisionCompanionSetupHint')
                }
                onClick={onOpenWizardPicker}
                className={CHIP_BUTTON_CLASS}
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
          })()}

          {builtinStatus.runtime && (
            <button
              type="button"
              disabled={!isAdmin}
              title={builtinStatus.runtime.active.path ?? t('plugins:llm.runtimeSettings')}
              onClick={() => {
                if (isAdmin) onOpenRuntimeDialog()
              }}
              className={CHIP_BUTTON_CLASS}
            >
              <span className="font-medium text-foreground">
                {t('plugins:llm.runtimeLabel')}
              </span>
              <span className="truncate font-mono text-mini">
                {(
                  builtinStatus.runtime.override_variant ??
                  builtinStatus.runtime.detected_variant
                ).toUpperCase()}
                {builtinStatus.runtime.active.tag
                  ? ` · ${builtinStatus.runtime.active.tag}`
                  : ''}
              </span>
              {builtinStatus.runtime.upgrading ? (
                <Loader2 className="h-3 w-3 shrink-0 animate-spin" />
              ) : isAdmin && builtinStatus.runtime.update_available ? (
                <span className="rounded-full bg-primary px-1.5 py-0.5 text-nano font-medium leading-none text-primary-foreground">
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
  )
}
