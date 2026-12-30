import { useState, useEffect, useCallback, useRef } from "react"
import { useTranslation } from "react-i18next"
import {
  History,
  CheckCircle2,
  XCircle,
  Clock,
  RefreshCw,
  HardDrive,
  AlertTriangle,
} from "lucide-react"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  FullScreenDialog,
  FullScreenDialogHeader,
  FullScreenDialogContent,
  FullScreenDialogMain,
} from "@/components/automation/dialog"
import { ResponsiveTable, EmptyState, Pagination } from "@/components/shared"
import type { TransformAutomation, TransformExecutionRecord } from "@/types"
import { cn } from "@/lib/utils"
import { textMini } from "@/design-system/tokens/typography"
import { formatTimestamp, normalizeTimestampMs } from "@/lib/utils/format"
import { useIsMobile } from "@/hooks/useMobile"
import { api } from "@/lib/api"

const HISTORY_PAGE_SIZE = 10

function formatMetricValue(val: unknown): string {
  if (val === null || val === undefined) return "null"
  if (typeof val === "number") {
    return Number.isInteger(val) ? String(val) : Number(val.toFixed(4)).toString()
  }
  if (typeof val === "boolean") return val ? "true" : "false"
  if (typeof val === "string") return val.length > 64 ? `${val.slice(0, 61)}...` : val
  try {
    const s = JSON.stringify(val)
    return s.length > 64 ? `${s.slice(0, 61)}...` : s
  } catch {
    return String(val)
  }
}

