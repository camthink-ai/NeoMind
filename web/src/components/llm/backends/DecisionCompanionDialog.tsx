import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Loader2, Scale, Trash2 } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { UnifiedFormDialog } from '@/components/dialog/UnifiedFormDialog'
import { confirm } from '@/hooks/use-confirm'
import { toast } from '@/hooks/use-toast'
import { api } from '@/lib/api'
import type {
  BuiltinLlmStatus,
  LlmBackendInstance,
  SystemOnePolicyUpdate,
  SystemOneStatsResponse,
} from '@/types'
import {
  PILLAR_BOUNDS_BY_KEY,
  buildPillarDrafts,
  isNotFoundError,
  type PillarDraft,
} from './decisionCompanionMeta'
import { DecisionRuntimeCards } from './DecisionRuntimeCards'
import { DecisionTelemetryPanel } from './DecisionTelemetryPanel'

interface DecisionCompanionDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  builtinStatus: BuiltinLlmStatus | null
  externalDecisionInstance?: LlmBackendInstance | null
  /** True when opened from an external decision backend card in BackendDetailView. */
  focusExternal?: boolean
  invalidateAndSyncStore: () => Promise<void>
  onOpenWizardPicker?: () => void
  onConnectExternalDecision?: () => void
}

export function DecisionCompanionDialog({
  open,
  onOpenChange,
  builtinStatus,
  externalDecisionInstance,
  focusExternal = false,
  invalidateAndSyncStore,
  onOpenWizardPicker,
  onConnectExternalDecision,
}: DecisionCompanionDialogProps) {
  const { t } = useTranslation(['plugins', 'common'])
  const [busy, setBusy] = useState(false)
  const [testing, setTesting] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [testMs, setTestMs] = useState<number | null>(null)
  const [stats, setStats] = useState<SystemOneStatsResponse | null>(null)
  const [tuningOpen, setTuningOpen] = useState(false)
  const [pillarDrafts, setPillarDrafts] = useState<Record<string, PillarDraft>>({})
  const requestSeqRef = useRef(0)

  const resetDialogState = () => {
    requestSeqRef.current += 1
    setBusy(false)
    setTesting(false)
    setError(null)
    setTestMs(null)
    setStats(null)
    setTuningOpen(false)
    setPillarDrafts({})
  }

  useEffect(() => {
    const seq = ++requestSeqRef.current
    if (!open) {
      setBusy(false)
      setTesting(false)
      setStats(null)
      setTuningOpen(false)
      setPillarDrafts({})
      return
    }
    setError(null)
    setTestMs(null)
    if (typeof api.getSystemOneStats !== 'function') return
    api
      .getSystemOneStats()
      .then((res) => {
        if (requestSeqRef.current !== seq) return
        setStats(res)
        setPillarDrafts(buildPillarDrafts(res.pillars_config))
      })
      .catch((e) => {
        if (requestSeqRef.current !== seq) return
        // Older backends omit `/api/stats/systemone` (404); surface unexpected errors.
        if (!isNotFoundError(e)) {
          setError(e instanceof Error ? e.message : String(e))
        }
      })
  }, [open])

  const handleClose = () => {
    resetDialogState()
    onOpenChange(false)
  }

  const handleRestart = async () => {
    const seq = requestSeqRef.current
    setBusy(true)
    setError(null)
    try {
      await api.restartBuiltinLlm({ decision_only: true })
      if (requestSeqRef.current !== seq) return
      toast({ title: t('plugins:llm.builtinRestarted') })
      handleClose()
      await invalidateAndSyncStore()
    } catch (e) {
      if (requestSeqRef.current !== seq) return
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      if (requestSeqRef.current === seq) setBusy(false)
    }
  }

  const handleDelete = async () => {
    const target = builtinStatus?.decision
    if (!target) return
    const seq = requestSeqRef.current
    const confirmed = await confirm({
      title: t('plugins:llm.decisionCompanionSettings'),
      description: t('plugins:llm.decisionCompanionConfirmDelete'),
      confirmText: t('common:delete', { defaultValue: 'Delete' }),
      cancelText: t('common:cancel', { defaultValue: 'Cancel' }),
      variant: 'destructive',
    })
    if (!confirmed || requestSeqRef.current !== seq) return
    setBusy(true)
    setError(null)
    try {
      await api.deleteBuiltinLlmModel(target.model_id)
      if (requestSeqRef.current !== seq) return
      toast({ title: t('plugins:llm.decisionCompanionDeleted') })
      handleClose()
      await invalidateAndSyncStore()
    } catch (e) {
      if (requestSeqRef.current !== seq) return
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      if (requestSeqRef.current === seq) setBusy(false)
    }
  }

  const globalDisabled = stats?.gateway?.global_enabled === false
  const runtimeDetached = stats?.gateway?.runtime_detached === true
  const showBuiltinCard = Boolean(builtinStatus?.decision) && !focusExternal
  const showExternalCard =
    Boolean(externalDecisionInstance) ||
    (!builtinStatus?.decision && Boolean(stats?.runtime?.configured))

  // Match backend resolve_decision_runtime(None) priority: external decision
  // instances take precedence over builtin-decision-* when both are present.
  const canTestRuntime =
    !globalDisabled &&
    !runtimeDetached &&
    (focusExternal
      ? Boolean(externalDecisionInstance)
      : Boolean(externalDecisionInstance) ||
        Boolean(builtinStatus?.decision?.running) ||
        Boolean(stats?.runtime?.configured))

  const handleTest = async () => {
    const target = builtinStatus?.decision
    if (!canTestRuntime) return
    const seq = requestSeqRef.current
    setTesting(true)
    setError(null)
    setTestMs(null)
    try {
      const backendId = externalDecisionInstance
        ? externalDecisionInstance.id
        : target?.running
          ? `builtin-decision-${target.model_id}`
          : undefined
      const res = await api.runLlmDecision({
        ...(backendId ? { backend_id: backendId } : {}),
        state: 'Health check: server room temperature is normal at 22C.',
        questions: {
          ok: {
            type: 'noul',
            instructions: 'Is this temperature reading normal?',
          },
        },
      })
      if (requestSeqRef.current !== seq) return
      setTestMs(res.latency_ms)
      toast({
        title: t('plugins:llm.decisionCompanionTestOk', { ms: res.latency_ms }),
      })
    } catch (e) {
      if (requestSeqRef.current !== seq) return
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      if (requestSeqRef.current === seq) setTesting(false)
    }
  }

  const applyPolicyUpdate = async (patch: SystemOnePolicyUpdate) => {
    if (typeof api.updateSystemOnePolicy !== 'function') return
    const seq = requestSeqRef.current
    setBusy(true)
    setError(null)
    try {
      const updated = await api.updateSystemOnePolicy(patch)
      if (requestSeqRef.current !== seq) return
      setStats(updated)
      const freshDrafts = buildPillarDrafts(updated.pillars_config)
      const patchedKeys = patch.pillars ? Object.keys(patch.pillars) : []
      setPillarDrafts((prev) => {
        if (patchedKeys.length === 0) return { ...freshDrafts, ...prev }
        const next = { ...freshDrafts, ...prev }
        for (const k of patchedKeys) {
          if (freshDrafts[k]) next[k] = freshDrafts[k]
        }
        return next
      })
    } catch (e) {
      if (requestSeqRef.current !== seq) return
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      if (requestSeqRef.current === seq) setBusy(false)
    }
  }

  const handleApplyPillarTuning = (key: string) => {
    const draft = pillarDrafts[key]
    if (!draft) return
    const bounds = PILLAR_BOUNDS_BY_KEY[key] ?? { min: 0.01, max: 0.99 }
    const patch: { threshold?: number; timeout_ms?: number } = {}

    if (draft.threshold.trim() !== '') {
      const parsedThresh = Number(draft.threshold)
      if (!Number.isFinite(parsedThresh)) {
        setError(`Invalid threshold for ${key}`)
        return
      }
      if (parsedThresh === 0) {
        patch.threshold = 0
      } else if (parsedThresh < bounds.min || parsedThresh > bounds.max) {
        setError(`Threshold for ${key} must be 0 (reset) or between ${bounds.min} and ${bounds.max}`)
        return
      } else {
        patch.threshold = Number(parsedThresh.toFixed(3))
      }
    }

    if (draft.timeoutMs.trim() !== '') {
      const parsedTimeout = Number(draft.timeoutMs)
      if (!Number.isFinite(parsedTimeout)) {
        setError(`Invalid timeout for ${key}`)
        return
      }
      const rounded = Math.round(parsedTimeout)
      if (rounded === 0) {
        patch.timeout_ms = 0
      } else if (rounded < 50 || rounded > 30_000) {
        setError(`Timeout for ${key} must be 0 (reset) or between 50 and 30000 ms`)
        return
      } else {
        patch.timeout_ms = rounded
      }
    }

    if (patch.threshold === undefined && patch.timeout_ms === undefined) return
    void applyPolicyUpdate({ pillars: { [key]: patch } })
  }

  return (
    <UnifiedFormDialog
      open={open}
      onOpenChange={(o) => {
        if (!o) {
          resetDialogState()
        }
        onOpenChange(o)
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
            {showBuiltinCard && (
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
              disabled={testing || busy || !canTestRuntime}
              onClick={handleTest}
            >
              {testing && <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />}
              {t('plugins:llm.decisionCompanionTestBtn')}
            </Button>
            {showBuiltinCard && (
              <Button
                type="button"
                size="sm"
                disabled={busy || testing}
                onClick={handleRestart}
              >
                {busy && <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />}
                {t('plugins:llm.decisionCompanionRestart')}
              </Button>
            )}
          </div>
        </div>
      }
    >
      <div className="space-y-3">
        <DecisionRuntimeCards
          showExternalCard={showExternalCard}
          showBuiltinCard={showBuiltinCard}
          externalDecisionInstance={externalDecisionInstance}
          builtinStatus={builtinStatus}
          stats={stats}
          globalDisabled={globalDisabled}
          runtimeDetached={runtimeDetached}
          busy={busy}
          testing={testing}
          testMs={testMs}
          onCloseForNavigation={handleClose}
          onOpenWizardPicker={onOpenWizardPicker}
          onConnectExternalDecision={onConnectExternalDecision}
        />

        {stats && (
          <DecisionTelemetryPanel
            stats={stats}
            canUpdatePolicy={typeof api.updateSystemOnePolicy === 'function'}
            busy={busy}
            testing={testing}
            globalDisabled={globalDisabled}
            tuningOpen={tuningOpen}
            onToggleTuning={() => setTuningOpen((prev) => !prev)}
            pillarDrafts={pillarDrafts}
            onDraftChange={(key, next) =>
              setPillarDrafts((prev) => ({ ...prev, [key]: next }))
            }
            onApplyPillarTuning={handleApplyPillarTuning}
            onApplyPolicyUpdate={applyPolicyUpdate}
          />
        )}
      </div>
    </UnifiedFormDialog>
  )
}
