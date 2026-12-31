import type { ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import {
  AlertCircle,
  CheckCircle2,
  Download,
  Loader2,
  Power,
  RotateCcw,
  WifiOff,
} from 'lucide-react'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Progress } from '@/components/ui/progress'
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select'
import { FormField } from '@/components/ui/field'
import { UnifiedFormDialog } from '@/components/dialog/UnifiedFormDialog'
import { NETWORK_ERROR_RE, type DownloadProgressState, type WizardPhase } from './types'

export function WizardInfoTile({
  icon,
  label,
  value,
}: {
  icon: ReactNode
  label: string
  value: string
}) {
  return (
    <div className="rounded-lg border border-border bg-card p-3">
      <div className="flex items-center gap-1.5 text-muted-foreground">
        {icon}
        <span className="text-xs">{label}</span>
      </div>
      <p className="mt-1.5 text-sm font-medium text-foreground leading-snug">{value}</p>
    </div>
  )
}

interface WizardStatusPhaseViewProps {
  phase: Exclude<WizardPhase, 'idle'>
  downloadingModelName: string | null
  progress: DownloadProgressState
  readyActivated: boolean
  canActivateMain?: boolean
  engineStopped: boolean
  errorMsg: string | null
  onCancelDownload: () => void
  onRestartEngine: () => void
  onActivate: () => void
  onRetry: () => void
  onBackToPicker?: () => void
}

export function WizardStatusPhaseView({
  phase,
  downloadingModelName,
  progress,
  readyActivated,
  canActivateMain = true,
  engineStopped,
  errorMsg,
  onCancelDownload,
  onRestartEngine,
  onActivate,
  onRetry,
  onBackToPicker,
}: WizardStatusPhaseViewProps) {
  const { t } = useTranslation(['plugins', 'common'])

  if (phase === 'loading') {
    return (
      <div className="flex items-center justify-center gap-2 py-8 text-muted-foreground">
        <Loader2 className="h-5 w-5 animate-spin" />
        <span className="text-sm">{t('common:loading')}</span>
      </div>
    )
  }

  if (phase === 'downloading') {
    return (
      <div className="space-y-3 rounded-lg border border-border bg-card p-5">
        <div className="flex items-center justify-between gap-3">
          <span className="text-sm font-medium text-foreground">
            {downloadingModelName ? `${downloadingModelName} · ` : ''}
            {progress.percent != null
              ? t('plugins:llm.builtinDownloading', { percent: progress.percent })
              : t('plugins:llm.builtinDownloadingNoProgress')}
          </span>
          <div className="flex items-center gap-2">
            <Download className="h-4 w-4 shrink-0 text-muted-foreground" />
            <Button
              size="sm"
              variant="ghost"
              className="h-7 px-2 text-xs sm:h-7"
              onClick={onCancelDownload}
            >
              {t('common:cancel', 'Cancel')}
            </Button>
          </div>
        </div>
        <Progress value={progress.percent ?? 0} />
        <p className="text-xs text-muted-foreground">
          {t('plugins:llm.builtinWizardDownloadingHint')}
        </p>
      </div>
    )
  }

  if (phase === 'starting') {
    return (
      <div className="flex items-center justify-center gap-2 py-8 text-muted-foreground">
        <Loader2 className="h-5 w-5 animate-spin" />
        <span className="text-sm">{t('plugins:llm.builtinWizardStarting')}</span>
      </div>
    )
  }

  if (phase === 'activating') {
    return (
      <div className="flex items-center justify-center gap-2 py-8 text-muted-foreground">
        <Loader2 className="h-5 w-5 animate-spin" />
        <span className="text-sm">{t('plugins:llm.builtinWizardActivating')}</span>
      </div>
    )
  }

  if (phase === 'ready') {
    return (
      <div className="space-y-4 rounded-lg border border-border bg-card p-5">
        <div className="flex items-start gap-3">
          <CheckCircle2 className="h-6 w-6 shrink-0 text-success" />
          <div className="min-w-0 flex-1">
            <h3 className="text-base font-semibold text-foreground">
              {t('plugins:llm.builtinWizardReady')}
            </h3>
            <p className="mt-1 text-sm text-muted-foreground leading-relaxed">
              {readyActivated
                ? t('plugins:llm.builtinWizardReadyDesc')
                : t('plugins:llm.builtinWizardReadyNotActive')}
            </p>
          </div>
        </div>
        {engineStopped && (
          <div className="flex items-center justify-between gap-3 rounded-md bg-warning-light px-3 py-2 text-warning">
            <span className="text-xs font-medium">
              {t('plugins:llm.builtinWizardEngineStopped')}
            </span>
            <Button size="sm" variant="outline" onClick={onRestartEngine}>
              <RotateCcw className="mr-1.5 h-3.5 w-3.5" />
              {t('plugins:llm.builtinWizardRestartEngine')}
            </Button>
          </div>
        )}
        {canActivateMain && !readyActivated && !engineStopped && (
          <Button size="lg" className="w-full" onClick={onActivate}>
            <Power className="mr-2 h-4 w-4" />
            {t('plugins:llm.builtinWizardActivate')}
          </Button>
        )}
      </div>
    )
  }

  return (
    <div className="space-y-4 rounded-lg border border-error-light bg-error-light px-4 py-3">
      <div className="flex items-start gap-3">
        <AlertCircle className="h-5 w-5 shrink-0 text-error" />
        <div className="min-w-0 flex-1">
          <h3 className="text-sm font-semibold text-error">
            {t('plugins:llm.builtinWizardErrorTitle')}
          </h3>
          {errorMsg && (
            <p className="mt-1 text-xs text-muted-foreground break-words">
              {t('plugins:llm.builtinWizardErrorDesc', { message: errorMsg })}
            </p>
          )}
          {errorMsg && NETWORK_ERROR_RE.test(errorMsg) && (
            <p className="mt-1.5 flex items-center gap-1.5 text-xs text-warning">
              <WifiOff className="h-3.5 w-3.5 shrink-0" />
              {t('plugins:llm.builtinNetworkHint')}
            </p>
          )}
        </div>
      </div>
      <div className="flex flex-col gap-2 sm:flex-row">
        <Button size="lg" className="w-full flex-1" variant="secondary" onClick={onRetry}>
          <RotateCcw className="mr-2 h-4 w-4" />
          {t('common:retry')}
        </Button>
        {onBackToPicker && (
          <Button size="lg" className="w-full sm:w-auto" variant="outline" onClick={onBackToPicker}>
            {t('plugins:llm.switchModel')}
          </Button>
        )}
      </div>
    </div>
  )
}

