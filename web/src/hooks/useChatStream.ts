/**
 * useChatStream — the shared chat stream state machine.
 *
 * One implementation of the WebSocket event → state interpretation
 * (Thinking / Content / ToolCallStart / ToolCallEnd / IntermediateEnd /
 * end / cancelled / Error / Warning) consumed by BOTH chat surfaces
 * (the full chat page and the side panel). Before this hook existed the
 * two views carried two hand-maintained copies that had already drifted
 * (the "frontend pair fix" tax: every stream bug had to be fixed twice,
 * and sometimes was only fixed on one side).
 *
 * Semantics are the chat page's (the superset):
 * - thinking accumulates ACROSS rounds (live view = completed rounds +
 *   current round), per-round values also exposed via streamingRoundThinking
 * - the final round's content becomes the message content; only intermediate
 *   rounds go into roundContents
 * - generationMs (wall time from first streamed event) rides the result
 *
 * View-specific behavior stays in the view via callbacks: persisting the
 * finished message (onEnd), error/warning rendering policy (onError keeps
 * the stream alive — the backend may send a fallback summary before end),
 * token-usage persistence (onTokenUsage), Progress/Plan events and
 * session_created/session_switched (onRawEvent).
 *
 * High-frequency Content/Thinking chunks are accumulated in refs and flushed
 * to state at most once per animation frame — per-token markdown re-parses
 * were a real jank source on weak edge hardware. Low-frequency events
 * (tool calls, round ends, end/cancelled) flush immediately. A stale flush
 * can never resurrect state after a reset: every reset bumps an epoch the
 * scheduled flush re-checks.
 */

import { useCallback, useEffect, useRef, useState } from "react"
import { generateId } from "@/lib/id"
import { ws } from "@/lib/websocket"
import type { ServerMessage, ToolCall } from "@/types"
import {
  appendToolCallStart, appendToolOutputDelta, applyToolCallEnd, buildStreamEndResult,
  extractPlausibleEndUsage, isCancelledIgnoredEvent, isSnapshotAhead, isWatchdogProgressEvent,
  shouldEmitStreamEndResult, tipUsageRatioFromTruncation,
  type RestoreExtras, type StreamEndResult, type StreamTokenUsage, type UseChatStreamOptions,
} from "./chatStreamHelpers"
import { useChatStreamWatchdog } from "./useChatStreamWatchdog"
import { isSentinelSessionId, useChatStreamTasks } from "./useChatStreamTasks"

export {
  tipUsageRatioFromTruncation,
  type RestoreExtras,
  type StreamEndResult,
  type StreamTokenUsage,
  type UseChatStreamOptions,
}

