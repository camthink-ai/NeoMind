import { useState } from "react"
import { useTranslation } from "react-i18next"
import { useIsMobile } from "@/hooks/useMobile"
import { resolveImageSrc } from "@/lib/imageUtils"
import { LoadingState } from "@/components/shared/LoadingState"
import { Badge } from "@/components/ui/badge"
import { Card } from "@/components/ui/card"
import {
  History,
  Clock,
  CheckCircle2,
  XCircle,
  AlertCircle,
  Brain,
  Database,

  FileText,
  ChevronDown,
  ChevronRight,
  Loader2,
  Zap,
  Bell,
  ChevronUp,
  Wrench,
  Sparkles,
  Image as _ImageIcon,
  Maximize2,
} from "lucide-react"
import { cn } from "@/lib/utils"
import { visualCharWidth } from "./structuredOutputUtils"
import { textNano, textMini } from "@/design-system/tokens/typography"
import { formatTimestamp } from "@/lib/utils/format"
import { api } from "@/lib/api"
import { ConclusionContent } from "./ConclusionContent"
import { AgentExecutionEvidencePanel } from "@/components/agents/AgentExecutionEvidencePanel"
import { isPolicyGatedDeliveryReason } from "@/lib/agentExecutionEvidence"
import {
  formatDurationCompact,
  formatTriggerTypeLabel,
} from "@/lib/agentObservabilityFormat"
import { useErrorHandler } from "@/hooks/useErrorHandler"
import type { AgentExecution, AgentExecutionDetail, DataCollected, ReasoningStep, Decision } from "@/types"

// --- Image / metric extraction helpers (shared with AgentMonitorWidget) ---

const IMAGE_MAGIC_BYTES: Record<string, { magic: number[]; mime: string }> = {
  png: { magic: [0x89, 0x50, 0x4e, 0x47], mime: 'image/png' },
  jpeg: { magic: [0xff, 0xd8, 0xff], mime: 'image/jpeg' },
  gif: { magic: [0x47, 0x49, 0x46], mime: 'image/gif' },
  webp: { magic: [0x52, 0x49, 0x46, 0x46], mime: 'image/webp' },
}

function detectImageMime(base64Data: string): string | null {
  try {
    const clean = base64Data.replace(/^data:image\/[^;]+;base64,/, '').replace(/^data:,/, '')
    const bin = atob(clean.slice(0, 32))
    for (const [, info] of Object.entries(IMAGE_MAGIC_BYTES)) {
      if (info.magic.every((b, i) => bin.charCodeAt(i) === b)) return info.mime
    }
  } catch { /* ignore */ }
  return null
}

function isBase64Image(str: string): boolean {
  if (!str || str.length < 100) return false
  if (str.startsWith('data:image/')) return true
  if (str.startsWith('http://') || str.startsWith('https://')) return false
  return detectImageMime(str) !== null
}

function normalizeToDataUrl(str: string): string {
  if (str.startsWith('data:image/')) {
    const ci = str.indexOf(',')
    if (ci === -1) return str
    const b64 = str.slice(ci + 1).replace(/[\s\r\n]+/g, '')
    if (b64.startsWith('data:image/') || b64.startsWith('data:')) return normalizeToDataUrl(b64)
    const detected = detectImageMime(b64)
    if (detected) return `data:${detected};base64,${b64}`
    return str.slice(0, ci + 1) + b64
  }
  if (str.startsWith('data:')) {
    const ci = str.indexOf(',')
    const b64 = ci !== -1 ? str.slice(ci + 1).replace(/[\s\r\n]+/g, '') : ''
    const detected = detectImageMime(b64)
    if (detected) return `data:${detected};base64,${b64}`
    return `data:image/png;base64,${b64}`
  }
  const clean = str.replace(/[\s\r\n]+/g, '')
  const mime = detectImageMime(clean)
  if (mime) return `data:${mime};base64,${clean}`
  return `data:image/png;base64,${clean}`
}

function extractImagesFromData(data: DataCollected[]): Array<{ source: string; image: string }> {
  const images: Array<{ source: string; image: string }> = []
  for (const item of data) {
    const vals = item.values
    if (!vals) continue
    const list = Array.isArray(vals) ? vals : [vals]
    for (const v of list) {
      if (!v) continue
      if (typeof v === 'string' && isBase64Image(v)) {
        images.push({ source: item.source, image: normalizeToDataUrl(v) })
        continue
      }
      if (typeof v === 'object') {
        const obj = v as Record<string, unknown>
        for (const key of ['image_url', 'url', 'src']) {
          const val = obj[key]
          if (typeof val === 'string' && (val.startsWith('http://') || val.startsWith('https://') || val.startsWith('/'))) {
            // /api/images/ paths need the server origin outside same-origin builds
            images.push({ source: `${item.source}.${key}`, image: resolveImageSrc(val) ?? val })
            break
          }
        }
        if (images.length === 0) {
          for (const key of ['image', 'image_base64', 'src', 'data', 'value', 'base64', 'image_data']) {
            const val = obj[key]
            if (typeof val === 'string' && isBase64Image(val)) {
              let imgSrc = val
              if (key === 'image_base64' && !val.startsWith('data:')) {
                const mime = (obj.image_mime_type || obj.mime_type) as string | undefined
                imgSrc = mime ? `data:${mime};base64,${val}` : `data:image/png;base64,${val}`
              }
              images.push({ source: `${item.source}.${key}`, image: normalizeToDataUrl(imgSrc) })
              break
            }
          }
        }
      }
    }
  }
  return images
}

