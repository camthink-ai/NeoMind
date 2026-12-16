/**
 * Tool call sub-components for the round-based execution timeline.
 *
 * TurnTimeline owns the outer process group and round grouping; this file
 * provides the reusable intermediate-output row (RoundContent) and the
 * single tool-call row (ToolCallItem).
 */

import { useEffect, useId, useRef, useState } from "react"
import { useTranslation } from "react-i18next"
import {
  AlertCircle,
  Check,
  ChevronDown,
  Copy,
  FileCode,
  SlidersHorizontal,
  Terminal,
  Wrench,
} from "lucide-react"
import { cn } from "@/lib/utils"
import { copyToClipboard } from "@/lib/clipboard"
import { formatElapsedMs } from "@/lib/utils/format"
import { useLiveElapsed } from "@/hooks/useLiveElapsed"
import type { ToolCall } from "@/types"
import { ShellTerminalView } from "./ShellTerminalView"
import {
  extractToolDelivery,
  getToolCategory,
  getToolDisplayName,
  getToolFailureReason,
  isToolError,
  parseShellResult,
} from "./toolCallUtils"
import {
  deriveCommandDeliveryLadder,
  type SendCommandDeliveryResult,
} from "@/lib/commandDeliveryLadder"

// ─── Helpers ───

type ToolStatus = "pending" | "running" | "completed"

function getToolStatus(hasResult: boolean, isStreaming: boolean): ToolStatus {
  if (hasResult) return "completed"
  if (isStreaming) return "running"
  return "pending"
}

function formatJson(data: unknown): string {
  if (typeof data === "string") {
    try {
      const parsed = JSON.parse(data)
      return JSON.stringify(parsed, null, 2)
    } catch {
      return data
    }
  }
  return JSON.stringify(data, null, 2)
}

function deliverySubtitleKey(delivery: SendCommandDeliveryResult): string | null {
  const ladder = deriveCommandDeliveryLadder(delivery)
  if (!ladder.dispatched && !ladder.reachedKind) return null
  if (ladder.allowVerifiedSuccess) return "commandDelivery.summaryVerified"
  if (ladder.reachedKind === "adapter_accepted") return "commandDelivery.summaryAdapter"
  if (ladder.reachedKind === "extension_accepted") return "commandDelivery.summaryExtension"
  if (ladder.reachedKind === "device_acknowledged") return "commandDelivery.summaryDeviceAck"
  if (ladder.dispatched) return "commandDelivery.summaryUnknown"
  return null
}

function ToolCategoryIcon({
  category,
  failed,
}: {
  category: "shell" | "platform" | "file" | "tool"
  failed: boolean
}) {
  const cls = cn("h-4 w-4 shrink-0", failed ? "text-error" : "text-muted-foreground")
  if (category === "shell") return <Terminal className={cls} aria-hidden="true" />
  if (category === "platform") return <SlidersHorizontal className={cls} aria-hidden="true" />
  if (category === "file") return <FileCode className={cls} aria-hidden="true" />
  return <Wrench className={cls} aria-hidden="true" />
}

// ─── RoundContent: inter-round text shown directly (muted, flush-left) ───

export function RoundContent({ content }: { content: string }) {
  const normalized = content
    ? content.replace(/\r\n/g, "\n").trim().replace(/\n{2,}/g, "\n")
    : ""
  if (!normalized) return null

  return (
    <div
      data-testid="round-intermediate"
      className="text-chat-body sm:text-chat-body-lg leading-relaxed text-muted-foreground whitespace-pre-wrap [overflow-wrap:anywhere]"
    >
      {normalized}
    </div>
  )
}

// ─── ToolCallItem: single tool call with live tail & expandable details ───

