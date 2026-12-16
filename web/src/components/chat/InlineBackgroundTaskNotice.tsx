import { useMemo } from "react"
import { Terminal } from "lucide-react"
import { useTranslation } from "react-i18next"
import { cn } from "@/lib/utils"
import { useLiveElapsed } from "@/hooks/useLiveElapsed"
import type { BackgroundTaskInfo } from "@/types"

interface InlineBackgroundTaskNoticeProps {
  task: BackgroundTaskInfo
  autoWakeSuppressed?: boolean
  onStop?: (taskId: string) => void
}

/**
 * Lightweight left-aligned status row inside the assistant turn area,
 * styled to match ThinkingBlock / TurnTimeline inline rows.
 */
export function InlineBackgroundTaskNotice({
  task,
  autoWakeSuppressed = false,
  onStop,
}: InlineBackgroundTaskNoticeProps) {
  const { t } = useTranslation("chat")
  // Derive browser-clock anchor from server elapsedMs so edge nodes without
  // synchronized RTC/NTP never display skewed elapsed durations.
  const localStartedAt = useMemo(
    () => Date.now() - Math.max(0, task.elapsedMs ?? 0),
    // eslint-disable-next-line react-hooks/exhaustive-deps -- anchor only to task identity/start so periodic updates do not reset timer jitter
    [task.id, task.startedAtMs],
  )
  const liveElapsed = useLiveElapsed(localStartedAt, true)

  return (
    <div
      data-testid={`inline-bg-task-${task.id}`}
      className="flex w-fit max-w-full items-center gap-1.5 min-h-[24px] text-left text-chat-body sm:text-chat-body-lg text-muted-foreground"
    >
      <Terminal className="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden="true" />
      <span
        className={cn("min-w-0 truncate", !autoWakeSuppressed && "chat-shimmer-text")}
        title={task.command}
      >
        {t(
          autoWakeSuppressed
            ? "chat:backgroundTask.runningAutoWakePaused"
            : "chat:backgroundTask.pendingConclusion",
          {
            ids: task.id,
          },
        )}
      </span>
      {liveElapsed && (
        <>
          <span aria-hidden="true" className="shrink-0">·</span>
          <span
            data-testid={`inline-bg-task-elapsed-${task.id}`}
            className="shrink-0 tabular-nums"
          >
            {liveElapsed}
          </span>
        </>
      )}
      {onStop && (
        <>
          <span aria-hidden="true" className="shrink-0">·</span>
          <button
            type="button"
            onClick={() => onStop(task.id)}
            aria-label={`${t("chat:backgroundTask.stop")} ${task.id}`}
            className="shrink-0 p-0 text-muted-foreground/80 transition-colors hover:text-foreground focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring focus-visible:-outline-offset-2"
          >
            {t("chat:backgroundTask.stop")}
          </button>
        </>
      )}
    </div>
  )
}
