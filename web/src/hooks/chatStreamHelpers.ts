/**
 * Types and pure stream-state helpers for useChatStream.
 * Extracted from useChatStream.ts to keep files focused and concise.
 */

import { plausiblePromptTokenMeter } from "@/lib/contextUsage"
import { generateId } from "@/lib/id"
import type { ChatAttachment, ServerMessage, StreamEndReason, SystemGoalStatus, ToolCall } from "@/types"

/** Same-attempt tip ratio from the omit snapshot; never endUsage (ring). */
export function tipUsageRatioFromTruncation(
  truncation:
    | {
        measuredPromptTokens?: number | null
        usageRatio?: number
      }
    | undefined,
  endUsage: { maxContextTokens?: number } | undefined,
): number | undefined {
  if (!truncation) return undefined
  if (typeof truncation.usageRatio === "number" && Number.isFinite(truncation.usageRatio)) {
    return truncation.usageRatio
  }
  const measured = truncation.measuredPromptTokens
  const maxCtx = endUsage?.maxContextTokens
  if (
    typeof measured === "number" &&
    plausiblePromptTokenMeter(measured) &&
    typeof maxCtx === "number" &&
    maxCtx > 0
  ) {
    return Math.round((measured / maxCtx) * 1000) / 1000
  }
  // Omit without measured tokens → tip is count-only.
  return undefined
}

export interface StreamTokenUsage {
  promptTokens: number
  systemPromptTokens?: number
  toolTokens?: number
  /** Session model's real context window (meter denominator). */
  maxContextTokens?: number
}

/** Snapshot extras for a detached-turn restore: the pending stream's tool
 *  process and per-round narration. Without them a restored bubble shows
 *  only thinking+content and loses the tool-process display. */
export interface RestoreExtras {
  toolCalls?: ToolCall[]
  roundContents?: Record<number, string>
  /** Server-side round the snapshot is in (1-based) — adopted so a mid-round
   *  restore doesn't write round N narration into the round-1 slot. */
  currentRound?: number
  /** True when the pending stream is a headless idle auto-continuation. */
  isAutoContinue?: boolean
}

/** What the view needs to persist the finished assistant turn. */
export interface StreamEndResult {
  /** Stable id — matches the id the streaming bubble rendered under, so the
   *  transition from streaming to saved message does not remount. */
  id: string
  content: string
  /** Cumulative thinking across all rounds (undefined when none). */
  thinking?: string
  toolCalls: ToolCall[]
  /** Intermediate rounds only — the final round's content is `content`. */
  roundContents?: Record<number, string>
  roundThinking?: Record<number, string>
  /** Runtime guard notes (incomplete action, budget spent) — rendered as
   *  system callouts, never part of `content`. */
  systemNotes?: string[]
  /** Wall time from the first streamed event to end, ms. */
  generationMs?: number
  /** True when the accumulator was reset mid-turn (session switch away and
   *  back, detach/restore) — the fields above are PARTIAL by construction.
   *  The view should finalize from server history instead of this result. */
  interrupted?: boolean
  /** The server dropped older history this turn to fit the context window. */
  historyTruncated?: boolean
  /** Structured per-request truncation snapshot from the final LLM attempt (S1). */
  truncation?: {
    outerDropped: number
    innerDropped: number
    droppedMessages: number
    estimatedBefore: number
    measuredPromptTokens?: number | null
    /** Same-attempt omit usage ratio (0..1); absent → tip is count-only. */
    usageRatio?: number
  }
  /** Same-attempt truncation tip ratio (0..1). Not the ring's last-request ratio. */
  usageRatio?: number
  /** System-judged goal status from End (not model NL). */
  goalStatus?: SystemGoalStatus
  /** Stream end reason (normal / interrupted / …). */
  endReason?: StreamEndReason
  /** Server-extracted reply attachments (media / cards / chips). */
  attachments?: ChatAttachment[]
}

