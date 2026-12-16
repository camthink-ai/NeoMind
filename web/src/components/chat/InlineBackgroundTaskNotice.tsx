import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react"
import { ArrowDown, Check, ChevronDown, Copy, Square, Terminal } from "lucide-react"
import { useTranslation } from "react-i18next"
import { cn } from "@/lib/utils"
import { copyToClipboard } from "@/lib/clipboard"
import { useLiveElapsed } from "@/hooks/useLiveElapsed"
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible"
import type { BackgroundTaskInfo } from "@/types"
import { getLatestOutputLine } from "./backgroundTaskUtils"

interface InlineBackgroundTaskNoticeProps {
  task: BackgroundTaskInfo
  autoWakeSuppressed?: boolean
  onStop?: (taskId: string) => void
}

function LiveTaskElapsed({
  taskId,
  startedAtMs,
  elapsedMs,
  isRunning,
}: {
  taskId: string
  startedAtMs?: number
  elapsedMs?: number
  isRunning: boolean
}) {
  // Derive browser-clock anchor from server elapsedMs so edge nodes without
  // synchronized RTC/NTP never display skewed elapsed durations.
  const localStartedAt = useMemo(
    () => Date.now() - Math.max(0, elapsedMs ?? 0),
    // eslint-disable-next-line react-hooks/exhaustive-deps -- anchor only to task identity/start so periodic updates do not reset timer jitter
    [taskId, startedAtMs],
  )
  const liveElapsed = useLiveElapsed(isRunning ? localStartedAt : undefined, isRunning)
  if (!liveElapsed) return null
  return (
    <>
      <span aria-hidden="true" className="shrink-0">
        ·
      </span>
      <span data-testid={`inline-bg-task-elapsed-${taskId}`} className="shrink-0 tabular-nums">
        {liveElapsed}
      </span>
    </>
  )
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
  const [stopping, setStopping] = useState(false)
  const [autoScroll, setAutoScroll] = useState(true)
  const triggerRef = useRef<HTMLButtonElement>(null)
  const outputRef = useRef<HTMLPreElement>(null)
  const copyTimerRef = useRef<number | null>(null)
  const programmaticScrollRef = useRef(false)
  const isMountedRef = useRef(true)

  const isRunning = task.status === "running"
  const outputText = useMemo(() => (task.outputTail ?? "").trim(), [task.outputTail])
  const latestLine = useMemo(() => getLatestOutputLine(task.outputTail), [task.outputTail])

  useEffect(() => {
    setStopping(false)
  }, [task.id, isRunning])

  useEffect(() => {
    isMountedRef.current = true
    return () => {
      isMountedRef.current = false
      if (copyTimerRef.current != null) {
        window.clearTimeout(copyTimerRef.current)
        copyTimerRef.current = null
      }
    }
  }, [])

  useLayoutEffect(() => {
    if (!isExpanded || !autoScroll) return
    const el = outputRef.current
    if (!el) return
    programmaticScrollRef.current = true
    el.scrollTop = el.scrollHeight
    const rafId = window.requestAnimationFrame(() => {
      programmaticScrollRef.current = false
    })
    return () => {
      programmaticScrollRef.current = false
      window.cancelAnimationFrame(rafId)
    }
  }, [outputText, isExpanded, autoScroll])

  const handleOpenChange = (open: boolean) => {
    setIsExpanded(open)
    if (open) {
      setAutoScroll(true)
    }
  }

  const handleExpandFromPreview = () => {
    handleOpenChange(true)
    window.requestAnimationFrame(() => {
      triggerRef.current?.focus()
    })
  }

  const handleScroll = () => {
    if (programmaticScrollRef.current) return
    const el = outputRef.current
    if (!el) return
    const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 16
    if (autoScroll !== atBottom) {
      setAutoScroll(atBottom)
    }
  }

  const jumpToBottom = () => {
    setAutoScroll(true)
    const el = outputRef.current
    if (el) {
      programmaticScrollRef.current = true
      el.scrollTop = el.scrollHeight
      window.requestAnimationFrame(() => {
        programmaticScrollRef.current = false
      })
    }
  }

  const handleCopy = () => {
    if (!outputText) return
    copyToClipboard(outputText)
      .then(() => {
        if (!isMountedRef.current) return
        setCopied(true)
        if (copyTimerRef.current != null) {
          window.clearTimeout(copyTimerRef.current)
        }
        copyTimerRef.current = window.setTimeout(() => {
          copyTimerRef.current = null
          if (isMountedRef.current) {
            setCopied(false)
          }
        }, 1600)
      })
      .catch(() => {})
  }

  return (
    <Collapsible open={isExpanded} onOpenChange={handleOpenChange} className="min-w-0 w-full">
      <div
        data-testid={`inline-bg-task-${task.id}`}
        className="flex w-full max-w-full flex-wrap items-center gap-x-2 gap-y-1 min-h-[24px] text-left"
      >
        <CollapsibleTrigger asChild>
          <button
            ref={triggerRef}
            type="button"
            className="flex w-fit max-w-full min-w-0 cursor-pointer items-center gap-1.5 min-h-[24px] p-0 text-left text-chat-body sm:text-chat-body-lg text-muted-foreground transition-colors hover:text-foreground focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring focus-visible:-outline-offset-2"
          >
            {isRunning ? (
              <span
                className="h-1.5 w-1.5 shrink-0 rounded-full bg-info chat-breath-dot"
                aria-hidden="true"
              />
            ) : (
              <Terminal className="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden="true" />
            )}
            <span
              className={cn(
                "min-w-0 truncate",
                isRunning && !autoWakeSuppressed && "chat-shimmer-text",
              )}
              title={task.command}
            >
              {!isRunning ? (
                `${t("chat:backgroundTask.stopped")} · ${task.id}`
              ) : (
                t(
                  autoWakeSuppressed
                    ? "chat:backgroundTask.runningAutoWakePaused"
                    : "chat:backgroundTask.pendingConclusion",
                  {
                    ids: task.id,
                  },
                )
              )}
            </span>
            <LiveTaskElapsed
              taskId={task.id}
              startedAtMs={task.startedAtMs}
              elapsedMs={task.elapsedMs}
              isRunning={isRunning}
            />
            <ChevronDown
              className={cn(
                "h-4 w-4 shrink-0 text-current transition-transform duration-normal",
                isExpanded && "rotate-180",
              )}
              aria-hidden="true"
            />
          </button>
        </CollapsibleTrigger>

        {isRunning && onStop && (
          <button
            type="button"
            disabled={stopping}
            onClick={() => {
              setStopping(true)
              onStop(task.id)
            }}
            aria-label={`${t("chat:backgroundTask.stop")} ${task.id}`}
            className="inline-flex h-6 min-h-[24px] shrink-0 cursor-pointer items-center gap-1 rounded-md border border-border bg-muted-30 px-2 py-0.5 text-xs font-medium leading-4 text-foreground transition-colors hover:border-error hover:bg-error-light hover:text-error active:scale-[0.98] disabled:cursor-not-allowed disabled:opacity-50 focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring focus-visible:outline-offset-1"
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
          aria-expanded={false}
          aria-label={`${t("chat:backgroundTask.toggleOutput")} ${task.id}: ${latestLine}`}
          title={latestLine}
          onClick={handleExpandFromPreview}
          className="mt-1 block max-w-full cursor-pointer truncate p-0 text-left font-mono text-xs leading-5 text-muted-foreground transition-colors hover:text-foreground focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring focus-visible:-outline-offset-2"
        >
          {latestLine}
        </button>
      )}

      <CollapsibleContent className="overflow-hidden motion-safe:data-[state=open]:animate-collapsible-down">
        <div
          data-testid={`inline-bg-task-output-${task.id}`}
          className="relative mt-1.5 w-full rounded-lg bg-muted-30 px-3 py-2 font-mono text-xs"
        >
          <div className="flex items-center justify-between gap-2 pb-1.5 text-muted-foreground">
            <span className="min-w-0 truncate" title={task.command}>
              $ {task.command}
            </span>
            {outputText && (
              <button
                type="button"
                onClick={handleCopy}
                className="inline-flex shrink-0 items-center gap-1 rounded p-0.5 leading-5 text-muted-foreground transition-colors hover:text-foreground focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring focus-visible:-outline-offset-2"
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
                {isRunning && (
                  <span
                    className="ml-0.5 inline-block h-3 w-1 bg-current align-middle motion-safe:animate-pulse"
                    aria-hidden="true"
                  />
                )}
              </>
            ) : (
              <span className="text-muted-foreground">
                {t("chat:backgroundTask.waitingOutput")}
              </span>
            )}
          </pre>
          {!autoScroll && outputText && (
            <button
              type="button"
              onClick={jumpToBottom}
              className="absolute right-2.5 bottom-2 inline-flex items-center gap-1 rounded-md border border-border bg-card px-2 py-0.5 text-xs text-foreground shadow-sm focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring"
            >
              <ArrowDown className="h-3 w-3" aria-hidden="true" />
              <span>{t("chat:toolCall.jumpLatest")}</span>
            </button>
          )}
        </div>
      </CollapsibleContent>
    </Collapsible>
  )
}