interface ImportLocalModelDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  importBusy: boolean
  importLocalPath: string
  onPathChange: (path: string) => void
  importRole?: 'main' | 'vlm' | 'decision'
  onRoleChange?: (role: 'main' | 'vlm' | 'decision') => void
  submitError?: string | null
  onConfirm: () => Promise<void>
}

export function ImportLocalModelDialog({
  open,
  onOpenChange,
  importBusy,
  importLocalPath,
  onPathChange,
  importRole = 'main',
  onRoleChange,
  submitError,
  onConfirm,
}: ImportLocalModelDialogProps) {
  const { t } = useTranslation(['plugins'])
  return (
    <UnifiedFormDialog
      open={open}
      onOpenChange={onOpenChange}
      title={t('plugins:llm.builtinImportLocal', 'Import local GGUF')}
      width="sm"
      isSubmitting={importBusy}
      submitDisabled={!importLocalPath.trim()}
      onSubmit={onConfirm}
    >
      <div className="space-y-3">
        <p className="text-sm text-muted-foreground leading-relaxed">
          {t('plugins:llm.builtinImportLocalPrompt')}
        </p>
        {onRoleChange && (
          <FormField label={t('plugins:llm.builtinImportRoleLabel')}>
            <Select
              value={importRole}
              onValueChange={(v) => onRoleChange(v as 'main' | 'vlm' | 'decision')}
            >
              <SelectTrigger className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="main">{t('plugins:llm.builtinImportRoleMain')}</SelectItem>
                <SelectItem value="vlm">{t('plugins:llm.builtinImportRoleVlm')}</SelectItem>
                <SelectItem value="decision">{t('plugins:llm.builtinImportRoleDecision')}</SelectItem>
              </SelectContent>
            </Select>
          </FormField>
        )}
        <Input
          autoFocus
          value={importLocalPath}
          onChange={(e) => onPathChange(e.target.value)}
          placeholder="/path/to/model.gguf or /path/to/rknn3-dir"
          onKeyDown={(e) => {
            if (e.key === 'Enter' && importLocalPath.trim() && !importBusy) {
              e.preventDefault()
              onConfirm()
            }
          }}
        />
        {submitError && (
          <div
            role="alert"
            data-testid="import-local-error"
            className="flex items-start gap-2 rounded-md border border-error-light bg-error-light px-3 py-2 text-xs text-error"
          >
            <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
            <span className="break-words">{submitError}</span>
          </div>
        )}
      </div>
    </UnifiedFormDialog>
  )
}
