/**
 * TurnTimeline — round-based view of an assistant turn's process.
 *
 * Expanded layout is flat and scannable: collapsed thinking
 * (`思考 · N 字`), one tool row per call, and inter-round text shown
 * directly in muted body type. The final answer stays outside, rendered by
 * ChatMessages.
 *
 * Open while streaming; auto-collapses when the turn completes. Manual
 * toggle still works after that.
 *
 * Only used when a message has tool calls; a simple answer keeps the plain
 * ThinkingBlock + markdown path.
 */

import { useEffect, useState, type ReactNode } from "react"
import { useTranslation } from "react-i18next"
import {
  AlertCircle,
  ChevronDown,
} from "lucide-react"
import { cn } from "@/lib/utils"
import { isBackgroundResultToolCall } from "@/lib/assistantTurnSegments"
import { formatElapsedMs } from "@/lib/utils/format"
import { useLiveElapsed } from "@/hooks/useLiveElapsed"
import type { ToolCall } from "@/types"
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible"
import { ThinkingBlock } from "./ThinkingBlock"
import { RoundContent, ToolCallItem } from "./ToolCallVisualization"
import { isToolError } from "./toolCallUtils"

interface TurnTimelineProps {
  toolCalls: ToolCall[]
  /** Per-round thinking, keyed by round number. */
  roundThinking?: Record<number, string>
  /** Per-round intermediate output, keyed by round number. */
  roundContents?: Record<number, string>
  /** Legacy non-round thinking; assigned to the first tool round. */
  thinking?: string
  isStreaming?: boolean
  /** Current round while streaming (1-based). */
  currentRound?: number
  /** Cleaned final answer — used to avoid echoing it as an intermediate output. */
  finalContent?: string
  /** Turn-level start timestamp (ms): drives the live Execution process header timer and Round 1's ThinkingBlock handoff. */
  streamStartedAt?: number
}

interface RoundGroup {
  round: number
  thinking?: string
  content?: string
  calls: ToolCall[]
}

function buildRounds({
  toolCalls,
  roundThinking,
  roundContents,
  thinking,
  finalContent,
}: TurnTimelineProps): RoundGroup[] {
  const groups = new Map<number, RoundGroup>()
  const ensure = (round: number): RoundGroup => {
    let group = groups.get(round)
    if (!group) {
      group = { round, calls: [] }
      groups.set(round, group)
    }
    return group
  }

  for (const [key, text] of Object.entries(roundThinking ?? {})) {
    if (!text?.trim()) continue
    ensure(Number(key)).thinking = text
  }

  const final = finalContent?.trim()
  for (const [key, text] of Object.entries(roundContents ?? {})) {
    if (!text?.trim()) continue
    if (final && text.trim() === final) continue
    ensure(Number(key)).content = text
  }

  for (const call of toolCalls) {
    ensure(call.round ?? 1).calls.push(call)
  }

  // Legacy thinking has no round; attach it to the first tool round rather
  // than inventing a round that never existed.
  const hasRoundThinking = Object.keys(roundThinking ?? {}).length > 0
  if (thinking?.trim() && !hasRoundThinking) {
    const firstRound = toolCalls.length > 0
      ? Math.min(...toolCalls.map(call => call.round ?? 1))
      : 1
    ensure(firstRound).thinking = thinking
  }

  return [...groups.values()].sort((a, b) => a.round - b.round)
}

/** Compute authoritative total duration for the turn header, preferring true
 * wall span across start/end intervals when available (handles concurrency
 * accurately) and falling back to summing tool durations. */
function computeTimelineDurationMs(toolCalls: ToolCall[]): number {
  const withIntervals = toolCalls.filter(
    (c): c is ToolCall & { startedAt: number; durationMs: number } =>
      c.startedAt != null && c.durationMs != null && c.durationMs >= 0
  )
  if (withIntervals.length === toolCalls.length && withIntervals.length > 0) {
    let minStart = Infinity
    let maxEnd = 0
    for (const c of withIntervals) {
      if (isBackgroundResultToolCall(c)) {
        // Synthetic `bg_*` completion calls record `startedAt` at exit time
        // (not launch time), so adding `durationMs` again would double span.
        const start = Math.max(0, c.startedAt - c.durationMs)
        minStart = Math.min(minStart, start)
        maxEnd = Math.max(maxEnd, c.startedAt)
      } else {
        minStart = Math.min(minStart, c.startedAt)
        maxEnd = Math.max(maxEnd, c.startedAt + c.durationMs)
      }
    }
    const wall = maxEnd - minStart
    if (wall > 0) return wall
  }
  return toolCalls.reduce((sum, call) => sum + (call.durationMs ?? 0), 0)
}

