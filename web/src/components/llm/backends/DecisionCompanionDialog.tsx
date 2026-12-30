import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Loader2, Scale, SlidersHorizontal, Trash2 } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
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
import { fmtCtx, gpuTitle } from './types'

interface SysOnePillarMeta {
  key: string
  labelKey: string
  minThreshold: number
  maxThreshold: number
}

const SYSONE_PILLAR_META: ReadonlyArray<SysOnePillarMeta> = [
  { key: 'alert_triage', labelKey: 'plugins:llm.pillarAlertTriage', minThreshold: 0.5, maxThreshold: 0.95 },
  { key: 'patrol_gate', labelKey: 'plugins:llm.pillarPatrolGate', minThreshold: 0.05, maxThreshold: 0.6 },
  { key: 'injection_guard', labelKey: 'plugins:llm.pillarInjectionGuard', minThreshold: 0.25, maxThreshold: 0.95 },
  { key: 'skill_routing', labelKey: 'plugins:llm.pillarSkillRouting', minThreshold: 0.35, maxThreshold: 0.95 },
  { key: 'stop_gate', labelKey: 'plugins:llm.pillarStopGate', minThreshold: 0.5, maxThreshold: 0.99 },
  { key: 'device_discovery', labelKey: 'plugins:llm.pillarDeviceDiscovery', minThreshold: 0.35, maxThreshold: 0.95 },
  { key: 'memory_gate', labelKey: 'plugins:llm.pillarMemoryGate', minThreshold: 0.2, maxThreshold: 0.85 },
  { key: 'confirm_intent', labelKey: 'plugins:llm.pillarConfirmIntent', minThreshold: 0.7, maxThreshold: 0.99 },
  { key: 'im_agent_routing', labelKey: 'plugins:llm.pillarImAgentRouting', minThreshold: 0.3, maxThreshold: 0.95 },
  { key: 'im_outreach_gate', labelKey: 'plugins:llm.pillarImOutreachGate', minThreshold: 0.35, maxThreshold: 0.95 },
  { key: 'vision_fastpath', labelKey: 'plugins:llm.pillarVisionFastpath', minThreshold: 0.1, maxThreshold: 0.95 },
]

const PILLAR_BOUNDS_BY_KEY: Record<string, { min: number; max: number }> = Object.fromEntries(
  SYSONE_PILLAR_META.map((m) => [m.key, { min: m.minThreshold, max: m.maxThreshold }]),
)

interface PillarDraft {
  threshold: string
  timeoutMs: string
}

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

function buildPillarDrafts(
  pillarsConfig?: SystemOneStatsResponse['pillars_config'],
): Record<string, PillarDraft> {
  const drafts: Record<string, PillarDraft> = {}
  if (!pillarsConfig) return drafts
  for (const [k, cfg] of Object.entries(pillarsConfig)) {
    const thresholdText =
      typeof cfg.threshold === 'number' && Number.isFinite(cfg.threshold)
        ? String(Number(cfg.threshold.toFixed(3)))
        : ''
    drafts[k] = {
      threshold: thresholdText,
      timeoutMs: String(cfg.timeout_ms ?? ''),
    }
  }
  return drafts
}

