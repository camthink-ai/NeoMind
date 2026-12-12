/**
 * PanelChatView - Independent chat interface for the global side panel
 *
 * Has its own session and messages, completely independent from the main chat page.
 * Handles WebSocket streaming, message rendering, and input.
 * Renders through the shared ChatMessages + ChatComposer — same design as the
 * chat page (model selector and image upload included; no skill selector or
 * session history).
 */

import { useState, useRef, useEffect, useCallback, useMemo } from "react"
import { useTranslation } from "react-i18next"
import { useStore } from "@/store"
import { contextUsageSnapshot, type ContextTokenUsage } from "@/lib/contextUsage"
import { generateId } from "@/lib/id"
import { ws } from "@/lib/websocket"
import { api } from "@/lib/api"
import type { ChatContentNode, ChatImage, ChatReference, Message } from "@/types"
import type { SkillSummary } from "@/types/skill"
import { filterPartialMessages, mergeMessagesForDisplay as mergeAssistantMessages } from "@/lib/messageUtils"
import { useChatStream } from "@/hooks/useChatStream"
import { useReuseUserMessage } from "@/hooks/useReuseUserMessage"
import { selectLlmBackendState, selectChatActions } from "@/store/selectors"
import { composerReplaceTextOnly } from "@/lib/chat/contentProtocol"
import { ChatMessages } from "./ChatMessages"
import { ChatComposer } from "./ChatComposer"
import { ContextActionStatus, type ContextActionState } from "./ContextActionStatus"
import { AuthorizeConfirmBar } from "./AuthorizeConfirmBar"
import { BulkDeleteConfirmCard } from "./BulkDeleteConfirmCard"
import { ChatScrollPill } from "./ChatScrollPill"
import { PanelHeader } from "./panel/PanelHeader"
import {
  PanelHistoryLoadingSkeleton,
  PanelNotConfiguredState,
  PanelWelcomeEmptyState,
} from "./panel/PanelEmptyStates"
import { PANEL_UNBOUND, type PanelSendPhase } from "./panel/panelTypes"
import { usePanelConnectionGuards } from "./panel/usePanelConnectionGuards"
import { usePanelSession } from "./panel/usePanelSession"
import { usePanelActions } from "./panel/usePanelActions"
import { usePanelSend } from "./panel/usePanelSend"

interface PanelChatViewProps {
  onClose: () => void
  onStreamingChange: (streaming: boolean) => void
  showMinimize?: boolean
  onNavigateToSettings?: () => void
}

