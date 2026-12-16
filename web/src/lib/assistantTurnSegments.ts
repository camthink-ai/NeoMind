/**
 * Segment-level helpers for reconstructing one unified assistant turn across
 * tool rounds and idle background-task auto-continuations.
 */

import type { Message, ToolCall } from "@/types"

/**
 * Combine two content strings without duplicating when backend sent the same content twice.
 */
export function dedupeContentConcat(a: string, b: string): string {
  const x = (a || "").trim()
  const y = (b || "").trim()
  if (!y) return a || ""
  if (!x) return b || ""
  if (x === y) return a
  const SHORT_GUARD = 12
  if (y.length >= SHORT_GUARD && (x.endsWith(y) || x.includes(y))) return a
  if (x.length >= SHORT_GUARD && y.startsWith(x)) return b
  return `${(a || "").trimEnd()}\n\n${(b || "").trimStart()}`
}

export function isBackgroundResultToolCall(tc: ToolCall): boolean {
  const args = tc.arguments as Record<string, unknown> | undefined
  return (
    (typeof tc.id === "string" && tc.id.startsWith("bg_")) ||
    args?.task_action === "result"
  )
}

export function startsWithBackgroundResult(msg: Message): boolean {
  return (
    msg.role === "assistant" &&
    Array.isArray(msg.tool_calls) &&
    msg.tool_calls.length > 0 &&
    isBackgroundResultToolCall(msg.tool_calls[0])
  )
}

export function hasTerminalMetadata(msg: Message): boolean {
  const raw = msg as Message & { goal_status?: unknown; end_reason?: unknown }
  return Boolean(msg.goalStatus || msg.endReason || raw.goal_status || raw.end_reason)
}

function getRawToolCallsMaxRound(toolCalls: ToolCall[], fallbackRound: number): number {
  let maxRound = fallbackRound
  for (const tc of toolCalls) {
    if (typeof tc.round === "number" && tc.round > maxRound) {
      maxRound = tc.round
    }
  }
  return maxRound
}

function mergeAttachmentIntoMap(
  map: Map<string, NonNullable<Message["attachments"]>[number]>,
  att: NonNullable<Message["attachments"]>[number],
): void {
  const existing = map.get(att.id)
  if (
    existing &&
    existing.kind === "file" &&
    existing.action === "created" &&
    att.kind === "file" &&
    att.action === "updated"
  ) {
    map.set(att.id, { ...att, action: "created" })
    return
  }
  map.set(att.id, att)
}

/**
 * Partition a consecutive run of assistant messages (between non-assistant
 * user/system turns) into logical response segments. A new segment starts only
 * when an idle auto-continuation begins with a `bg_*` result AFTER the
 * preceding segment already finished (trailing reply, terminal metadata, or a
 * live-assembled tool+reply bubble with incoming `round === 1`). Mid-turn
 * Path C injections stay inside the same segment.
 */
export function splitAssistantSegments(turnMessages: Message[]): Message[][] {
  if (turnMessages.length === 0) return []
  const segments: Message[][] = []
  let current: Message[] = [turnMessages[0]]
  let segHasCompletedReply =
    !(turnMessages[0].tool_calls && turnMessages[0].tool_calls.length > 0) &&
    !!(turnMessages[0].content && turnMessages[0].content.trim())
  let segHasAnyToolCall = !!(turnMessages[0].tool_calls && turnMessages[0].tool_calls.length > 0)
  let segHasAssembledToolReply =
    segHasAnyToolCall &&
    !!(turnMessages[0].content && turnMessages[0].content.trim())
  let segHasTerminalStatus = hasTerminalMetadata(turnMessages[0])

  for (let i = 1; i < turnMessages.length; i++) {
    const nextMsg = turnMessages[i]
    if (startsWithBackgroundResult(nextMsg)) {
      const nextFirstRound = nextMsg.tool_calls![0]?.round ?? 1
      if (
        segHasCompletedReply ||
        segHasTerminalStatus ||
        (nextFirstRound === 1 && (segHasAssembledToolReply || segHasAnyToolCall))
      ) {
        segments.push(current)
        current = [nextMsg]
        segHasCompletedReply = false
        segHasAnyToolCall = !!(nextMsg.tool_calls && nextMsg.tool_calls.length > 0)
        segHasAssembledToolReply = segHasAnyToolCall && !!(nextMsg.content && nextMsg.content.trim())
        segHasTerminalStatus = hasTerminalMetadata(nextMsg)
        continue
      }
    }

    current.push(nextMsg)
    if (
      !(nextMsg.tool_calls && nextMsg.tool_calls.length > 0) &&
      !!(nextMsg.content && nextMsg.content.trim())
    ) {
      segHasCompletedReply = true
    }
    if (nextMsg.tool_calls && nextMsg.tool_calls.length > 0) {
      segHasAnyToolCall = true
      if (nextMsg.content && nextMsg.content.trim()) {
        segHasAssembledToolReply = true
      }
    }
    if (hasTerminalMetadata(nextMsg)) {
      segHasTerminalStatus = true
    }
  }

  segments.push(current)
  return segments
}

