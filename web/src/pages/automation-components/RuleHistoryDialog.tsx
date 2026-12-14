import { useState, useEffect } from "react"
import { useTranslation } from "react-i18next"
import { History, CheckCircle2, XCircle, Clock } from "lucide-react"
import { Badge } from "@/components/ui/badge"
import {
  FullScreenDialog,
  FullScreenDialogHeader,
  FullScreenDialogContent,
  FullScreenDialogMain,
} from "@/components/automation/dialog"
import { ResponsiveTable, EmptyState, Pagination } from "@/components/shared"
import type { Rule, RuleExecutionResult } from "@/types"
import { cn } from "@/lib/utils"
import { textMini } from "@/design-system/tokens/typography"
import { formatTimestamp } from "@/lib/utils/format"
import { useIsMobile } from "@/hooks/useMobile"
import { api } from "@/lib/api"

const HISTORY_PAGE_SIZE = 10

export function RuleHistoryDialog({
  rule,
  open,
  onOpenChange,
}: {
  rule: Rule | null
  open: boolean
  onOpenChange: (open: boolean) => void
}) {
  const { t } = useTranslation(["automation", "common"])
  const isMobile = useIsMobile()
  const [history, setHistory] = useState<RuleExecutionResult[]>([])
  const [loading, setLoading] = useState(false)
  const [page, setPage] = useState(1)

  useEffect(() => {
    if (!open || !rule) {
      if (!open) setHistory([])
      return
    }
    let cancelled = false
    setPage(1)
    setLoading(true)
    api
      .getRuleHistory(rule.id)
      .then((data) => {
        if (!cancelled) setHistory(data.executions || [])
      })
      .catch(() => {
        if (!cancelled) setHistory([])
      })
      .finally(() => {
        if (!cancelled) setLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [open, rule])

  const totalPages = Math.ceil(history.length / HISTORY_PAGE_SIZE) || 1
  const safePage = Math.min(page, totalPages)
  const pagedHistory = history.slice(
    (safePage - 1) * HISTORY_PAGE_SIZE,
    safePage * HISTORY_PAGE_SIZE,
  )

  const columns = [
    { key: "time", label: t("automation:ruleMonitor.time", "Time"), width: "30%" },
    { key: "result", label: t("automation:result", "Result"), width: "22%" },
    { key: "detail", label: t("automation:detail", "Detail"), width: "48%" },
  ]

  const renderCell = (columnKey: string, entry: RuleExecutionResult) => {
    switch (columnKey) {
      case "time":
        return (
          <span className="text-sm tabular-nums text-muted-foreground">
            {formatTimestamp(entry.triggered_at)}
          </span>
        )
      case "result":
        return (
          <div className="flex items-center gap-1.5">
            {entry.success ? (
              <CheckCircle2 className="h-4 w-4 shrink-0 text-success" />
            ) : (
              <XCircle className="h-4 w-4 shrink-0 text-error" />
            )}
            <Badge variant="outline" className={cn(textMini, "gap-1 tabular-nums")}>
              <Clock className="h-3 w-3" />
              {entry.duration_ms}ms
            </Badge>
          </div>
        )
      case "detail":
        return (
          <div className="space-y-1">
            {entry.actions_executed.length > 0 ? (
              <div className="flex flex-wrap gap-1">
                {entry.actions_executed.map((action, j) => (
                  <span
                    key={j}
                    className={cn(textMini, "rounded bg-muted px-1.5 py-0.5 font-mono")}
                  >
                    {action}
                  </span>
                ))}
              </div>
            ) : (
              <span className={cn(textMini, "text-muted-foreground")}>—</span>
            )}
            {entry.error && <p className={cn(textMini, "text-error")}>{entry.error}</p>}
          </div>
        )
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
          rule
            ? `${t("automation:executionHistory")} — ${rule.name}`
            : t("automation:executionHistory")
        }
        onClose={() => onOpenChange(false)}
      />
      <FullScreenDialogContent>
        <FullScreenDialogMain className="overflow-hidden">
          <div className="flex h-full flex-col">
            <div className="flex-1 overflow-y-auto">
              <div
                className={cn(
                  "mx-auto w-full max-w-4xl",
                  isMobile ? "px-3 py-3" : "px-6 py-5",
                )}
              >
                <ResponsiveTable
                  columns={columns}
                  data={pagedHistory}
                  renderCell={renderCell}
                  rowKey={(entry: RuleExecutionResult) =>
                    `${entry.triggered_at}-${entry.duration_ms}`
                  }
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
                    "mx-auto w-full max-w-4xl",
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
