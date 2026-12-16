/**
 * Message Utilities - Shared logic for message handling
 *
 * This module contains utilities for working with messages,
 * including deduplication and merging of fragmented responses.
 */

import type { Message, ToolCall } from "@/types"
import { normalizeTimestampMs } from "@/lib/utils/format"
import { normalizeContentNodes } from "@/lib/chat/contentProtocol"
import {
  combineFoldedSegments,
  dedupeContentConcat,
  foldSingleSegment,
  hasTerminalMetadata,
  isBackgroundResultToolCall,
  splitAssistantSegments,
  startsWithBackgroundResult,
} from "@/lib/assistantTurnSegments"

export { dedupeContentConcat }

/**
 * Normalize a history batch to the store's canonical ms timestamps.
 *
 * Server history carries Unix SECONDS (AgentMessage.timestamp =
 * chrono::Utc::now().timestamp()); locally created messages carry ms.
 * Display helpers tolerate both, but arithmetic on message.timestamp does
 * not — `Date.now() - serverSecondsTs` produced a 497,289-hour generation
 * time (2026-10-15). Every history ingest path funnels through
 * mergeMessagesForDisplay, so normalizing here canonicalizes the store.
 */
function normalizeTimestamps(messages: Message[]): Message[] {
  return messages.map(m => {
    if (typeof m.timestamp !== 'number') return m
    const ms = normalizeTimestampMs(m.timestamp)
    // Already-ms timestamps (and unparseables) keep their value.
    return ms != null && ms !== m.timestamp ? { ...m, timestamp: ms } : m
  })
}

/**
 * Merge fragmented assistant messages for display.
 *
 * Reconstructs ONE unified assistant message per user turn across all tool
 * rounds AND any idle auto-continuations that resumed the same user turn.
 */
export function mergeMessagesForDisplay(rawMessages: Message[]): Message[] {
  const messages = normalizeTimestamps(rawMessages)
  const result: Message[] = []

  for (let i = 0; i < messages.length; i++) {
    const msg = messages[i]

    // Skip tool messages (internal use)
    if (msg.role === "tool") continue

    // User / system: keep as-is, but normalize contentNodes aliases so
    // history reload (camelCase wire or snake_case leftovers) redraws chips.
    if (msg.role !== "assistant") {
      const nodes =
        normalizeContentNodes(msg.contentNodes) ??
        normalizeContentNodes((msg as { content_nodes?: unknown }).content_nodes)
      result.push(nodes ? { ...msg, contentNodes: nodes } : msg)
      continue
    }

    // Collect all consecutive assistant messages belonging to the same logical turn.
    // Do NOT absorb a standalone non-tool assistant message (e.g. cancelled/error
    // notice or separate follow-up) after a message that already ended.
    const turnMessages: Message[] = [msg]
    let j = i + 1
    while (j < messages.length) {
      const nextMsg = messages[j]
      if (nextMsg.role === "tool") { j++; continue }
      if (nextMsg.role !== "assistant") break
      const prevAssistant = turnMessages[turnMessages.length - 1]
      const nextIsStandaloneNoTool =
        !(nextMsg.tool_calls && nextMsg.tool_calls.length > 0) &&
        !startsWithBackgroundResult(nextMsg)
      if (nextIsStandaloneNoTool && hasTerminalMetadata(prevAssistant)) {
        break
      }
      turnMessages.push(nextMsg)
      j++
    }

    const foldedSegments = splitAssistantSegments(turnMessages).map(foldSingleSegment)
    const unified = combineFoldedSegments(foldedSegments)

    if (unified.content || unified.thinking || unified.tool_calls || unified.attachments) {
      result.push(unified)
    }

    i = j - 1
  }

  return result
}

