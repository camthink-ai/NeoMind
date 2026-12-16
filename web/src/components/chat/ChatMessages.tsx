/**
 * ChatMessages — shared message rendering for the chat page and the global
 * chat panel. One source of truth for the three-layer assistant layout
 * (thinking / tool process / final answer), user bubbles, and the per-message
 * action row (timestamp + copy + scroll-to-bottom).
 *
 * The parent owns the scroll container and the streaming state; this
 * component renders the final messages plus the in-flight synthetic message
 * in the same loop so the streaming→saved transition keeps its React key
 * (no flicker).
 */

import { useEffect, useMemo, useRef, useState, type RefObject } from "react"
import { useTranslation } from "react-i18next"
import { Loader2, Info, Pencil } from "lucide-react"
import type {
  BackgroundTaskInfo,
  ChatAttachment,
  ChatImage,
  ChatReference,
  Message,
  ToolCall,
  UserInfo,
} from "@/types"
import {
  isGoalStatusDebugChromeEnabled,
  shouldShowGoalStatusCallout,
} from "./goalStatusHelpers"
import { cn } from "@/lib/utils"
import { textMini } from "@/design-system/tokens/typography"
import { formatTimestamp, formatElapsedMs } from "@/lib/utils/format"
import { cleanToolCallJson, mergeMessagesForDisplay, dropInFlightTurn, stripInFlightAutoContinueRaw, mergePriorTurnWithStreaming } from "@/lib/messageUtils"
import { contentNodesHaveReferences } from "@/lib/chat/contentProtocol"
import { resolveImageSrc } from "@/lib/imageUtils"
import { isThinkingDuplicate } from "./toolCallUtils"
import { MarkdownMessage } from "./MarkdownMessage"
import { UserMessageContent } from "./UserMessageContent"
import { ThinkingBlock } from "./ThinkingBlock"
import { TurnTimeline } from "./TurnTimeline"
import { CopyMessageButton } from "./CopyMessageButton"
import { MessageAttachments } from "./attachments"
import { GoalStatusCallout } from "./GoalStatusCallout"
import { InlineBackgroundTaskNotice } from "./InlineBackgroundTaskNotice"
import { ZoomableImage } from "@/components/shared/ZoomableImage"

interface ChatMessagesProps {
  /** Raw (filtered) messages — merged here for display. */
  messages: Message[]
  user: UserInfo | null
  // Streaming state — when isStreaming is true a synthetic assistant message
  // is appended to the same render loop.
  isStreaming: boolean
  isAutoContinuing?: boolean
  streamingContent: string
  streamingThinking: string
  /** Completed rounds' thinking, keyed by round number. */
  streamingRoundThinking: Record<number, string>
  streamingToolCalls: ToolCall[]
  roundContents: Record<number, string>
  currentRound: number
  /** Shared turn start timestamp (ms) so ThinkingBlock counters survive remounts. */
  streamStartedAt?: number | null
  /** Id the streaming message will keep once persisted (smooth transition). */
  streamingMessageId?: string | null
  /** Optional local status shown before the first server event arrives. */
  streamingPlaceholder?: string
  endRef?: RefObject<HTMLDivElement>
  /** Older history exists beyond the loaded window — renders the
   *  "load earlier" affordance at the top of the list. */
  hasEarlierHistory?: boolean
  loadingEarlier?: boolean
  onLoadEarlier?: () => void
  /**
   * Fill the composer from a past user message (contentNodes + plain text).
   * Used for “edit again / resend” after history redraws inline chips.
   */
  onReuseUserMessage?: (message: Message) => void
  /**
   * Append an entity reference into the active composer as an inline @-chip
   * (triggered from reply attachment cards/chips or detail dialog).
   */
  onAttachReference?: (ref: ChatReference) => void
  /**
   * Optional desktop in-flow split inspector handler (used on /chat desktop).
   * When omitted (mobile or PanelChatView), clicks open EntityDetailDialog.
   */
  onInspectAttachment?: (attachment: ChatAttachment) => void
  /** Currently inspected attachment ID for subtle active highlighting. */
  activeAttachmentId?: string | null
  /** Session background tasks still running after turn handoff. */
  activeBackgroundTasks?: BackgroundTaskInfo[]
  /** True when user cancelled an active stream and idle auto-wake is paused. */
  bgAutoWakeSuppressed?: boolean
  /** Stop handler for inline background-task notices. */
  onStopBackgroundTask?: (taskId: string) => void
}

