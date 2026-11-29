/**
 * EffectivePlan preview — quiet secondary summary (not a competing card).
 * POST /api/agents/plan-preview (static, zero reads).
 * Accepts optional `previewFn` so tests can mock without hitting the network.
 */
import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { Loader2, RefreshCw, AlertTriangle } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/utils'
import { agentsApi } from '@/lib/api/agents'
import {
  filterAndLocalizeAgentWarnings,
  formatChannelReadinessHint,
} from '@/lib/agentObservabilityFormat'
import type { AgentSpecDraft, ChannelReadiness, EffectivePlan, ToolPolicy } from '@/types'

export type PlanPreviewFn = (
  draft: AgentSpecDraft,
) => Promise<{
  effective_plan: EffectivePlan
  dry_run: boolean
  warnings?: string[]
  channel_readiness?: ChannelReadiness[]
}>

export interface EffectivePlanPreviewProps {
  draft: AgentSpecDraft
  /** Override network call (tests / offline). Defaults to agentsApi.planPreview. */
  previewFn?: PlanPreviewFn
  /** Debounce ms before auto-refresh (0 = only manual). Default 400. */
  debounceMs?: number
  className?: string
}

function toolPolicyLabel(policy: ToolPolicy | null | undefined, t: (k: string) => string): string {
  if (!policy || policy === 'disabled') return t('editorV2.tools.disabled')
  if (policy === 'unrestricted') return t('editorV2.tools.unrestricted')
  if (typeof policy === 'object' && 'scoped' in policy && policy.scoped) {
    const tools = policy.scoped.allowed_tools?.join(', ') || '—'
    return `${t('editorV2.tools.scoped')}: ${tools}`
  }
  return t('editorV2.tools.disabled')
}

function SummaryRow({
  label,
  children,
}: {
  label: string
  children: ReactNode
}) {
  return (
    <div className="space-y-1">
      <dt className="text-xs font-medium text-muted-foreground">
        {label}
      </dt>
      <dd className="text-xs leading-relaxed text-foreground break-words">{children}</dd>
    </div>
  )
}