export function TransformHistoryDialog({
  transform,
  open,
  onOpenChange,
}: {
  transform: TransformAutomation | null
  open: boolean
  onOpenChange: (open: boolean) => void
}) {
  const { t } = useTranslation(["automation", "common"])
  const isMobile = useIsMobile()
  const [history, setHistory] = useState<TransformExecutionRecord[]>([])
  const [loading, setLoading] = useState(false)
  const [page, setPage] = useState(1)
  const reqSeqRef = useRef(0)
  const openRef = useRef(open)
  openRef.current = open

  const loadHistory = useCallback(async () => {
    if (!transform) return
    const seq = ++reqSeqRef.current
    setLoading(true)
    try {
      const data = await api.getAutomationExecutions(transform.id, 50)
      if (seq !== reqSeqRef.current || !openRef.current) return
      setHistory(Array.isArray(data.executions) ? data.executions : [])
    } catch {
      if (seq !== reqSeqRef.current || !openRef.current) return
      setHistory([])
    } finally {
      if (seq === reqSeqRef.current && openRef.current) {
        setLoading(false)
      }
    }
  }, [transform])

  useEffect(() => {
    if (!open || !transform) {
      reqSeqRef.current += 1
      setLoading(false)
      if (!open) setHistory([])
      return
    }
    setPage(1)
    void loadHistory()
    return () => {
      reqSeqRef.current += 1
      setLoading(false)
    }
  }, [open, transform, loadHistory])

  const totalPages = Math.ceil(history.length / HISTORY_PAGE_SIZE) || 1
  const safePage = Math.min(page, totalPages)
  const pagedHistory = history.slice(
    (safePage - 1) * HISTORY_PAGE_SIZE,
    safePage * HISTORY_PAGE_SIZE,
  )

  const columns = [
    { key: "time", label: t("automation:ruleMonitor.time", "Time"), width: "26%" },
    { key: "result", label: t("automation:result", "Result"), width: "24%" },
    { key: "detail", label: t("automation:detail", "Detail"), width: "50%" },
  ]

  const renderCell = (columnKey: string, entry: TransformExecutionRecord) => {
    const out = entry.output ?? null
    const startedMs = normalizeTimestampMs(entry.started_at)
    const endedMs = normalizeTimestampMs(entry.ended_at ?? undefined)
    const durationMs =
      typeof out?.duration_ms === "number"
        ? out.duration_ms
        : startedMs !== undefined && endedMs !== undefined
          ? Math.max(0, endedMs - startedMs)
          : null

    switch (columnKey) {
      case "time":
        return (
          <span className="text-sm tabular-nums text-muted-foreground">
            {formatTimestamp(entry.started_at)}
          </span>
        )
      case "result":
        return (
          <div className="flex flex-wrap items-center gap-1.5">
            {entry.status === "completed" ? (
              <CheckCircle2 className="h-4 w-4 shrink-0 text-success" />
            ) : (
              <XCircle className="h-4 w-4 shrink-0 text-error" />
            )}
            {durationMs !== null && (
              <Badge variant="outline" className={cn(textMini, "gap-1 tabular-nums")}>
                <Clock className="h-3 w-3" />
                {durationMs}ms
              </Badge>
            )}
            {out?.device_id && (
              <Badge variant="outline" className={cn(textMini, "max-w-[140px] gap-1 font-mono")}>
                <HardDrive className="h-3 w-3 shrink-0" />
                <span className="truncate">{out.device_id}</span>
              </Badge>
            )}
          </div>
        )
      case "detail": {
        const hasMetricsList = Array.isArray(out?.metrics) && out.metrics.length > 0
        const hasWarningsList = Array.isArray(out?.warnings) && out.warnings.length > 0
        const metricCount = typeof out?.metric_count === "number" ? out.metric_count : null
        const warningCount = typeof out?.warning_count === "number" ? out.warning_count : null
        const nothingToShow =
          !hasMetricsList &&
          !hasWarningsList &&
          !entry.error &&
          (metricCount === null || metricCount === 0) &&
          (warningCount === null || warningCount === 0)

        return (
          <div className="space-y-1.5">
            {hasMetricsList ? (
              <div className="flex flex-wrap gap-1">
                {out!.metrics!.map((m, idx) => (
                  <span
                    key={`${m.metric}-${idx}`}
                    className={cn(textMini, "rounded bg-muted px-1.5 py-0.5 font-mono")}
                  >
                    {m.metric}={formatMetricValue(m.value)}
                  </span>
                ))}
                {metricCount !== null && metricCount > out!.metrics!.length && (
                  <span className={cn(textMini, "px-1 py-0.5 text-muted-foreground")}>
                    +{metricCount - out!.metrics!.length}
                  </span>
                )}
              </div>
            ) : metricCount !== null && metricCount > 0 ? (
              <span className={cn(textMini, "text-muted-foreground")}>
                {t("automation:transformHistory.metricsCount", {
                  count: metricCount,
                  defaultValue: `${metricCount} metric(s)`,
                })}
              </span>
            ) : out !== null && entry.status === "completed" && metricCount === 0 ? (
              <span className={cn(textMini, "text-muted-foreground")}>
                {t("automation:transformHistory.noOutput", "No metrics produced")}
              </span>
            ) : null}

            {hasWarningsList ? (
              <div className="space-y-0.5">
                {out!.warnings!.map((w, idx) => (
                  <p
                    key={idx}
                    className={cn(textMini, "flex items-start gap-1 text-warning")}
                  >
                    <AlertTriangle className="mt-0.5 h-3 w-3 shrink-0" />
                    <span className="break-words">{w}</span>
                  </p>
                ))}
              </div>
            ) : warningCount !== null && warningCount > 0 ? (
              <p className={cn(textMini, "flex items-center gap-1 text-warning")}>
                <AlertTriangle className="h-3 w-3 shrink-0" />
                <span>
                  {t("automation:transformHistory.warningsCount", {
                    count: warningCount,
                    defaultValue: `${warningCount} warning(s)`,
                  })}
                </span>
              </p>
            ) : null}

            {entry.error && (
              <p className={cn(textMini, "break-words text-error")}>{entry.error}</p>
            )}

            {nothingToShow && entry.status !== "completed" && (
              <span className={cn(textMini, "text-muted-foreground")}>—</span>
            )}
            {nothingToShow && entry.status === "completed" && out === null && (
              <span className={cn(textMini, "text-muted-foreground")}>—</span>
            )}
          </div>
        )
      }
      default:
        return null
    }
  }

  return (
    <FullScreenDialog open={open} onOpenChange={onOpenChange}>
      <FullScreenDialogHeader
        icon={<History className="h-4 w-4" />}
        iconBg="bg-muted"
        iconColor="text-foreground"
        title={
          transform
            ? `${t("automation:executionHistory")} — ${transform.name}`
            : t("automation:executionHistory")
        }
        onClose={() => onOpenChange(false)}
        actions={
          <Button
            variant="outline"
            size="sm"
            onClick={() => void loadHistory()}
            disabled={loading}
            className="gap-1.5"
          >
            <RefreshCw className={cn("h-3.5 w-3.5", loading && "animate-spin")} />
            {t("automation:transformHistory.refresh", "Refresh")}
          </Button>
        }
      />
      <FullScreenDialogContent>
        <FullScreenDialogMain className="overflow-hidden">
          <div className="flex h-full flex-col">
            <div className="flex-1 overflow-y-auto">
              <div
                className={cn(
                  "mx-auto w-full max-w-5xl",
                  isMobile ? "px-3 py-3" : "px-6 py-5",
                )}
              >
                <ResponsiveTable
                  columns={columns}
                  data={pagedHistory}
                  renderCell={renderCell}
                  rowKey={(entry: TransformExecutionRecord) => entry.id}
                  loading={loading}
                  flexHeight={false}
                  emptyState={<EmptyState title={t("automation:noHistory")} />}
                />
              </div>
            </div>
            {history.length > HISTORY_PAGE_SIZE && (
              <div className="border-t border-border">
                <div
                  className={cn(
                    "mx-auto w-full max-w-5xl",
                    isMobile ? "px-3 py-2" : "px-6 py-3",
                  )}
                >
                  <Pagination
                    total={history.length}
                    pageSize={HISTORY_PAGE_SIZE}
                    currentPage={safePage}
                    onPageChange={setPage}
                    hideOnMobile={false}
                  />
                </div>
              </div>
            )}
          </div>
        </FullScreenDialogMain>
      </FullScreenDialogContent>
    </FullScreenDialog>
  )
}