function isNotFoundError(err: unknown): boolean {
  if (!err || typeof err !== 'object') return false
  const e = err as { status?: number; statusCode?: number; message?: string }
  if (e.status === 404 || e.statusCode === 404) return true
  return typeof e.message === 'string' && /\b404\b|not found/i.test(e.message)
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
    requestSeqRef.current += 1
    onOpenChange(false)
    setBusy(false)
    setTesting(false)
    setError(null)
    setTestMs(null)
    setStats(null)
    setTuningOpen(false)
    setPillarDrafts({})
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

  const applyPolicyUpdate = async (patch: SystemOnePolicyUpdate) => {
    if (typeof api.updateSystemOnePolicy !== 'function') return
    const seq = ++requestSeqRef.current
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
      if (requestSeqRef.current === seq) {
        setBusy(false)
      }
    }
  }

  const handleApplyPillarTuning = (key: string) => {
    const draft = pillarDrafts[key]
    if (!draft) return
    const bounds = PILLAR_BOUNDS_BY_KEY[key] ?? { min: 0.01, max: 0.99 }
    const patch: { threshold?: number; timeout_ms?: number } = {}
    const parsedThresh = Number(draft.threshold)
    if (draft.threshold.trim() !== '' && Number.isFinite(parsedThresh)) {
      patch.threshold = Math.min(bounds.max, Math.max(bounds.min, parsedThresh))
    }
    const parsedTimeout = Number(draft.timeoutMs)
    if (draft.timeoutMs.trim() !== '' && Number.isFinite(parsedTimeout)) {
      patch.timeout_ms = Math.min(30_000, Math.max(200, Math.round(parsedTimeout)))
    }
    if (patch.threshold === undefined && patch.timeout_ms === undefined) return
    void applyPolicyUpdate({ pillars: { [key]: patch } })
  }

  const builtinSupportsVision =
    builtinStatus?.decision?.supports_vision ??
    (!externalDecisionInstance ? (stats?.runtime?.supports_vision ?? null) : null)
  const externalSupportsVision =
    externalDecisionInstance?.capabilities?.decision?.supports_vision ??
    stats?.runtime?.supports_vision ??
    null
  const externalPrimitives =
    externalDecisionInstance?.capabilities?.decision?.primitives ??
    stats?.runtime?.primitives ??
    []
  const digestPendingCount =
    stats?.digest_pending_count ?? stats?.gateway?.digest_pending_count ?? 0

  return (
    <UnifiedFormDialog
      open={open}
      onOpenChange={(o) => {
        onOpenChange(o)
        if (!o) {
          requestSeqRef.current += 1
          setBusy(false)
          setTesting(false)
          setError(null)
          setTestMs(null)
          setStats(null)
          setTuningOpen(false)
          setPillarDrafts({})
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
                <span className="h-1.5 w-1.5 rounded-full bg-success" />
                {t('plugins:llm.decisionCompanionExternalBadge')}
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
                        onOpenChange(false)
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
                        onOpenChange(false)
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

        {stats && (
          <div
            data-testid="decision-telemetry-card"
            className="space-y-2 rounded-lg border border-border bg-muted-20 p-3 text-xs"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="font-medium text-foreground">
                {t('plugins:llm.decisionCompanionTelemetryTitle')}
              </span>
              <div className="flex items-center gap-2">
                <span className="font-mono text-mini text-muted-foreground tabular-nums">
                  {t('plugins:llm.decisionCompanionTelemetrySummary', {
                    calls: stats.telemetry.total_calls,
                    applied: stats.telemetry.total_applied,
                    ms: Math.round(stats.telemetry.avg_latency_ms || 0),
                  })}
                </span>
                {typeof api.updateSystemOnePolicy === 'function' && (
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    data-testid="decision-tuning-toggle"
                    className="h-6 gap-1 px-2 text-mini"
                    onClick={() => setTuningOpen((prev) => !prev)}
                  >
                    <SlidersHorizontal className="h-3 w-3" />
                    <span>{t('plugins:llm.decisionAdvancedTuning')}</span>
                  </Button>
                )}
              </div>
            </div>
            {stats.gateway && (
              <div
                data-testid="decision-gateway-status"
                className="flex flex-col gap-2 border-t border-border pt-2"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="font-mono text-mini text-muted-foreground tabular-nums">
                    {t('plugins:llm.decisionGatewayStatus', {
                      state: stats.gateway.circuit_state,
                      hits: stats.gateway.cache_hits,
                      fused: stats.gateway.fused_requests_total,
                      shed: stats.gateway.load_shed_total,
                    })}
                  </span>
                </div>
                {typeof api.updateSystemOnePolicy === 'function' && (
                  <div className="flex flex-wrap items-center gap-1.5">
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      className="h-6 px-2 text-mini"
                      disabled={busy}
                      onClick={() =>
                        void applyPolicyUpdate({
                          global_enabled: !stats.gateway?.global_enabled,
                        })
                      }
                    >
                      {stats.gateway.global_enabled
                        ? t('plugins:llm.decisionGatewayDisable')
                        : t('plugins:llm.decisionGatewayEnable')}
                    </Button>
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      className="h-6 px-2 text-mini"
                      disabled={busy}
                      onClick={() =>
                        void applyPolicyUpdate({
                          runtime_detached: !stats.gateway?.runtime_detached,
                        })
                      }
                    >
                      {stats.gateway.runtime_detached
                        ? t('plugins:llm.decisionGatewayReattach')
                        : t('plugins:llm.decisionGatewayDetach')}
                    </Button>
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      className="h-6 px-2 text-mini"
                      disabled={
                        busy ||
                        (stats.gateway.circuit_state === 'closed' &&
                          stats.gateway.consecutive_failures === 0)
                      }
                      onClick={() =>
                        void applyPolicyUpdate({
                          reset_circuit_breaker: true,
                        })
                      }
                    >
                      {t('plugins:llm.decisionGatewayResetCb')}
                    </Button>
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      className="h-6 px-2 text-mini"
                      disabled={busy || stats.gateway.cache_entries === 0}
                      onClick={() =>
                        void applyPolicyUpdate({
                          clear_cache: true,
                        })
                      }
                    >
                      {t('plugins:llm.decisionGatewayClearCache')}
                    </Button>
                    {digestPendingCount > 0 && (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        className="h-6 px-2 text-mini"
                        disabled={busy}
                        onClick={() =>
                          void applyPolicyUpdate({
                            flush_outreach_digest: true,
                          })
                        }
                      >
                        {t('plugins:llm.decisionGatewayFlushDigest', {
                          count: digestPendingCount,
                        })}
                      </Button>
                    )}
                  </div>
                )}
              </div>
            )}
            <div className="grid grid-cols-1 gap-1 border-t border-border pt-2">
              {SYSONE_PILLAR_META.map(({ key, labelKey, minThreshold, maxThreshold }) => {
                const pStats = stats.telemetry.by_pillar?.[key]
                const pCfg = stats.pillars_config?.[key]
                const fallbackDraft: PillarDraft = {
                  threshold: String(pCfg?.threshold ?? ''),
                  timeoutMs: String(pCfg?.timeout_ms ?? ''),
                }
                const draft = pillarDrafts[key] ?? fallbackDraft
                const calls = pStats?.calls ?? 0
                const applied = pStats?.applied ?? 0
                const pillarControlsDisabled = busy || globalDisabled
                const runtimeSupportsVision =
                  stats?.runtime?.supports_vision ??
                  (externalDecisionInstance ? externalSupportsVision : builtinSupportsVision)
                const visionUnavailable = key === 'vision_fastpath' && runtimeSupportsVision === false
                return (
                  <div key={key} className="space-y-1 py-0.5">
                    <div className="flex items-center justify-between gap-2 text-muted-foreground">
                      <span className="flex min-w-0 items-center gap-1.5 text-foreground">
                        <span className="truncate">{t(labelKey)}</span>
                        {visionUnavailable && (
                          <span
                            data-testid="pillar-vision-unsupported-vision_fastpath"
                            title={t('plugins:llm.pillarRequiresVisionHint')}
                            className="shrink-0 rounded border border-border bg-muted px-1.5 py-0.5 text-nano text-muted-foreground"
                          >
                            {t('plugins:llm.pillarRequiresVision')}
                          </span>
                        )}
                      </span>
                      <div className="flex shrink-0 items-center gap-2 font-mono text-mini tabular-nums">
                        {pCfg?.mode &&
                          (typeof api.updateSystemOnePolicy === 'function' ? (
                            <select
                              data-testid={`pillar-mode-${key}`}
                              aria-label={t(labelKey)}
                              value={pCfg.mode}
                              disabled={pillarControlsDisabled}
                              onChange={(e) =>
                                void applyPolicyUpdate({
                                  pillars: {
                                    [key]: { mode: e.target.value },
                                  },
                                })
                              }
                              className="h-5 rounded border border-border bg-card px-1.5 text-mini text-foreground focus:outline-none focus:ring-1 focus:ring-ring disabled:opacity-50"
                            >
                              <option value="auto">auto</option>
                              <option value="active">active</option>
                              <option value="shadow">shadow</option>
                              <option value="off">off</option>
                            </select>
                          ) : (
                            <span className="rounded border border-border bg-card px-1.5 py-0.5 text-foreground">
                              {pCfg.mode}
                            </span>
                          ))}
                        <span>
                          {calls}/{applied}
                        </span>
                      </div>
                    </div>
                    {tuningOpen && pCfg && typeof api.updateSystemOnePolicy === 'function' && (
                      <div className="flex flex-wrap items-center gap-2 pl-2 text-mini text-muted-foreground">
                        <label className="flex items-center gap-1">
                          <span>{t('plugins:llm.decisionPillarThreshold')}</span>
                          <Input
                            type="number"
                            min={minThreshold}
                            max={maxThreshold}
                            step={0.05}
                            data-testid={`pillar-threshold-${key}`}
                            value={draft.threshold}
                            disabled={pillarControlsDisabled}
                            onChange={(e) => {
                              const nextVal = e.target.value
                              setPillarDrafts((prev) => ({
                                ...prev,
                                [key]: { ...(prev[key] ?? fallbackDraft), threshold: nextVal },
                              }))
                            }}
                            className="h-6 w-20 px-1.5 font-mono text-mini"
                          />
                        </label>
                        <label className="flex items-center gap-1">
                          <span>{t('plugins:llm.decisionPillarTimeoutMs')}</span>
                          <Input
                            type="number"
                            min={200}
                            max={30000}
                            step={100}
                            data-testid={`pillar-timeout-${key}`}
                            value={draft.timeoutMs}
                            disabled={pillarControlsDisabled}
                            onChange={(e) => {
                              const nextVal = e.target.value
                              setPillarDrafts((prev) => ({
                                ...prev,
                                [key]: { ...(prev[key] ?? fallbackDraft), timeoutMs: nextVal },
                              }))
                            }}
                            className="h-6 w-24 px-1.5 font-mono text-mini"
                          />
                        </label>
                        <Button
                          type="button"
                          size="sm"
                          variant="outline"
                          data-testid={`pillar-apply-${key}`}
                          disabled={pillarControlsDisabled}
                          className="h-6 px-2 text-mini"
                          onClick={() => handleApplyPillarTuning(key)}
                        >
                          {t('plugins:llm.decisionPillarApply')}
                        </Button>
                        <Button
                          type="button"
                          size="sm"
                          variant="ghost"
                          data-testid={`pillar-reset-${key}`}
                          disabled={pillarControlsDisabled}
                          className="h-6 px-2 text-mini text-muted-foreground hover:text-foreground"
                          onClick={() =>
                            void applyPolicyUpdate({
                              pillars: {
                                [key]: { mode: 'default', threshold: 0, timeout_ms: 0 },
                              },
                            })
                          }
                        >
                          {t('plugins:llm.decisionPillarReset')}
                        </Button>
                      </div>
                    )}
                  </div>
                )
              })}
            </div>
          </div>
        )}
      </div>
    </UnifiedFormDialog>
  )
}
