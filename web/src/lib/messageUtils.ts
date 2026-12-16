/**
 * Message Utilities - Shared logic for message handling
 *
 * This module contains utilities for working with messages,
 * including deduplication and merging of fragmented responses.
 */

import type { Message, ToolCall } from "@/types"
import { normalizeTimestampMs } from "@/lib/utils/format"
import { normalizeContentNodes } from "@/lib/chat/contentProtocol"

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
 * Combine two content strings without duplicating when backend sent the same content twice.
 */
export function dedupeContentConcat(a: string, b: string): string {
  const x = (a || '').trim()
  const y = (b || '').trim()
  if (!y) return a || ''
  if (!x) return b || ''
  if (x === y) return a
  if (x.endsWith(y)) return a
  if (y.startsWith(x)) return b
  if (x.includes(y)) return a
  return `${(a || '').trimEnd()}\n\n${(b || '').trimStart()}`
}

function isBackgroundResultToolCall(tc: ToolCall): boolean {
  const args = tc.arguments as Record<string, unknown> | undefined
  return (
    (typeof tc.id === "string" && tc.id.startsWith("bg_")) ||
    args?.task_action === "result"
  )
}

function startsWithBackgroundResult(msg: Message): boolean {
  return (
    msg.role === "assistant" &&
    Array.isArray(msg.tool_calls) &&
    msg.tool_calls.length > 0 &&
    isBackgroundResultToolCall(msg.tool_calls[0])
  )
}

function hasTerminalMetadata(msg: Message): boolean {
  const raw = msg as Message & { goal_status?: unknown; end_reason?: unknown }
  return Boolean(msg.goalStatus || msg.endReason || raw.goal_status || raw.end_reason)
}

