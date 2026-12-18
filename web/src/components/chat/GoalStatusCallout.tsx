import { useState } from "react"
import { useTranslation } from "react-i18next"
import { AlertTriangle, ChevronDown, Info } from "lucide-react"
import type { StreamEndReason, SystemGoalStatus } from "@/types"
import { cn } from "@/lib/utils"

const END_REASON_KEYS: Record<StreamEndReason, string> = {
  normal: "chat:goalStatus.endReason.normal",
  interrupted: "chat:goalStatus.endReason.interrupted",
  timeout: "chat:goalStatus.endReason.timeout",
  error: "chat:goalStatus.endReason.error",
  cancelled: "chat:goalStatus.endReason.cancelled",
  cannot_continue: "chat:goalStatus.endReason.cannot_continue",
}

/** Display-only system goal status; never rewrites assistant content. */
export function GoalStatusCallout({
  status,
  endReason,
  showDebugChrome,
}: {
  status: SystemGoalStatus
  endReason?: StreamEndReason
  showDebugChrome: boolean
}) {
  const { t } = useTranslation("chat")
  const [detailsOpen, setDetailsOpen] = useState(false)
  let body: string | null = null
  let techDetail: string | null = null
  // Tone: not_applicable / incomplete stay muted — never success styling.
  let tone: "muted" | "warn" = "muted"
  switch (status.status) {
    case "not_applicable":
      // Default N/A line is debug chrome; abnormal endReason still shows.
      body = showDebugChrome ? t("chat:goalStatus.notApplicable") : null
      tone = "muted"
      break
    case "incomplete":
      body = t("chat:goalStatus.incomplete", {
        reason: status.reason,
      })
      tone = "warn"
      break
    case "halted": {
      const unknownMatch = status.reason.match(/write outcome unknown on operation\s+([^\s—]+)/i)
      if (unknownMatch) {
        body = t("chat:goalStatus.unknownWriteHalted")
        techDetail = `code: unknown_write_outcome · operation_id: ${unknownMatch[1]}`
      } else {
        body = t("chat:goalStatus.halted", { reason: status.reason })
      }
      tone = "warn"
      break
    }
    case "cancelled":
      body = t("chat:goalStatus.cancelled")
      tone = "muted"
      break
    default:
      // Retired historical statuses (e.g. completed / complete_eligible) stay quiet
      // unless an abnormal endReason also needs surfacing.
      body = null
  }
  // "ended normally" is default turn chrome — only abnormal ends for users.
  const showReasonLine =
    !!endReason && (endReason !== "normal" || showDebugChrome)
  const reasonLine = showReasonLine && endReason ? t(END_REASON_KEYS[endReason]) : null
  if (!body && !reasonLine) return null
  return (
    <div
      className={cn(
        "mt-2 rounded-lg px-3.5 py-2.5 text-xs leading-relaxed",
        tone === "warn" && "bg-warning-light text-foreground",
        tone === "muted" && "bg-muted-20 text-muted-foreground",
      )}
      role="status"
      aria-label={t("chat:goalStatus.label")}
      data-goal-status={status.status}
      data-end-reason={endReason || undefined}
    >
      <div className="flex items-start justify-between gap-3">
        <div className="flex items-start gap-1.5 min-w-0">
          {tone === "warn" ? (
            <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-warning" aria-hidden="true" />
          ) : (
            <Info className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          )}
          <div className="flex flex-col gap-0.5 min-w-0">
            {body && <span>{body}</span>}
            {reasonLine && (
              <span className="text-muted-foreground opacity-80">{reasonLine}</span>
            )}
          </div>
        </div>
        {techDetail && (
          <button
            type="button"
            aria-expanded={detailsOpen}
            onClick={() => setDetailsOpen((prev) => !prev)}
            className="inline-flex shrink-0 items-center gap-1 p-0 leading-5 text-muted-foreground transition-colors hover:text-foreground"
          >
            <span>{detailsOpen ? t("chat:goalStatus.hideDetails") : t("chat:goalStatus.details")}</span>
            <ChevronDown
              className={cn("h-3.5 w-3.5 transition-transform duration-normal", detailsOpen && "rotate-180")}
              aria-hidden="true"
            />
          </button>
        )}
      </div>
      {techDetail && detailsOpen && (
        <div className="mt-2 font-mono text-xs text-muted-foreground [overflow-wrap:anywhere]">
          {techDetail}
        </div>
      )}
    </div>
  )
}