/** Image gallery for user messages */
function MessageImages({ images }: { images: ChatImage[] }) {
  const { t } = useTranslation("chat")
  if (!images || images.length === 0) return null

  const resolvedImages = images
    .map((img) => {
      const raw = typeof img?.data === "string" ? img.data : ""
      if (!raw) return ""
      return resolveImageSrc(raw) ?? ""
    })
    .filter((src) => src.length > 0)

  if (resolvedImages.length === 0) return null

  return (
    <div className={resolvedImages.length === 1 ? "mb-2" : "mb-2 grid grid-cols-2 gap-2"}>
      {resolvedImages.map((src, idx) => (
        <ZoomableImage
          key={idx}
          src={src}
          alt={t("chat:image.alt", { index: idx + 1 })}
          className={resolvedImages.length === 1 ? "my-0" : "my-0 block w-full"}
          imgClassName={resolvedImages.length === 1 ? "max-h-72" : "h-40 w-full object-cover"}
        />
      ))}
    </div>
  )
}

export function ChatMessages({
  messages,
  isStreaming,
  isAutoContinuing = false,
  streamingContent,
  streamingThinking,
  streamingRoundThinking,
  streamingToolCalls,
  roundContents,
  currentRound,
  streamStartedAt,
  streamingMessageId,
  streamingPlaceholder,
  endRef,
  hasEarlierHistory,
  loadingEarlier,
  onLoadEarlier,
  onReuseUserMessage,
  onAttachReference,
  onInspectAttachment,
  activeAttachmentId,
  activeBackgroundTasks,
  bgAutoWakeSuppressed = false,
  onStopBackgroundTask,
}: ChatMessagesProps) {
  const { t } = useTranslation("chat")
  const runningBgTasks = useMemo(
    () => (activeBackgroundTasks ?? []).filter((task) => task.status === "running"),
    [activeBackgroundTasks],
  )

  // Announce turn boundaries, not every streamed chunk. Screen readers get
  // "generating" once when a turn starts and "ready" when it ends; the log
  // itself is not a live region.
  const [announcement, setAnnouncement] = useState("")
  const wasStreamingRef = useRef(false)
  useEffect(() => {
    if (isStreaming) {
      setAnnouncement(t("a11y.generating"))
    } else if (wasStreamingRef.current) {
      setAnnouncement(t("a11y.answerReady"))
    }
    wasStreamingRef.current = isStreaming
  }, [isStreaming, t])

  const mergedMessages = useMemo(() => mergeMessagesForDisplay(messages), [messages])
  const autoContinueToolIdsKey =
    isStreaming && isAutoContinuing
      ? streamingToolCalls
          .map((tc) => tc.id)
          .filter(Boolean)
          .join("|")
      : ""

  const displayMessages = useMemo(() => {
    // While a turn streams (fresh, or restored after switching back), the
    // history already contains the in-flight turn's fragments (the history
    // endpoint serves the LIVE agent history). Rendering them alongside the
    // streaming bubble double-displays the same turn — an extra Thinking
    // block whose content then "restarts" in the bubble below. The bubble
    // owns the in-flight display; the completed turn replaces it on end.
    if (!isStreaming) return mergedMessages
    if (!isAutoContinuing) return dropInFlightTurn(mergedMessages)
    const idStubs = autoContinueToolIdsKey
      ? autoContinueToolIdsKey.split("|").map((id) => ({ id }) as ToolCall)
      : []
    return mergeMessagesForDisplay(stripInFlightAutoContinueRaw(messages, idStubs))
  }, [mergedMessages, messages, isStreaming, isAutoContinuing, autoContinueToolIdsKey])

  type DisplayMessage = Message & { _isStreaming?: boolean; _activeRound?: number }

  // Build display list including the streaming message (same loop = same
  // React key = no flicker between streaming and saved states).
  const allMessages = useMemo(() => {
    const list: DisplayMessage[] = [...displayMessages]
    if (isStreaming) {
      // Build per-round thinking: completed rounds + current round
      const mergedRoundThinking = { ...streamingRoundThinking }
      const completedThinking = Object.values(streamingRoundThinking).join("")
      const currentRoundThinking = streamingThinking.startsWith(completedThinking)
        ? streamingThinking.slice(completedThinking.length)
        : streamingThinking
      if (currentRoundThinking) {
        mergedRoundThinking[currentRound] = currentRoundThinking
      }
      // Streaming message: same shape as persisted messages.
      // content = final answer (streams at bottom), tool_calls = process (above).
      // Clean round_contents to remove JSON/markdown artifacts from small models
      const cleanedStreamingRoundContents = Object.keys(roundContents).length > 0
        ? Object.fromEntries(
            Object.entries(roundContents).map(([k, v]) => [k, cleanToolCallJson(v)])
          )
        : undefined
      const streamingMsg: Message = {
        id: streamingMessageId || "__streaming__",
        role: "assistant" as const,
        content: streamingContent,
        thinking: streamingThinking || undefined,
        tool_calls: streamingToolCalls.length > 0 ? streamingToolCalls : undefined,
        timestamp: Date.now(),
        round_thinking: Object.keys(mergedRoundThinking).length > 0 ? mergedRoundThinking : undefined,
        round_contents: cleanedStreamingRoundContents,
      }
      if (
        isAutoContinuing &&
        list.length > 0 &&
        list[list.length - 1].role === "assistant"
      ) {
        const priorTurn = list[list.length - 1]
        const { message: unifiedStreaming, activeRound } = mergePriorTurnWithStreaming(
          priorTurn,
          streamingMsg,
          currentRound,
        )
        list[list.length - 1] = {
          ...unifiedStreaming,
          _isStreaming: true,
          _activeRound: activeRound,
        }
      } else {
        list.push({
          ...streamingMsg,
          _isStreaming: true,
          _activeRound: currentRound,
        })
      }
    }
    return list
  }, [displayMessages, isStreaming, isAutoContinuing, streamingContent, streamingThinking, streamingRoundThinking, streamingToolCalls, roundContents, currentRound, streamingMessageId])

  return (
    <div
      role="log"
      aria-busy={isStreaming}
      data-testid="messages-container"
      className="mx-auto w-full min-w-0 max-w-3xl space-y-4 sm:space-y-6 @container"
    >
      <div role="status" aria-live="polite" aria-atomic="true" className="sr-only">
        {announcement}
      </div>
      {hasEarlierHistory && onLoadEarlier && (
        <div className="flex justify-center">
          <button
            onClick={onLoadEarlier}
            disabled={loadingEarlier}
            className={cn(
              "inline-flex items-center gap-1.5 px-3 py-1 rounded-full",
              "border border-border bg-card text-muted-foreground",
              "hover:text-foreground hover:bg-muted-50 transition-colors",
              "disabled:opacity-60",
              textMini
            )}
          >
            {loadingEarlier ? (
              <>
                <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                {t("loadEarlierLoading")}
              </>
            ) : (
              t("loadEarlier")
            )}
          </button>
        </div>
      )}
      {allMessages.map((message, idx) => {
        const isCurrentlyStreaming = Boolean(message._isStreaming)
        // Copy the message as the user sees it: user messages verbatim;
        // assistant messages with tool calls strip embedded JSON.
        const copyContent = message.role === "user"
          ? (message.content || "")
          : (message.tool_calls && message.tool_calls.length > 0
              ? cleanToolCallJson(message.content || "")
              : (message.content || ""))
        // Reply stats stay available in the timestamp tooltip instead of
        // occupying the action row on every message.
        const statsTitle = message.role === "assistant" && !isCurrentlyStreaming && message.generationMs != null && message.generationMs > 0
          ? [
              formatElapsedMs(message.generationMs),
              message.content.length > 0
                ? `${Math.round(message.content.length / (message.generationMs / 1000)).toLocaleString()} ${t("message.charsPerSecond")}`
                : null,
            ].filter(Boolean).join(" · ")
          : undefined
        const goalStatusDebug = isGoalStatusDebugChromeEnabled()
        const showGoalStatus =
          message.role === "assistant" &&
          !!message.goalStatus &&
          shouldShowGoalStatusCallout(
            message.goalStatus,
            message.endReason,
            goalStatusDebug,
          )
        return (
          <div
            key={message.id || `msg-${idx}`}
            data-testid={message.role === "assistant" ? "assistant-message" : message.role === "user" ? "user-message" : undefined}
            className={`group flex min-w-0 gap-2 sm:gap-3 ${message.role === "user" ? "justify-end" : "justify-start"}`}
          >
            {/* User bubbles hug their content (right-aligned). Assistant
                messages span the FULL column: the thinking/tool cards inside
                size to the widest sibling, so a content-hugging max-width
                made their width jump (short during early streaming, wide
                once long text/tables arrive) — a fixed full width keeps the
                card geometry stable through the whole turn. */}
            <div
              className={
                message.role === "user"
                  ? "order-1 min-w-0 max-w-[88%] sm:max-w-[76%]"
                  : "w-full min-w-0"
              }
            >
              <div
                className={cn(
                  message.role === "user"
                    ? "rounded-xl bg-chat-user-bg px-3 py-2 text-chat-user-text max-md:rounded-[1.25rem] max-md:bg-muted max-md:px-4 max-md:py-3 max-md:text-foreground sm:px-4 sm:py-3"
                    : ""
                )}
              >
                <div className={message.role === "user" ? "message-bubble-user" : "message-bubble-assistant"}>
                  {/* Images for user messages */}
                  {message.role === "user" && message.images && message.images.length > 0 && (
                    <MessageImages images={message.images} />
                  )}
                  {/* User: contentNodes → inline chips; else markdown */}
                  {message.role === "user" && (message.content || contentNodesHaveReferences(message.contentNodes)) && (
                    <UserMessageContent
                      content={message.content || ""}
                      contentNodes={message.contentNodes}
                    />
                  )}
                  {/* Assistant messages: tool process + final content */}
                  {message.role === "assistant" && (() => {
                    const hasTools = message.tool_calls && message.tool_calls.length > 0
                    // Clean embedded tool call JSON from content for display
                    const displayContent = hasTools ? cleanToolCallJson(message.content || '') : (message.content || '')
                    // Clean round contents to remove any JSON/markdown artifacts
                    const cleanedRoundContents = message.round_contents
                      ? Object.fromEntries(
                          Object.entries(message.round_contents).map(([k, v]) => [k, cleanToolCallJson(v)])
                        )
                      : undefined

                    // Round-based process: each round owns its thinking, tools,
                    // and intermediate output. The final answer is rendered
                    // separately below the timeline.
                    // 1. Process timeline (rounds of thinking / tools / output)
                    // 2. Final answer (bottom) - markdown content

                    // Determine thinking to show
                    const hasRoundThinking = message.round_thinking && Object.keys(message.round_thinking).length > 0
                    const hasThinking = !!message.thinking
                    // Skip thinking if it duplicates final content (Phase 2 LLM echo)
                    const thinkingDupesContent = hasThinking && message.content
                      && isThinkingDuplicate(message.thinking, message.content)
                    // For round_thinking, dedup last round against content
                    let filteredRoundThinking = message.round_thinking
                    if (hasRoundThinking && message.content) {
                      const rounds = Object.entries(message.round_thinking!)
                        .map(([k, v]) => [Number(k), v] as [number, string])
                        .sort((a, b) => a[0] - b[0])
                      if (rounds.length > 0) {
                        const lastRound = rounds[rounds.length - 1]
                        if (isThinkingDuplicate(lastRound[1], message.content)) {
                          // Remove last round if it duplicates content
                          filteredRoundThinking = { ...message.round_thinking! }
                          delete filteredRoundThinking[lastRound[0]]
                          if (Object.keys(filteredRoundThinking).length === 0) {
                            filteredRoundThinking = undefined
                          }
                        }
                      }
                    }

                    const showThinking = (hasRoundThinking && !!filteredRoundThinking) || (hasThinking && !thinkingDupesContent && !hasRoundThinking)

                    if (hasTools) {
                      return (
                        <>
                          <TurnTimeline
                            toolCalls={message.tool_calls!}
                            roundThinking={filteredRoundThinking}
                            roundContents={cleanedRoundContents}
                            thinking={!hasRoundThinking && !thinkingDupesContent ? message.thinking : undefined}
                            isStreaming={isCurrentlyStreaming}
                            currentRound={message._activeRound ?? currentRound}
                            finalContent={displayContent}
                            streamStartedAt={isCurrentlyStreaming ? (streamStartedAt ?? undefined) : undefined}
                          />
                          {displayContent ? (
                            <MarkdownMessage content={displayContent} variant="assistant" isStreaming={isCurrentlyStreaming} />
                          ) : isCurrentlyStreaming ? (
                            <div className="flex items-center gap-1 py-1">
                              <span className="w-1.5 h-1.5 rounded-full bg-muted-foreground opacity-40 motion-safe:animate-pulse" style={{ animationDelay: '0ms' }} />
                              <span className="w-1.5 h-1.5 rounded-full bg-muted-foreground opacity-40 motion-safe:animate-pulse" style={{ animationDelay: '150ms' }} />
                              <span className="w-1.5 h-1.5 rounded-full bg-muted-foreground opacity-40 motion-safe:animate-pulse" style={{ animationDelay: '300ms' }} />
                            </div>
                          ) : null}
                        </>
                      )
                    }

                    // Path B: simple response → Thinking + Content
                    return (
                      <>
                        {showThinking && (
                          <ThinkingBlock
                            thinking={message.thinking}
                            roundThinking={filteredRoundThinking}
                            isStreaming={isCurrentlyStreaming && !displayContent.trim()}
                            startedAt={isCurrentlyStreaming ? (streamStartedAt ?? undefined) : undefined}
                          />
                        )}
                        {displayContent ? (
                          <MarkdownMessage content={displayContent} variant="assistant" isStreaming={isCurrentlyStreaming} />
                        ) : isCurrentlyStreaming ? (
                          <div className="flex items-center gap-2 py-1 text-xs text-muted-foreground">
                            <span className="flex items-center gap-1">
                              <span className="h-1.5 w-1.5 rounded-full bg-muted-foreground opacity-40 motion-safe:animate-pulse" style={{ animationDelay: '0ms' }} />
                              <span className="h-1.5 w-1.5 rounded-full bg-muted-foreground opacity-40 motion-safe:animate-pulse" style={{ animationDelay: '150ms' }} />
                              <span className="h-1.5 w-1.5 rounded-full bg-muted-foreground opacity-40 motion-safe:animate-pulse" style={{ animationDelay: '300ms' }} />
                            </span>
                            {streamingPlaceholder && <span>{streamingPlaceholder}</span>}
                          </div>
                        ) : null}
                      </>
                    )
                  })()}
                  {/* Server-extracted structured attachments (fallback media /
                      compact result cards / lightweight entity chips).
                      Only dedupe images against final markdown `message.content`
                      because `round_contents` renders as plain text inside a
                      collapsible timeline (never as <img>). */}
                  {message.role === 'assistant' && (!isCurrentlyStreaming || isAutoContinuing) && message.attachments && message.attachments.length > 0 && (
                    <MessageAttachments
                      attachments={message.attachments}
                      content={message.content}
                      onAttachReference={onAttachReference}
                      onInspectAttachment={onInspectAttachment}
                      activeAttachmentId={activeAttachmentId}
                    />
                  )}
                  {/* Runtime guard notes (incomplete action, guard budget
                      spent): system callouts, clearly not model speech —
                      single-language, styled apart from the content. */}
                  {message.role === 'assistant' && message.systemNotes && message.systemNotes.length > 0 && (
                    <div className="mt-2 flex flex-col gap-1.5">
                      {message.systemNotes.map((note, i) => (
                        <div
                          key={i}
                          className="flex items-start gap-2 rounded-lg border border-dashed border-border bg-muted-20 px-3 py-2 text-xs leading-relaxed text-muted-foreground"
                        >
                          <Info className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                          <span>{note}</span>
                        </div>
                      ))}
                    </div>
                  )}
                  {/* System-judged goal status from End — display only; never
                      rewrites model text. Default not_applicable + "ended
                      normally" is debug chrome and stays hidden for users. */}
                  {showGoalStatus && message.goalStatus && (
                    <GoalStatusCallout
                      status={message.goalStatus}
                      endReason={message.endReason}
                      showDebugChrome={goalStatusDebug}
                    />
                  )}
                  {runningBgTasks.length > 0 &&
                    idx === allMessages.length - 1 &&
                    message.role === "assistant" && (
                      <div
                        data-testid="bg-pending-conclusion"
                        className="mt-2 flex flex-col gap-1"
                      >
                        {runningBgTasks.map((task) => (
                          <InlineBackgroundTaskNotice
                            key={`${task.sessionId}:${task.id}:${task.startedAtMs}`}
                            task={task}
                            autoWakeSuppressed={bgAutoWakeSuppressed}
                            onStop={onStopBackgroundTask}
                          />
                        ))}
                      </div>
                    )}
                </div>
              </div>

              <div className="mt-1.5 flex items-center gap-2 max-md:hidden">
                <time
                  title={statsTitle}
                  className="text-xs text-muted-foreground tabular-nums max-md:hidden"
                >
                  {formatTimestamp(message.timestamp, false)}
                </time>
                {!isCurrentlyStreaming && (
                  <div
                    className={cn(
                      "flex items-center gap-0.5 transition-opacity duration-fast",
                      "opacity-0 group-hover:opacity-100 group-focus-within:opacity-100 max-md:opacity-100",
                      "pointer-events-none group-hover:pointer-events-auto group-focus-within:pointer-events-auto max-md:pointer-events-auto"
                    )}
                  >
                    {message.role === "user" && onReuseUserMessage && (
                      <button
                        type="button"
                        onClick={() => onReuseUserMessage(message)}
                        className={cn(
                          "inline-flex h-8 w-8 sm:h-7 sm:w-7 items-center justify-center rounded text-muted-foreground transition-colors",
                          "hover:bg-muted hover:text-foreground",
                          "focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring",
                        )}
                        aria-label={t("mention.reuseInComposer", "填回输入框")}
                        title={t("mention.reuseInComposer", "填回输入框")}
                      >
                        <Pencil className="h-3.5 w-3.5" aria-hidden="true" />
                      </button>
                    )}
                    <CopyMessageButton content={copyContent} />
                  </div>
                )}
              </div>
            </div>

          </div>
        )
      })}

      {runningBgTasks.length > 0 &&
        (allMessages.length === 0 || allMessages[allMessages.length - 1].role !== "assistant") && (
          <div
            data-testid="bg-pending-conclusion"
            className="flex flex-col gap-1 pl-0.5"
          >
            {runningBgTasks.map((task) => (
              <InlineBackgroundTaskNotice
                key={`${task.sessionId}:${task.id}:${task.startedAtMs}`}
                task={task}
                autoWakeSuppressed={bgAutoWakeSuppressed}
                onStop={onStopBackgroundTask}
              />
            ))}
          </div>
        )}

      <div ref={endRef} />
    </div>
  )
}