export interface FoldedSegment {
  merged: Message
  toolCalls: ToolCall[]
  roundContents: Record<number, string>
  roundThinking: Record<number, string>
  finalContent: string
  thinking?: string
  systemNotes: string[]
  attachments: NonNullable<Message["attachments"]>
  goalStatus?: Message["goalStatus"]
  endReason?: Message["endReason"]
  latestTimestamp?: number
  generationMs?: number
  hasCompletedReply: boolean
  hasTerminalStatus: boolean
}

export function foldSingleSegment(segment: Message[]): FoldedSegment {
  const first = segment[0]
  const merged: Message = { ...first, content: "" }
  let allToolCalls: ToolCall[] = []
  let roundContents: Record<number, string> = {}
  let roundThinking: Record<number, string> = {}
  let systemNotes: string[] = []
  const attachmentMap = new Map<string, NonNullable<Message["attachments"]>[number]>()
  let roundCounter = 1
  let finalContent = ""
  let thinking: string | undefined
  let goalStatus: Message["goalStatus"]
  let endReason: Message["endReason"]
  let latestTimestamp = typeof first.timestamp === "number" ? first.timestamp : undefined
  let generationMsSum = 0
  let hasGenerationMs = false

  const hasTrailingContentMsg = segment.some(
    (m) => !(m.tool_calls && m.tool_calls.length > 0) && !!(m.content && m.content.trim()),
  )

  let lastToolCallMsgIndex = -1
  for (let k = segment.length - 1; k >= 0; k--) {
    if (segment[k].tool_calls && segment[k].tool_calls!.length > 0) {
      lastToolCallMsgIndex = k
      break
    }
  }

  for (let k = 0; k < segment.length; k++) {
    const cur = segment[k]
    const hasTools = !!(cur.tool_calls && cur.tool_calls.length > 0)
    const hasContent = !!(cur.content && cur.content.trim())

    if (typeof cur.timestamp === "number") {
      latestTimestamp =
        latestTimestamp != null ? Math.max(latestTimestamp, cur.timestamp) : cur.timestamp
    }
    if (typeof cur.generationMs === "number" && cur.generationMs > 0) {
      generationMsSum += cur.generationMs
      hasGenerationMs = true
    }

    if (cur.thinking) {
      thinking = thinking ? `${thinking}\n${cur.thinking}` : cur.thinking
    }
    if (cur.round_contents) {
      roundContents = { ...roundContents, ...cur.round_contents }
    }
    if (cur.round_thinking) {
      roundThinking = { ...roundThinking, ...cur.round_thinking }
    }

    const raw = cur as Message & {
      system_notes?: string[]
      goal_status?: Message["goalStatus"]
      end_reason?: Message["endReason"]
    }
    if (cur.goalStatus || raw.goal_status) {
      goalStatus = cur.goalStatus ?? raw.goal_status
    }
    if (cur.endReason || raw.end_reason) {
      endReason = cur.endReason ?? raw.end_reason
    }
    if (raw.system_notes) {
      systemNotes = [...systemNotes, ...raw.system_notes]
    }
    if (cur.systemNotes) {
      systemNotes = [...systemNotes, ...cur.systemNotes]
    }
    if (Array.isArray(cur.attachments)) {
      for (const att of cur.attachments) {
        if (att && typeof att === "object" && typeof att.id === "string") {
          mergeAttachmentIntoMap(attachmentMap, att)
        }
      }
    }

    if (hasTools) {
      const roundNum = cur.tool_calls![0]?.round ?? roundCounter
      const maxRound = getRawToolCallsMaxRound(cur.tool_calls!, roundNum)
      allToolCalls = [
        ...allToolCalls,
        ...cur.tool_calls!.map((tc) => ({ ...tc, round: tc.round ?? roundNum })),
      ]
      roundCounter = maxRound + 1

      if (hasContent) {
        if (hasTrailingContentMsg) {
          const targetRound =
            cur.round_contents || Boolean(roundContents[roundNum]?.trim())
              ? maxRound + 1
              : roundNum
          roundContents[targetRound] = cur.content!
          roundCounter = Math.max(roundCounter, targetRound + 1)
        } else if (k === lastToolCallMsgIndex) {
          finalContent = cur.content!
        } else {
          const targetRound =
            cur.round_contents || Boolean(roundContents[roundNum]?.trim())
              ? maxRound + 1
              : roundNum
          roundContents[targetRound] = cur.content!
          roundCounter = Math.max(roundCounter, targetRound + 1)
        }
      }
    } else if (hasContent) {
      finalContent = dedupeContentConcat(finalContent, cur.content!)
    }
  }

  const dedupedNotes = Array.from(new Set(systemNotes.filter((n) => n.trim().length > 0)))
  const attachments = [...attachmentMap.values()]

  merged.content = finalContent
  merged.thinking = thinking || undefined
  merged.tool_calls = allToolCalls.length > 0 ? allToolCalls : undefined
  merged.round_contents = Object.keys(roundContents).length > 0 ? roundContents : undefined
  merged.round_thinking = Object.keys(roundThinking).length > 0 ? roundThinking : undefined
  merged.systemNotes = dedupedNotes.length > 0 ? dedupedNotes : undefined
  merged.goalStatus = goalStatus
  merged.endReason = endReason
  merged.attachments = attachments.length > 0 ? attachments : undefined
  if (latestTimestamp != null) merged.timestamp = latestTimestamp
  if (hasGenerationMs) merged.generationMs = generationMsSum

  return {
    merged,
    toolCalls: allToolCalls,
    roundContents,
    roundThinking,
    finalContent,
    thinking,
    systemNotes: dedupedNotes,
    attachments,
    goalStatus,
    endReason,
    latestTimestamp,
    generationMs: hasGenerationMs ? generationMsSum : undefined,
    hasCompletedReply: hasTrailingContentMsg || finalContent.trim().length > 0,
    hasTerminalStatus: Boolean(goalStatus || endReason),
  }
}