/**
 * Drop the in-flight turn's messages: everything AFTER the last user
 * message. While a turn is streaming (fresh or restored-after-reentry),
 * the history endpoint serves the LIVE agent history — the running turn's
 * fragments are already in it and would double-render next to the
 * streaming bubble (the "extra Thinking process" live-test report). The
 * streaming bubble owns the in-flight turn's display; the completed turn
 * replaces it on end/reload.
 */
export function dropInFlightTurn(messages: Message[]): Message[] {
  let lastUser = -1
  for (let i = messages.length - 1; i >= 0; i--) {
    if (messages[i].role === "user") {
      lastUser = i
      break
    }
  }
  if (lastUser === -1) return messages
  return messages.slice(0, lastUser + 1)
}

/**
 * Strip only an in-flight trailing `bg_*` auto-continuation segment from raw
 * (or multi-message) history while keeping all completed phases of the turn
 * intact so they stay rendered in the single unified assistant bubble.
 */
export function stripInFlightAutoContinueRaw(
  rawMessages: Message[],
  streamingToolCalls?: ToolCall[],
): Message[] {
  if (rawMessages.length === 0) return rawMessages

  let lastNonAssistant = -1
  for (let i = rawMessages.length - 1; i >= 0; i--) {
    const r = rawMessages[i].role
    if (r !== "assistant" && r !== "tool") {
      lastNonAssistant = i
      break
    }
  }

  const prefix = rawMessages.slice(0, lastNonAssistant + 1)
  const tail = rawMessages.slice(lastNonAssistant + 1)
  const assistantOnly = tail.filter((m) => m.role === "assistant")
  if (assistantOnly.length === 0) return rawMessages

  const segments = splitAssistantSegments(assistantOnly)
  const lastSeg = segments[segments.length - 1]
  if (!startsWithBackgroundResult(lastSeg[0])) {
    return rawMessages
  }

  const streamingIds = new Set(
    (streamingToolCalls ?? [])
      .map((tc) => tc.id)
      .filter((id): id is string => typeof id === "string" && id.length > 0),
  )
  const overlapsStreaming =
    streamingIds.size > 0 &&
    lastSeg.some((m) => (m.tool_calls ?? []).some((tc) => Boolean(tc.id) && streamingIds.has(tc.id!)))

  const foldedLast = foldSingleSegment(lastSeg)
  const isUnfinishedLast =
    !foldedLast.hasTerminalStatus && !foldedLast.finalContent.trim()

  const firstSegMsg = lastSeg[0]
  const firstBgRound = firstSegMsg.tool_calls?.[0]?.round ?? 1
  const hasPriorBridgeBeforeBg = Object.entries(firstSegMsg.round_contents ?? {}).some(([k, v]) => {
    const r = Number(k)
    return Number.isFinite(r) && r < firstBgRound && Boolean(v?.trim())
  })
  const hasNonToolPriorContent =
    firstBgRound === 1 &&
    !hasTerminalMetadata(firstSegMsg) &&
    Boolean(firstSegMsg.content?.trim()) &&
    overlapsStreaming
  const carriesPriorNonBgContent =
    lastSeg.length === 1 && (hasPriorBridgeBeforeBg || hasNonToolPriorContent)

  const lastSegBgIds = lastSeg
    .flatMap((m) => m.tool_calls ?? [])
    .filter(isBackgroundResultToolCall)
    .map((tc) => tc.id)
    .filter((id): id is string => typeof id === "string" && id.length > 0)
  const hasDisjointStreamingBgIds =
    streamingIds.size > 0 && lastSegBgIds.length > 0 && !overlapsStreaming

  if (!carriesPriorNonBgContent && (overlapsStreaming || (isUnfinishedLast && !hasDisjointStreamingBgIds))) {
    const keptAssistantMsgs = segments.slice(0, -1).flat()
    return [...prefix, ...keptAssistantMsgs]
  }
  return rawMessages
}

/**
 * During an idle auto-continuation, preserve the completed assistant reply that
 * preceded it and drop only the in-flight background-continuation fragment
 * (if already recorded in live backend history before its final reply lands).
 */
