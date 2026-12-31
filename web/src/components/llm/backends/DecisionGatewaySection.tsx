import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { SlidersHorizontal } from 'lucide-react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
import { toast } from '@/hooks/use-toast'
import { api } from '@/lib/api'
import {
  SettingsRow,
  settingsGroup,
  settingsSectionTitle,
} from '@/pages/settings/SettingsRow'
import type { SystemOnePolicyUpdate, SystemOneStatsResponse } from '@/types'
import {
  PILLAR_BOUNDS_BY_KEY,
  SYSONE_PILLAR_META,
  buildPillarDrafts,
  formatThresholdDraft,
  isNotFoundError,
  type PillarDraft,
} from './decisionCompanionMeta'
import { DecisionPillarRow } from './DecisionPillarRow'

interface DecisionGatewaySectionProps {
  isAdmin: boolean
  hasDecisionBackend?: boolean
  refreshKey?: string | number
  className?: string
}

export function DecisionGatewaySection({
  isAdmin,
  hasDecisionBackend = false,
  refreshKey,
  className,
}: DecisionGatewaySectionProps) {
  const { t } = useTranslation(['plugins'])
  const [stats, setStats] = useState<SystemOneStatsResponse | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [tuningOpen, setTuningOpen] = useState(false)
  const [pillarDrafts, setPillarDrafts] = useState<Record<string, PillarDraft>>({})
  const requestSeqRef = useRef(0)

  useEffect(() => {
    const fetchStats = () => {
      const seq = ++requestSeqRef.current
      setBusy(false)
      if (typeof api.getSystemOneStats !== 'function') return
      api
        .getSystemOneStats()
        .then((res) => {
          if (requestSeqRef.current !== seq) return
          setStats(res)
          setPillarDrafts(buildPillarDrafts(res.pillars_config))
          setError(null)
        })
        .catch((e) => {
          if (requestSeqRef.current !== seq) return
          if (!isNotFoundError(e)) {
            setError(e instanceof Error ? e.message : String(e))
          }
        })
    }
    fetchStats()
    const onFocus = () => fetchStats()
    const onVisibility = () => {
      if (document.visibilityState === 'visible') fetchStats()
    }
    window.addEventListener('focus', onFocus)
    document.addEventListener('visibilitychange', onVisibility)
    return () => {
      window.removeEventListener('focus', onFocus)
      document.removeEventListener('visibilitychange', onVisibility)
    }
  }, [refreshKey])

  if (!stats) {
    if (!error) return null
    return (
      <div
        data-testid="decision-gateway-section-error"
        className="rounded-lg border border-destructive/30 bg-destructive/5 px-3 py-2 text-xs text-destructive"
      >
        {error}
      </div>
    )
  }

  // Hide the entire gateway section once no decision backend is configured —
  // stale in-process telemetry counts or persisted pillar overrides must not
  // keep an apparently "enabled" panel visible after the decision model is deleted.
  // Manual Bypass All / Detach still report `stats.runtime.configured === true`
  // via `peek_configured_decision_runtime()`.
  const runtimeConfigured = Boolean(stats.runtime?.configured)
  const shouldShow = hasDecisionBackend || runtimeConfigured
  if (!shouldShow) return null

  const canUpdatePolicy =
    isAdmin && runtimeConfigured && typeof api.updateSystemOnePolicy === 'function'
  const globalEnabled = runtimeConfigured && stats.gateway?.global_enabled !== false
  const globalDisabled = !runtimeConfigured || stats.gateway?.global_enabled === false
  const runtimeDetached = Boolean(stats.gateway?.runtime_detached)
  const pillarsDisabled = busy || globalDisabled || runtimeDetached
  const digestPendingCount =
    stats.digest_pending_count ?? stats.gateway?.digest_pending_count ?? 0

  const applyPolicyUpdate = async (patch: SystemOnePolicyUpdate) => {
    if (!canUpdatePolicy) return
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
      const msg = e instanceof Error ? e.message : String(e)
      setError(msg)
      toast({ title: msg, variant: 'destructive' })
    } finally {
      if (requestSeqRef.current === seq) setBusy(false)
    }
  }

  const handleApplyPillarTuning = (key: string) => {
    const draft = pillarDrafts[key]
    if (!draft) return
    const bounds = PILLAR_BOUNDS_BY_KEY[key] ?? { min: 0.01, max: 0.99 }
    const patch: { threshold?: number; timeout_ms?: number } = {}
    const reportValidationError = (msg: string) => {
      setError(msg)
      toast({ title: msg, variant: 'destructive' })
    }

    if (draft.threshold.trim() !== '') {
      const parsedThresh = Number(draft.threshold)
      if (!Number.isFinite(parsedThresh)) {
        reportValidationError(t('plugins:llm.decisionValidationInvalidThreshold', { key }))
        return
      }
      if (parsedThresh === 0) {
        patch.threshold = 0
      } else if (parsedThresh < bounds.min || parsedThresh > bounds.max) {
        reportValidationError(
          t('plugins:llm.decisionValidationThresholdRange', {
            key,
            min: bounds.min,
            max: bounds.max,
          }),
        )
        return
      } else {
        patch.threshold = Number(parsedThresh.toFixed(3))
      }
    }

    if (draft.timeoutMs.trim() !== '') {
      const parsedTimeout = Number(draft.timeoutMs)
      if (!Number.isFinite(parsedTimeout)) {
        reportValidationError(t('plugins:llm.decisionValidationInvalidTimeout', { key }))
        return
      }
      const rounded = Math.round(parsedTimeout)
      if (rounded === 0) {
        patch.timeout_ms = 0
      } else if (rounded < 50 || rounded > 30_000) {
        reportValidationError(t('plugins:llm.decisionValidationTimeoutRange', { key }))
        return
      } else {
        patch.timeout_ms = rounded
      }
    }

    if (patch.threshold === undefined && patch.timeout_ms === undefined) return
    void applyPolicyUpdate({ pillars: { [key]: patch } })
  }

  return (
    <section className={className} data-testid="decision-telemetry-card">
      <h3 className={settingsSectionTitle}>
        {t('plugins:llm.decisionCompanionTelemetryTitle')}
      </h3>

      <div className={settingsGroup}>
        <SettingsRow
          inlineControl
          label={
            <span className="inline-flex flex-wrap items-center gap-2">
              <span>{t('plugins:llm.decisionGatewayGlobalLabel')}</span>
              {stats.runtime?.model && (
                <Badge variant="outline" className="font-mono text-mini font-normal">
                  {stats.runtime.model}
                </Badge>
              )}
              {runtimeConfigured && runtimeDetached && (
                <Badge
                  variant="outline"
                  data-testid="decision-gateway-detached-badge"
                  className="text-mini font-normal text-warning border-warning/40"
                >
                  {t('plugins:llm.decisionCompanionStatusDetached')}
                </Badge>
              )}
              {runtimeConfigured && !runtimeDetached && globalDisabled && (
                <Badge
                  variant="outline"
                  data-testid="decision-gateway-bypassed-badge"
                  className="text-mini font-normal text-muted-foreground"
                >
                  {t('plugins:llm.decisionCompanionStatusBypassed')}
                </Badge>
              )}
            </span>
          }
          description={t('plugins:llm.decisionCompanionTelemetrySummary', {
            calls: stats.telemetry.total_calls,
            applied: stats.telemetry.total_applied,
            ms: Math.round(stats.telemetry.avg_latency_ms || 0),
          })}
        >
          {stats.gateway && runtimeConfigured ? (
            <Switch
              data-testid="decision-gateway-global-switch"
              aria-label={t('plugins:llm.decisionGatewayGlobalLabel')}
              checked={globalEnabled}
              disabled={busy || !canUpdatePolicy}
              onCheckedChange={(checked) =>
                void applyPolicyUpdate({ global_enabled: checked })
              }
            />
          ) : (
            <Badge variant="outline" className="font-mono text-mini font-normal">
              {runtimeConfigured
                ? t('plugins:llm.decisionCompanionStatusRunning')
                : t('plugins:llm.decisionCompanionNotInstalled')}
            </Badge>
          )}
        </SettingsRow>

        {stats.gateway && (
          <SettingsRow
            label={t('plugins:llm.decisionGatewayOpsLabel')}
            description={
              <span
                data-testid="decision-gateway-status"
                className="font-mono tabular-nums"
              >
                {t('plugins:llm.decisionGatewayStatus', {
                  state: stats.gateway.circuit_state,
                  hits: stats.gateway.cache_hits,
                  fused: stats.gateway.fused_requests_total,
                  shed: stats.gateway.load_shed_total,
                })}
              </span>
            }
            controlClassName="w-full sm:w-auto"
          >
            {canUpdatePolicy ? (
              <div className="flex flex-wrap items-center justify-end gap-1.5">
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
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
                  disabled={
                    busy ||
                    (stats.gateway.circuit_state === 'closed' &&
                      stats.gateway.consecutive_failures === 0)
                  }
                  onClick={() =>
                    void applyPolicyUpdate({ reset_circuit_breaker: true })
                  }
                >
                  {t('plugins:llm.decisionGatewayResetCb')}
                </Button>
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  disabled={busy || stats.gateway.cache_entries === 0}
                  onClick={() => void applyPolicyUpdate({ clear_cache: true })}
                >
                  {t('plugins:llm.decisionGatewayClearCache')}
                </Button>
                {digestPendingCount > 0 && (
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    disabled={busy}
                    onClick={() =>
                      void applyPolicyUpdate({ flush_outreach_digest: true })
                    }
                  >
                    {t('plugins:llm.decisionGatewayFlushDigest', {
                      count: digestPendingCount,
                    })}
                  </Button>
                )}
              </div>
            ) : null}
          </SettingsRow>
        )}

        <SettingsRow
          inlineControl
          label={t('plugins:llm.decisionBusinessGatesLabel')}
          description={
            error ? (
              <span className="text-destructive">{error}</span>
            ) : (
              t('plugins:llm.decisionBusinessGatesDesc')
            )
          }
        >
          {canUpdatePolicy ? (
            <Button
              type="button"
              size="sm"
              variant="outline"
              data-testid="decision-tuning-toggle"
              onClick={() => setTuningOpen((prev) => !prev)}
            >
              <SlidersHorizontal className="mr-1.5 h-3.5 w-3.5" />
              <span>{t('plugins:llm.decisionAdvancedTuning')}</span>
            </Button>
          ) : null}
        </SettingsRow>

        <div className="divide-y divide-border border-t border-glass-border">
          {SYSONE_PILLAR_META.map(({ key, labelKey, minThreshold, maxThreshold }) => {
            const pStats = stats.telemetry.by_pillar?.[key]
            const pCfg = stats.pillars_config?.[key]
            const fallbackDraft: PillarDraft = {
              threshold: formatThresholdDraft(pCfg?.threshold),
              timeoutMs: String(pCfg?.timeout_ms ?? ''),
            }
            const draft = pillarDrafts[key] ?? fallbackDraft
            return (
              <DecisionPillarRow
                key={key}
                pillarKey={key}
                label={t(labelKey)}
                minThreshold={minThreshold}
                maxThreshold={maxThreshold}
                calls={pStats?.calls ?? 0}
                applied={pStats?.applied ?? 0}
                mode={pCfg?.mode}
                hasConfig={Boolean(pCfg)}
                draft={draft}
                tuningOpen={tuningOpen}
                canEdit={canUpdatePolicy}
                disabled={pillarsDisabled}
                visionUnavailable={
                  key === 'vision_fastpath' && stats.runtime?.supports_vision === false
                }
                onModeChange={(mode) =>
                  void applyPolicyUpdate({ pillars: { [key]: { mode } } })
                }
                onDraftChange={(next) =>
                  setPillarDrafts((prev) => ({ ...prev, [key]: next }))
                }
                onApplyTuning={() => handleApplyPillarTuning(key)}
                onResetTuning={() =>
                  void applyPolicyUpdate({
                    pillars: {
                      [key]: { mode: 'default', threshold: 0, timeout_ms: 0 },
                    },
                  })
                }
              />
            )
          })}
        </div>
      </div>
    </section>
  )
}