function extractMetricTags(data: DataCollected[]): string[] {
  const tags = new Set<string>()
  for (const item of data) {
    if (item.source) tags.add(item.source)
    if (item.data_type && item.data_type !== 'unknown' && item.data_type !== 'object') tags.add(item.data_type)
    const vals = item.values
    if (!vals) continue
    const list = Array.isArray(vals) ? vals : [vals]
    for (const v of list) {
      if (!v || typeof v !== 'object') continue
      const obj = v as Record<string, unknown>
      for (const key of ['name', 'metric', 'metric_name', 'display_name', 'key', 'field']) {
        if (obj[key] && typeof obj[key] === 'string') tags.add(obj[key] as string)
      }
      const exclude = ['value', 'data', 'image', 'src', 'url', 'base64', 'timestamp', 'time', 'id', '_id',
        'image_base64', 'image_url', 'image_mime_type', 'mime_type', 'image_mime',
        '_is_image', '_is_event_data', 'memory', 'summary', 'total_executions',
        'success', 'status', 'type', 'action', 'error', 'message']
      for (const key of Object.keys(obj)) {
        if (!exclude.includes(key.toLowerCase()) && !key.startsWith('_')) {
          const val = obj[key]
          if (typeof val === 'number' || (typeof val === 'string' && val.length < 30)) tags.add(key)
        }
      }
    }
  }
  return Array.from(tags).slice(0, 8)
}

interface AgentExecutionTimelineProps {
  executions: AgentExecution[]
  loading: boolean
  agentId: string
  onViewExecutionDetail?: (agentId: string, executionId: string) => void
}