export function TurnTimeline({
  toolCalls,
  roundThinking,
  roundContents,
  thinking,
  isStreaming = false,
  currentRound,
  finalContent,
  streamStartedAt,
}: TurnTimelineProps) {
  const { t } = useTranslation("chat")
  const liveTurnElapsed = useLiveElapsed(streamStartedAt, isStreaming)
  const rounds = buildRounds({
    toolCalls,
    roundThinking,
    roundContents,
    thinking,
    finalContent,
  })

  // Expanded during streaming; collapse when the turn completes.
  const [isExpanded, setIsExpanded] = useState(() => isStreaming)
  useEffect(() => {
    setIsExpanded(isStreaming)
  }, [isStreaming])

  if (rounds.length === 0) return null

  const totalTools = toolCalls.length
  const toolRoundsCount = rounds.filter(g => g.calls.length > 0).length
  const displayRoundsCount = toolRoundsCount > 0 ? toolRoundsCount : rounds.length
  const hasError = toolCalls.some(isToolError)
  const activeRound = isStreaming ? (currentRound ?? 1) : undefined
  const counts = [
    t("chat:toolCall.roundsCount", { count: displayRoundsCount }),
    ...(totalTools > 0 ? [t("chat:toolCall.callsCount", { count: totalTools })] : []),
  ].join(" · ")
  const durationMs = computeTimelineDurationMs(toolCalls)

  const isBgResultOnly =
    !isStreaming &&
    !finalContent?.trim() &&
    totalTools > 0 &&
    toolCalls.every(isBackgroundResultToolCall)

  const bgSummaryLabel = (() => {
    if (!isBgResultOnly) return null
    const ids = toolCalls
      .map((tc) => {
        const args = tc.arguments as Record<string, unknown> | undefined
        if (typeof args?.task_id === "string" && args.task_id.trim()) {
          return args.task_id.trim()
        }
        if (typeof tc.id === "string" && tc.id.startsWith("bg_")) {
          const rest = tc.id.slice(3)
          return rest.split("_")[0] || rest
        }
        return ""
      })
      .filter(Boolean)
    const allStopped = toolCalls.every((tc) => {
      if (tc.result && typeof tc.result === "object" && !Array.isArray(tc.result)) {
        return (tc.result as Record<string, unknown>).status === "stopped"
      }
      if (typeof tc.result === "string") {
        try {
          const parsed = JSON.parse(tc.result) as Record<string, unknown>
          return parsed?.status === "stopped"
        } catch {
          return false
        }
      }
      return false
    })
    return t(
      allStopped
        ? "chat:backgroundTask.stoppedOnlyTitle"
        : "chat:backgroundTask.completedOnlyTitle",
      { ids: ids.join(", ") || `${totalTools}` },
    )
  })()

  return (
    <Collapsible
      open={isExpanded}
      onOpenChange={setIsExpanded}
      data-testid="turn-timeline"
      className="mb-3 min-w-0 overflow-hidden"
    >
      <CollapsibleTrigger asChild>
        <button
          type="button"
          className="flex w-fit max-w-full items-center gap-1.5 min-h-[24px] p-0 text-left text-chat-body sm:text-chat-body-lg font-medium text-muted-foreground transition-colors hover:text-foreground focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring focus-visible:-outline-offset-2"
        >
          {isStreaming && (
            <span
              className="h-1.5 w-1.5 shrink-0 rounded-full bg-info chat-breath-dot"
              aria-hidden="true"
            />
          )}
          <span className={cn("min-w-0 truncate", isStreaming && "chat-shimmer-text")}>
            {bgSummaryLabel ?? `${t("chat:timeline.title")} · ${counts}`}
            {isStreaming && liveTurnElapsed ? (
              <>
                {" · "}
                <span className="tabular-nums">{liveTurnElapsed}</span>
              </>
            ) : !isStreaming && durationMs > 0 ? (
              <>
                {" · "}
                <span className="tabular-nums">{formatElapsedMs(durationMs)}</span>
              </>
            ) : null}
          </span>
          {!isStreaming && hasError && (
            <AlertCircle className="h-4 w-4 shrink-0 text-error" aria-hidden="true" />
          )}
          <ChevronDown
            className={cn(
              "h-4 w-4 shrink-0 text-current transition-transform duration-normal",
              isExpanded && "rotate-180"
            )}
            aria-hidden="true"
          />
        </button>
      </CollapsibleTrigger>

      <CollapsibleContent className="overflow-hidden motion-safe:data-[state=open]:animate-collapsible-down">
        <div className="pt-2.5 flex flex-col gap-2.5">
          {rounds.map(group => {
            const isActive = activeRound === group.round
            const rows: ReactNode[] = []

            if (group.thinking?.trim()) {
              rows.push(
                <ThinkingBlock
                  key={`think-${group.round}`}
                  thinking={group.thinking}
                  inline
                  defaultExpanded={false}
                  startedAt={group.round === 1 ? streamStartedAt : undefined}
                  // Shimmer on the thinking row itself while this round has no active tool calls or output yet.
                  isStreaming={
                    isActive &&
                    (group.calls.length === 0 ||
                      group.calls.every(
                        (c) => isBackgroundResultToolCall(c) && c.result != null
                      )) &&
                    !group.content?.trim() &&
                    !finalContent?.trim()
                  }
                />
              )
            }
            if (group.content?.trim()) {
              rows.push(
                <RoundContent key={`content-${group.round}`} content={group.content} />
              )
            }
            for (let index = 0; index < group.calls.length; index++) {
              const call = group.calls[index]
              rows.push(
                <ToolCallItem
                  key={call.id || `call-${group.round}-${index}`}
                  toolCall={call}
                  isStreaming={!!isActive && call.result == null}
                  t={t}
                />
              )
            }

            if (rows.length === 0) return null

            return (
              <div
                key={group.round}
                data-testid={`turn-round-${group.round}`}
                className="flex flex-col gap-2.5"
              >
                {rows}
              </div>
            )
          })}
        </div>
      </CollapsibleContent>
    </Collapsible>
  )
}
