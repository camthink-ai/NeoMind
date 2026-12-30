import { useTranslation } from 'react-i18next'
import { SlidersHorizontal } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import type { SystemOnePolicyUpdate, SystemOneStatsResponse } from '@/types'
import {
  SYSONE_PILLAR_META,
  formatThresholdDraft,
  type PillarDraft,
} from './decisionCompanionMeta'

interface DecisionTelemetryPanelProps {
  stats: SystemOneStatsResponse
  canUpdatePolicy: boolean
  busy: boolean
  testing: boolean
  globalDisabled: boolean
  tuningOpen: boolean
  onToggleTuning: () => void
  pillarDrafts: Record<string, PillarDraft>
  onDraftChange: (key: string, next: PillarDraft) => void
  onApplyPillarTuning: (key: string) => void
  onApplyPolicyUpdate: (patch: SystemOnePolicyUpdate) => Promise<void>
}

export function DecisionTelemetryPanel({
  stats,
  canUpdatePolicy,
  busy,
  testing,
  globalDisabled,
  tuningOpen,
  onToggleTuning,
  pillarDrafts,
  onDraftChange,
  onApplyPillarTuning,
  onApplyPolicyUpdate,
}: DecisionTelemetryPanelProps) {
  const { t } = useTranslation(['plugins'])
  const digestPendingCount =
    stats.digest_pending_count ?? stats.gateway?.digest_pending_count ?? 0
  const opsDisabled = busy || testing

  return (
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
          {canUpdatePolicy && (
            <Button
              type="button"
              size="sm"
              variant="outline"
              data-testid="decision-tuning-toggle"
              className="h-6 gap-1 px-2 text-mini"
              onClick={onToggleTuning}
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
          {canUpdatePolicy && (
            <div className="flex flex-wrap items-center gap-1.5">
              <Button
                type="button"
                size="sm"
                variant="outline"
                className="h-6 px-2 text-mini"
                disabled={opsDisabled}
                onClick={() =>
                  void onApplyPolicyUpdate({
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
                disabled={opsDisabled}
                onClick={() =>
                  void onApplyPolicyUpdate({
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
                  opsDisabled ||
                  (stats.gateway.circuit_state === 'closed' &&
                    stats.gateway.consecutive_failures === 0)
                }
                onClick={() =>
                  void onApplyPolicyUpdate({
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
                disabled={opsDisabled || stats.gateway.cache_entries === 0}
                onClick={() =>
                  void onApplyPolicyUpdate({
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
                  disabled={opsDisabled}
                  onClick={() =>
                    void onApplyPolicyUpdate({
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
            threshold: formatThresholdDraft(pCfg?.threshold),
            timeoutMs: String(pCfg?.timeout_ms ?? ''),
          }
          const draft = pillarDrafts[key] ?? fallbackDraft
          const calls = pStats?.calls ?? 0
          const applied = pStats?.applied ?? 0
          const pillarControlsDisabled = opsDisabled || globalDisabled
          const pillarLabel = t(labelKey)
          const visionUnavailable =
            key === 'vision_fastpath' && stats.runtime?.supports_vision === false

          return (
            <div key={key} className="space-y-1 py-0.5">
              <div className="flex items-center justify-between gap-2 text-muted-foreground">
                <span className="flex min-w-0 items-center gap-1.5 text-foreground">
                  <span className="truncate">{pillarLabel}</span>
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
                    (canUpdatePolicy ? (
                      <select
                        data-testid={`pillar-mode-${key}`}
                        aria-label={pillarLabel}
                        value={pCfg.mode}
                        disabled={pillarControlsDisabled}
                        onChange={(e) =>
                          void onApplyPolicyUpdate({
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
              {tuningOpen && pCfg && canUpdatePolicy && (
                <div className="flex flex-wrap items-center gap-2 pl-2 text-mini text-muted-foreground">
                  <label className="flex items-center gap-1">
                    <span>{t('plugins:llm.decisionPillarThreshold')}</span>
                    <Input
                      type="number"
                      min={minThreshold}
                      max={maxThreshold}
                      step={0.05}
                      aria-label={`${pillarLabel} ${t('plugins:llm.decisionPillarThreshold')}`}
                      data-testid={`pillar-threshold-${key}`}
                      value={draft.threshold}
                      disabled={pillarControlsDisabled}
                      onChange={(e) =>
                        onDraftChange(key, { ...draft, threshold: e.target.value })
                      }
                      className="h-6 w-20 px-1.5 font-mono text-mini"
                    />
                  </label>
                  <label className="flex items-center gap-1">
                    <span>{t('plugins:llm.decisionPillarTimeoutMs')}</span>
                    <Input
                      type="number"
                      min={50}
                      max={30000}
                      step={100}
                      aria-label={`${pillarLabel} ${t('plugins:llm.decisionPillarTimeoutMs')}`}
                      data-testid={`pillar-timeout-${key}`}
                      value={draft.timeoutMs}
                      disabled={pillarControlsDisabled}
                      onChange={(e) =>
                        onDraftChange(key, { ...draft, timeoutMs: e.target.value })
                      }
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
                    onClick={() => onApplyPillarTuning(key)}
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
                      void onApplyPolicyUpdate({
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
  )
}