export function EffectivePlanPreview({
  draft,
  previewFn,
  debounceMs = 400,
  className,
}: EffectivePlanPreviewProps) {
  const { t, i18n } = useTranslation('agents')
  const isZh = Boolean(i18n.language?.startsWith('zh'))
  const [plan, setPlan] = useState<EffectivePlan | null>(null)
  const [runtimeWarnings, setRuntimeWarnings] = useState<string[]>([])
  const [channelReadiness, setChannelReadiness] = useState<ChannelReadiness[]>([])
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [tick, setTick] = useState(0)
  const latestReqRef = useRef(0)

  const runPreview = useCallback(async () => {
    const reqId = ++latestReqRef.current
    setLoading(true)
    setError(null)
    try {
      const fn = previewFn ?? ((d: AgentSpecDraft) => agentsApi.planPreview(d))
      const resp = await fn(draft)
      if (reqId !== latestReqRef.current) return
      setPlan(resp.effective_plan)
      setRuntimeWarnings(resp.warnings ?? [])
      setChannelReadiness(resp.channel_readiness ?? [])
    } catch (e) {
      if (reqId !== latestReqRef.current) return
      setPlan(null)
      setRuntimeWarnings([])
      setChannelReadiness([])
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      if (reqId === latestReqRef.current) {
        setLoading(false)
      }
    }
  }, [draft, previewFn])

  useEffect(() => {
    if (debounceMs <= 0) return
    const id = window.setTimeout(() => {
      void runPreview()
    }, debounceMs)
    return () => window.clearTimeout(id)
  }, [runPreview, debounceMs, tick])

  return (
    <aside
      className={cn(
        'rounded-xl border border-border bg-card p-4 space-y-3.5',
        className,
      )}
      data-section="plan-preview"
      data-loading={loading ? 'true' : 'false'}
    >
      <header className="flex items-center justify-between gap-2">
        <div className="min-w-0">
          <h3 className="text-sm font-semibold tracking-tight text-foreground">
            {t('editorV2.planPreview.title')}
          </h3>
        </div>
        <Button
          type="button"
          variant="ghost"
          size="xs"
          className="shrink-0 text-muted-foreground"
          onClick={() => {
            if (debounceMs <= 0) void runPreview()
            else setTick((n) => n + 1)
          }}
          disabled={loading}
        >
          {loading ? (
            <Loader2 className="h-3.5 w-3.5 mr-1.5 animate-spin" />
          ) : (
            <RefreshCw className="h-3.5 w-3.5 mr-1.5" />
          )}
          {t('editorV2.planPreview.refresh')}
        </Button>
      </header>

      {error && (
        <div
          className="flex items-start gap-2 rounded-md border border-error-light bg-error-light px-3 py-2 text-xs text-error"
          data-testid="plan-preview-error"
        >
          <AlertTriangle className="h-3.5 w-3.5 shrink-0 mt-0.5" />
          <span>{error || t('editorV2.planPreview.error')}</span>
        </div>
      )}

      {plan && !error && (
        <dl className="space-y-3" data-testid="plan-preview-body">
          <SummaryRow label={t('editorV2.planPreview.triggerSummary')}>
            <span className="font-mono text-xs">{plan.trigger_summary}</span>
          </SummaryRow>
          {plan.timezone != null && plan.timezone !== '' && (
            <SummaryRow label={t('editorV2.planPreview.timezone')}>
              {plan.timezone}
            </SummaryRow>
          )}
          <SummaryRow label={t('editorV2.planPreview.toolPolicy')}>
            {toolPolicyLabel(plan.tool_policy, t)}
          </SummaryRow>
          <SummaryRow label={t('editorV2.planPreview.reads')}>
            {plan.authorized_reads.length === 0 ? (
              <span className="text-muted-foreground">{t('editorV2.planPreview.noReads')}</span>
            ) : (
              <ul className="mt-0.5 space-y-1">
                {plan.authorized_reads.map((r) => (
                  <li key={r.key} className="font-mono text-xs text-muted-foreground">
                    {r.key} → {r.source_id}
                    {r.operation ? ` / ${r.operation}` : ''}
                  </li>
                ))}
              </ul>
            )}
          </SummaryRow>
          {plan.notify && (
            <SummaryRow label={t('editorV2.planPreview.notify')}>
              {(() => {
                const triggers: string[] = []
                if (plan.notify.on_complete) triggers.push(t('detail.notifyOnComplete'))
                if (plan.notify.on_alert) triggers.push(t('detail.notifyOnAlert'))
                if (plan.notify.on_failure) triggers.push(t('detail.notifyOnFailure'))
                if (plan.notify.pending_confirmation) triggers.push(t('detail.notifyPendingConfirmation'))
                const chText =
                  plan.notify.channels && plan.notify.channels.length > 0
                    ? plan.notify.channels.join(', ')
                    : t('detail.notifyChannelsEmpty')
                return (
                  <div className="space-y-1">
                    <div>
                      {triggers.length > 0 ? triggers.join(' · ') : t('detail.notifySilent')} —{' '}
                      <span className="font-mono">{chText}</span>
                    </div>
                    {channelReadiness.length > 0 && (
                      <div className="flex flex-wrap gap-1">
                        {channelReadiness.map((cr, idx) => (
                          <span
                            key={`${cr.channel}-${idx}`}
                            title={formatChannelReadinessHint(cr, t)}
                            className={cn(
                              'inline-flex items-center rounded border px-1.5 py-0.5 text-[10px]',
                              cr.status === 'ready'
                                ? 'border-success-light bg-success-light text-success'
                                : 'border-warning bg-warning-light text-warning',
                            )}
                          >
                            {cr.channel}: {t(`detail.readinessStatus.${cr.status}`, { defaultValue: cr.status })}
                          </span>
                        ))}
                      </div>
                    )}
                  </div>
                )
              })()}
            </SummaryRow>
          )}
          {(() => {
            const mergedWarnings = filterAndLocalizeAgentWarnings(
              [...(plan.warnings ?? []), ...runtimeWarnings],
              isZh,
            )
            if (mergedWarnings.length === 0) return null
            return (
              <SummaryRow label={t('editorV2.planPreview.warnings')}>
                <ul className="mt-0.5 space-y-1 text-warning text-xs">
                  {mergedWarnings.map((w) => (
                    <li key={w}>{w}</li>
                  ))}
                </ul>
              </SummaryRow>
            )
          })()}
        </dl>
      )}

      {!plan && !error && !loading && (
        <p className="text-xs text-muted-foreground">{t('editorV2.planPreview.empty')}</p>
      )}
    </aside>
  )
}
