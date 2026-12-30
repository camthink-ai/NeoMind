import { useState, useEffect, useRef } from "react"
import { useTranslation } from "react-i18next"
import { Button } from "@/components/ui/button"
import { Badge } from "@/components/ui/badge"
import { Card } from "@/components/ui/card"
import {
  Clock,
  CheckCircle2,
  XCircle,
  AlertCircle,
  Sparkles,
  Image as ImageIcon,
  ChevronDown,
  ChevronUp,
  Check,
  X,
  Maximize2,
} from "lucide-react"
import { MediaLightbox } from "@/components/shared/MediaLightbox"
import { api } from "@/lib/api"
import { resolveImageSrc } from "@/lib/imageUtils"
import { useErrorHandler } from "@/hooks/useErrorHandler"
import { formatTimestamp } from "@/lib/utils/format"
import { cn } from "@/lib/utils"
import { visualCharWidth } from "./structuredOutputUtils"
import { MarkdownMessage } from "@/components/chat/MarkdownMessage"
import { textMicro, badgeSize, textNano } from "@/design-system/tokens/typography"
import type { AgentExecutionDetail, DataCollected, DeliveryState } from "@/types"
import { FormSection, FormSectionGroup } from "@/components/ui/form-section"
import { UnifiedFormDialog } from "@/components/dialog/UnifiedFormDialog"
import { AgentExecutionEvidencePanel } from "@/components/agents/AgentExecutionEvidencePanel"
import { isPolicyGatedDeliveryReason } from "@/lib/agentExecutionEvidence"
import {
  formatAlertVerdictLabel,
  formatDurationCompact,
  formatExecutionStatusLabel,
  formatTriggerTypeLabel,
} from "@/lib/agentObservabilityFormat"

// ============================================================================
// Pure helper functions (extracted from component for stable reference)
// ============================================================================

const extractImageData = (data: DataCollected) => {
  const values = data.values
  if (!values) return null

  if (Array.isArray(values)) {
    for (const item of values) {
      if (typeof item === 'object' && item !== null) {
        const obj = item as Record<string, unknown>
        for (const key of ['image_base64', 'imageBase64', 'base64', 'image_url', 'imageUrl', 'url', 'image', 'src']) {
          const src = resolveImageSrc(obj[key] as string | undefined)
          if (src) {
            return { src, mimeType: obj.image_mime_type || obj.mimeType }
          }
        }
      }
    }
    for (const item of values) {
      if (typeof item === 'string') {
        const src = resolveImageSrc(item)
        if (src) return { src, mimeType: null }
      }
    }
  }

  if (typeof values === 'object') {
    const obj = values as Record<string, unknown>
    for (const key of ['image_base64', 'imageBase64', 'base64', 'image_url', 'imageUrl', 'url', 'image', 'src', 'value']) {
      const src = resolveImageSrc(obj[key] as string | undefined)
      if (src) {
        return { src, mimeType: obj.image_mime_type || obj.mimeType }
      }
    }
  }

  if (typeof values === 'string') {
    const src = resolveImageSrc(values)
    if (src) return { src, mimeType: null }
  }

  return null
}

const formatValue = (value: unknown): string => {
  if (value === null || value === undefined) return '-'
  if (typeof value === 'string') return value
  if (typeof value === 'number') return String(value)
  if (typeof value === 'boolean') return value ? 'true' : 'false'
  if (Array.isArray(value)) return `[${value.length} items]`
  if (typeof value === 'object') {
    const str = JSON.stringify(value)
    return str.length > 100 ? str.slice(0, 100) + '...' : str
  }
  return String(value)
}

const getDataDisplayPairs = (data: DataCollected) => {
  const values = data.values
  const pairs: { key: string; value: string }[] = []

  if (!values) return pairs

  if (Array.isArray(values)) {
    values.forEach((item, idx) => {
      if (typeof item !== 'object' || item === null) {
        pairs.push({ key: `[${idx}]`, value: formatValue(item) })
      } else {
        const obj = item as Record<string, unknown>
        for (const [k, v] of Object.entries(obj)) {
          if (!['image_base64', 'imageBase64', 'base64', 'image_url', 'imageUrl', 'url', 'image', 'src'].includes(k)) {
            pairs.push({ key: k, value: formatValue(v) })
          }
        }
      }
    })
  } else if (typeof values === 'object') {
    const obj = values as Record<string, unknown>
    for (const [k, v] of Object.entries(obj)) {
      if (!['image_base64', 'imageBase64', 'base64', 'image_url', 'imageUrl', 'url', 'image', 'src'].includes(k)) {
        pairs.push({ key: k, value: formatValue(v) })
      }
    }
  } else {
    pairs.push({ key: 'value', value: formatValue(values) })
  }

  return pairs
}

