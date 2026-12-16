import { useEffect, useMemo, useRef, useState } from "react"
import { Check, ChevronDown, Copy, Square, Terminal } from "lucide-react"
import { useTranslation } from "react-i18next"
import { cn } from "@/lib/utils"
import { useLiveElapsed } from "@/hooks/useLiveElapsed"
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible"
import type { BackgroundTaskInfo } from "@/types"

interface InlineBackgroundTaskNoticeProps {
  task: BackgroundTaskInfo
  autoWakeSuppressed?: boolean
  onStop?: (taskId: string) => void
}

function getLatestOutputLine(outputTail?: string): string | null {
  if (!outputTail) return null
  const lines = outputTail
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean)
  return lines.length > 0 ? lines[lines.length - 1] : null
}

/**
 * Lightweight left-aligned status row inside the assistant turn area,
 * styled to match ThinkingBlock / TurnTimeline inline rows with an explicit
 * Stop button and collapsible live output viewer.
 */
export function InlineBackgroundTaskNotice({
  task,
  autoWakeSuppressed = false,
  onStop,
}: InlineBackgroundTaskNoticeProps) {
  const { t } = useTranslation("chat")
  const [isExpanded, setIsExpanded] = useState(false)
  const [copied, setCopied] = useState(false)
  const [autoScroll, setAutoScroll] = useState(true)
  const outputRef = useRef<HTMLPreElement>(null)
  const copyTimerRef = useRef<number | null>(null)

  // Derive browser-clock anchor from server elapsedMs so edge nodes without
  // synchronized RTC/NTP never display skewed elapsed durations.
  const localStartedAt = useMemo(
    () => Date.now() - Math.max(0, task.elapsedMs ?? 0),
    // eslint-disable-next-line react-hooks/exhaustive-deps -- anchor only to task identity/start so periodic updates do not reset timer jitter
    [task.id, task.startedAtMs],
  )
  const liveElapsed = useLiveElapsed(localStartedAt, true)

  const outputText = (task.outputTail ?? "").trim()
  const latestLine = getLatestOutputLine(task.outputTail)

  useEffect(() => {
    if (!isExpanded || !autoScroll) return
    const el = outputRef.current
    if (el) {
      el.scrollTop = el.scrollHeight
    }
  }, [outputText, isExpanded, autoScroll])

  useEffect(() => {
    return () => {
      if (copyTimerRef.current != null) {
        window.clearTimeout(copyTimerRef.current)
      }
    }
  }, [])

  const handleScroll = () => {
    const el = outputRef.current
    if (!el) return
    const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 16
    if (autoScroll !== atBottom) {
      setAutoScroll(atBottom)
    }
  }

  const handleCopy = () => {
    if (!outputText || !navigator.clipboard?.writeText) return
    navigator.clipboard
      .writeText(outputText)
      .then(() => {
        setCopied(true)
        if (copyTimerRef.current != null) {
          window.clearTimeout(copyTimerRef.current)
        }
        copyTimerRef.current = window.setTimeout(() => setCopied(false), 1600)
      })
      .catch(() => {})
  }

  return (
    <Collapsible open={isExpanded} onOpenChange={setIsExpanded} className="min-w-0 w-full">
      <div
        data-testid={`inline-bg-task-${task.id}`}
        className="flex w-full max-w-full flex-wrap items-center gap-x-2 gap-y-1 min-h-[24px] text-left"
      >
        <CollapsibleTrigger asChild>
          <button
            type="button"
            aria-label={t("chat:backgroundTask.toggleOutput")}
            className="flex w-fit max-w-full min-w-0 cursor-pointer items-center gap-1.5 min-h-[24px] p-0 text-left text-chat-body sm:text-chat-body-lg text-muted-foreground transition-colors hover:text-foreground focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring focus-visible:-outline-offset-2"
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
            <ChevronDown
              className={cn(
                "h-4 w-4 shrink-0 text-current transition-transform duration-normal",
                isExpanded && "rotate-180",
              )}
              aria-hidden="true"
            />
          </button>
        </CollapsibleTrigger>

        {onStop && (
          <button
            type="button"
            onClick={() => onStop(task.id)}
            aria-label={`${t("chat:backgroundTask.stop")} ${task.id}`}
            className="inline-flex shrink-0 cursor-pointer items-center gap-1 rounded-md border border-border/70 bg-muted/40 px-2 py-0.5 text-xs font-medium leading-4 text-foreground/80 transition-colors hover:border-error/40 hover:bg-error/10 hover:text-error active:scale-[0.98] focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring focus-visible:outline-offset-1"
          >
            <Square className="h-2.5 w-2.5 shrink-0 fill-current" aria-hidden="true" />
            <span>{t("chat:backgroundTask.stop")}</span>
          </button>
        )}
      </div>

      {!isExpanded && latestLine && (
        <button
          type="button"
          data-testid={`inline-bg-task-preview-${task.id}`}
          aria-label={t("chat:backgroundTask.toggleOutput")}
          title={latestLine}
          onClick={() => setIsExpanded(true)}
          className="mt-1 block max-w-full cursor-pointer truncate p-0 text-left font-mono text-xs leading-5 text-muted-foreground/80 transition-colors hover:text-foreground focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring focus-visible:-outline-offset-2"
        >
          {latestLine}
        </button>
      )}

      <CollapsibleContent className="overflow-hidden motion-safe:data-[state=open]:animate-collapsible-down">
        <div
          data-testid={`inline-bg-task-output-${task.id}`}
          className="mt-1.5 w-full rounded-lg bg-muted-30 px-3 py-2 font-mono text-xs"
        >
          <div className="flex items-center justify-between gap-2 pb-1.5 text-muted-foreground">
            <span className="min-w-0 truncate" title={task.command}>
              $ {task.command}
            </span>
            {outputText && (
              <button
                type="button"
                onClick={handleCopy}
                className="inline-flex shrink-0 items-center gap-1 p-0 leading-5 text-muted-foreground transition-colors hover:text-foreground"
              >
                {copied ? (
                  <Check className="h-3.5 w-3.5 text-success" aria-hidden="true" />
                ) : (
                  <Copy className="h-3.5 w-3.5" aria-hidden="true" />
                )}
                <span>{copied ? t("chat:code.copied") : t("chat:code.copy")}</span>
              </button>
            )}
          </div>
          <pre
            ref={outputRef}
            onScroll={handleScroll}
            className="m-0 max-h-48 overflow-y-auto overscroll-contain whitespace-pre-wrap leading-relaxed text-foreground [overflow-wrap:anywhere]"
          >
            {outputText ? (
              <>
                {outputText}
                <span
                  className="ml-0.5 inline-block h-3 w-1 bg-current align-middle motion-safe:animate-pulse"
                  aria-hidden="true"
                />
              </>
            ) : (
              <span className="text-muted-foreground/70">
                {t("chat:backgroundTask.waitingOutput")}
              </span>
            )}
          </pre>
        </div>
      </CollapsibleContent>
    </Collapsible>
  )
}