export function dropInFlightAutoContinue(
  messages: Message[],
  streamingToolCalls?: ToolCall[],
): Message[] {
  return stripInFlightAutoContinueRaw(messages, streamingToolCalls)
}

/**
 * Combine an already-completed prior assistant phase (possibly spanning
 * multiple previous phases) with the currently streaming auto-continuation
 * bubble into ONE unified assistant Message with monotonic round indices and
 * the original React `id`. Also handles the reconnect edge case where the
 * store's pre-merged turn already absorbed an in-flight `bg_*` suffix from
 * live `/history`.
 */
export function mergePriorTurnWithStreaming(
  priorTurn: Message,
  streamingMsg: Message,
  streamingCurrentRound: number,
): { message: Message; activeRound: number } {
  const streamingIds = new Set(
    (streamingMsg.tool_calls ?? [])
      .map((tc) => tc.id)
      .filter((id): id is string => typeof id === "string" && id.length > 0),
  )

  let priorTools = [...(priorTurn.tool_calls ?? [])]
  let priorRoundContents: Record<number, string> = { ...(priorTurn.round_contents ?? {}) }
  let priorRoundThinking: Record<number, string> = { ...(priorTurn.round_thinking ?? {}) }
  const priorHadRoundThinking = Object.keys(priorRoundThinking).length > 0
  let priorBridgeContent = priorTurn.content || ""
  let didTrimTail = false

  // If `sessionSlice` pre-merged live `/history` while auto-continue was in flight,
  // `priorTurn` already contains the incoming `bg_*` segment at `round >= cutRound`.
  // Trim that overlapping tail so `streamingMsg` stays the single live owner.
  if (priorTools.length > 0) {
    let cutIdx = -1
    if (streamingIds.size > 0) {
      cutIdx = priorTools.findIndex((tc) => Boolean(tc.id) && streamingIds.has(tc.id!))
    } else if (!hasTerminalMetadata(priorTurn)) {
      for (let idx = priorTools.length - 1; idx >= 0; idx--) {
        if (isBackgroundResultToolCall(priorTools[idx])) {
          const candRound = priorTools[idx].round ?? 1
          const hasTrailingToolsAfterCand = priorTools.slice(idx + 1).some((tc) => (tc.round ?? 1) > candRound)
          const hasBridgeDirectlyBeforeCand =
            Boolean(priorRoundContents[candRound - 1]?.trim()) &&
            !priorTools.some((tc) => (tc.round ?? 1) === candRound - 1)
          const candAlreadyProducedReply =
            hasBridgeDirectlyBeforeCand && Boolean(priorTurn.content?.trim())
          if (!hasTrailingToolsAfterCand && !priorRoundContents[candRound]?.trim() && !candAlreadyProducedReply) {
            cutIdx = idx
          }
          break
        }
      }
    }

    if (cutIdx !== -1) {
      didTrimTail = true
      const cutRound = priorTools[cutIdx].round ?? 1
      const hadToolsStrictlyAfterCut = priorTools.some((tc) => (tc.round ?? 1) > cutRound)
      priorTools = priorTools.filter((tc) => (tc.round ?? 1) < cutRound)
      const trimmedContents: Record<number, string> = {}
      for (const [k, text] of Object.entries(priorRoundContents)) {
        const r = Number(k)
        if (Number.isFinite(r) && r < cutRound) trimmedContents[r] = text
      }
      const trimmedThinking: Record<number, string> = {}
      for (const [k, text] of Object.entries(priorRoundThinking)) {
        const r = Number(k)
        if (Number.isFinite(r) && r < cutRound) trimmedThinking[r] = text
      }
      const hadBridgeBeforeCut =
        Boolean(trimmedContents[cutRound - 1]?.trim()) &&
        !priorTools.some((tc) => (tc.round ?? 1) === cutRound - 1)
      const cleanedBridge = cleanToolCallJson(priorBridgeContent).trim()
      const cleanedStreamContent = cleanToolCallJson(streamingMsg.content || "").trim()
      const streamRoundTextDup =
        Boolean(cleanedBridge) &&
        (cleanedBridge === cleanedStreamContent ||
          (cleanedStreamContent.length > 0 &&
            (cleanedBridge.startsWith(cleanedStreamContent) ||
              cleanedStreamContent.startsWith(cleanedBridge))) ||
          Object.values(streamingMsg.round_contents ?? {}).some((v) => {
            const cv = cleanToolCallJson(v).trim()
            return (
              cv === cleanedBridge ||
              (cv.length > 0 && (cleanedBridge.startsWith(cv) || cv.startsWith(cleanedBridge)))
            )
          }))
      if (hadBridgeBeforeCut || streamRoundTextDup || hadToolsStrictlyAfterCut) {
        priorBridgeContent = ""
      }
      priorRoundContents = trimmedContents
      priorRoundThinking = trimmedThinking
    }
  }

  let priorMaxRound = 0
  for (const tc of priorTools) {
    priorMaxRound = Math.max(priorMaxRound, tc.round ?? 1)
  }
  for (const k of Object.keys(priorRoundContents)) {
    const r = Number(k)
    if (Number.isFinite(r)) priorMaxRound = Math.max(priorMaxRound, r)
  }
  for (const k of Object.keys(priorRoundThinking)) {
    const r = Number(k)
    if (Number.isFinite(r)) priorMaxRound = Math.max(priorMaxRound, r)
  }

  if (
    !priorHadRoundThinking &&
    priorTurn.thinking?.trim() &&
    Object.keys(priorRoundThinking).length === 0
  ) {
    const priorFirstRound =
      priorTools.length > 0 ? Math.min(...priorTools.map((tc) => tc.round ?? 1)) : 1
    priorRoundThinking[priorFirstRound] = priorTurn.thinking
    priorMaxRound = Math.max(priorMaxRound, priorFirstRound)
  }

  let offset = priorMaxRound
  const combinedRoundContents: Record<number, string> = { ...priorRoundContents }
  const streamingHasTools = (streamingMsg.tool_calls?.length ?? 0) > 0
  const willHaveAnyTools = priorTools.length > 0 || streamingHasTools
  let visibleFallbackContent = streamingMsg.content
  if (priorBridgeContent.trim()) {
    if (willHaveAnyTools) {
      offset += 1
      combinedRoundContents[offset] = priorBridgeContent
    } else if (!streamingMsg.content.trim()) {
      visibleFallbackContent = priorBridgeContent
    } else {
      visibleFallbackContent = dedupeContentConcat(priorBridgeContent, streamingMsg.content)
    }
  }

  const combinedRoundThinking: Record<number, string> = { ...priorRoundThinking }
  const streamingRoundThinkingEntries = Object.entries(streamingMsg.round_thinking ?? {})
  for (const [k, text] of streamingRoundThinkingEntries) {
    const r = Number(k)
    if (Number.isFinite(r)) {
      combinedRoundThinking[offset + r] = text
    }
  }
  if (streamingMsg.thinking?.trim() && streamingRoundThinkingEntries.length === 0) {
    const streamFirstRound = streamingHasTools
      ? Math.min(...streamingMsg.tool_calls!.map((tc) => tc.round ?? 1))
      : 1
    combinedRoundThinking[offset + streamFirstRound] = streamingMsg.thinking
  }

  for (const [k, text] of Object.entries(streamingMsg.round_contents ?? {})) {
    const r = Number(k)
    if (Number.isFinite(r)) {
      combinedRoundContents[offset + r] = text
    }
  }

  const shiftedStreamingTools = (streamingMsg.tool_calls ?? []).map((tc) => ({
    ...tc,
    round: offset + (tc.round ?? 1),
  }))
  const combinedTools = [...priorTools, ...shiftedStreamingTools]

  const effectivePriorThinking = didTrimTail
    ? Object.entries(priorRoundThinking)
        .sort(([a], [b]) => Number(a) - Number(b))
        .map(([, v]) => v)
        .join("\n")
    : priorTurn.thinking
  const combinedThinking =
    [effectivePriorThinking, streamingMsg.thinking]
      .filter((t) => Boolean(t?.trim()))
      .join("\n") || undefined

  return {
    message: {
      ...streamingMsg,
      id: priorTurn.id,
      content: visibleFallbackContent,
      thinking: combinedThinking,
      tool_calls: combinedTools.length > 0 ? combinedTools : undefined,
      round_contents:
        Object.keys(combinedRoundContents).length > 0 ? combinedRoundContents : undefined,
      round_thinking:
        Object.keys(combinedRoundThinking).length > 0 ? combinedRoundThinking : undefined,
      systemNotes: priorTurn.systemNotes,
      attachments: priorTurn.attachments,
      timestamp: streamingMsg.timestamp,
    },
    activeRound: offset + streamingCurrentRound,
  }
}