export function AgentExecutionTimeline({
  executions,
  loading,
  agentId,
  onViewExecutionDetail,
}: AgentExecutionTimelineProps) {
  const { t } = useTranslation(['common', 'agents'])
  const { handleError } = useErrorHandler()
  const [expandedExecutions, setExpandedExecutions] = useState<Set<string>>(new Set())
  const [executionDetails, setExecutionDetails] = useState<Record<string, AgentExecutionDetail>>({})
  const [loadingDetails, setLoadingDetails] = useState<Set<string>>(new Set())

  const toggleExecution = async (executionId: string) => {
    const newExpanded = new Set(expandedExecutions)
    const isExpanding = !newExpanded.has(executionId)

    if (isExpanding) {
      newExpanded.add(executionId)
      // Load details if not already loaded
      if (!executionDetails[executionId]) {
        await loadExecutionDetail(executionId)
      }
    } else {
      newExpanded.delete(executionId)
    }
    setExpandedExecutions(newExpanded)
  }

  const loadExecutionDetail = async (executionId: string) => {
    setLoadingDetails(prev => new Set(prev).add(executionId))
    try {
      const data = await api.getExecution(agentId, executionId)
      setExecutionDetails(prev => ({ ...prev, [executionId]: data }))
    } catch (error) {
      handleError(error, { operation: 'Load execution detail', showToast: false })
    } finally {
      setLoadingDetails(prev => {
        const next = new Set(prev)
        next.delete(executionId)
        return next
      })
    }
  }

  const getStatusConfig = (status: string) => {
    switch (status) {
      case 'Running':
        return { icon: Loader2, color: 'text-info', bg: 'bg-info-light border-info', label: t('agents:executionStatus.running') }
      case 'Completed':
        return { icon: CheckCircle2, color: 'text-success', bg: 'bg-success-light border-success-light', label: t('agents:executionStatus.completed') }
      case 'Failed':
        return { icon: XCircle, color: 'text-error', bg: 'bg-error-light border-error', label: t('agents:executionStatus.failed') }
      case 'Partial':
        return { icon: AlertCircle, color: 'text-warning', bg: 'bg-warning-light border-warning', label: t('agents:executionStatus.partial') }
      case 'Cancelled':
        return { icon: XCircle, color: 'text-muted-foreground', bg: 'bg-muted border-border', label: t('agents:executionStatus.cancelled') }
      case 'Skipped':
      case 'skipped':
        return {
          icon: Clock,
          color: 'text-muted-foreground',
          bg: 'bg-muted border-border',
          label: t('agents:executionStatus.skipped', { defaultValue: 'Skipped' }),
        }
      default:
        return { icon: AlertCircle, color: 'text-muted-foreground', bg: 'bg-muted border-border', label: status }
    }
  }

  return (
    <div>
        <div>
          {loading ? (
            <LoadingState size="md" className="py-12" />
          ) : executions.length === 0 ? (
            <div className="flex flex-col items-center justify-center gap-1.5 rounded-lg border border-dashed border-border py-12 text-center">
              <History className="h-8 w-8 text-muted-foreground opacity-40" />
              <p className="text-sm text-muted-foreground">{t('agents:noExecutions')}</p>
            </div>
          ) : (
            <div>
              {/* Execution list — quiet cards; the old rail+dot timeline spent
                  48px on decoration and double-encoded status. */}
              <div className="space-y-2">
                {executions.map((execution, index) => {
                  const isExpanded = expandedExecutions.has(execution.id)
                  const detail = executionDetails[execution.id]
                  const isLoadingDetail = loadingDetails.has(execution.id)
                  const statusConfig = getStatusConfig(execution.status)
                  const StatusIcon = statusConfig.icon

                  return (
                    <div key={execution.id}>
                      {/* Execution card */}
                      <div
                        className={cn(
                          "rounded-lg border bg-card overflow-hidden transition-colors",
                          // Status color stays on the dot/badge; the card body
                          // is a neutral surface (large success-green fills read
                          // as "everything is fine" noise).
                          isExpanded ? "border-border-hover" : "border-border hover:bg-muted-30"
                        )}
                      >
                        {/* Header - Always Visible with compact summary chips */}
                        <div className="flex w-full items-start gap-1 pr-2">
                          <button
                            type="button"
                            onClick={() => void toggleExecution(execution.id)}
                            className="flex min-w-0 flex-1 flex-col gap-1 p-3 text-left"
                          >
                            <div className="flex w-full min-w-0 items-center gap-2">
                              <StatusIcon className={cn("h-4 w-4 shrink-0", statusConfig.color, execution.status === 'Running' && "animate-spin")} />
                              <span className="shrink-0 text-sm font-medium tabular-nums">
                                #{executions.length - index}
                              </span>
                              <span className="min-w-0 truncate text-sm text-muted-foreground tabular-nums">
                                {formatTimestamp(execution.timestamp, false)}
                              </span>
                              {execution.trigger_type && (
                                <Badge variant="outline" className="hidden sm:inline-flex h-4 shrink-0 px-1.5 text-[10px] font-normal text-muted-foreground">
                                  {formatTriggerTypeLabel(execution.trigger_type, t)}
                                </Badge>
                              )}
                              {execution.duration_ms > 0 && (
                                <span className="shrink-0 text-xs text-muted-foreground tabular-nums">
                                  {formatDurationCompact(execution.duration_ms)}
                                </span>
                              )}
                              <span className={cn("ml-auto shrink-0 text-xs", statusConfig.color)}>
                                {statusConfig.label}
                              </span>
                              {isExpanded ? (
                                <ChevronDown className="h-4 w-4 shrink-0 text-muted-foreground" />
                              ) : (
                                <ChevronRight className="h-4 w-4 shrink-0 text-muted-foreground" />
                              )}
                            </div>
                            {!isExpanded && (() => {
                              const isSkippedExec =
                                String(execution.status).toLowerCase() === 'skipped'
                              const skipReason =
                                execution.skip_reason || execution.input_summary?.skip_reason
                              const nonSkippedError = !isSkippedExec ? execution.error : undefined
                              const cleanConclusion = (() => {
                                const c = execution.conclusion?.trim()
                                if (!c) return undefined
                                if (isSkippedExec && c.toLowerCase().startsWith('skipped:')) {
                                  return undefined
                                }
                                return c
                              })()
                              const hasSummaryRow = Boolean(
                                skipReason ||
                                  (execution.input_summary &&
                                    execution.input_summary.metrics_collected > 0) ||
                                  (execution.tool_calls_count ?? 0) > 0 ||
                                  (execution.notifications_sent ?? 0) > 0 ||
                                  (execution.notifications_failed ?? 0) > 0 ||
                                  nonSkippedError ||
                                  cleanConclusion,
                              )
                              if (!hasSummaryRow) return null
                              return (
                                <div className="flex w-full min-w-0 flex-wrap items-center gap-1.5 pl-6">
                                  {skipReason && (
                                    <Badge variant="outline" className="h-4 px-1.5 text-[10px] font-normal text-warning border-warning">
                                      {t('agents:execution.skipPrefix')}: {skipReason}
                                    </Badge>
                                  )}
                                  {execution.input_summary && execution.input_summary.metrics_collected > 0 && (
                                    <span className="text-[11px] text-muted-foreground">
                                      {t('agents:execution.inputMetrics', { count: execution.input_summary.metrics_collected })}
                                    </span>
                                  )}
                                  {(execution.tool_calls_count ?? 0) > 0 && (
                                    <span className="inline-flex items-center gap-0.5 text-[11px] text-muted-foreground">
                                      <Wrench className="h-3 w-3" />
                                      {execution.tool_calls_count}
                                    </span>
                                  )}
                                  {(execution.notifications_sent ?? 0) > 0 && (
                                    <span className="inline-flex items-center gap-0.5 text-[11px] text-success">
                                      <Bell className="h-3 w-3" />
                                      {execution.notifications_sent}
                                    </span>
                                  )}
                                  {(execution.notifications_failed ?? 0) > 0 && (
                                    <span className="inline-flex items-center gap-0.5 text-[11px] text-error">
                                      <Bell className="h-3 w-3" />
                                      {execution.notifications_failed}
                                    </span>
                                  )}
                                  {(nonSkippedError || cleanConclusion) && (
                                    <span
                                      className={cn(
                                        "min-w-0 flex-1 truncate text-xs",
                                        nonSkippedError ? "text-error" : "text-muted-foreground"
                                      )}
                                    >
                                      {nonSkippedError || cleanConclusion}
                                    </span>
                                  )}
                                </div>
                              )
                            })()}
                          </button>
                          {onViewExecutionDetail && (
                            <button
                              type="button"
                              onClick={() => onViewExecutionDetail(agentId, execution.id)}
                              title={t('common:details', 'Details')}
                              aria-label={t('common:details', 'Details')}
                              className="mt-2 shrink-0 rounded-md p-1.5 text-muted-foreground transition-colors hover:bg-muted-50 hover:text-foreground"
                            >
                              <Maximize2 className="h-3.5 w-3.5" />
                            </button>
                          )}
                        </div>

                        {/* Expanded Details */}
                        {isExpanded && (
                          <div className="px-3.5 pb-3.5 pt-1 space-y-3.5">
                            {isLoadingDetail ? (
                              <div className="flex items-center justify-center py-8">
                                <Loader2 className="h-5 w-5 animate-spin text-muted-foreground" />
                              </div>
                            ) : detail ? (
                              <>
                                <AgentExecutionEvidencePanel
                                  detail={detail}
                                  compact
                                  hideOutput={Boolean(detail.decision_process?.conclusion || detail.result?.summary)}
                                />
                                {/* ⓪ Input Data — only show image thumbnails here; text sources are already in EvidencePanel */}
                                {(() => {
                                  const dc = detail.decision_process?.data_collected || []
                                  const imgs = extractImagesFromData(dc)
                                  if (imgs.length === 0) return null
                                  return (
                                    <TimelineSection
                                      icon={<Database className="h-4 w-4 text-muted-foreground" />}
                                      title={t('agents:memory.inputData', 'Input Data')}
                                    >
                                      <div className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)] sm:grid-cols-3 gap-2">
                                        {imgs.map((img, idx) => (
                                          <InputDataImage key={idx} source={img.source} image={img.image} />
                                        ))}
                                      </div>
                                    </TimelineSection>
                                  )
                                })()}

                                {/* ① Situation Analysis */}
                                {detail.decision_process?.situation_analysis && (
                                  <TimelineSection
                                    icon={<Brain className="h-4 w-4 text-muted-foreground" />}
                                    title={t('agents:memory.situationAnalysis')}
                                  >
                                    <CollapsibleText content={detail.decision_process.situation_analysis} maxLines={3} />
                                  </TimelineSection>
                                )}

                                {/* ② Execution Process — reasoning_steps with tool_call cards */}
                                {detail.decision_process?.reasoning_steps && detail.decision_process.reasoning_steps.length > 0 && (
                                  <TimelineSection
                                    icon={<ChevronRight className="h-4 w-4 text-muted-foreground" />}
                                    title={t('agents:memory.executionProcess')}
                                  >
                                    <div className="space-y-2">
                                      {detail.decision_process.reasoning_steps.map((step, idx, steps) => {
                                        // Detect round boundaries
                                        const prevStep = idx > 0 ? steps[idx - 1] : null;
                                        const isNewRound = step.step_type === 'thought' &&
                                          (prevStep?.step_type === 'tool_call' || prevStep?.step_type === 'error' || idx === 0);
                                        const roundNumber = steps.slice(0, idx + 1).filter(s => s.step_type === 'thought').length;

                                        // Use ToolCallStep for tool-related types only
                                        // llm_analysis, data_collection, condition_eval etc. use ReasoningStepItem
                                        const isToolStep = step.step_type === 'tool_call' || step.step_type === 'error';
                                        if (isToolStep) {
                                          return <ToolCallStep key={idx} step={step} />;
                                        }
                                        return (
                                          <ReasoningStepItem
                                            key={idx}
                                            step={step}
                                            showRoundSeparator={isNewRound}
                                            roundNumber={roundNumber}
                                          />
                                        );
                                      })}
                                    </div>
                                  </TimelineSection>
                                )}

                                {/* Report (omit when identical to Conclusion so markdown isn't rendered twice) */}
                                {detail.result?.report && (() => {
                                  const report = detail.result.report.trim()
                                  const conclusion = detail.decision_process?.conclusion?.trim() ?? ''
                                  const normalize = (s: string) => s.replace(/\s+/g, ' ').trim()
                                  const isDuplicate =
                                    !report ||
                                    normalize(report) === normalize(conclusion) ||
                                    (conclusion.length > 60 &&
                                      normalize(report).includes(normalize(conclusion).slice(0, 160))) ||
                                    (report.length > 60 &&
                                      normalize(conclusion).includes(normalize(report).slice(0, 160)))
                                  if (isDuplicate) return null
                                  return (
                                    <TimelineSection
                                      icon={<FileText className="h-4 w-4 text-muted-foreground" />}
                                      title={t('agents:memory.generatedReport')}
                                    >
                                      <Card className="p-3">
                                        <pre className="text-sm whitespace-pre-wrap font-mono text-xs overflow-x-auto max-h-60">
                                          {report}
                                        </pre>
                                      </Card>
                                    </TimelineSection>
                                  )
                                })()}

                                {/* ③ Conclusion + Confidence */}
                                {(() => {
                                  const dp = detail.decision_process
                                  const hasConclusion = !!dp?.conclusion
                                  const hasConfidence = dp?.confidence !== undefined
                                  if (!hasConclusion && !hasConfidence) return null
                                  return (
                                    <TimelineSection
                                      icon={<CheckCircle2 className="h-4 w-4 text-success" />}
                                      title={t('agents:memory.conclusion')}
                                    >
                                      <div className="space-y-2">
                                        {hasConclusion && (
                                          <div className="rounded-lg border border-border bg-card p-3">
                                            <ConclusionContent content={dp!.conclusion} />
                                          </div>
                                        )}
                                        {hasConfidence && (
                                          <div className="flex items-center justify-between text-sm p-2 bg-muted rounded-lg">
                                            <span className="text-muted-foreground">{t('agents:memory.confidence')}</span>
                                            <Badge variant={dp!.confidence! > 0.7 ? "default" : "secondary"}>
                                              {(dp!.confidence! * 100).toFixed(0)}%
                                            </Badge>
                                          </div>
                                        )}
                                      </div>
                                    </TimelineSection>
                                  )
                                })()}

                                {/* ④ LLM Final Response */}
                                {detail.result?.summary && (() => {
                                  const summary = detail.result.summary.trim()
                                  const conclusion = detail.decision_process?.conclusion?.trim() ?? ''
                                  const isGeneric = summary === 'Completed tool execution rounds.'
                                    || summary === 'LLM generation failed during tool execution.'
                                  // Skip if conclusion already contains the same content
                                  const normalize = (s: string) => s.replace(/\s+/g, ' ').trim()
                                  const isDuplicate = normalize(summary) === normalize(conclusion)
                                    || (conclusion.length > 100 && normalize(summary).includes(normalize(conclusion).slice(0, 200)))
                                    || (summary.length > 100 && normalize(conclusion).includes(normalize(summary).slice(0, 200)))
                                  if (!summary || isGeneric || isDuplicate) return null
                                  return (
                                    <TimelineSection
                                      icon={<Sparkles className="h-4 w-4 text-muted-foreground" />}
                                      title={t('agents:memory.llmResponse', 'LLM Response')}
                                    >
                                      <CollapsibleText content={summary} maxLines={6} />
                                    </TimelineSection>
                                  )
                                })()}

                                {/* ④-b Structured Output Fields (when OutputContract produced JSON fields) */}
                                {detail.structured_result &&
                                  Object.keys(detail.structured_result).length > 0 && (
                                    <TimelineSection
                                      icon={<Database className="h-4 w-4 text-primary" />}
                                      title={t('agents:execution.structuredResult', 'Structured Output')}
                                    >
                                      <div className="space-y-1.5">
                                        {Object.entries(detail.structured_result).map(([key, val]) => {
                                          const text =
                                            typeof val === 'string' || typeof val === 'number' || typeof val === 'boolean'
                                              ? String(val)
                                              : JSON.stringify(val)
                                          const isLong =
                                            text.includes('\n') ||
                                            visualCharWidth(text) > 26 ||
                                            visualCharWidth(key) + visualCharWidth(text) > 44
                                          return isLong ? (
                                            <div
                                              key={key}
                                              className="min-w-0 space-y-1 rounded-lg bg-muted-20 px-3 py-2"
                                            >
                                              <div className="font-mono text-xs font-medium text-muted-foreground">
                                                {key}
                                              </div>
                                              <div className="whitespace-pre-wrap break-words [overflow-wrap:anywhere] text-xs font-medium leading-relaxed text-foreground">
                                                {text}
                                              </div>
                                            </div>
                                          ) : (
                                            <div
                                              key={key}
                                              className="flex min-w-0 items-start justify-between gap-3 rounded-lg bg-muted-20 px-3 py-2"
                                            >
                                              <span className="shrink-0 font-mono text-xs font-medium text-muted-foreground">
                                                {key}
                                              </span>
                                              <span className="shrink-0 whitespace-nowrap text-right text-xs font-medium text-foreground">
                                                {text}
                                              </span>
                                            </div>
                                          )
                                        })}
                                      </div>
                                    </TimelineSection>
                                  )}

                                {/* ⑤ Execution Actions — filtered, only device/extension commands */}
                                {(() => {
                                  const realActions = detail.result?.actions_executed?.filter(
                                    (a: { action_type: string }) => a.action_type !== 'tool_call'
                                  ) ?? []
                                  if (realActions.length === 0) return null
                                  return (
                                    <TimelineSection
                                      icon={<Zap className="h-4 w-4 text-warning" />}
                                      title={t('agents:memory.actionsExecuted')}
                                    >
                                      <div className="space-y-2">
                                        {realActions.map((action: { description: string; target: string; success: boolean; parameters?: Record<string, unknown>; result?: string }, idx: number) => {
                                          const gated =
                                            !action.success &&
                                            isPolicyGatedDeliveryReason(action.result, action.description)
                                          return (
                                          <Card key={idx} className="p-3 min-w-0">
                                            <div className="flex items-start justify-between gap-3 mb-2">
                                              <div className="text-sm flex-1 min-w-0">
                                                <div className="font-medium truncate" title={action.description}>
                                                  {action.description}
                                                </div>
                                                <div className="text-xs text-muted-foreground truncate" title={action.target}>
                                                  {action.target}
                                                </div>
                                              </div>
                                              <Badge
                                                variant={
                                                  action.success
                                                    ? "default"
                                                    : gated
                                                      ? "secondary"
                                                      : "destructive"
                                                }
                                                className="shrink-0"
                                              >
                                                {action.success
                                                  ? t('common:success')
                                                  : gated
                                                    ? t('agents:execution.gatedLabel')
                                                    : t('common:failed')}
                                              </Badge>
                                            </div>
                                            {action.parameters && Object.keys(action.parameters).length > 0 && (
                                              <div className="mt-2 pt-2 border-t">
                                                <div className="text-xs text-muted-foreground mb-1">
                                                  {t('agents:memory.parameters')}:
                                                </div>
                                                <pre className="text-xs bg-muted p-2 rounded overflow-x-auto max-h-20 w-full break-all">
                                                  {JSON.stringify(action.parameters, null, 2)}
                                                </pre>
                                              </div>
                                            )}
                                            {action.result && (
                                              <div className="mt-2 pt-2 border-t">
                                                <div className="text-xs text-muted-foreground mb-1">
                                                  {t('agents:memory.result')}:
                                                </div>
                                                <div className="text-xs bg-muted p-2 rounded max-h-20 overflow-auto break-words">
                                                  {action.result}
                                                </div>
                                              </div>
                                            )}
                                          </Card>
                                          )
                                        })}
                                      </div>
                                    </TimelineSection>
                                  )
                                })()}

                                {/* ④ Notifications */}
                                {detail.result?.notifications_sent && detail.result.notifications_sent.length > 0 && (
                                  <TimelineSection
                                    icon={<Bell className="h-4 w-4 text-muted-foreground" />}
                                    title={t('agents:memory.notificationsSent')}
                                  >
                                    <div className="space-y-2">
                                      {detail.result.notifications_sent.map((notification, idx) => (
                                        <Card key={idx} className="p-3">
                                          <div className="flex items-start justify-between gap-3">
                                            <div className="text-sm flex-1 min-w-0">
                                              <div className="flex items-center gap-2 mb-1">
                                                <span className="font-medium">{notification.channel}</span>
                                                {notification.recipient && notification.recipient !== notification.channel && (
                                                  <>
                                                    <span className="text-xs text-muted-foreground">→</span>
                                                    <span className="text-xs">{notification.recipient}</span>
                                                  </>
                                                )}
                                              </div>
                                              <div className="text-xs text-muted-foreground mb-2" title={notification.message}>
                                                {notification.message}
                                              </div>
                                              {notification.error && (
                                                <div className={cn("text-xs mb-2", notification.gated ? "text-muted-foreground" : "text-destructive")}>
                                                  {notification.error}
                                                </div>
                                              )}
                                              {notification.sent_at && (
                                                <div className="text-xs text-muted-foreground flex items-center gap-1">
                                                  <Clock className="h-4 w-4" />
                                                  {formatTimestamp(notification.sent_at, false)}
                                                </div>
                                              )}
                                            </div>
                                            <Badge
                                              variant={
                                                notification.success
                                                  ? "default"
                                                  : notification.gated
                                                    ? "secondary"
                                                    : "destructive"
                                              }
                                              className="shrink-0"
                                            >
                                              {notification.success
                                                ? t('common:sent')
                                                : notification.gated
                                                  ? t('agents:execution.gatedLabel')
                                                  : t('common:failed')}
                                            </Badge>
                                          </div>
                                        </Card>
                                      ))}
                                    </div>
                                  </TimelineSection>
                                )}
                              </>
                            ) : (
                              <div className="text-center py-4 text-muted-foreground text-sm">
                                {t('agents:noExecutions')}
                              </div>
                            )}
                          </div>
                        )}
                      </div>
                    </div>
                  )
                })}
              </div>
            </div>
          )}
        </div>
    </div>
  )
}

