import type { Dispatch, MutableRefObject, SetStateAction } from "react"
import { api } from "@/lib/api"
import type { StreamEndResult } from "@/hooks/useChatStream"
import { mergeMessagesForDisplay as mergeAssistantMessages } from "@/lib/messageUtils"
import type { Message } from "@/types"

/**
 * Sync server history into local panel state without replacing client `id` /
 * `generationMs` on already-merged turns so active bubbles keep their React keys.
 */
export function syncPanelHistoryPreservingKeys(
  prev: Message[],
  rawMessages: Message[],
): Message[] {
  const merged = mergeAssistantMessages(rawMessages)
  const prevMerged = mergeAssistantMessages(prev)
  if (merged.length !== prevMerged.length) {
    return merged
  }
  return merged.map((msg, idx) => {
    const existing = prevMerged[idx]
    if (!existing || existing.role !== msg.role) return msg
    // Defense-in-depth: a slightly stale Phase 1 /history response has the same
    // merged turn count as local Phase 1+2 (`merged.length === prevMerged.length`)
    // but fewer accumulated tool calls. Never regress the trailing assistant turn.
    if (
      idx === merged.length - 1 &&
      existing.role === "assistant" &&
      (existing.tool_calls?.length ?? 0) > (msg.tool_calls?.length ?? 0)
    ) {
      return existing
    }
    return {
      ...msg,
      id: existing.id || msg.id,
      generationMs: existing.generationMs ?? msg.generationMs,
    }
  })
}

export function applyPanelStreamEnd(opts: {
  result: StreamEndResult
  panelSessionIdRef: MutableRefObject<string | null>
  historySyncEpochRef: MutableRefObject<number>
  bumpHistorySyncEpoch: () => number
  isStreamingRef: MutableRefObject<boolean>
  sendInProgressRef: MutableRefObject<boolean>
  addPanelMessage: (msg: Message) => void
  setPanelMessages: Dispatch<SetStateAction<Message[]>>
}) {
  const {
    result,
    panelSessionIdRef,
    historySyncEpochRef,
    bumpHistorySyncEpoch,
    isStreamingRef,
    sendInProgressRef,
    addPanelMessage,
    setPanelMessages,
  } = opts
  const sid = panelSessionIdRef.current
  if (!result.interrupted) {
    addPanelMessage({
      id: result.id,
      role: "assistant",
      content: result.content,
      timestamp: Math.floor(Date.now() / 1000),
      thinking: result.thinking,
      tool_calls: result.toolCalls.length > 0 ? result.toolCalls : undefined,
      round_contents: result.roundContents,
      systemNotes: result.systemNotes,
      goalStatus: result.goalStatus,
      endReason: result.endReason,
      round_thinking: result.roundThinking,
      attachments: result.attachments,
      generationMs: result.generationMs,
    })
  }
  if (!sid) return
  const epoch = bumpHistorySyncEpoch()
  api.getSessionHistory(sid, undefined, { skipErrorToast: true }).then((r) => {
    if (
      historySyncEpochRef.current !== epoch ||
      panelSessionIdRef.current !== sid ||
      isStreamingRef.current ||
      sendInProgressRef.current
    ) {
      return
    }
    setPanelMessages((prev) =>
      result.interrupted
        ? mergeAssistantMessages(r.messages || [])
        : syncPanelHistoryPreservingKeys(prev, r.messages || []),
    )
  }).catch(() => {})
}