/**
 * Check if a message is a partial stream message.
 * Partial messages should not be displayed in the message list.
 */
export function isPartialMessage(message: Message): boolean {
  return message.isPartial === true
}

/**
 * Filter out partial messages from a message list.
 */
export function filterPartialMessages(messages: Message[]): Message[] {
  return messages.filter(msg => !isPartialMessage(msg))
}

/**
 * Get a preview of the last assistant message from a session.
 * Used for session list display.
 */
export function getLastAssistantMessage(messages: Message[]): string | null {
  const assistantMessages = messages.filter(m => m.role === "assistant" && !isPartialMessage(m))
  if (assistantMessages.length === 0) return null

  const lastMsg = assistantMessages[assistantMessages.length - 1]
  if (lastMsg.content) {
    // Return first 100 chars
    return lastMsg.content.slice(0, 100) + (lastMsg.content.length > 100 ? "..." : "")
  }
  return null
}

/**
 * Remove embedded tool call JSON from content text.
 * Some models output tool call JSON in the content field (e.g. `[{"name":"device","arguments":...}]`)
 * wrapped in markdown code blocks or bare. This strips them for clean display.
 */
export function cleanToolCallJson(content: string): string {
  if (!content) return content

  let cleaned = content

  // Remove ```json ... ``` blocks containing tool call JSON.
  // Requires "arguments" as well as "name": a fenced DATA array (a device
  // list quoted as ```json [{"id","name","online"}] ```) carries name
  // fields but no arguments, and the old name-only pattern deleted the
  // whole block from the reply (mirror of the backend cleanup fix).
  cleaned = cleaned.replace(/```(?:json)?\s*\n?\s*(\[\s*\{[\s\S]*?"name"\s*:[\s\S]*?"arguments"\s*:[\s\S]*?\}\s*\])\s*\n?\s*```/g, '')

  // Remove bare JSON arrays that look like tool calls: [{"name":"...", ...}]
  cleaned = cleaned.replace(/\[\s*\{\s*"name"\s*:\s*"[^"]*"\s*,\s*"arguments"\s*:\s*\{[^}]*\}\s*\}\s*\]/g, '')

  // Remove markdown-wrapped single object tool calls
  cleaned = cleaned.replace(/```(?:json)?\s*\n?\s*(\{\s*"name"\s*:\s*"[^"]*"\s*,\s*"arguments"\s*:[\s\S]*?\})\s*\n?\s*```/g, '')

  // Remove bare JSON objects that look like tool calls: {"name":"...", "arguments":{...}}
  cleaned = cleaned.replace(/\{\s*"name"\s*:\s*"[^"]*"\s*,\s*"arguments"\s*:\s*\{[^}]*\}\s*\}/g, '')

  // Clean up empty lines left behind
  cleaned = cleaned.replace(/\n{3,}/g, '\n\n').trim()

  return cleaned
}
