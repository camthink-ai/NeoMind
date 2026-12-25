import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Loader2, Scale, Trash2 } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { UnifiedFormDialog } from '@/components/dialog/UnifiedFormDialog'
import { confirm } from '@/hooks/use-confirm'
import { toast } from '@/hooks/use-toast'
import { api } from '@/lib/api'
import type { BuiltinLlmStatus } from '@/types'
import { fmtCtx, gpuTitle } from './types'

interface DecisionCompanionDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  builtinStatus: BuiltinLlmStatus | null
  invalidateAndSyncStore: () => Promise<void>
  onOpenWizardPicker?: () => void
}

export function DecisionCompanionDialog({
  open,
  onOpenChange,
  builtinStatus,
  invalidateAndSyncStore,
  onOpenWizardPicker,
}: DecisionCompanionDialogProps) {
  const { t } = useTranslation(['plugins', 'common'])
  const [busy, setBusy] = useState(false)
  const [testing, setTesting] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [testMs, setTestMs] = useState<number | null>(null)

  useEffect(() => {
    if (!open) return
    setError(null)
    setTestMs(null)
  }, [open])

  const handleClose = () => {
    onOpenChange(false)
    setError(null)
    setTestMs(null)
  }

  const handleRestart = async () => {
    setBusy(true)
    setError(null)
    try {
      await api.restartBuiltinLlm({ decision_only: true })
      toast({ title: t('plugins:llm.builtinRestarted') })
      handleClose()
      await invalidateAndSyncStore()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  const handleDelete = async () => {
    const target = builtinStatus?.decision
    if (!target) return
    const confirmed = await confirm({
      title: t('plugins:llm.decisionCompanionSettings'),
      description: t('plugins:llm.decisionCompanionConfirmDelete'),
      confirmText: t('common:delete', { defaultValue: 'Delete' }),
      cancelText: t('common:cancel', { defaultValue: 'Cancel' }),
      variant: 'destructive',
    })
    if (!confirmed) return
    setBusy(true)
    setError(null)
    try {
      await api.deleteBuiltinLlmModel(target.model_id)
      toast({ title: t('plugins:llm.decisionCompanionDeleted') })
      handleClose()
      await invalidateAndSyncStore()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  const handleTest = async () => {
    const target = builtinStatus?.decision
    if (!target) return
    setTesting(true)
    setError(null)
    setTestMs(null)
    try {
      const res = await api.runLlmDecision({
        backend_id: `builtin-decision-${target.model_id}`,
        state: 'Health check: server room temperature is normal at 22C.',
        questions: {
          ok: {
            type: 'noul',
            instructions: 'Is this temperature reading normal?',
          },
        },
      })
      setTestMs(res.latency_ms)
      toast({
        title: t('plugins:llm.decisionCompanionTestOk', { ms: res.latency_ms }),
      })
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setTesting(false)
    }
  }

  return (
    <UnifiedFormDialog
      open={open}
      onOpenChange={(o) => {
        onOpenChange(o)
        if (!o) {
          setError(null)
          setTestMs(null)
        }
      }}
      title={t('plugins:llm.decisionCompanionSettings')}
      icon={<Scale className="h-5 w-5 text-muted-foreground" />}
      className="z-[110]"
      isSubmitting={busy}
      submitError={error ?? undefined}
      footer={
        <div
          data-testid="decision-companion-footer"
          className="flex w-full flex-wrap items-center justify-between gap-2"
        >
          <div>
            {builtinStatus?.decision && (
              <Button
                size="sm"
                variant="ghost"
                type="button"
                className="text-destructive hover:text-destructive"
                disabled={busy || testing}
                onClick={handleDelete}
              >
                <Trash2 className="mr-1 h-3.5 w-3.5" />
                {t('common:delete', { defaultValue: 'Delete' })}
              </Button>
            )}
          </div>
          <div className="ml-auto flex flex-wrap items-center gap-2">
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={busy}
              onClick={handleClose}
            >
              {t('common:cancel', { defaultValue: 'Cancel' })}
            </Button>
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={testing || busy || !builtinStatus?.decision?.running}
              onClick={handleTest}
            >
              {testing && <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />}
              {t('plugins:llm.decisionCompanionTestBtn')}
            </Button>
            <Button
              type="button"
              size="sm"
              disabled={busy || testing || !builtinStatus?.decision}
              onClick={handleRestart}
            >
              {busy && <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />}
              {t('plugins:llm.decisionCompanionRestart')}
            </Button>
          </div>
        </div>
      }
    >
      {builtinStatus?.decision && (
        <div className="space-y-2 rounded-lg border border-border bg-muted-20 p-3 text-xs">
          <div className="flex items-center justify-between gap-2">
            <span className="min-w-0 truncate font-medium text-foreground">
              {builtinStatus.decision.name}
            </span>
            <span className="inline-flex shrink-0 items-center gap-1.5 rounded border border-border bg-card px-2 py-0.5 text-mini font-medium text-foreground">
              <span
                className={`h-1.5 w-1.5 rounded-full ${
                  builtinStatus.decision.running ? 'bg-success' : 'bg-muted-foreground'
                }`}
              />
              {builtinStatus.decision.running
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
          {(testMs != null || onOpenWizardPicker) && (
            <div className="flex items-center justify-between gap-2 border-t border-border pt-2">
              {testMs != null ? (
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
                    onOpenChange(false)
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
    </UnifiedFormDialog>
  )
}
