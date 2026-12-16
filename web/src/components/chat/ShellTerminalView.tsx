import { useEffect, useRef, useState } from "react"
import { useTranslation } from "react-i18next"
import { ArrowDown, Check, Copy, WrapText } from "lucide-react"
import { cn } from "@/lib/utils"
import { copyToClipboard } from "@/lib/clipboard"
import { formatElapsedMs } from "@/lib/utils/format"

export interface ShellTerminalViewProps {
  command?: string
  stdout: string
  stderr: string
  exitCode?: number | null
  timedOut?: boolean
  failed?: boolean
  durationMs?: number
  isLive?: boolean
  status?: string
  note?: string
  matchedPattern?: boolean
  fullOutputPath?: string
  droppedBytes?: number
}

export function ShellTerminalView({
  command,
  stdout,
  stderr,
  exitCode,
  timedOut = false,
  failed = false,
  durationMs,
  isLive = false,
  status,
  note,
  matchedPattern,
  fullOutputPath,
  droppedBytes,
}: ShellTerminalViewProps) {
  const { t } = useTranslation("chat")
  const [tailCollapsed, setTailCollapsed] = useState(false)
  const [wrapped, setWrapped] = useState(true)
  const [copied, setCopied] = useState(false)
  const [autoScroll, setAutoScroll] = useState(true)
  const scrollRef = useRef<HTMLDivElement>(null)
  const copyTimerRef = useRef<number | null>(null)
  const programmaticScrollTimerRef = useRef<number | null>(null)
  const programmaticScrollRef = useRef(false)
  const isMountedRef = useRef(true)

  const combinedText = [stdout, stderr].filter(Boolean).join("\n")
  const lineCount = combinedText ? combinedText.split("\n").length : 0

  useEffect(() => {
    if (!isLive || !autoScroll || tailCollapsed) return
    const el = scrollRef.current
    if (el) {
      programmaticScrollRef.current = true
      el.scrollTop = el.scrollHeight
      window.requestAnimationFrame(() => {
        programmaticScrollRef.current = false
      })
    }
  }, [stdout, stderr, isLive, autoScroll, tailCollapsed])

  useEffect(() => {
    isMountedRef.current = true
    return () => {
      isMountedRef.current = false
      if (copyTimerRef.current != null) {
        window.clearTimeout(copyTimerRef.current)
      }
      if (programmaticScrollTimerRef.current != null) {
        window.clearTimeout(programmaticScrollTimerRef.current)
      }
    }
  }, [])

  const handleScroll = () => {
    if (programmaticScrollRef.current) return
    const el = scrollRef.current
    if (!el) return
    const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 16
    if (autoScroll !== atBottom) {
      setAutoScroll(atBottom)
    }
  }

  const jumpToBottom = () => {
    setAutoScroll(true)
    const el = scrollRef.current
    if (el) {
      programmaticScrollRef.current = true
      if (programmaticScrollTimerRef.current != null) {
        window.clearTimeout(programmaticScrollTimerRef.current)
      }
      programmaticScrollTimerRef.current = window.setTimeout(() => {
        programmaticScrollRef.current = false
        programmaticScrollTimerRef.current = null
      }, 600)
      el.scrollTo({ top: el.scrollHeight, behavior: "smooth" })
    }
  }

  const handleCopy = () => {
    if (!combinedText) return
    copyToClipboard(combinedText)
      .then(() => {
        if (!isMountedRef.current) return
        setCopied(true)
        if (copyTimerRef.current != null) {
          window.clearTimeout(copyTimerRef.current)
        }
        copyTimerRef.current = window.setTimeout(() => {
          copyTimerRef.current = null
          if (isMountedRef.current) setCopied(false)
        }, 1600)
      })
      .catch(() => {})
  }

  if (isLive) {
    return (
      <div
        data-testid="shell-live-tail"
        className="relative w-full rounded-lg bg-muted-30 px-3 py-2 font-mono text-xs"
      >
        <div className="flex items-center justify-between gap-2 leading-5 text-muted-foreground">
          <span>
            {t("toolCall.liveOutput")}
            {lineCount > 0 ? ` · ${t("toolCall.linesCount", { count: lineCount })}` : ""}
          </span>
          <button
            type="button"
            aria-expanded={!tailCollapsed}
            onClick={() => setTailCollapsed((prev) => !prev)}
            className="p-0 leading-5 text-muted-foreground transition-colors hover:text-foreground shrink-0"
          >
            {tailCollapsed ? t("toolCall.showLiveOutput") : t("toolCall.hideLiveOutput")}
          </button>
        </div>
        {!tailCollapsed && (
          <div
            ref={scrollRef}
            onScroll={handleScroll}
            aria-live="off"
            className="mt-1.5 max-h-40 overflow-y-auto overscroll-contain leading-relaxed"
          >
            {stdout && (
              <pre className="m-0 whitespace-pre-wrap [overflow-wrap:anywhere] text-foreground">
                {stdout}
              </pre>
            )}
            {stderr && (
              <pre className="m-0 mt-1 whitespace-pre-wrap [overflow-wrap:anywhere] text-error">
                {stderr}
              </pre>
            )}
          </div>
        )}
        {!tailCollapsed && !autoScroll && (
          <button
            type="button"
            onClick={jumpToBottom}
            className="absolute right-2.5 bottom-2 inline-flex items-center gap-1 rounded-md bg-card px-2 py-0.5 text-xs text-foreground shadow-sm"
          >
            <ArrowDown className="h-3 w-3" aria-hidden="true" />
            <span>{t("toolCall.jumpLatest")}</span>
          </button>
        )}
      </div>
    )
  }

  const exitStatusLabel = timedOut
    ? durationMs != null && durationMs > 0
      ? t("toolCall.timedOutDuration", {
          duration: formatElapsedMs(durationMs),
        })
      : t("toolCall.timedOut")
    : exitCode != null
      ? t("toolCall.exitCode", { code: exitCode })
      : status === "running" && matchedPattern === true
        ? t("backgroundTask.patternMatched")
        : status === "running"
          ? t("backgroundTask.running")
          : status === "stopped"
            ? t("backgroundTask.stopped")
            : status === "lost"
              ? t("backgroundTask.lost")
              : failed
                ? t("toolCall.status.failed")
                : null

  const exitStatusColorClass = timedOut
    ? "text-warning"
    : exitCode === 0 || (exitCode == null && status === "running" && matchedPattern === true)
      ? "text-success"
      : exitCode == null && status === "running"
        ? "text-info"
        : exitCode == null && status === "stopped"
          ? "text-muted-foreground"
          : "text-error"

  const showNote = Boolean(note && (!stdout && !stderr || status === "lost"))

  return (
    <div
      data-testid="shell-terminal-view"
      className="w-full rounded-lg bg-muted-30 px-3 py-2.5 font-mono text-xs"
    >
      <div className="flex flex-wrap items-start justify-between gap-2 leading-5 text-muted-foreground">
        <span className="min-w-0 flex-1 whitespace-pre-wrap [overflow-wrap:anywhere]">
          {command ? `$ ${command}` : t("toolCall.result")}
        </span>
        <div className="flex items-center gap-3 shrink-0">
          {exitStatusLabel && (
            <span className={exitStatusColorClass}>
              {exitStatusLabel}
            </span>
          )}
          {combinedText && (
            <>
              <button
                type="button"
                onClick={() => setWrapped((w) => !w)}
                className="inline-flex items-center gap-1 p-0 leading-5 text-muted-foreground transition-colors hover:text-foreground"
              >
                <WrapText className="h-3.5 w-3.5" aria-hidden="true" />
                <span>{wrapped ? t("code.unwrap") : t("code.wrap")}</span>
              </button>
              <button
                type="button"
                onClick={handleCopy}
                className="inline-flex items-center gap-1 p-0 leading-5 text-muted-foreground transition-colors hover:text-foreground"
              >
                {copied ? (
                  <Check className="h-3.5 w-3.5 text-success" aria-hidden="true" />
                ) : (
                  <Copy className="h-3.5 w-3.5" aria-hidden="true" />
                )}
                <span>{copied ? t("code.copied") : t("code.copy")}</span>
              </button>
            </>
          )}
        </div>
      </div>

      {stdout && (
        <pre
          className={cn(
            "m-0 mt-2 max-h-56 overflow-y-auto overscroll-contain leading-relaxed text-foreground",
            wrapped ? "whitespace-pre-wrap [overflow-wrap:anywhere]" : "overflow-x-auto whitespace-pre"
          )}
        >
          {stdout}
        </pre>
      )}
      {stderr && (
        <pre
          className={cn(
            "m-0 mt-1.5 max-h-40 overflow-y-auto overscroll-contain leading-relaxed text-error",
            wrapped ? "whitespace-pre-wrap [overflow-wrap:anywhere]" : "overflow-x-auto whitespace-pre"
          )}
        >
          {stderr}
        </pre>
      )}
      {timedOut && (
        <div className="mt-2 leading-5 text-warning">
          — {t("toolCall.timedOutPartial")}
        </div>
      )}
      {fullOutputPath && (
        <div
          data-testid="shell-output-truncated"
          className="mt-1.5 whitespace-pre-wrap [overflow-wrap:anywhere] leading-relaxed text-muted-foreground"
        >
          {t("toolCall.outputTruncated", { path: fullOutputPath })}
        </div>
      )}
      {droppedBytes != null && droppedBytes > 0 && (
        <div
          data-testid="shell-output-dropped"
          className="mt-1 whitespace-pre-wrap [overflow-wrap:anywhere] leading-relaxed text-muted-foreground"
        >
          {t("toolCall.outputDroppedBytes", { bytes: droppedBytes })}
        </div>
      )}
      {showNote && note && (
        <div
          data-testid="shell-terminal-note"
          className={cn(
            "mt-1.5 whitespace-pre-wrap [overflow-wrap:anywhere] leading-relaxed",
            status === "lost" ? "text-error" : "text-muted-foreground"
          )}
        >
          {note}
        </div>
      )}
      {!stdout && !stderr && !timedOut && !showNote && !fullOutputPath && !(droppedBytes && droppedBytes > 0) && (
        <div className="mt-1.5 leading-5 text-muted-foreground">
          {t("toolCall.emptyOutput")}
        </div>
      )}
    </div>
  )
}
