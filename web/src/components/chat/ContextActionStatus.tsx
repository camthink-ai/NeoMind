import { useTranslation } from "react-i18next"
import { AlertCircle, CheckCircle2, Loader2, Minimize2 } from "lucide-react"
import { cn } from "@/lib/utils"

export interface ContextActionState {
  phase: "running" | "done" | "failed"
  summarizedCount?: number
}

interface ContextActionStatusProps {
  action?: ContextActionState | null
  className?: string
}

/**
 * Transient context compaction status pill docked directly above ChatComposer.
 * Keeping it in the input dock ensures it remains visible even when the user
 * scrolls up in history and visually explains why input is temporarily locked.
 */
export function ContextActionStatus({ action, className }: ContextActionStatusProps) {
  const { t } = useTranslation("chat")
  if (!action) return null

  const hasSummary =
    action.phase === "done" &&
    typeof action.summarizedCount === "number" &&
    action.summarizedCount > 0

  return (
    <div
      role="status"
      aria-live="polite"
      data-context-action={action.phase}
      className={cn("flex justify-center mb-2 animate-fade-in", className)}
    >
      <div
        className={cn(
          "relative inline-flex shrink-0 items-center gap-2 overflow-hidden rounded-full border px-3.5 py-1 text-xs font-medium tracking-[-0.01em] transition-colors",
          action.phase === "failed"
            ? "border-error-light bg-error-light text-error"
            : hasSummary
              ? "border-success-light bg-success-light text-success"
              : action.phase === "done"
                ? "border-chat-card-border bg-muted-30 text-muted-foreground"
                : "border-border bg-card text-foreground shadow-sm",
        )}
      >
        {action.phase === "running" && (
          <>
            <span
              className="pointer-events-none absolute inset-0 -translate-x-full bg-gradient-to-r from-transparent via-white/30 dark:via-white/10 to-transparent motion-safe:animate-[shimmer-sweep_1.8s_ease-in-out_infinite]"
              aria-hidden="true"
            />
            <Loader2
              className="relative h-3.5 w-3.5 shrink-0 text-muted-foreground motion-safe:animate-spin"
              aria-hidden="true"
            />
            <span className="relative">{t("context.compacting", "Compacting…")}</span>
          </>
        )}
        {action.phase === "done" && (
          <>
            {hasSummary ? (
              <CheckCircle2 className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            ) : (
              <Minimize2 className="h-3.5 w-3.5 shrink-0 opacity-75" aria-hidden="true" />
            )}
            <span>
              {hasSummary
                ? t("context.compactDone", { count: action.summarizedCount })
                : t("context.compactNothing")}
            </span>
          </>
        )}
        {action.phase === "failed" && (
          <>
            <AlertCircle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            <span>{t("context.compactFailed")}</span>
          </>
        )}
      </div>
    </div>
  )
}