const isGatedDeliveryState = (state: DeliveryState, fingerprint?: string): boolean => {
  if (state.state !== 'rejected') return false
  return isPolicyGatedDeliveryReason(state.reason, fingerprint)
}

const getDeliveryBadgeTone = (state: DeliveryState, gated = false): string => {
  if (gated) {
    return 'border-border bg-muted text-muted-foreground'
  }
  switch (state.state) {
    case 'confirmed':
      return 'border-success-light bg-success-light text-success'
    case 'accepted':
      return 'border-info-light bg-info-light text-info'
    case 'rejected':
      return 'border-error-light bg-error-light text-error'
    case 'outcome_unknown':
      return 'border-warning-light bg-warning-light text-warning'
    case 'intent_pending':
    default:
      return 'border-border bg-muted text-muted-foreground'
  }
}

const getDeliveryReason = (state: DeliveryState): string | null => {
  if (state.state === 'rejected' || state.state === 'outcome_unknown') {
    return state.reason || null
  }
  return null
}

interface ExecutionDetailDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  agentId: string
  executionId: string
}

export function ExecutionDetailDialog({
  open,
  onOpenChange,
  agentId,
  executionId,
}: ExecutionDetailDialogProps) {
  const { t } = useTranslation(['common', 'agents'])
  const { handleError } = useErrorHandler()

  const [execution, setExecution] = useState<AgentExecutionDetail | null>(null)
  const [loading, setLoading] = useState(false)
  const [expandedDataIndices, setExpandedDataIndices] = useState<Set<number>>(new Set())
  const [previewImage, setPreviewImage] = useState<{ src: string; title: string } | null>(null)
  const handleErrorRef = useRef(handleError)
  handleErrorRef.current = handleError

  useEffect(() => {
    if (!open) {
      setPreviewImage(null)
      setExecution(null)
      setExpandedDataIndices(new Set())
      setLoading(false)
      return
    }
    if (!agentId || !executionId) {
      setExecution(null)
      setExpandedDataIndices(new Set())
      return
    }

    let cancelled = false
    setExecution(null)
    setExpandedDataIndices(new Set())
    setPreviewImage(null)
    const loadExecution = async () => {
      setLoading(true)
      try {
        const data = await api.getExecution(agentId, executionId)
        if (!cancelled) setExecution(data)
      } catch (error) {
        if (!cancelled) {
          setExecution(null)
          handleErrorRef.current(error, { operation: 'Load execution', showToast: false })
        }
      } finally {
        if (!cancelled) setLoading(false)
      }
    }
    void loadExecution()
    return () => {
      cancelled = true
    }
  }, [open, agentId, executionId])

  const getStatusIcon = (status: string) => {
    switch (status) {
      case 'Completed':
        return <CheckCircle2 className="h-4 w-4 text-success" />
      case 'Failed':
        return <XCircle className="h-4 w-4 text-error" />
      case 'Partial':
        return <AlertCircle className="h-4 w-4 text-warning" />
      case 'Running':
        return <Clock className="h-4 w-4 text-info" />
      case 'Skipped':
        return <Clock className="h-4 w-4 text-muted-foreground" />
      default:
        return <AlertCircle className="h-4 w-4 text-muted-foreground" />
    }
  }

  const toggleDataExpanded = (index: number) => {
    setExpandedDataIndices(prev => {
      const next = new Set(prev)
      if (next.has(index)) {
        next.delete(index)
      } else {
        next.add(index)
      }
      return next
    })
  }

  return (
    <>
      <UnifiedFormDialog
      open={open}
      onOpenChange={onOpenChange}
      title={t('agents:execution.title', { defaultValue: 'Execution' }) + ' #' + executionId?.slice(-6)}
      icon={<Sparkles className="h-4 w-4 text-foreground" strokeWidth={1.75} />}
      width="xl"
      className="z-[110]"
      loading={loading && !execution}
      preventCloseOnSubmit={false}
      footer={
        <Button variant="outline" size="sm" onClick={() => onOpenChange(false)}>
          {t('common:close')}
        </Button>
      }
    >
      {loading && !execution ? null : !execution ? (
        <div className="text-center py-12 text-muted-foreground">
          {t('agents:executionNotFound', { defaultValue: 'Execution not found' })}
        </div>
      ) : (
        <div className="min-w-0 max-w-full space-y-4">
          {/* Status Bar */}
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-border bg-muted-20 px-3.5 py-2.5">
            <div className="flex flex-wrap items-center gap-2">
              {getStatusIcon(execution.status)}
              <span className="text-xs font-medium text-foreground">
                {formatExecutionStatusLabel(execution.status, t)}
              </span>
              {execution.trigger_type && (
                <Badge variant="outline" className="h-5 px-1.5 text-xs font-normal bg-card border-glass-border text-muted-foreground">
                  {formatTriggerTypeLabel(execution.trigger_type, t)}
                </Badge>
              )}
              {execution.config_version != null && (
                <Badge variant="outline" className="h-5 px-1.5 font-mono text-xs font-normal bg-card border-glass-border text-muted-foreground">
                  {t('agents:execution.configVersion', { version: execution.config_version })}
                </Badge>
              )}
              {execution.dry_run && (
                <Badge variant="secondary" className="h-5 px-1.5 text-xs font-normal">
                  {t('agents:execution.dryRun')}
                </Badge>
              )}
              {execution.stale_config && (
                <Badge variant="outline" className="h-5 px-1.5 text-xs font-normal text-warning border-warning">
                  {t('agents:execution.staleConfig')}
                </Badge>
              )}
              {execution.alert_verdict && (
                <Badge variant="outline" className="h-5 px-1.5 text-xs font-normal bg-card border-glass-border">
                  {t('agents:execution.alertVerdict')}:{' '}
                  {formatAlertVerdictLabel(execution.alert_verdict, t)}
                </Badge>
              )}
            </div>
            <div className="flex items-center gap-3 text-xs text-muted-foreground tabular-nums">
              <span className="flex items-center gap-1">
                <Clock className="h-3.5 w-3.5" />
                {formatTimestamp(execution.timestamp, false)}
              </span>
              <span>{formatDurationCompact(execution.duration_ms)}</span>
            </div>
          </div>

          {/* Evidence: inputs/times, output, actions, failure — missing = unknown */}
          <AgentExecutionEvidencePanel
            detail={execution}
            hideOutput={Boolean(
              execution.decision_process?.conclusion?.trim() ||
                execution.result?.summary?.trim(),
            )}
          />

          {(() => {
            const conclusion = execution.decision_process?.conclusion?.trim()
            const isSysoneFastPass = Boolean(
              conclusion?.startsWith('Nominal patrol check (skipped main LLM via ') ||
                conclusion?.startsWith('System One fast-path ('),
            )
            if (!execution.input_summary && !isSysoneFastPass) return null
            return (
              <div className="flex flex-wrap gap-1.5 px-1">
                {execution.input_summary && execution.input_summary.metrics_collected > 0 && (
                  <Badge variant="secondary" className="h-5 px-1.5 text-xs">
                    {t('agents:execution.inputMetrics', { count: execution.input_summary.metrics_collected })}
                  </Badge>
                )}
                {execution.input_summary?.sources && execution.input_summary.sources.length > 0 && (
                  <Badge variant="outline" className="h-auto min-h-5 max-w-full whitespace-normal break-all px-1.5 py-0.5 font-mono text-xs text-muted-foreground">
                    {execution.input_summary.sources.slice(0, 4).join(', ')}
                    {execution.input_summary.sources.length > 4 ? ` +${execution.input_summary.sources.length - 4}` : ''}
                  </Badge>
                )}
                {execution.input_summary?.missing_keys && execution.input_summary.missing_keys.length > 0 && (
                  <Badge variant="outline" className="h-auto min-h-5 max-w-full whitespace-normal break-all px-1.5 py-0.5 text-xs text-warning border-warning">
                    {t('agents:execution.missingKeys', { keys: execution.input_summary.missing_keys.join(', ') })}
                  </Badge>
                )}
                {execution.input_summary?.vision_path && (
                  <Badge variant="outline" className="h-auto min-h-5 max-w-full whitespace-normal break-all px-1.5 py-0.5 text-xs">
                    {t('agents:execution.visionPrefix')}: {execution.input_summary.vision_path}
                  </Badge>
                )}
                {execution.input_summary?.skip_reason && (
                  <Badge variant="outline" className="h-auto min-h-5 max-w-full whitespace-normal break-words px-1.5 py-0.5 text-xs text-warning">
                    {t('agents:execution.skipPrefix')}: {execution.input_summary.skip_reason}
                  </Badge>
                )}
                {execution.input_summary?.image_extracted != null && (
                  <Badge variant="secondary" className="h-5 px-1.5 text-xs">
                    {execution.input_summary.image_extracted
                      ? t('agents:execution.imageAttachedYes')
                      : t('agents:execution.imageAttachedNo')}
                  </Badge>
                )}
                {isSysoneFastPass && (
                  <Badge variant="outline" className="h-5 px-1.5 text-xs text-foreground">
                    {t('agents:execution.sysoneFastPass')}
                  </Badge>
                )}
              </div>
            )
          })()}

          {/* Structured Output (OutputContract projection) */}
          {execution.structured_result && Object.keys(execution.structured_result).length > 0 && (
            <FormSectionGroup>
              <FormSection
                title={`${t('agents:execution.structuredResult')} (${Object.keys(execution.structured_result).length})`}
                collapsible
              >
                <div className="space-y-0.5">
                  {Object.entries(execution.structured_result).map(([key, value]) => {
                    const text = formatValue(value)
                    const isLong =
                      text.includes('\n') ||
                      visualCharWidth(text) > 28 ||
                      visualCharWidth(key) + visualCharWidth(text) > 46
                    return isLong ? (
                      <div key={key} className="space-y-1 border-b border-glass-border py-2 last:border-0">
                        <div className="font-mono text-xs text-muted-foreground">{key}</div>
                        <div className="whitespace-pre-wrap break-words [overflow-wrap:anywhere] font-mono text-xs font-medium leading-relaxed text-foreground">
                          {text}
                        </div>
                      </div>
                    ) : (
                      <div key={key} className="flex items-baseline justify-between gap-3 border-b border-glass-border py-1.5 last:border-0">
                        <span className="font-mono text-xs text-muted-foreground shrink-0">{key}</span>
                        <span className="shrink-0 whitespace-nowrap text-xs font-medium font-mono text-right">
                          {text}
                        </span>
                      </div>
                    )
                  })}
                </div>
              </FormSection>
            </FormSectionGroup>
          )}

          {/* Delivery Receipts */}
          {execution.deliveries && execution.deliveries.length > 0 && (
            <FormSectionGroup>
              <FormSection
                title={`${t('agents:execution.deliveries')} (${execution.deliveries.length})`}
                collapsible
              >
                <div className="space-y-1.5">
                  {execution.deliveries.map((delivery, idx) => {
                    const reason = getDeliveryReason(delivery.state)
                    const gated = isGatedDeliveryState(delivery.state, delivery.action_fingerprint)
                    const isAction =
                      delivery.destination.startsWith('device:') ||
                      delivery.destination.startsWith('extension:')
                    return (
                      <div key={`${delivery.destination}-${delivery.action_fingerprint}-${idx}`} className="rounded-lg border border-border bg-card p-2">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <div className="flex min-w-0 items-center gap-1.5">
                            <Badge variant="secondary" className={cn(badgeSize.micro, "h-4 shrink-0 px-1")}>
                              {isAction ? t('agents:execution.actionKind') : t('agents:execution.notificationKind')}
                            </Badge>
                            <span className="font-mono text-xs font-medium truncate">{delivery.destination}</span>
                          </div>
                          <div className="flex items-center gap-1.5 shrink-0">
                            <Badge variant="outline" className={cn(badgeSize.micro, "h-4 px-1")}>
                              {delivery.idempotent ? t('agents:execution.idempotent') : t('agents:execution.nonIdempotent')}
                            </Badge>
                            <Badge variant="outline" className={cn(badgeSize.micro, "h-4 px-1.5", getDeliveryBadgeTone(delivery.state, gated))}>
                              {gated
                                ? t('agents:execution.deliveryState.gated')
                                : t(`agents:execution.deliveryState.${delivery.state.state}`)}
                            </Badge>
                          </div>
                        </div>
                        {reason && (
                          <p className={cn(textNano, "mt-1 break-words", gated ? "text-muted-foreground" : "text-error")}>
                            {reason}
                          </p>
                        )}
                      </div>
                    )
                  })}
                </div>
              </FormSection>
            </FormSectionGroup>
          )}

          {execution.decision_process && (() => {
            const dp = execution.decision_process
            const situationAnalysis = typeof dp.situation_analysis === 'string' ? dp.situation_analysis.trim() : ''
            const dataCollected = Array.isArray(dp.data_collected) ? dp.data_collected : []
            const reasoningSteps = Array.isArray(dp.reasoning_steps) ? dp.reasoning_steps : []
            const decisions = Array.isArray(dp.decisions) ? dp.decisions : []
            const conclusion = typeof dp.conclusion === 'string' ? dp.conclusion.trim() : ''

            return (
            <FormSectionGroup>
              {/* Situation Analysis */}
              {situationAnalysis.length > 0 && (
                <FormSection
                  title={t('agents:execution.analysis', { defaultValue: 'Situation Analysis' })}
                  collapsible
                >
                  <p className="text-xs leading-relaxed break-words [overflow-wrap:anywhere]">{situationAnalysis}</p>
                </FormSection>
              )}

              {/* Input Data */}
              {dataCollected.length > 0 && (
                <FormSection
                  title={`${t('agents:execution.inputData', { defaultValue: 'Input Data' })} (${dataCollected.length})`}
                  collapsible
                >
                  <div className="space-y-2">
                    {dataCollected.map((data, idx) => {
                      const imageData = extractImageData(data)
                      const hasImage = imageData !== null
                      const dataPairs = getDataDisplayPairs(data)
                      const isExpanded = expandedDataIndices.has(idx)

                      return (
                        <div key={idx} className="border rounded-lg overflow-hidden">
                          <div
                            className="flex items-center justify-between p-2 bg-glass cursor-pointer hover:bg-glass-heavy transition-colors"
                            onClick={() => toggleDataExpanded(idx)}
                          >
                            <div className="flex items-center gap-2 min-w-0 flex-1">
                              {hasImage && <ImageIcon className="h-4 w-4 text-accent-purple shrink-0" />}
                              <span className={cn(textNano, "font-medium truncate")}>{data.source}</span>
                              <Badge variant="outline" className={cn(badgeSize.micro, "h-4 px-1 shrink-0")}>{data.data_type}</Badge>
                              <span className={cn(textNano, "text-muted-foreground shrink-0")}>
                                {data.timestamp > 0
                                  ? formatTimestamp(data.timestamp, false)
                                  : t('agents:evidence.timeUnknown')}
                              </span>
                            </div>
                            {dataPairs.length > 0 && (
                              isExpanded ? (
                                <ChevronUp className="h-4 w-4 text-muted-foreground shrink-0" />
                              ) : (
                                <ChevronDown className="h-4 w-4 text-muted-foreground shrink-0" />
                              )
                            )}
                          </div>

                          {hasImage && (
                            <div
                              role="button"
                              tabIndex={0}
                              onClick={() =>
                                setPreviewImage({
                                  src: imageData!.src,
                                  title: `${data.source} · ${t('agents:execution.inputImage', { defaultValue: 'Input Image' })}`,
                                })
                              }
                              onKeyDown={(e) => {
                                if (e.key === 'Enter' || e.key === ' ') {
                                  e.preventDefault()
                                  setPreviewImage({
                                    src: imageData!.src,
                                    title: `${data.source} · ${t('agents:execution.inputImage', { defaultValue: 'Input Image' })}`,
                                  })
                                }
                              }}
                              className="group relative p-2 bg-overlay-light cursor-zoom-in"
                            >
                              <img
                                src={imageData!.src}
                                alt={`${data.source} - ${t('agents:execution.inputImage', { defaultValue: 'Input Image' })}`}
                                className="w-full max-h-[200px] object-contain rounded-md bg-background"
                              />
                              <span
                                aria-hidden="true"
                                className="pointer-events-none absolute top-3 right-3 h-6 w-6 rounded bg-overlay-medium text-white inline-flex items-center justify-center opacity-0 group-hover:opacity-100 group-focus-visible:opacity-100 transition-opacity"
                              >
                                <Maximize2 className="h-3.5 w-3.5" />
                              </span>
                            </div>
                          )}

                          {isExpanded && dataPairs.length > 0 && (
                            <div className="p-2 border-t">
                              <div className={cn("grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)] gap-x-3 gap-y-1", textNano)}>
                                {dataPairs.slice(0, 10).map((pair, pairIdx) => (
                                  <div key={pairIdx} className="flex items-baseline gap-1 min-w-0">
                                    <span className="text-muted-foreground shrink-0">{pair.key}:</span>
                                    <span className="truncate font-mono">{pair.value}</span>
                                  </div>
                                ))}
                                {dataPairs.length > 10 && (
                                  <div className={cn("col-span-2 text-muted-foreground", textMicro)}>
                                    {t('agents:execution.moreFields', { count: dataPairs.length - 10, defaultValue: `+${dataPairs.length - 10} more fields` })}
                                  </div>
                                )}
                              </div>
                            </div>
                          )}
                        </div>
                      )
                    })}
                  </div>
                </FormSection>
              )}

              {/* Reasoning Steps / Tool Calls */}
              {reasoningSteps.length > 0 && (
                <FormSection
                  title={`${t('agents:execution.reasoningSteps', { defaultValue: 'Reasoning Steps' })} (${reasoningSteps.length})`}
                  collapsible
                >
                  <div className="space-y-2">
                    {reasoningSteps.map((step, idx, arr) => (
                      <div key={idx} className="flex gap-2">
                        <div className="flex flex-col items-center">
                          <div
                            className={cn(
                              "w-5 h-5 rounded-full flex items-center justify-center shrink-0",
                              textNano,
                              step.step_type === 'error'
                                ? "bg-error-light text-error"
                                : "bg-muted text-primary",
                            )}
                          >
                            {step.step_number}
                          </div>
                          {idx < arr.length - 1 && (
                            <div className="w-0.5 flex-1 bg-border my-0.5" />
                          )}
                        </div>
                        <div className="flex-1 min-w-0">
                          <div className="text-xs font-medium break-words [overflow-wrap:anywhere]">{step.description}</div>
                          <div className="flex items-center gap-2 mt-1">
                            <Badge
                              variant={step.step_type === 'error' ? 'destructive' : 'outline'}
                              className={cn(badgeSize.micro, "h-4 px-1")}
                            >
                              {step.step_type}
                            </Badge>
                            {/* Only when the step reported one. A missing
                                confidence is not a percentage, and rendering
                                `undefined * 100` would say "NaN%". */}
                            {step.confidence !== undefined && (
                              <span className={cn(textNano, "text-muted-foreground")}>
                                {Math.round(step.confidence * 100)}%
                              </span>
                            )}
                          </div>
                          {(step.input || step.output) && (
                            <details className="mt-1.5 rounded-md border border-border bg-muted-20 px-2 py-1 text-xs">
                              <summary className="cursor-pointer select-none text-[11px] text-muted-foreground">
                                {t('common:details', 'Details')}
                              </summary>
                              <div className="mt-1.5 space-y-1.5">
                                {step.input && (
                                  <pre className="max-h-28 max-w-full overflow-y-auto overflow-x-hidden whitespace-pre-wrap break-all rounded bg-card p-1.5 font-mono text-[11px] text-muted-foreground">
                                    {step.input}
                                  </pre>
                                )}
                                {step.output && (
                                  <pre className="max-h-32 max-w-full overflow-y-auto overflow-x-hidden whitespace-pre-wrap [overflow-wrap:anywhere] rounded bg-card p-1.5 font-mono text-[11px] text-foreground">
                                    {step.output}
                                  </pre>
                                )}
                              </div>
                            </details>
                          )}
                        </div>
                      </div>
                    ))}
                  </div>
                </FormSection>
              )}

              {/* Decisions */}
              {decisions.length > 0 && (
                <FormSection
                  title={t('agents:execution.decisions', { defaultValue: 'Decisions' })}
                  collapsible
                >
                  <div className="space-y-1.5">
                    {decisions.map((decision, idx) => (
                      <div key={idx} className="p-2 bg-background rounded border min-w-0">
                        <div className="text-xs font-medium mb-1 break-words [overflow-wrap:anywhere]">{decision.description}</div>
                        <div className="flex items-center justify-between gap-2 min-w-0">
                          <span className={cn(textNano, "min-w-0 flex-1 truncate text-muted-foreground")}>{decision.rationale}</span>
                          <Badge variant="secondary" className={cn(badgeSize.micro, "h-4 px-1 shrink-0")}>{decision.action}</Badge>
                        </div>
                      </div>
                    ))}
                  </div>
                </FormSection>
              )}

              {/* Conclusion */}
              {conclusion.length > 0 &&
                !(
                  (execution.status === 'Skipped' || execution.status.toLowerCase() === 'skipped') &&
                  conclusion.toLowerCase().startsWith('skipped:')
                ) && (
                  <Card className="min-w-0 max-w-full overflow-hidden p-3 bg-muted border-border">
                    <div className="text-xs font-semibold text-primary mb-2">
                      {t('agents:execution.conclusionLabel', { defaultValue: 'Conclusion' })}
                    </div>
                    <div className="min-w-0 max-w-full overflow-x-auto [overflow-wrap:anywhere]">
                      <MarkdownMessage content={conclusion} />
                    </div>
                  </Card>
                )}

              {/* LLM Final Response */}
              {execution.result?.summary && (() => {
                const summary = execution.result.summary.trim()
                const isGeneric = summary === 'Completed tool execution rounds.'
                  || summary === 'LLM generation failed during tool execution.'
                const normalize = (s: string) => s.replace(/\s+/g, ' ').trim()
                const isDuplicate = normalize(summary) === normalize(conclusion)
                  || (conclusion.length > 100 && normalize(summary).includes(normalize(conclusion).slice(0, 200)))
                  || (summary.length > 100 && normalize(conclusion).includes(normalize(summary).slice(0, 200)))
                if (!summary || isGeneric || isDuplicate) return null
                return (
                  <FormSection
                    title={t('agents:memory.llmResponse', 'LLM Response')}
                    collapsible
                  >
                    <pre className="max-w-full text-xs whitespace-pre-wrap font-mono bg-muted-50 p-3 rounded-lg border max-h-60 overflow-y-auto overflow-x-hidden [overflow-wrap:anywhere] leading-relaxed">
                      {summary}
                    </pre>
                  </FormSection>
                )
              })()}

              {/* Actions Executed (omit when V2 deliveries receipt list is already shown above) */}
              {(!execution.deliveries || execution.deliveries.length === 0) &&
                execution.result?.actions_executed &&
                execution.result.actions_executed.length > 0 && (
                  <FormSection
                    title={t('agents:execution.actionsExecuted', { defaultValue: 'Actions Executed' })}
                    collapsible
                  >
                    <div className="space-y-1">
                      {execution.result.actions_executed.map((action, idx) => {
                        const gated =
                          !action.success &&
                          isPolicyGatedDeliveryReason(action.result, action.description)
                        return (
                          <div key={idx} className="flex items-center justify-between p-1.5 bg-background rounded border">
                            <div className="flex-1 min-w-0 mr-2">
                              <div className="text-xs truncate">{action.description}</div>
                              <div className={cn(textNano, "text-muted-foreground truncate")}>{action.target}</div>
                            </div>
                            <Badge
                              variant={action.success ? "default" : gated ? "secondary" : "destructive"}
                              className={cn(badgeSize.micro, "h-4 px-1 shrink-0 inline-flex items-center justify-center")}
                            >
                              {action.success ? (
                                <Check className="h-2.5 w-2.5" />
                              ) : gated ? (
                                t('agents:execution.gatedLabel')
                              ) : (
                                <X className="h-2.5 w-2.5" />
                              )}
                            </Badge>
                          </div>
                        )
                      })}
                    </div>
                  </FormSection>
                )}
            </FormSectionGroup>
            )
          })()}
        </div>
      )}
    </UnifiedFormDialog>
    <MediaLightbox
      open={Boolean(previewImage)}
      onClose={() => setPreviewImage(null)}
      src={previewImage?.src}
      title={previewImage?.title}
      alt={previewImage?.title}
    />
    </>
  )
}