export interface UseChatStreamOptions {
  onContextCompacting?: (sessionId: string) => void
  onContextCompacted?: (count: number, sessionId: string, failed?: boolean) => void
  /** Session this surface is currently bound to. */
  sessionId?: string | null
  /** The server finalized the turn — the view persists the message. */
  onEnd: (result: StreamEndResult) => void
  /** Server error mid-stream. */
  onError?: (message: string) => void
  /** Non-blocking warning event. */
  onWarning?: (message: string) => void
  /** Token usage reported by the `end` event, when present. */
  onTokenUsage?: (usage: StreamTokenUsage, sessionId?: string) => void
  /** Server acknowledged __CANCEL__. */
  onCancelled?: () => void
  /** Events the machine does not interpret. */
  onRawEvent?: (data: ServerMessage) => void
  /** Server push broadcast lagged; resync stream/task state from REST. */
  onStreamResync?: () => void
  /** The turn ended without a terminal frame. */
  onStalled?: (reason: string) => void
}

export const STREAM_IDLE_MS = 10 * 60_000
export const STREAM_TOTAL_MS = 21 * 60_000
export const ERROR_GRACE_MS = 30_000

const MAX_LIVE_OUTPUT_CHARS = 32_768

export function appendToolCallStart(
  existing: ToolCall[],
  tool: string,
  args: Record<string, unknown>,
  round: number,
  callId?: string,
  _startedAtMs?: number,
): ToolCall[] {
  if (callId && existing.some(tc => tc.id === callId)) {
    return existing
  }
  const toolCall: ToolCall = {
    id: callId || generateId(),
    name: tool,
    arguments: args,
    result: null,
    round,
    // Anchor live ticking elapsed time to the browser clock so edge-device RTC skew
    // never renders negative or inflated durations.
    startedAt: Date.now(),
  }
  return [...existing, toolCall]
}

export function appendToolOutputDelta(
  existing: ToolCall[],
  callId: string,
  tool: string,
  stream: "stdout" | "stderr",
  chunk: string,
  round?: number,
): ToolCall[] | null {
  if (!chunk) return null
  const updated = [...existing]
  let idx = callId
    ? updated.findIndex(tc => tc.id === callId && tc.result == null)
    : -1
  if (idx === -1) {
    for (let i = updated.length - 1; i >= 0; i--) {
      const tc = updated[i]
      if (
        tc.name === tool &&
        tc.result == null &&
        (round == null || tc.round == null || tc.round === round)
      ) {
        idx = i
        break
      }
    }
  }
  if (idx === -1) return null
  const prev = updated[idx].liveOutput ?? { stdout: "", stderr: "" }
  const nextRaw = prev[stream] + chunk
  const capped = nextRaw.length > MAX_LIVE_OUTPUT_CHARS
    ? nextRaw.slice(nextRaw.length - MAX_LIVE_OUTPUT_CHARS)
    : nextRaw
  updated[idx] = {
    ...updated[idx],
    liveOutput: {
      ...prev,
      [stream]: capped,
    },
  }
  return updated
}

export function applyToolCallEnd(
  existing: ToolCall[],
  tool: string,
  result: string,
  success: boolean | undefined,
  round: number | undefined,
  callId?: string,
  durationMs?: number,
): ToolCall[] | null {
  const updated = [...existing]
  let idx = callId
    ? updated.findIndex(tc => tc.id === callId && tc.result === null)
    : -1
  if (idx === -1) {
    idx = updated.findIndex(
      tc =>
        tc.name === tool &&
        tc.result === null &&
        (round == null || tc.round == null || tc.round === round),
    )
  }
  if (idx === -1) {
    idx = updated.findIndex(tc => tc.name === tool && tc.result === null)
  }
  if (idx === -1) return null
  const startedAt = updated[idx].startedAt
  updated[idx] = {
    ...updated[idx],
    result,
    success,
    durationMs: durationMs ?? (startedAt != null ? Math.max(0, Date.now() - startedAt) : undefined),
    liveOutput: undefined,
  }
  return updated
}

export type EndEventPayload = Extract<ServerMessage, { type: "end" }>