// ============================================================================
// Sub Components
// ============================================================================

interface TimelineSectionProps {
  icon: React.ReactNode
  title: string
  subtitle?: string
  children: React.ReactNode
}

function TimelineSection({ icon, title, subtitle, children }: TimelineSectionProps) {
  return (
    <div>
      <div className="flex items-center gap-2 mb-2">
        {icon}
        <h4 className="text-sm font-semibold">{title}</h4>
        {subtitle && (
          <span className="text-xs text-muted-foreground">({subtitle})</span>
        )}
      </div>
      {children}
    </div>
  )
}

function _DataCollectedItem({ data }: { data: DataCollected }) {
  const { t } = useTranslation(['common', 'agents'])
  const [expanded, setExpanded] = useState(false)

  // Format values for display
  const formatValues = (values: unknown): string => {
    if (typeof values === 'string') return values
    if (typeof values === 'number' || typeof values === 'boolean') return String(values)
    if (typeof values === 'object' && values !== null) {
      const obj = values as Record<string, unknown>
      // For simple objects with few keys, show as key-value pairs
      const keys = Object.keys(obj)
      if (keys.length <= 5) {
        const pairs = keys.map(k => {
          const v = obj[k]
          if (typeof v === 'object' && v !== null) {
            return `${k}: ${JSON.stringify(v)}`
          }
          return `${k}: ${v}`
        })
        return pairs.join(', ')
      }
      return JSON.stringify(values, null, 2)
    }
    return String(values)
  }

  const formatted = formatValues(data.values)
  const isLong = formatted.length > 200
  const displayContent = expanded ? formatted : (isLong ? formatted.slice(0, 200) + '...' : formatted)

  return (
    <Card className="p-2 min-w-0">
      <div className="flex items-center justify-between mb-1 gap-2">
        <span className="text-xs font-medium truncate flex-1 min-w-0" title={data.source}>{data.source}</span>
        <Badge variant="outline" className="text-xs h-5 shrink-0">{data.data_type}</Badge>
      </div>
      <div className="text-xs bg-muted p-1.5 rounded w-full min-w-0 break-words whitespace-pre-wrap font-mono">
        {displayContent}
      </div>
      {isLong && (
        <button
          type="button"
          onClick={() => setExpanded(!expanded)}
          className="text-xs text-primary hover:underline mt-0.5 flex items-center gap-0.5"
        >
          {expanded ? (
            <>{t('agents:memory.showLess', 'Show less')} <ChevronUp className="h-4 w-4" /></>
          ) : (
            <>{t('agents:memory.showMore', 'Show more')} <ChevronDown className="h-4 w-4" /></>
          )}
        </button>
      )}
    </Card>
  )
}