/**
 * Merge fragmented assistant messages for display.
 *
 * Same logic as sessionSlice.mergeAssistantMessages:
 * Reconstruct ONE message per user turn, combining all tool calls across rounds,
 * building round_contents, and using the final content as message content.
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

    // Collect all assistant messages in this turn
    const turnMessages: Message[] = [msg]
    let turnHasCompletedReply =
      !(msg.tool_calls && msg.tool_calls.length > 0) && !!(msg.content && msg.content.trim())
    let turnHasAssembledToolReply =
      !!(msg.tool_calls && msg.tool_calls.length > 0) && !!(msg.content && msg.content.trim())
    let turnHasTerminalStatus = hasTerminalMetadata(msg)
    let j = i + 1
    while (j < messages.length) {
      const nextMsg = messages[j]
      if (nextMsg.role === "tool") { j++; continue }
      if (nextMsg.role !== "assistant") break
      // An auto-continuation starts with a synthetic background-result batch AFTER
      // the prior turn already finished (persisted trailing reply, live-assembled
      // tool+reply bubble starting round 1, or terminal goalStatus/endReason).
      // Mid-turn Path C injections have round >= 2 without a finished prior turn.
      if (startsWithBackgroundResult(nextMsg)) {
        const nextFirstRound = nextMsg.tool_calls![0]?.round ?? 1
        if (
          turnHasCompletedReply ||
          turnHasTerminalStatus ||
          (turnHasAssembledToolReply && nextFirstRound === 1)
        ) {
          break
        }
      }
      turnMessages.push(nextMsg)
      if (
        !(nextMsg.tool_calls && nextMsg.tool_calls.length > 0) &&
        !!(nextMsg.content && nextMsg.content.trim())
      ) {
        turnHasCompletedReply = true
      }
      if (
        !!(nextMsg.tool_calls && nextMsg.tool_calls.length > 0) &&
        !!(nextMsg.content && nextMsg.content.trim())
      ) {
        turnHasAssembledToolReply = true
      }
      if (hasTerminalMetadata(nextMsg)) {
        turnHasTerminalStatus = true
      }
      j++
    }

    const merged: Message = { ...msg, content: '' }
    let allToolCalls: ToolCall[] = []
    let roundContents: Record<number, string> = {}
    let roundThinking: Record<number, string> = {}
    let systemNotes: string[] = []
    const attachmentMap = new Map<string, NonNullable<Message['attachments']>[number]>()
    let roundCounter = 1
    let finalContent = ''
    let thinking: string | undefined
    // Prefer the last fragment that carries system-judged goal status.
    let goalStatus: Message['goalStatus']
    let endReason: Message['endReason']

    // Detect backend storage pattern
    const hasTrailingContentMsg = turnMessages.some(m =>
      !(m.tool_calls && m.tool_calls.length > 0) && !!(m.content && m.content.trim())
    )

    let lastToolCallMsgIndex = -1
    for (let k = turnMessages.length - 1; k >= 0; k--) {
      if (turnMessages[k].tool_calls && turnMessages[k].tool_calls!.length > 0) {
        lastToolCallMsgIndex = k
        break
      }
    }

    for (let k = 0; k < turnMessages.length; k++) {
      const cur = turnMessages[k]
      const hasTools = !!(cur.tool_calls && cur.tool_calls.length > 0)
      const hasContent = !!(cur.content && cur.content.trim())

      if (cur.thinking) {
        // Accumulate thinking across all messages in this turn (interleaved thinking pattern)
        thinking = thinking ? thinking + '\n' + cur.thinking : cur.thinking
      }
      if (cur.round_contents) {
        roundContents = { ...roundContents, ...cur.round_contents }
      }
      if (cur.round_thinking) {
        roundThinking = { ...roundThinking, ...cur.round_thinking }
      }
      {
        const raw = cur as Message & {
          system_notes?: string[]
          goal_status?: Message['goalStatus']
          end_reason?: Message['endReason']
        }
        if (cur.goalStatus || raw.goal_status) {
          goalStatus = cur.goalStatus ?? raw.goal_status
        }
        if (cur.endReason || raw.end_reason) {
          endReason = cur.endReason ?? raw.end_reason
        }
        // Raw API messages carry the backend's snake_case field (Message's
        // other history fields keep snake_case; systemNotes is the camelCase
        // UI field).
        if (raw.system_notes) {
          systemNotes = [...systemNotes, ...raw.system_notes]
        }
        if (Array.isArray(cur.attachments)) {
          for (const att of cur.attachments) {
            if (att && typeof att === 'object' && typeof att.id === 'string') {
              attachmentMap.set(att.id, att)
            }
          }
        }
      }

      if (hasTools) {
        const roundNum = cur.tool_calls![0]?.round ?? roundCounter
        allToolCalls = [...allToolCalls, ...cur.tool_calls!.map(tc => ({ ...tc, round: tc.round ?? roundNum }))]
        roundCounter = roundNum + 1

        if (hasContent) {
          if (hasTrailingContentMsg) {
            roundContents[roundNum] = cur.content!
          } else if (k === lastToolCallMsgIndex) {
            finalContent = cur.content!
          } else {
            roundContents[roundNum] = cur.content!
          }
        }
      } else if (hasContent) {
        finalContent = dedupeContentConcat(finalContent, cur.content!)
      }
    }

    merged.content = finalContent
    merged.thinking = thinking || undefined
    merged.tool_calls = allToolCalls.length > 0 ? allToolCalls : undefined
    merged.round_contents = Object.keys(roundContents).length > 0 ? roundContents : undefined
    merged.round_thinking = Object.keys(roundThinking).length > 0 ? roundThinking : undefined
    merged.systemNotes = systemNotes.length > 0 ? systemNotes : undefined
    merged.goalStatus = goalStatus
    merged.endReason = endReason
    merged.attachments = attachmentMap.size > 0 ? [...attachmentMap.values()] : undefined

    if (merged.content || merged.thinking || merged.tool_calls || merged.attachments) {
      result.push(merged)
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
 * During an idle auto-continuation, preserve the completed assistant reply that
 * preceded it and drop only the in-flight background-continuation fragment
 * (if already recorded in live backend history before its final reply lands).
 */
export function dropInFlightAutoContinue(
  messages: Message[],
  streamingToolCalls?: ToolCall[],
): Message[] {
  if (messages.length === 0) return messages
  const last = messages[messages.length - 1]
  if (!startsWithBackgroundResult(last)) return messages

  const streamingIds = new Set(
    (streamingToolCalls ?? [])
      .map(tc => tc.id)
      .filter((id): id is string => typeof id === "string" && id.length > 0),
  )
  const overlapsStreaming =
    streamingIds.size > 0 &&
    last.tool_calls!.some(tc => Boolean(tc.id) && streamingIds.has(tc.id!))

  if (
    overlapsStreaming ||
    (!last.goalStatus && !last.endReason && !(last.content && last.content.trim()))
  ) {
    return messages.slice(0, -1)
  }
  return messages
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