export function useChatStream(options: UseChatStreamOptions) {
  // Keep callbacks & sessionId in refs so ws subscription never resubscribes
  const optionsRef = useRef(options)
  useEffect(() => { optionsRef.current = options })
  const sessionIdRef = useRef(options.sessionId)
  sessionIdRef.current = options.sessionId

  const [isStreaming, setIsStreaming] = useState(false)
  const [hasReceivedEvent, setHasReceivedEvent] = useState(false)
  const [streamingMessageId, setStreamingMessageId] = useState<string | null>(null)
  const [streamingContent, setStreamingContent] = useState("")
  const [streamingThinking, setStreamingThinking] = useState("")
  const [streamingToolCalls, setStreamingToolCalls] = useState<ToolCall[]>([])
  const [roundContents, setRoundContents] = useState<Record<number, string>>({})
  const [streamingRoundThinking, setStreamingRoundThinking] = useState<Record<number, string>>({})
  const [currentRound, setCurrentRound] = useState(1)
  const [isAutoContinuing, setIsAutoContinuing] = useState(false)
  const [streamStartedAt, setStreamStartedAt] = useState<number | null>(null)

  const accRef = useRef({ content: "", thinking: "", toolCalls: [] as ToolCall[] })
  const currentRoundRef = useRef(1)
  const roundContentsAccRef = useRef<Record<number, string>>({})
  const thinkingAccRef = useRef("")
  const roundThinkingAccRef = useRef<Record<number, string>>({})
  const systemNotesAccRef = useRef<string[]>([])
  const streamStartRef = useRef<number | null>(null)
  const streamingMessageIdRef = useRef<string | null>(null)
  const isStreamingRef = useRef(false)
  const isAutoContinuingRef = useRef(false)
  const toolCallsDirtyRef = useRef(false)
  const roundHadToolCallRef = useRef(false)
  const restoredThinkingFloorRef = useRef(0)
  const hadLiveDeltaSinceRestoreRef = useRef(false)
  const interruptedRef = useRef(false)
  const cancelRequestedRef = useRef(false)
  const epochRef = useRef(0)
  const flushScheduledRef = useRef(false)
  const pendingBindSessionRef = useRef<string | null>(null)

  const {
    pendingAuthorizeConfirms, pendingBulkDeleteConfirm, activeBackgroundTasks, deferredBackgroundTaskIds,
    bgAutoWakeSuppressed, setBgAutoWakeSuppressed,
    dismissAuthorizeConfirm, dismissBulkDeleteConfirm, clearBulkDeleteConfirm, clearDeferredBackgroundTasks,
    resetAllTaskState, stopBackgroundTask, syncBackgroundTasks, handleTaskControlEvent,
  } = useChatStreamTasks(sessionIdRef)

  /** Completed-round thinking + current round's live thinking. */
  const liveThinking = () =>
    thinkingAccRef.current + accRef.current.thinking

  const flushNow = useCallback((epoch: number) => {
    if (epoch !== epochRef.current) return
    setStreamingContent(accRef.current.content)
    setStreamingThinking(liveThinking())
    if (toolCallsDirtyRef.current) {
      toolCallsDirtyRef.current = false
      setStreamingToolCalls(accRef.current.toolCalls)
    }
  }, [])

  const scheduleFlush = useCallback(() => {
    if (flushScheduledRef.current) return
    flushScheduledRef.current = true
    const epoch = epochRef.current
    const run = () => {
      flushScheduledRef.current = false
      flushNow(epoch)
    }
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(run)
    else setTimeout(run, 60)
  }, [flushNow])

  const hardReset = useCallback(() => {
    epochRef.current += 1 // kills any scheduled flush
    interruptedRef.current = true
    pendingBindSessionRef.current = null
    accRef.current = { content: "", thinking: "", toolCalls: [] }
    currentRoundRef.current = 1
    roundContentsAccRef.current = {}
    thinkingAccRef.current = ""
    roundThinkingAccRef.current = {}
    systemNotesAccRef.current = []
    streamStartRef.current = null
    streamingMessageIdRef.current = null
    isStreamingRef.current = false
    isAutoContinuingRef.current = false
    toolCallsDirtyRef.current = false
    roundHadToolCallRef.current = false
    restoredThinkingFloorRef.current = 0
    hadLiveDeltaSinceRestoreRef.current = false
    setIsStreaming(false)
    setStreamStartedAt(null)
    setHasReceivedEvent(false)
    setStreamingMessageId(null)
    setStreamingContent("")
    setStreamingThinking("")
    setStreamingToolCalls([])
    setRoundContents({})
    setStreamingRoundThinking({})
    setCurrentRound(1)
    setIsAutoContinuing(false)
  }, [])

  const { stopWatchdog, startWatchdog, recordWatchdogEvent, markWatchdogError, armWatchdogOnRestore } = useChatStreamWatchdog({
    isStreamingRef,
    onStallReset: () => {
      clearBulkDeleteConfirm()
      hardReset()
    },
    onStalled: (reason) => optionsRef.current.onStalled?.(reason),
  })

  /** Start a turn — call right before ws.sendMessage. Returns the id the
   *  finished message will keep (pass to nothing; it rides the result). */
  const beginTurn = useCallback((messageId?: string, boundSessionId?: string): string => {
    hardReset()
    clearBulkDeleteConfirm()
    pendingBindSessionRef.current = boundSessionId ?? null
    interruptedRef.current = false // fresh turn — accumulator is continuous
    cancelRequestedRef.current = false
    setBgAutoWakeSuppressed(false)
    const id = messageId || generateId()
    const now = Date.now()
    streamStartRef.current = now
    setStreamStartedAt(now)
    streamingMessageIdRef.current = id
    isStreamingRef.current = true
    setIsStreaming(true)
    setStreamingMessageId(id)
    startWatchdog()
    return id
  }, [hardReset, startWatchdog, clearBulkDeleteConfirm, setBgAutoWakeSuppressed])

  const markCancelRequested = useCallback(() => {
    cancelRequestedRef.current = true
  }, [])

  /** Restore a detached turn after reconnect (pending-stream recovery).
   *  `extras` carries the snapshot's tool calls and per-round narration —
   *  without them a restored bubble shows only thinking+content and the
   *  tool process (the dominant visual of a tool-loop turn) is missing. */
  const restore = useCallback((
    content: string,
    thinking: string,
    extras?: RestoreExtras,
  ) => {
    isStreamingRef.current = true
    setIsStreaming(true)
    setHasReceivedEvent(!!(content || thinking || extras?.toolCalls?.length))
    interruptedRef.current = true // reattached turn: the end event will be partial
    cancelRequestedRef.current = false
    accRef.current.content = content
    // The snapshot's thinking is the WHOLE turn's accumulation (the server
    // never rotates it into rounds). Keep the invariant "effective thinking
    // = thinkingAcc + current-round" equal to the snapshot by clearing the
    // completed-rounds accumulator: the next intermediate_end moves it from
    // the current-round slot into the accumulator verbatim instead of
    // re-adding a full copy per round (the compounding-doubling bug).
    thinkingAccRef.current = ""
    accRef.current.thinking = thinking
    roundThinkingAccRef.current = {}
    setStreamingRoundThinking({})
    restoredThinkingFloorRef.current = thinking.length
    hadLiveDeltaSinceRestoreRef.current = false
    if (extras?.toolCalls) {
      toolCallsDirtyRef.current = false
      accRef.current.toolCalls = [...extras.toolCalls]
      setStreamingToolCalls([...extras.toolCalls])
    }
    if (extras?.roundContents) {
      roundContentsAccRef.current = { ...extras.roundContents }
      setRoundContents({ ...extras.roundContents })
    }
    const restoredRound =
      extras?.currentRound && extras.currentRound > 0
        ? extras.currentRound
        : currentRoundRef.current
    roundHadToolCallRef.current = (extras?.toolCalls ?? []).some(
      tc => (tc.round ?? 1) === restoredRound,
    )
    // Resume into the SERVER's round: without this the counter stayed at 1
    // and the next intermediate_end wrote round N's narration into the
    // round-1 slot, clobbering the recovered round 1.
    if (extras?.currentRound && extras.currentRound > 0) {
      currentRoundRef.current = extras.currentRound
      setCurrentRound(extras.currentRound)
    }
    if (extras?.isAutoContinue !== undefined) {
      const nextAuto = Boolean(extras.isAutoContinue)
      isAutoContinuingRef.current = nextAuto
      setIsAutoContinuing(nextAuto)
    }
    const restoredStart = streamStartRef.current ?? Date.now()
    streamStartRef.current = restoredStart
    setStreamStartedAt(restoredStart)
    flushNow(epochRef.current)
    // A restored detached turn needs the same terminal-frame guarantee.
    // Don't restart a running watchdog: restoreIfBehind re-adopts the
    // snapshot on every poll, and resetting the clocks would let a dead
    // turn poll forever.
    armWatchdogOnRestore()
  }, [flushNow, armWatchdogOnRestore])

  /** Pending-stream poll helper: adopt the server snapshot only when AHEAD of local accumulators. */
  const restoreIfBehind = useCallback(
    (content: string, thinking: string, extras?: RestoreExtras) => {
      const localThinkingLen = thinkingAccRef.current.length + accRef.current.thinking.length
      if (
        isSnapshotAhead({
          content,
          thinking,
          extras,
          localContent: accRef.current.content,
          localThinkingLen,
          localCalls: accRef.current.toolCalls.length,
          localRound: currentRoundRef.current,
          localRoundCount: Object.keys(roundContentsAccRef.current).length,
          interrupted: interruptedRef.current,
          hadLiveDeltaSinceRestore: hadLiveDeltaSinceRestoreRef.current,
        })
      ) {
        restore(content, thinking, extras)
      }
    },
    [restore],
  )

  const markStreamStart = () => {
    if (streamStartRef.current === null) {
      const now = Date.now()
      streamStartRef.current = now
      setStreamStartedAt(now)
    }
    setHasReceivedEvent(true)
    if (!isStreamingRef.current) {
      isStreamingRef.current = true
      setIsStreaming(true)
    }
  }

  // ── Cross-session streaming isolation ──
  // When sessionId changes (user switches session), the streaming state
  // belongs to the PREVIOUS session — reset it. Without this, the thinking
  // dots / partial content from session A bleed into session B's display.
  // Always clear pendingAuthorizeConfirms too: Unknown re-run chips from
  // session A must not authorize a send on session B (even when idle).
  // The actual WS events are already filtered by sessionId (line ~195); this
  // clears the UI projection. If the user switches BACK to a still-streaming
  // session, the next event from the WS will rebuild the display state.
  const prevSessionRef = useRef(options.sessionId)
  useEffect(() => {
    const current = optionsRef.current.sessionId
    const prev = prevSessionRef.current
    if (prev !== current) {
      const isInitialBindFromSentinel = isSentinelSessionId(prev) && !isSentinelSessionId(current)
      if (!isInitialBindFromSentinel) {
        cancelRequestedRef.current = false
        if (isStreamingRef.current || streamingMessageIdRef.current) {
          hardReset()
        }
        // Session-scoped: drop confirm chips and background task bar on every switch.
        resetAllTaskState()
      } else {
        if (!isStreamingRef.current && pendingBindSessionRef.current !== current) {
          resetAllTaskState()
        }
        pendingBindSessionRef.current = null
      }
      prevSessionRef.current = current
    }
    // hardReset & resetAllTaskState are stable useCallbacks (empty deps).
  }, [options.sessionId, hardReset, resetAllTaskState])

  const handleEvent = useCallback((data: ServerMessage) => {
    // Session filter: one WS connection serves both chat surfaces; each
    // machine only processes events belonging to ITS session. Events without
    // a sessionId (legacy variants) always pass; session_created/switched are
    // exempt — they are control-plane events whose sessionId names the NEW
    // session to switch TO, i.e. the whole point is that it differs.
    const boundSession = pendingBindSessionRef.current || optionsRef.current.sessionId
    const eventSession = (data as { sessionId?: string }).sessionId
    if (
      boundSession && eventSession && eventSession !== boundSession &&
      data.type !== "session_created" && data.type !== "session_switched"
    ) return
    if (cancelRequestedRef.current && isCancelledIgnoredEvent(data.type)) return

    recordWatchdogEvent(isWatchdogProgressEvent(data))

    switch (data.type) {
      case "ContextCompacting":
        optionsRef.current.onContextCompacting?.(data.sessionId)
        break

      case "ContextCompacted":
        if (data.summarizedMessages > 0 && data.tokenUsage) {
          // Prefer the post-compact estimate so the meter refreshes without
          // waiting for the next chat turn (and without flashing pending).
          optionsRef.current.onTokenUsage?.(data.tokenUsage, data.sessionId)
        }
        if (data.failed !== undefined) {
          optionsRef.current.onContextCompacted?.(
            data.summarizedMessages,
            data.sessionId,
            data.failed,
          )
        } else {
          optionsRef.current.onContextCompacted?.(
            data.summarizedMessages,
            data.sessionId,
          )
        }
        break

      case "ContextUsage":
        if (data.tokenUsage) optionsRef.current.onTokenUsage?.(data.tokenUsage, data.sessionId)
        break

      case "Thinking":
        markStreamStart()
        hadLiveDeltaSinceRestoreRef.current = true
        accRef.current.thinking += data.content || ""
        scheduleFlush()
        break

      case "Content":
        markStreamStart()
        hadLiveDeltaSinceRestoreRef.current = true
        accRef.current.content += data.content || ""
        scheduleFlush()
        break

      case "ToolCallStart": {
        markStreamStart()
        hadLiveDeltaSinceRestoreRef.current = true
        roundHadToolCallRef.current = true
        const toolRound = data.round ?? currentRoundRef.current
        if (toolRound > currentRoundRef.current) {
          currentRoundRef.current = toolRound
          setCurrentRound(toolRound)
        }
        const nextCalls = appendToolCallStart(
          accRef.current.toolCalls,
          data.tool,
          data.arguments,
          toolRound,
          data.callId,
          data.startedAtMs,
        )
        toolCallsDirtyRef.current = false
        accRef.current.toolCalls = nextCalls
        setStreamingToolCalls(nextCalls)
        break
      }

      case "ToolOutputDelta": {
        hadLiveDeltaSinceRestoreRef.current = true
        const updated = appendToolOutputDelta(
          accRef.current.toolCalls,
          data.callId,
          data.tool,
          data.stream,
          data.chunk,
          data.round,
        )
        if (updated) {
          accRef.current.toolCalls = updated
          toolCallsDirtyRef.current = true
          scheduleFlush()
        }
        break
      }

      case "ToolCallEnd": {
        hadLiveDeltaSinceRestoreRef.current = true
        roundHadToolCallRef.current = true
        const updated = applyToolCallEnd(
          accRef.current.toolCalls,
          data.tool,
          data.result,
          data.success,
          data.round,
          data.callId,
          data.durationMs,
        )
        if (updated) {
          toolCallsDirtyRef.current = false
          accRef.current.toolCalls = updated
          setStreamingToolCalls(updated)
        }
        break
      }

      case "IntermediateEnd":
      case "intermediate_end": {
        hadLiveDeltaSinceRestoreRef.current = true
        if (data.transient) {
          // Transient forced-retry boundary: discard buffered bare-promise prose
          // so it does not appear in roundContents or the restored assistant bubble.
          // If tools already ran in this round (forced tool-phase summary), keep
          // the round's thinking visible live to match persisted final_msg.thinking.
          accRef.current.content = ""
          if (!roundHadToolCallRef.current) {
            accRef.current.thinking =
              restoredThinkingFloorRef.current > 0
                ? accRef.current.thinking.slice(0, restoredThinkingFloorRef.current)
                : ""
          }
          flushNow(epochRef.current)
          break
        }
        roundHadToolCallRef.current = false
        restoredThinkingFloorRef.current = 0
        if (accRef.current.content) {
          roundContentsAccRef.current[currentRoundRef.current] = accRef.current.content
        }
        if (accRef.current.thinking) {
          thinkingAccRef.current += accRef.current.thinking
          roundThinkingAccRef.current[currentRoundRef.current] = accRef.current.thinking
        }
        // Next round starts with a clean slate for content/thinking; the
        // live thinking view keeps showing completed rounds via the
        // accumulator (see liveThinking).
        accRef.current.content = ""
        accRef.current.thinking = ""
        currentRoundRef.current += 1
        setCurrentRound(currentRoundRef.current)
        setRoundContents({ ...roundContentsAccRef.current })
        setStreamingRoundThinking({ ...roundThinkingAccRef.current })
        flushNow(epochRef.current)
        break
      }

      case "end": {
        stopWatchdog()
        cancelRequestedRef.current = false
        const endUsage = extractPlausibleEndUsage(data.tokenUsage)
        if (endUsage) {
          optionsRef.current.onTokenUsage?.(endUsage, data.sessionId)
        }
        const result = buildStreamEndResult({
          data,
          streamingMessageId: streamingMessageIdRef.current,
          content: accRef.current.content,
          thinking: thinkingAccRef.current + accRef.current.thinking,
          toolCalls: accRef.current.toolCalls,
          roundContents: roundContentsAccRef.current,
          roundThinking: roundThinkingAccRef.current,
          systemNotes: systemNotesAccRef.current,
          streamStart: streamStartRef.current,
          interrupted: interruptedRef.current,
        })
        hardReset()
        if (shouldEmitStreamEndResult(result)) {
          optionsRef.current.onEnd(result)
        }
        break
      }

      case "response": {
        // Non-streaming fallback (the streaming call failed — e.g. a context
        // overflow — and the backend answered via process_message_with_backend).
        // The reply is persisted server-side, but the stream machine used to
        // ignore this frame, so it only appeared after a session re-entry.
        stopWatchdog()
        const content = data.content || ""
        const result: StreamEndResult = {
          id: streamingMessageIdRef.current || generateId(),
          content,
          toolCalls: [],
          generationMs: typeof data.processingTimeMs === "number" ? data.processingTimeMs : undefined,
        }
        hardReset()
        if (content) optionsRef.current.onEnd(result)
        break
      }

      case "cancelled":
        // No trailing 'end' is guaranteed on this path — reset here or the
        // composer stays locked and the bubble spins forever. Keep
        // cancelRequestedRef armed so trailing buffered Content/Thinking/Tool
        // frames from the aborted turn cannot resurrect a streaming bubble
        // (re-armed on next beginTurn, restore, auto_continue_start, or switch).
        stopWatchdog()
        cancelRequestedRef.current = true
        clearBulkDeleteConfirm()
        hardReset()
        setBgAutoWakeSuppressed(data.autoWakeSuppressed ?? true)
        optionsRef.current.onCancelled?.()
        break

      case "Error":
        markWatchdogError()
        optionsRef.current.onError?.(data.message || "An error occurred during processing")
        break

      case "Warning":
        optionsRef.current.onWarning?.(data.message || "Warning")
        break

      case "SystemNote":
        // Guard note for the user — carried on the finished message (the
        // callout renders with the final bubble), not streamed as content.
        markStreamStart()
        systemNotesAccRef.current.push(data.note || "")
        break

      case "auto_continue_start":
        if (!isStreamingRef.current || !isAutoContinuingRef.current) {
          beginTurn(generateId())
        }
        cancelRequestedRef.current = false
        isAutoContinuingRef.current = true
        clearDeferredBackgroundTasks()
        setBgAutoWakeSuppressed(false)
        setIsAutoContinuing(true)
        break

      case "stream_resync":
        optionsRef.current.onStreamResync?.()
        break

      default:
        if (!handleTaskControlEvent(data)) {
          optionsRef.current.onRawEvent?.(data)
        }
        break
    }
  }, [beginTurn, hardReset, scheduleFlush, flushNow, stopWatchdog, clearBulkDeleteConfirm, clearDeferredBackgroundTasks, setBgAutoWakeSuppressed, handleTaskControlEvent, recordWatchdogEvent, markWatchdogError])

  // Subscribe for the hook's lifetime; the handler is stable.
  useEffect(() => {
    const unsubscribe = ws.onMessage(handleEvent)
    return () => {
      epochRef.current += 1
      stopWatchdog()
      void unsubscribe()
    }
  }, [handleEvent, stopWatchdog])

  return {
    // state
    isStreaming,
    hasReceivedEvent,
    isStreamingRef,
    interruptedRef,
    streamingMessageId,
    streamingContent,
    streamingThinking,
    streamingToolCalls,
    pendingAuthorizeConfirms: isStreaming ? [] : pendingAuthorizeConfirms,
    // Defer surfacing the bulk-delete confirmation card until the current turn
    // finishes streaming so users never see a premature disabled button while
    // the assistant is still writing its explanation.
    pendingBulkDeleteConfirm: isStreaming ? null : pendingBulkDeleteConfirm,
    roundContents,
    streamingRoundThinking,
    currentRound,
    isAutoContinuing,
    streamStartedAt,
    activeBackgroundTasks,
    deferredBackgroundTaskIds,
    bgAutoWakeSuppressed,
    // actions
    beginTurn,
    markCancelRequested,
    hardReset,
    restore,
    restoreIfBehind,
    dismissAuthorizeConfirm,
    dismissBulkDeleteConfirm,
    stopBackgroundTask,
    syncBackgroundTasks,
    clearDeferredBackgroundTasks,
  }
}