export function buildStreamEndResult(params: {
  data: EndEventPayload
  streamingMessageId: string | null
  content: string
  thinking: string
  toolCalls: ToolCall[]
  roundContents: Record<number, string>
  roundThinking: Record<number, string>
  systemNotes: string[]
  streamStart: number | null
  interrupted: boolean
}): StreamEndResult {
  const {
    data,
    streamingMessageId,
    content,
    thinking,
    toolCalls,
    roundContents,
    roundThinking,
    systemNotes,
    streamStart,
    interrupted,
  } = params
  const hasRoundContents = Object.keys(roundContents).length > 0
  const hasRoundThinking = Object.keys(roundThinking).length > 0
  const generationMs = streamStart !== null ? Date.now() - streamStart : undefined
  return {
    id: streamingMessageId || generateId(),
    content,
    thinking: thinking || undefined,
    toolCalls,
    roundContents: hasRoundContents ? { ...roundContents } : undefined,
    roundThinking: hasRoundThinking ? { ...roundThinking } : undefined,
    systemNotes: systemNotes.length > 0 ? [...systemNotes] : undefined,
    generationMs,
    historyTruncated: data.historyTruncated || undefined,
    truncation: data.truncation,
    usageRatio: tipUsageRatioFromTruncation(data.truncation, data.tokenUsage),
    interrupted: interrupted || undefined,
    goalStatus: data.goalStatus,
    endReason: data.endReason,
    attachments: Array.isArray(data.attachments) && data.attachments.length > 0
      ? data.attachments
      : undefined,
  }
}

export function extractPlausibleEndUsage(
  endUsage: EndEventPayload["tokenUsage"] | undefined,
): StreamTokenUsage | null {
  if (!endUsage || !plausiblePromptTokenMeter(endUsage.promptTokens)) return null
  return {
    promptTokens: endUsage.promptTokens,
    systemPromptTokens: endUsage.systemPromptTokens,
    toolTokens: endUsage.toolTokens,
    maxContextTokens: endUsage.maxContextTokens,
  }
}

export function shouldEmitStreamEndResult(result: StreamEndResult): boolean {
  return Boolean(
    result.interrupted ||
      result.content ||
      result.thinking ||
      result.toolCalls.length > 0 ||
      result.goalStatus != null ||
      result.endReason != null ||
      (result.attachments && result.attachments.length > 0),
  )
}

export function isSnapshotAhead(params: {
  content: string
  thinking: string
  extras?: RestoreExtras
  localContent: string
  localThinkingLen: number
  localCalls: number
  localRound: number
  localRoundCount: number
  interrupted: boolean
  hadLiveDeltaSinceRestore: boolean
}): boolean {
  const {
    content,
    thinking,
    extras,
    localContent,
    localThinkingLen,
    localCalls,
    localRound,
    localRoundCount,
    interrupted,
    hadLiveDeltaSinceRestore,
  } = params
  const snapCalls = extras?.toolCalls?.length ?? 0
  const snapRound = extras?.currentRound ?? 1
  const snapRoundCount = Object.keys(extras?.roundContents ?? {}).length
  if (snapRound < localRound || snapRoundCount < localRoundCount) {
    return false
  }
  return (
    content.length > localContent.length ||
    thinking.length > localThinkingLen ||
    snapCalls > localCalls ||
    snapRound > localRound ||
    snapRoundCount > localRoundCount ||
    (interrupted &&
      !hadLiveDeltaSinceRestore &&
      content.length > 0 &&
      !localContent.startsWith(content))
  )
}

const CANCELLED_IGNORED_EVENTS = new Set([
  "Thinking",
  "Content",
  "ToolCallStart",
  "ToolOutputDelta",
  "ToolCallEnd",
  "IntermediateEnd",
  "intermediate_end",
  "SystemNote",
])

export function isCancelledIgnoredEvent(type: string): boolean {
  return CANCELLED_IGNORED_EVENTS.has(type)
}

export function isWatchdogProgressEvent(data: ServerMessage): boolean {
  return (
    ((data.type === "Content" || data.type === "Thinking") && Boolean(data.content)) ||
    data.type === "ToolCallStart" ||
    data.type === "ToolOutputDelta" ||
    data.type === "ToolCallEnd"
  )
}