/// Collapsible text block for LLM responses and long content
function CollapsibleText({ content, maxLines = 6 }: { content: string; maxLines?: number }) {
  const { t } = useTranslation(['agents'])
  const [expanded, setExpanded] = useState(false)
  const lineCount = content.split('\n').length
  const isLong = lineCount > maxLines || content.length > 500

  return (
    <div>
      <div
        className={cn(
          "text-sm bg-muted p-3 rounded-lg border whitespace-pre-wrap break-words leading-relaxed",
          !expanded && isLong && "max-h-40 overflow-hidden relative",
        )}
      >
        {expanded || !isLong ? content : content.split('\n').slice(0, maxLines).join('\n')}
        {!expanded && isLong && (
          <div className="absolute bottom-0 left-0 right-0 h-8 bg-gradient-to-t from-muted-50 to-transparent" />
        )}
      </div>
      {isLong && (
        <button
          type="button"
          onClick={() => setExpanded(!expanded)}
          className="text-xs text-primary hover:underline mt-1 flex items-center gap-0.5"
        >
          {expanded ? (
            <>{t('agents:memory.showLess', 'Show less')} <ChevronUp className="h-4 w-4" /></>
          ) : (
            <>{t('agents:memory.showMore', 'Show more')} <ChevronDown className="h-4 w-4" /></>
          )}
        </button>
      )}
    </div>
  )
}

