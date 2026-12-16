import { useMemo } from "react"
import { ArrowRight, Square } from "lucide-react"
import { useTranslation } from "react-i18next"
import { useLiveElapsed } from "@/hooks/useLiveElapsed"
import type { BackgroundTaskInfo } from "@/types"

interface ActiveBackgroundTasksBarProps {
  tasks?: BackgroundTaskInfo[]
  onStop?: (taskId: string) => void
  deferredTaskIds?: string[]
  onContinueDeferred?: () => void
  continueDisabled?: boolean
}

function getLatestOutputLine(outputTail?: string): string | null {
  if (!outputTail) return null
  const lines = outputTail
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean)
  return lines.length > 0 ? lines[lines.length - 1] : null
}

function ActiveBackgroundTaskRow({
  task,
  onStop,
}: {
  task: BackgroundTaskInfo
  onStop: (taskId: string) => void
}) {
  const { t } = useTranslation("chat")
  // Derive a browser-clock anchor from server-reported elapsedMs so edge devices
  // without synced RTC/NTP never show negative or multi-hour elapsed times.
  const localStartedAt = useMemo(
    () => Date.now() - Math.max(0, task.elapsedMs ?? 0),
    // eslint-disable-next-line react-hooks/exhaustive-deps -- anchor only to task identity/start so periodic elapsedMs ticks do not reset local timer jitter
    [task.id, task.startedAtMs],
  )
  const liveElapsed = useLiveElapsed(localStartedAt, true)
  const latestLine = getLatestOutputLine(task.outputTail)

  return (
    <div
      data-testid={`active-bg-task-${task.id}`}
      className="flex items-center justify-between gap-3 rounded-xl bg-muted-30 px-3 py-2 min-h-[36px] leading-none"
    >
      <div className="min-w-0 flex-1">
        <div className="flex min-w-0 items-center gap-2">
          <span
            className="h-1.5 w-1.5 shrink-0 rounded-full bg-info chat-breath-dot"
            aria-hidden="true"
          />
          <span className="shrink-0 font-mono text-xs font-medium text-foreground">
            {task.id}
          </span>
          <span
            className="min-w-0 truncate font-mono text-xs text-muted-foreground"
            title={task.command}
          >
            {task.command}
          </span>
        </div>
        {latestLine && (
          <div
            data-testid={`active-bg-task-tail-${task.id}`}
            className="mt-1 truncate pl-3.5 font-mono text-[11px] leading-4 text-muted-foreground"
            title={latestLine}
          >
            {latestLine}
          </div>
        )}
      </div>

      <div className="flex shrink-0 items-center gap-2">
        {liveElapsed && (
          <span className="font-mono text-xs text-muted-foreground tabular-nums">
            {liveElapsed}
          </span>
        )}
        <button
          type="button"
          onClick={() => onStop(task.id)}
          aria-label={`${t("backgroundTask.stop")} ${task.id}`}
          className="inline-flex items-center gap-1 rounded-md px-2 py-1 text-xs text-muted-foreground hover:bg-muted hover:text-error transition-colors"
        >
          <Square className="h-3 w-3 shrink-0" aria-hidden="true" />
          <span>{t("backgroundTask.stop")}</span>
        </button>
      </div>
    </div>
  )
}

/**
 * Compact running-only bar docked directly above ChatComposer.
 * Renders nothing once all background tasks complete or are stopped.
 */
export function ActiveBackgroundTasksBar({
  tasks = [],
  onStop,
  deferredTaskIds,
  onContinueDeferred,
  continueDisabled = false,
}: ActiveBackgroundTasksBarProps) {
  const { t } = useTranslation("chat")
  const hasDeferred = Boolean(deferredTaskIds && deferredTaskIds.length > 0 && onContinueDeferred)
  if (tasks.length === 0 && !hasDeferred) return null

  return (
    <div
      data-testid="active-background-tasks-bar"
      className="mb-2 flex flex-col gap-1.5"
    >
      {tasks.map((task) => (
        <ActiveBackgroundTaskRow
          key={`${task.sessionId}:${task.id}:${task.startedAtMs}`}
          task={task}
          onStop={onStop ?? (() => {})}
        />
      ))}
      {hasDeferred && (
        <div
          data-testid="deferred-bg-tasks-bar"
          className="flex items-center justify-between gap-3 rounded-xl bg-muted-30 px-3 py-2 min-h-[36px] leading-none"
        >
          <span className="min-w-0 truncate text-xs text-muted-foreground">
            {t("backgroundTask.deferredNotice", {
              ids: deferredTaskIds!.join(", "),
            })}
          </span>
          <button
            type="button"
            disabled={continueDisabled}
            onClick={onContinueDeferred}
            className="inline-flex shrink-0 items-center gap-1 rounded-md bg-primary-light px-2.5 py-1 text-xs font-medium text-primary hover:bg-primary-lightHover transition-colors disabled:opacity-50 disabled:cursor-not-allowed"
          >
            <span>{t("backgroundTask.continueNow")}</span>
            <ArrowRight className="h-3 w-3 shrink-0" aria-hidden="true" />
          </button>
        </div>
      )}
    </div>
  )
}