function getLocalRounds(seg: FoldedSegment): number[] {
  const nums: number[] = []
  for (const tc of seg.toolCalls) {
    nums.push(tc.round ?? 1)
  }
  for (const r of Object.keys(seg.roundContents)) {
    const n = Number(r)
    if (Number.isFinite(n)) nums.push(n)
  }
  for (const r of Object.keys(seg.roundThinking)) {
    const n = Number(r)
    if (Number.isFinite(n)) nums.push(n)
  }
  return nums
}

export function combineFoldedSegments(segments: FoldedSegment[]): Message {
  if (segments.length === 1) {
    return segments[0].merged
  }

  let finalSegmentIdx = segments.length - 1
  for (let i = segments.length - 1; i >= 0; i--) {
    if (segments[i].finalContent.trim()) {
      finalSegmentIdx = i
      break
    }
  }

  const base = segments[0].merged
  let roundOffset = 0
  const allToolCalls: ToolCall[] = []
  const unifiedRoundContents: Record<number, string> = {}
  const unifiedRoundThinking: Record<number, string> = {}
  const thinkingParts: string[] = []
  const systemNotesSet = new Set<string>()
  const attachmentMap = new Map<string, NonNullable<Message["attachments"]>[number]>()
  let totalGenerationMs = 0
  let hasGenerationMs = false
  let latestTimestamp = segments[0].latestTimestamp
  let finalContent = ""
  let goalStatus: Message["goalStatus"]
  let endReason: Message["endReason"]

  for (let idx = 0; idx < segments.length; idx++) {
    const seg = segments[idx]
    const localRounds = getLocalRounds(seg)
    const localMin = localRounds.length > 0 ? Math.min(...localRounds) : 1
    let maxGlobalForSeg = roundOffset

    if (seg.thinking?.trim()) {
      thinkingParts.push(seg.thinking.trim())
      if (Object.keys(seg.roundThinking).length === 0) {
        const targetRound = roundOffset + localMin
        unifiedRoundThinking[targetRound] = seg.thinking
        maxGlobalForSeg = Math.max(maxGlobalForSeg, targetRound)
      }
    }

    for (const tc of seg.toolCalls) {
      const shiftedRound = roundOffset + (tc.round ?? 1)
      allToolCalls.push({ ...tc, round: shiftedRound })
      maxGlobalForSeg = Math.max(maxGlobalForSeg, shiftedRound)
    }

    for (const [k, text] of Object.entries(seg.roundContents)) {
      const r = Number(k)
      if (!Number.isFinite(r)) continue
      const shiftedRound = roundOffset + r
      unifiedRoundContents[shiftedRound] = text
      maxGlobalForSeg = Math.max(maxGlobalForSeg, shiftedRound)
    }

    for (const [k, text] of Object.entries(seg.roundThinking)) {
      const r = Number(k)
      if (!Number.isFinite(r)) continue
      const shiftedRound = roundOffset + r
      unifiedRoundThinking[shiftedRound] = text
      maxGlobalForSeg = Math.max(maxGlobalForSeg, shiftedRound)
    }

    roundOffset = Math.max(roundOffset, maxGlobalForSeg)

    if (idx !== finalSegmentIdx && seg.finalContent.trim()) {
      roundOffset += 1
      unifiedRoundContents[roundOffset] = seg.finalContent
    } else if (idx === finalSegmentIdx) {
      finalContent = seg.finalContent
    }

    for (const note of seg.systemNotes) {
      systemNotesSet.add(note)
    }
    for (const att of seg.attachments) {
      mergeAttachmentIntoMap(attachmentMap, att)
    }
    if (seg.hasTerminalStatus || seg.finalContent.trim().length > 0) {
      goalStatus = seg.goalStatus
      endReason = seg.endReason
    }
    if (typeof seg.latestTimestamp === "number") {
      latestTimestamp =
        latestTimestamp != null ? Math.max(latestTimestamp, seg.latestTimestamp) : seg.latestTimestamp
    }
    if (typeof seg.generationMs === "number" && seg.generationMs > 0) {
      totalGenerationMs += seg.generationMs
      hasGenerationMs = true
    }
  }

  const dedupedNotes = [...systemNotesSet]
  const attachments = [...attachmentMap.values()]

  const unified: Message = {
    ...base,
    content: finalContent,
    thinking: thinkingParts.length > 0 ? thinkingParts.join("\n") : undefined,
    tool_calls: allToolCalls.length > 0 ? allToolCalls : undefined,
    round_contents: Object.keys(unifiedRoundContents).length > 0 ? unifiedRoundContents : undefined,
    round_thinking: Object.keys(unifiedRoundThinking).length > 0 ? unifiedRoundThinking : undefined,
    systemNotes: dedupedNotes.length > 0 ? dedupedNotes : undefined,
    goalStatus,
    endReason,
    attachments: attachments.length > 0 ? attachments : undefined,
  }
  if (latestTimestamp != null) unified.timestamp = latestTimestamp
  if (hasGenerationMs) unified.generationMs = totalGenerationMs
  return unified
}