/// Collapsible output display for long tool results
function CollapsibleOutput({ label, content }: { label: string; content: string }) {
  const { t } = useTranslation(['agents'])
  const [expanded, setExpanded] = useState(false)
  const isLong = content.length > 300
  const displayContent = expanded ? content : (isLong ? content.slice(0, 300) + '...' : content)

  return (
    <div className="mt-1.5">
      <div className="text-xs text-muted-foreground mb-0.5 font-medium">{label}:</div>
      <div className="text-xs bg-muted p-2 rounded break-words font-mono whitespace-pre-wrap">
        {displayContent}
      </div>
      {isLong && (
        <button
          type="button"
          onClick={() => setExpanded(!expanded)}
          className="text-xs text-primary hover:underline mt-0.5 flex items-center gap-0.5"
        >
          {expanded ? (
            <>{t('memory.showLess', 'Show less')} <ChevronUp className="h-4 w-4" /></>
          ) : (
            <>{t('memory.showMore', 'Show more')} <ChevronDown className="h-4 w-4" /></>
          )}
        </button>
      )}
    </div>
  )
}

function ReasoningStepItem({ step, showRoundSeparator, roundNumber }: { step: ReasoningStep; showRoundSeparator?: boolean; roundNumber?: number }) {
  const { t } = useTranslation(['common', 'agents'])
  const [descExpanded, setDescExpanded] = useState(false)

  // Different visual styles based on step type
  const isThought = step.step_type === 'thought'
  const isError = step.step_type === 'error'
  const isLongDesc = step.description.length > 300
  const displayDesc = descExpanded ? step.description : (isLongDesc ? step.description.slice(0, 300) + '...' : step.description)

  // Compact display for thought steps (LLM internal reasoning — less prominent)
  if (isThought) {
    return (
      <div>
        {showRoundSeparator && roundNumber !== undefined && (
          <div className="flex items-center gap-2 mb-3 -mt-1">
            <div className="h-px flex-1 bg-border" />
            <span className="text-xs text-muted-foreground font-medium shrink-0 px-2">
              {t('agents:memory.round', 'Round {{round}}', { round: roundNumber })}
            </span>
            <div className="h-px flex-1 bg-border" />
          </div>
        )}
        <div className="text-xs text-muted-foreground italic py-1 px-2 rounded bg-muted-30 mb-1">
          {displayDesc}
          {isLongDesc && (
            <button
              type="button"
              onClick={() => setDescExpanded(!descExpanded)}
              className="text-primary hover:underline ml-1"
            >
              {descExpanded ? t('agents:memory.showLess', 'Show less') : t('agents:memory.showMore', 'Show more')}
            </button>
          )}
        </div>
      </div>
    )
  }

  const numberBg = isError ? 'bg-error text-primary-foreground' :
                    'bg-primary text-primary-foreground'
  const _borderColor = isError ? 'border-error' :
                      'border-border'

  return (
    <div>
      {showRoundSeparator && roundNumber !== undefined && (
        <div className="flex items-center gap-2 mb-3 -mt-1">
          <div className="h-px flex-1 bg-border" />
          <span className="text-xs text-muted-foreground font-medium shrink-0 px-2">
            {t('agents:memory.round', 'Round {{round}}', { round: roundNumber })}
          </span>
          <div className="h-px flex-1 bg-border" />
        </div>
      )}
      <div className="flex gap-3 min-w-0">
        <div className="flex flex-col items-center shrink-0">
          <div className={cn("w-6 h-6 rounded-full text-xs flex items-center justify-center", numberBg)}>
            {step.step_number}
          </div>
          <div className={cn("w-0.5 flex-1 min-h-[24px]", isError ? "bg-error-light" : "bg-border")} />
        </div>
        <div className={cn("flex-1 min-w-0 pb-4 pl-1")}>
        {/* Description */}
        <div className="flex items-start gap-1.5">
          {isError && <AlertCircle className="h-3.5 w-3.5 text-error mt-0.5 shrink-0" />}
          <div className={cn(
            "text-sm break-words",
            isError && "text-error"
          )}>
            {displayDesc}
          </div>
        </div>
        {isLongDesc && (
          <button
            type="button"
            onClick={() => setDescExpanded(!descExpanded)}
            className="text-xs text-primary hover:underline mt-0.5 flex items-center gap-0.5"
          >
            {descExpanded ? (
              <>{t('agents:memory.showLess', 'Show less')} <ChevronUp className="h-4 w-4" /></>
            ) : (
              <>{t('agents:memory.showMore', 'Show more')} <ChevronDown className="h-4 w-4" /></>
            )}
          </button>
        )}

        {/* Tool input */}
        {step.input && (
          <div className="text-xs text-muted-foreground mt-1.5 flex gap-1">
            <span className="font-medium shrink-0">{t('agents:memory.input')}:</span>
            <code className="bg-muted px-1.5 py-0.5 rounded text-xs break-all flex-1">{step.input}</code>
          </div>
        )}

        {/* Tool output - collapsible for long outputs */}
        {step.output && (
          <CollapsibleOutput label={t('agents:memory.output')} content={step.output} />
        )}

        {/* Step type badge */}
        <Badge variant="outline" className={cn(
          "text-xs h-5 mt-1.5",
          isError && "border-error text-error"
        )}>
          {step.step_type}
        </Badge>
      </div>
      </div>
    </div>
  )
}

