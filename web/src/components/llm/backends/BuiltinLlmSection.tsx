import { useTranslation } from 'react-i18next'
import {
  AlertTriangle,
  BrainCircuit,
  Download,
  Loader2,
  Play,
  Power,
  Settings2,
  Trash2,
  Zap,
} from 'lucide-react'
import { Button } from '@/components/ui/button'
import { Progress } from '@/components/ui/progress'
import { cn } from '@/lib/utils'
import type { BuiltinLlmStatus } from '@/types'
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
  builtinIsActive: boolean
  isAdmin: boolean
  builtinBusyAction: BuiltinAction | null
  onAction: (action: BuiltinAction) => void
  onOpenWizardPicker: () => void
  onOpenMainEngineSettings: () => void
  onOpenCompanionSettings: () => void
  onOpenRuntimeDialog: () => void
}

export function BuiltinLlmSection({
  builtinStatus,
  builtinIsActive,
  isAdmin,
  builtinBusyAction,
  onAction,
  onOpenWizardPicker,
  onOpenMainEngineSettings,
  onOpenCompanionSettings,
  onOpenRuntimeDialog,
}: BuiltinLlmSectionProps) {
  const { t } = useTranslation(['plugins', 'common'])

  const installedModelName = builtinStatus.model_name
    ? builtinStatus.model_name
    : builtinStatus.model_id
      ? (BUILTIN_MODEL_NAMES[builtinStatus.model_id] ?? builtinStatus.model_id)
      : null

  const builtinInfo = getBuiltinStatusInfo(builtinStatus, t)

  return (
    <div className="mb-4 rounded-xl border border-border bg-card p-4 space-y-3">
      {/* Top Row: Identity + Primary Actions */}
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
                          : 'bg-muted-foreground'
                    )}
                  />
                  <span>
                    {builtinStatus.server_state === 'running'
                      ? builtinIsActive
                        ? t('plugins:llm.active')
                        : t('plugins:llm.companionRunning')
                      : builtinStatus.deliberately_stopped
                        ? t('plugins:llm.builtinStopped')
                        : t('plugins:llm.companionStopped')}
                  </span>
                </span>
              ) : (
                <span
                  className={cn(
                    'inline-flex h-5 shrink-0 items-center gap-1 rounded px-2 text-[11px] font-medium',
                    builtinInfo.pillClass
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
                onClick={onOpenWizardPicker}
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
                  onClick={onOpenWizardPicker}
                  disabled={!!builtinBusyAction}
                >
                  {t('plugins:llm.switchModel')}
                </Button>
                {builtinStatus.deliberately_stopped ? (
                  <Button
                    size="sm"
                    onClick={() => onAction('restart')}
                    disabled={!!builtinBusyAction}
                  >
                    {builtinBusyAction === 'restart' ? (
                      <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />
                    ) : (
                      <Play className="mr-1.5 h-3.5 w-3.5" />
                    )}
                    {t('plugins:llm.builtinStart')}
                  </Button>
                ) : (
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={() => onAction('stop')}
                    disabled={!!builtinBusyAction || builtinStatus.server_state !== 'running'}
                  >
                    {builtinBusyAction === 'stop' ? (
                      <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />
                    ) : (
                      <Power className="mr-1.5 h-3.5 w-3.5" />
                    )}
                    {t('plugins:llm.builtinStop')}
                  </Button>
                )}
                {!builtinIsActive && (
                  <Button
                    size="sm"
                    onClick={() => onAction('activate')}
                    disabled={!!builtinBusyAction || builtinStatus.server_state !== 'running'}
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
                  size="icon-sm"
                  variant="ghost"
                  title={t('plugins:llm.builtinDelete')}
                  aria-label={t('plugins:llm.builtinDelete')}
                  className="text-muted-foreground hover:bg-error-light hover:text-error"
                  onClick={() => onAction('delete')}
                  disabled={!!builtinBusyAction}
                >
                  {builtinBusyAction === 'delete' ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Trash2 className="h-3.5 w-3.5" />
                  )}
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
          <span
            className="min-w-0 flex-1 text-xs leading-snug break-words [overflow-wrap:anywhere]"
            title={builtinStatus.error}
          >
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

      {/* Compact Metadata Strip: subtle inline chips for Engine / Vision / Runtime */}
      {((builtinStatus.installed && builtinStatus.server_state !== 'downloading') ||
        builtinStatus.runtime) && (
        <div className="flex flex-wrap items-center gap-2 border-t border-glass-border pt-2.5 text-xs">
          {builtinStatus.installed && builtinStatus.server_state !== 'downloading' && (
            <button
              type="button"
              disabled={!isAdmin || !!builtinBusyAction}
              title={`${t('plugins:llm.builtinEngineSettings')} · ${gpuTitle(builtinStatus.gpu_offload) ?? ''}`}
              onClick={() => {
                if (isAdmin) onOpenMainEngineSettings()
              }}
              className="inline-flex h-7 min-h-0 max-w-full items-center gap-1.5 rounded-lg border border-border bg-muted-20 px-2.5 text-muted-foreground transition-colors hover:bg-muted-30 hover:text-foreground disabled:cursor-default disabled:opacity-75 disabled:hover:bg-muted-20 disabled:hover:text-muted-foreground"
            >
              <span className="font-medium text-foreground">
                {t('plugins:llm.builtinMainEngine')}
              </span>
              <span className="truncate font-mono text-[11px]">
                ctx {fmtCtx(builtinStatus.ctx ?? builtinStatus.default_ctx)}
                {builtinStatus.kv_cache && ` · ${builtinStatus.kv_cache}`}
                {gpuSeg(builtinStatus.gpu_offload)}
              </span>
              {isAdmin && <Settings2 className="h-3 w-3 shrink-0 opacity-65" />}
            </button>
          )}

          {builtinStatus.installed &&
            builtinStatus.server_state !== 'downloading' &&
            builtinStatus.companion && (
              <button
                type="button"
                disabled={!isAdmin}
                title={`${t('plugins:llm.companionSettings')} · ${builtinStatus.companion.name}`}
                onClick={() => {
                  if (isAdmin) onOpenCompanionSettings()
                }}
                className="inline-flex h-7 min-h-0 max-w-full items-center gap-1.5 rounded-lg border border-border bg-muted-20 px-2.5 text-muted-foreground transition-colors hover:bg-muted-30 hover:text-foreground disabled:cursor-default disabled:opacity-75 disabled:hover:bg-muted-20 disabled:hover:text-muted-foreground"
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
                if (isAdmin) onOpenRuntimeDialog()
              }}
              className="inline-flex h-7 min-h-0 max-w-full items-center gap-1.5 rounded-lg border border-border bg-muted-20 px-2.5 text-muted-foreground transition-colors hover:bg-muted-30 hover:text-foreground disabled:cursor-default disabled:opacity-75 disabled:hover:bg-muted-20 disabled:hover:text-muted-foreground"
            >
              <span className="font-medium text-foreground">
                {t('plugins:llm.runtimeLabel')}
              </span>
              <span className="truncate font-mono text-[11px]">
                {(
                  builtinStatus.runtime.override_variant ??
                  builtinStatus.runtime.detected_variant
                ).toUpperCase()}{' '}
                · {builtinStatus.runtime.active.tag}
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
  )
}