export function ToolCallItem({
  toolCall,
  isStreaming,
  t,
}: {
  toolCall: ToolCall
  isStreaming: boolean
  t: (key: string, options?: Record<string, unknown>) => string
}) {
  const { t: tDevices } = useTranslation(["devices", "chat"])
  const [isExpanded, setIsExpanded] = useState(false)
  const [copiedJson, setCopiedJson] = useState(false)
  const copyTimerRef = useRef<number | null>(null)
  const isMountedRef = useRef(true)
  const detailsId = useId()

  useEffect(() => {
    isMountedRef.current = true
    return () => {
      isMountedRef.current = false
      if (copyTimerRef.current != null) {
        window.clearTimeout(copyTimerRef.current)
      }
    }
  }, [])

  const hasArguments = toolCall.arguments !== undefined && toolCall.arguments !== null
  const hasResult = toolCall.result !== undefined && toolCall.result !== null
  const status = getToolStatus(hasResult, isStreaming)
  const liveElapsed = useLiveElapsed(toolCall.startedAt, status === "running")
  const hasDetails = hasArguments || hasResult
  const failed = isToolError(toolCall)
  const failureReason = failed ? getToolFailureReason(toolCall) : null
  const delivery = !failed ? extractToolDelivery(toolCall) : null
  const deliveryKey = delivery ? deliverySubtitleKey(delivery) : null
  const displayName = getToolDisplayName(
    toolCall.name,
    toolCall.arguments,
    toolCall.result,
    (key, fallback) => tDevices(key, { defaultValue: fallback }),
  )
  const category = getToolCategory(toolCall.name, toolCall.arguments)
  const parsedShell = hasResult ? parseShellResult(toolCall.result) : null
  const isShellCall =
    parsedShell !== null ||
    toolCall.name === "shell" ||
    (toolCall.name !== "task" && (category === "shell" || category === "platform"))
  const timedOut = parsedShell?.timedOut === true
  const shellCommand =
    parsedShell?.command ||
    (typeof toolCall.arguments?.command === "string"
      ? toolCall.arguments.command
      : undefined)
  const fallbackShellOutput = (() => {
    if (!hasResult) return ""
    if (typeof toolCall.result === "string") return toolCall.result
    if (
      typeof toolCall.result === "object" &&
      toolCall.result !== null &&
      !Array.isArray(toolCall.result)
    ) {
      const obj = toolCall.result as Record<string, unknown>
      const keys = Object.keys(obj)
      if (keys.length === 1 && typeof obj.error === "string") {
        return obj.error
      }
    }
    return formatJson(toolCall.result)
  })()
  const hasLiveTail =
    status === "running" &&
    !!toolCall.liveOutput &&
    (toolCall.liveOutput.stdout.length > 0 || toolCall.liveOutput.stderr.length > 0)

  const handleCopyJson = () => {
    const payload = [
      hasArguments ? formatJson(toolCall.arguments) : "",
      hasResult ? formatJson(toolCall.result) : "",
    ]
      .filter(Boolean)
      .join("\n\n")
    if (!payload) return
    copyToClipboard(payload)
      .then(() => {
        if (!isMountedRef.current) return
        setCopiedJson(true)
        if (copyTimerRef.current != null) {
          window.clearTimeout(copyTimerRef.current)
        }
        copyTimerRef.current = window.setTimeout(() => {
          copyTimerRef.current = null
          if (isMountedRef.current) setCopiedJson(false)
        }, 1600)
      })
      .catch(() => {})
  }

  return (
    <div className="min-w-0 chat-step-enter">
      <button
        type="button"
        onClick={() => {
          if (hasDetails) setIsExpanded((prev) => !prev)
        }}
        aria-expanded={hasDetails ? isExpanded : undefined}
        aria-controls={hasDetails ? detailsId : undefined}
        className={cn(
          "flex w-full items-center justify-between gap-2 min-h-[24px] p-0 text-left transition-colors",
          hasDetails && "hover:text-foreground focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring focus-visible:-outline-offset-2"
        )}
        aria-label={hasDetails ? t("toolCall.toggleDetails") : undefined}
      >
        <span className="inline-flex min-w-0 items-center gap-1.5">
          <ToolCategoryIcon category={category} failed={failed && !timedOut} />
          <span
            className={cn(
              "min-w-0 truncate text-chat-body sm:text-chat-body-lg leading-6",
              category === "shell" && "font-mono",
              status === "running"
                ? "chat-shimmer-text"
                : failed && !timedOut
                  ? "text-error"
                  : "text-foreground"
            )}
          >
            {displayName}
          </span>
        </span>

        <span className="inline-flex shrink-0 items-center gap-2 text-xs tabular-nums">
          {status === "running" && (
            <span className="inline-flex items-center gap-1.5 text-muted-foreground">
              <span
                className="h-1.5 w-1.5 rounded-full bg-info chat-breath-dot"
                aria-hidden="true"
              />
              {liveElapsed ? (
                <>
                  <span>{liveElapsed}</span>
                  <span className="sr-only">{t("toolCall.status.running")}</span>
                </>
              ) : (
                <span className="text-info">{t("toolCall.status.running")}</span>
              )}
            </span>
          )}

          {status !== "running" && parsedShell?.background === true && parsedShell.taskId && (
            <span className="font-mono text-muted-foreground">
              {t("backgroundTask.handoffTag", { id: parsedShell.taskId })}
            </span>
          )}

          {status !== "running" && timedOut && !parsedShell?.background && (
            <span className="font-mono text-warning">
              {toolCall.durationMs != null && toolCall.durationMs > 0
                ? t("toolCall.timedOutDuration", {
                    duration: formatElapsedMs(toolCall.durationMs),
                  })
                : t("toolCall.timedOut")}
            </span>
          )}

          {status !== "running" && failed && !timedOut && !parsedShell?.background && (
            <span className="inline-flex items-center gap-1 text-error">
              <AlertCircle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              <span>{t("toolCall.status.failed")}</span>
            </span>
          )}

          {status !== "running" && !timedOut && toolCall.durationMs != null && toolCall.durationMs > 0 && (
            <span className="font-mono text-muted-foreground">
              {formatElapsedMs(toolCall.durationMs)}
            </span>
          )}

          {hasDetails && (
            <ChevronDown
              className={cn(
                "h-4 w-4 shrink-0 text-muted-foreground transition-transform duration-normal",
                isExpanded && "rotate-180"
              )}
              aria-hidden="true"
            />
          )}
        </span>
      </button>

      {!isExpanded &&
        status !== "running" &&
        failed &&
        !timedOut &&
        !parsedShell?.background &&
        failureReason && (
          <div
            data-testid="tool-failure-subtitle"
            className="mt-0.5 truncate text-xs leading-5 text-error"
            title={failureReason}
          >
            {failureReason}
          </div>
        )}

      {deliveryKey && (
        <div
          className="mt-1 text-chat-body sm:text-chat-body-lg text-muted-foreground"
          data-testid="tool-delivery-subtitle"
        >
          {tDevices(`devices:${deliveryKey}`)}
        </div>
      )}

      {hasLiveTail && (
        <div className="pt-2">
          <ShellTerminalView
            stdout={toolCall.liveOutput!.stdout}
            stderr={toolCall.liveOutput!.stderr}
            isLive
          />
        </div>
      )}

      {isExpanded && hasDetails && (
        <div id={detailsId} className="pt-2">
          {isShellCall ? (
            <ShellTerminalView
              command={shellCommand}
              stdout={parsedShell ? parsedShell.stdout : failed ? "" : fallbackShellOutput}
              stderr={parsedShell ? parsedShell.stderr : failed ? fallbackShellOutput : ""}
              exitCode={parsedShell ? parsedShell.exitCode : null}
              timedOut={timedOut}
              failed={failed}
              durationMs={toolCall.durationMs}
              status={parsedShell?.status}
              note={parsedShell?.note}
              matchedPattern={parsedShell?.matchedPattern}
              fullOutputPath={parsedShell?.fullOutputPath}
              droppedBytes={parsedShell?.droppedBytes}
            />
          ) : (
            <div className="w-full rounded-lg bg-muted-30 px-3 py-2.5 text-xs">
              <div className="flex items-center justify-between gap-2 leading-5 text-muted-foreground">
                <span>
                  {hasArguments ? t("toolCall.arguments") : t("toolCall.result")}
                </span>
                <button
                  type="button"
                  onClick={handleCopyJson}
                  className="inline-flex items-center gap-1 p-0 leading-5 text-muted-foreground transition-colors hover:text-foreground"
                >
                  {copiedJson ? (
                    <Check className="h-3.5 w-3.5 text-success" aria-hidden="true" />
                  ) : (
                    <Copy className="h-3.5 w-3.5" aria-hidden="true" />
                  )}
                  <span>{copiedJson ? t("code.copied") : t("code.copy")}</span>
                </button>
              </div>
              {hasArguments && (
                <div className="mt-1.5">
                  <pre className="m-0 max-h-40 overflow-y-auto overscroll-contain whitespace-pre-wrap font-mono leading-relaxed text-foreground [overflow-wrap:anywhere]">
                    {formatJson(toolCall.arguments)}
                  </pre>
                </div>
              )}
              {hasResult && (
                <div className={hasArguments ? "mt-2.5" : "mt-1.5"}>
                  {hasArguments && (
                    <div className="mb-1 leading-5 text-muted-foreground">
                      {t("toolCall.result")}
                    </div>
                  )}
                  <pre
                    className={cn(
                      "m-0 max-h-40 overflow-y-auto overscroll-contain whitespace-pre-wrap font-mono leading-relaxed [overflow-wrap:anywhere]",
                      failed ? "text-error" : "text-foreground"
                    )}
                  >
                    {formatJson(toolCall.result)}
                  </pre>
                </div>
              )}
            </div>
          )}
        </div>
      )}
    </div>
  )
}

// ─── Legacy exports (keep for backward compat if other files import them) ───

export function PerRoundBlocks(_props: Record<string, unknown>) {
  return null // Deprecated: use TurnTimeline + MarkdownMessage instead
}

export function ToolCallVisualization(_props: Record<string, unknown>) {
  return null // Deprecated: use TurnTimeline instead
}