function _DecisionItem({ decision }: { decision: Decision }) {
  const { t } = useTranslation(['common', 'agents'])
  return (
    <Card className="p-2 min-w-0">
      <div className="text-sm font-medium mb-1 break-words">{decision.description}</div>
      {decision.rationale && (
        <div className="text-xs text-muted-foreground mb-2 break-words">{decision.rationale}</div>
      )}
      <div className="flex items-center justify-between text-xs gap-2">
        <span className="text-muted-foreground shrink-0">{t('agents:memory.action')}</span>
        <Badge variant="secondary" className="h-5 truncate max-w-[150px]">{decision.action}</Badge>
      </div>
    </Card>
  )
}

// --- ToolCallStep: collapsible card for tool_call / error reasoning steps ---

function extractToolName(desc: string): string {
  const match = desc.match(/tool ['"]([^'"]+)['"]/i)
  return match ? match[1] : desc.slice(0, 60)
}

function formatJsonStr(str: string): string {
  try { return JSON.stringify(JSON.parse(str), null, 2) } catch { return str }
}

/** Extract a short summary from tool output JSON/string */
function summarizeOutput(output: string, maxLen = 120): string | null {
  if (!output || output === 'null' || output === '""') return null
  try {
    const parsed = JSON.parse(output)
    if (typeof parsed === 'string') return parsed.length > maxLen ? parsed.slice(0, maxLen) + '...' : parsed
    if (typeof parsed === 'object' && parsed !== null) {
      // Try common summary fields
      for (const key of ['message', 'summary', 'description', 'status', 'result', 'error']) {
        const val = (parsed as Record<string, unknown>)[key]
        if (typeof val === 'string' && val) return val.length > maxLen ? val.slice(0, maxLen) + '...' : val
      }
      // Fallback: show first key-value pairs
      const entries = Object.entries(parsed as Record<string, unknown>).slice(0, 3)
      const summary = entries.map(([k, v]) => {
        const vs = typeof v === 'string' ? v : JSON.stringify(v)
        return `${k}: ${vs.length > 30 ? vs.slice(0, 30) + '...' : vs}`
      }).join(', ')
      return summary.length > maxLen ? summary.slice(0, maxLen) + '...' : summary
    }
    return null
  } catch {
    return output.length > maxLen ? output.slice(0, maxLen) + '...' : output
  }
}