export function PanelChatView({
  onClose,
  onStreamingChange,
  showMinimize,
  onNavigateToSettings,
}: PanelChatViewProps) {
  const { t } = useTranslation(["chat", "common"])

  const { llmBackends, llmBackendLoading } = useStore(selectLlmBackendState)
  const { loadBackends } = useStore(selectChatActions)
  const activeBackendId = useStore((s) => s.activeBackendId)
  const activateBackend = useStore((s) => s.activateBackend)
  const user = useStore((s) => s.user)
  const [panelWizardOpen, setPanelWizardOpen] = useState(false)

  useEffect(() => {
    ws.setActiveBackend(activeBackendId)
  }, [activeBackendId])

  const [panelMessages, setPanelMessages] = useState<Message[]>([])
  const [isHistoryLoading, setIsHistoryLoading] = useState(true)
  const [resumedPendingPanel, setResumedPendingPanel] = useState<string | null>(null)
  const [attachedImages, setAttachedImages] = useState<ChatImage[]>([])
  const panelSessionIdRef = useRef<string | null>(null)
  const filterSessionIdRef = useRef<string>(PANEL_UNBOUND)

  const [contextTokens, setContextTokens] = useState<ContextTokenUsage | null>(null)
  const [isCompacting, setIsCompacting] = useState(false)
  const isCompactingRef = useRef(false)
  isCompactingRef.current = isCompacting
  const [contextAction, setContextAction] = useState<ContextActionState | null>(null)

  useEffect(() => {
    if (contextAction?.phase !== "done" && contextAction?.phase !== "failed") return
    const timer = window.setTimeout(() => setContextAction(null), 3200)
    return () => window.clearTimeout(timer)
  }, [contextAction])

  const addPanelMessage = useCallback((msg: Message) => {
    setPanelMessages((prev) => [...prev, msg])
  }, [])

  const {
    isStreaming,
    hasReceivedEvent,
    isStreamingRef,
    streamingMessageId,
    streamingContent,
    streamingThinking,
    streamingToolCalls,
    pendingAuthorizeConfirms,
    pendingBulkDeleteConfirm,
    roundContents,
    streamingRoundThinking,
    currentRound,
    beginTurn,
    hardReset,
    restore,
    restoreIfBehind,
    dismissAuthorizeConfirm,
    dismissBulkDeleteConfirm,
  } = useChatStream({
    onContextCompacting: () => {
      setIsCompacting(true)
      setContextAction({ phase: "running" })
    },
    onContextCompacted: (count, _sid, failed) => {
      setIsCompacting(false)
      if (failed) {
        setContextAction({ phase: "failed" })
      } else if (count > 0) {
        setContextAction({ phase: "done", summarizedCount: count })
      } else {
        setContextAction(null)
      }
    },
    onTokenUsage: (usage) => setContextTokens(usage),
    sessionId: filterSessionIdRef.current,
    onCancelled: () => {
      setResumedPendingPanel(null)
    },
    onEnd: (result) => {
      setResumedPendingPanel(null)
      if (result.interrupted) {
        const sid = panelSessionIdRef.current
        if (sid) {
          api.getSessionHistory(sid, undefined, { skipErrorToast: true }).then((r) => {
            if (isStreamingRef.current) return
            setPanelMessages(mergeAssistantMessages(r.messages || []))
          }).catch(() => {})
        }
        return
      }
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
      })
      const sid = panelSessionIdRef.current
      if (sid) {
        api.getSessionHistory(sid, undefined, { skipErrorToast: true }).then((r) => {
          if (isStreamingRef.current) return
          const merged = mergeAssistantMessages(r.messages || [])
          setPanelMessages((prev) => (merged.length === prev.length ? prev : merged))
        }).catch(() => {})
      }
    },
    onError: (message) => {
      addPanelMessage({
        id: generateId(),
        role: "assistant",
        content: `**${t("errors.llmError")}**\n\n${message}`,
        timestamp: Math.floor(Date.now() / 1000),
      })
      hardReset()
    },
  })

  const [input, setInput] = useState("")
  const [panelReferences, setPanelReferences] = useState<ChatReference[]>([])
  const [panelContentNodes, setPanelContentNodes] = useState<ChatContentNode[]>([])
  const [selectedSkill, setSelectedSkill] = useState<SkillSummary | null>(null)
  const panelDraftSessionRef = useRef<string | null>(null)
  const suppressPanelDraftSyncRef = useRef(false)
  const panelComposerRef = useRef({
    input,
    references: panelReferences,
    nodes: panelContentNodes,
    images: attachedImages,
    selectedSkill,
  })
  panelComposerRef.current = {
    input,
    references: panelReferences,
    nodes: panelContentNodes,
    images: attachedImages,
    selectedSkill,
  }
  const inputRef = useRef<HTMLTextAreaElement>(null)
  const editorHostRef = useRef<HTMLElement | null>(null)
  const [sendPhase, setSendPhase] = useState<PanelSendPhase>("idle")
  const [sendElapsedSeconds, setSendElapsedSeconds] = useState(0)
  const sendInProgressRef = useRef(false)
  const sendEpochRef = useRef(0)
  const sendStartedAtRef = useRef<number | null>(null)
  const pendingAssistantMessageIdRef = useRef<string | null>(null)

  const messagesEndRef = useRef<HTMLDivElement>(null)
  const scrollContainerRef = useRef<HTMLDivElement>(null)
  const isPinnedRef = useRef(true)
  const [showScrollPill, setShowScrollPill] = useState(false)
  const onStreamingChangeRef = useRef(onStreamingChange)
  useEffect(() => {
    onStreamingChangeRef.current = onStreamingChange
  }, [onStreamingChange])

  useEffect(() => {
    onStreamingChangeRef.current(isStreaming || sendPhase !== "idle")
  }, [isStreaming, sendPhase])

  const handlePanelScroll = useCallback(() => {
    const el = scrollContainerRef.current
    if (!el) return
    const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight
    isPinnedRef.current = distanceFromBottom < 80
    setShowScrollPill(distanceFromBottom > 120)
  }, [])

  const scrollPanelToBottom = useCallback(() => {
    isPinnedRef.current = true
    setShowScrollPill(false)
    messagesEndRef.current?.scrollIntoView({ behavior: "smooth" })
  }, [])

  useEffect(() => {
    if (!isPinnedRef.current) return
    messagesEndRef.current?.scrollIntoView({
      behavior: isStreaming ? "smooth" : "instant",
    })
  }, [panelMessages, streamingContent, isStreaming])

  const { handleReuseUserMessage, cancelPendingReuse } = useReuseUserMessage({
    getGuardSessionKey: () => panelSessionIdRef.current,
    getDraftSessionId: () => panelSessionIdRef.current,
    onApplyFields: (fields) => {
      setInput(fields.message)
      setPanelReferences(fields.references)
      setPanelContentNodes(fields.contentNodes)
      setSelectedSkill(fields.skill)
    },
    editorHostRef,
    inputRef,
  })

  const {
    assistant,
    currentPageKeyRef,
    matchedSkillIdsRef,
    createPanelSession,
  } = usePanelSession({
    loadBackends,
    panelSessionIdRef,
    filterSessionIdRef,
    panelDraftSessionRef,
    suppressPanelDraftSyncRef,
    panelComposerRef,
    input,
    setInput,
    panelReferences,
    setPanelReferences,
    panelContentNodes,
    setPanelContentNodes,
    setAttachedImages,
    selectedSkill,
    setSelectedSkill,
    editorHostRef,
    inputRef,
    sendEpochRef,
    sendInProgressRef,
    setSendPhase,
    isPinnedRef,
    setShowScrollPill,
    cancelPendingReuse,
    isStreaming,
    hardReset,
    restore,
    setPanelMessages,
    isHistoryLoading,
    setIsHistoryLoading,
    setIsCompacting,
    setContextAction,
    setContextTokens,
    setResumedPendingPanel,
  })

  const {
    handleNewConversation,
    handleCompact,
    handleClearContext,
    handleCancelRequest,
  } = usePanelActions({
    panelSessionIdRef,
    panelDraftSessionRef,
    currentPageKeyRef,
    suppressPanelDraftSyncRef,
    panelComposerRef,
    sendInProgressRef,
    isPinnedRef,
    isStreaming,
    isCompacting,
    setIsCompacting,
    setContextAction,
    setContextTokens,
    setShowScrollPill,
    setPanelMessages,
    addPanelMessage,
    setInput,
    setPanelReferences,
    setPanelContentNodes,
    setAttachedImages,
    setSelectedSkill,
    setResumedPendingPanel,
    hardReset,
    dismissBulkDeleteConfirm,
    createPanelSession,
  })

  const activeBackend = llmBackends.find((b) => b.id === activeBackendId)
  const supportsMultimodal = activeBackend?.capabilities?.supports_multimodal ?? false

  const { companionRunning } = usePanelConnectionGuards({
    resumedPendingPanel,
    setResumedPendingPanel,
    panelSessionIdRef,
    isStreamingRef,
    restoreIfBehind,
    hardReset,
    setPanelMessages,
    addPanelMessage,
    isCompacting,
    isCompactingRef,
    setIsCompacting,
    setContextAction,
    supportsMultimodal,
  })

  const imagesAllowed = supportsMultimodal || companionRunning
  const visionDelegate = !supportsMultimodal && companionRunning

  const {
    handleSend,
    handleConfirmAuthorize,
    handleConfirmBulkDelete,
    handleCancelBulkDelete,
    handleAttachReference,
  } = usePanelSend({
    input,
    setInput,
    attachedImages,
    setAttachedImages,
    panelReferences,
    setPanelReferences,
    panelContentNodes,
    setPanelContentNodes,
    selectedSkill,
    setSelectedSkill,
    panelComposerRef,
    panelSessionIdRef,
    matchedSkillIdsRef,
    editorHostRef,
    inputRef,
    isStreaming,
    isCompacting,
    isHistoryLoading,
    imagesAllowed,
    sendPhase,
    setSendPhase,
    setSendElapsedSeconds,
    sendInProgressRef,
    sendEpochRef,
    sendStartedAtRef,
    pendingAssistantMessageIdRef,
    cancelPendingReuse,
    addPanelMessage,
    setPanelMessages,
    createPanelSession,
    beginTurn,
    hardReset,
    setIsCompacting,
    setContextAction,
    pendingAuthorizeConfirms,
    dismissAuthorizeConfirm,
    dismissBulkDeleteConfirm,
  })

  const filteredMessages = useMemo(() => filterPartialMessages(panelMessages), [panelMessages])

  const contextUsage = useMemo(() => {
    if (filteredMessages.length === 0) return null
    return contextUsageSnapshot(contextTokens, activeBackend?.capabilities?.max_context, panelMessages.length)
  }, [filteredMessages.length, panelMessages, activeBackend, contextTokens])

  return (
    <div className="flex flex-col h-full bg-background">
      <PanelHeader
        sendPhase={sendPhase}
        isStreaming={isStreaming}
        hasReceivedEvent={hasReceivedEvent}
        sendElapsedSeconds={sendElapsedSeconds}
        showMinimize={showMinimize}
        onNewConversation={handleNewConversation}
        onClose={onClose}
      />

      <div className="relative flex-1 min-h-0">
        <div
          ref={scrollContainerRef}
          onScroll={handlePanelScroll}
          className="h-full min-w-0 overflow-x-hidden overflow-y-auto px-5 py-5 sm:px-6"
        >
          {!llmBackendLoading && (!llmBackends || llmBackends.length === 0) ? (
            <PanelNotConfiguredState
              wizardOpen={panelWizardOpen}
              onWizardOpenChange={setPanelWizardOpen}
              onClose={onClose}
              onNavigateToSettings={onNavigateToSettings}
              onActivated={() => {
                setPanelWizardOpen(false)
                loadBackends()
              }}
            />
          ) : isHistoryLoading ? (
            <PanelHistoryLoadingSkeleton />
          ) : filteredMessages.length === 0 && !isStreaming ? (
            <PanelWelcomeEmptyState
              assistant={assistant}
              onQuickAction={(prompt) => {
                const next = composerReplaceTextOnly(prompt)
                setInput(next.message)
                setPanelReferences(next.references)
                setPanelContentNodes(next.contentNodes)
                requestAnimationFrame(() => inputRef.current?.focus())
              }}
            />
          ) : (
            <ChatMessages
              messages={filteredMessages}
              user={user}
              isStreaming={(isStreaming || sendPhase !== "idle") && !(streamingMessageId && filteredMessages.some((m) => m.id === streamingMessageId))}
              streamingContent={streamingContent}
              streamingThinking={streamingThinking}
              streamingRoundThinking={streamingRoundThinking}
              streamingToolCalls={streamingToolCalls}
              roundContents={roundContents}
              currentRound={currentRound}
              streamingMessageId={pendingAssistantMessageIdRef.current || streamingMessageId}
              streamingPlaceholder={sendPhase === "preparing" ? t("panelStatus.preparing") : undefined}
              endRef={messagesEndRef}
              onReuseUserMessage={handleReuseUserMessage}
              onAttachReference={handleAttachReference}
            />
          )}

          <div ref={messagesEndRef} />
        </div>
        <ChatScrollPill
          visible={showScrollPill}
          hasNewContent={isStreaming || sendPhase !== "idle"}
          onClick={scrollPanelToBottom}
        />
      </div>

      <div className="px-3 pt-3 pb-4 flex-shrink-0">
        <ContextActionStatus action={contextAction} />
        <AuthorizeConfirmBar
          pending={pendingAuthorizeConfirms}
          disabled={isStreaming || isHistoryLoading || sendPhase !== "idle"}
          onConfirm={handleConfirmAuthorize}
        />
        {pendingBulkDeleteConfirm && !isStreaming && !isHistoryLoading && sendPhase === "idle" && (
          <BulkDeleteConfirmCard
            pending={pendingBulkDeleteConfirm}
            onConfirm={handleConfirmBulkDelete}
            onCancel={handleCancelBulkDelete}
          />
        )}
        <ChatComposer
          value={input}
          onChange={setInput}
          onSend={() => {
            void handleSend()
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault()
              void handleSend()
            }
            if (e.key === "Escape") onClose()
          }}
          textareaRef={inputRef}
          editorHostRef={editorHostRef}
          placeholder={t("input.placeholder")}
          isStreaming={isStreaming}
          disabled={isHistoryLoading || sendPhase !== "idle"}
          onCancel={handleCancelRequest}
          attachments={attachedImages}
          onAttachmentsChange={setAttachedImages}
          references={panelReferences}
          onReferencesChange={setPanelReferences}
          contentNodes={panelContentNodes}
          onContentNodesChange={setPanelContentNodes}
          supportsMultimodal={imagesAllowed}
          visionDelegate={visionDelegate}
          backends={llmBackends}
          activeBackendId={activeBackendId}
          onActivateBackend={activateBackend}
          onRefreshBackends={() => {
            void loadBackends({ minIntervalMs: 2_000, silent: true })
          }}
          contextUsage={contextUsage}
          onCompact={handleCompact}
          onClearContext={handleClearContext}
          compacting={isCompacting}
          selectedSkill={selectedSkill}
          onSelectedSkillChange={setSelectedSkill}
          maxHeight={128}
        />
      </div>
    </div>
  )
}