/** Extract a short input preview (e.g. the command or key params) */
function summarizeInput(input: string, maxLen = 80): string | null {
  if (!input) return null
  try {
    const parsed = JSON.parse(input)
    if (typeof parsed === 'string') return parsed.length > maxLen ? parsed.slice(0, maxLen) + '...' : parsed
    if (typeof parsed === 'object' && parsed !== null) {
      const entries = Object.entries(parsed as Record<string, unknown>).slice(0, 2)
      const preview = entries.map(([k, v]) => {
        const vs = typeof v === 'string' ? v : JSON.stringify(v)
        return `${k}=${vs.length > 20 ? vs.slice(0, 20) + '...' : vs}`
      }).join(', ')
      return preview.length > maxLen ? preview.slice(0, maxLen) + '...' : preview
    }
    return null
  } catch {
    return input.length > maxLen ? input.slice(0, maxLen) + '...' : input
  }
}

function JsonBlock({ label, content }: { label: string; content: string }) {
  return (
    <div>
      <div className="text-xs text-muted-foreground font-medium mb-0.5">{label}</div>
      <pre className="text-xs bg-muted p-2 rounded overflow-x-auto max-h-40 whitespace-pre-wrap break-all font-mono">
        {content}
      </pre>
    </div>
  )
}

function ToolCallStep({ step }: { step: ReasoningStep }) {
  const { t } = useTranslation(['agents'])
  const [expanded, setExpanded] = useState(false)
  const isSuccess = step.step_type === 'tool_call'
  const toolName = extractToolName(step.description)
  const outputSummary = summarizeOutput(step.output)
  const inputPreview = summarizeInput(step.input || '')

  return (
    <div className="rounded-lg border bg-muted-20 overflow-hidden my-2">
      <button
        type="button"
        onClick={() => setExpanded(!expanded)}
        className="w-full flex items-start gap-2 px-3 py-2 hover:bg-muted-30 text-left"
      >
        {isSuccess ? (
          <CheckCircle2 className="h-4 w-4 text-accent-emerald shrink-0 mt-0.5" />
        ) : (
          <XCircle className="h-4 w-4 text-error shrink-0 mt-0.5" />
        )}
        <div className="flex-1 min-w-0">
          <div className="flex items-center gap-2">
            <Wrench className="h-4 w-4 text-muted-foreground shrink-0" />
            <span className="font-mono text-sm truncate">{toolName}</span>
            <span className={cn(
              textNano, "px-1.5 py-0.5 rounded shrink-0",
              isSuccess ? "bg-accent-emerald-light text-accent-emerald" : "bg-error-light text-error"
            )}>
              {isSuccess ? t('agents:memory.success') : t('agents:memory.failed')}
            </span>
          </div>
          {inputPreview && !expanded && (
            <div className={cn(textMini, "text-muted-foreground mt-0.5 truncate font-mono")}>{inputPreview}</div>
          )}
          {outputSummary && !expanded && (
            <div className={cn(textMini, "mt-0.5 truncate")}>{outputSummary}</div>
          )}
        </div>
        <ChevronDown className={cn("h-4 w-4 text-muted-foreground transition-transform shrink-0 mt-0.5", expanded && "rotate-180")} />
      </button>
      {expanded && (
        <div className="border-t px-3 py-2 space-y-2">
          {step.input && <JsonBlock label={t('agents:memory.toolInput')} content={formatJsonStr(step.input)} />}
          {step.output && <JsonBlock label={t('agents:memory.toolOutput')} content={step.output} />}
        </div>
      )}
    </div>
  )
}

/// Clickable image thumbnail from data_collected
function InputDataImage({ source, image }: { source: string; image: string }) {
  const [fullscreen, setFullscreen] = useState(false)
  // Hover reveals the caption + expand affordance on desktop; touch has no
  // hover, so mobile shows them pinned so the image reads as tappable.
  const isMobile = useIsMobile()
  const reveal = isMobile ? "opacity-100" : "opacity-0 group-hover:opacity-100"
  return (
    <>
      <div
        className="relative group rounded-lg overflow-hidden border border-border bg-muted-30 cursor-pointer aspect-video"
        onClick={() => setFullscreen(true)}
      >
        <img src={image} alt={source} className="w-full h-full object-cover" />
        <div className={cn("absolute inset-0 bg-gradient-to-t from-black/70 via-transparent to-transparent transition-opacity", reveal)} />
        <div className={cn("absolute bottom-0 left-0 right-0 p-1.5 transition-opacity", reveal)}>
          <span className="text-xs text-white/90 truncate block">{source}</span>
        </div>
        <div className={cn("absolute top-1 right-1 transition-opacity bg-overlay-medium rounded p-0.5", reveal)}>
          <Maximize2 className="h-3.5 w-3.5 text-white" />
        </div>
      </div>
      {fullscreen && (
        <div
          className="fixed inset-0 z-[110] bg-overlay-heavy flex items-center justify-center"
          onClick={() => setFullscreen(false)}
        >
          <img src={image} alt={source} className="max-w-[90vw] max-h-[90vh] object-contain rounded-lg" />
        </div>
      )}
    </>
  )
}
