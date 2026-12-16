import { useEffect, useLayoutEffect, useRef, useState, useCallback, useMemo } from "react"
import { useTranslation } from "react-i18next"
import { useParams, useNavigate, useSearchParams } from "react-router-dom"
import { shallow } from "zustand/shallow"
import { useStore } from "@/store"
import { usePageSidebarSlot } from "@/hooks/usePageSidebarSlot"
import { useErrorHandler } from "@/hooks/useErrorHandler"
import { useReuseUserMessage } from "@/hooks/useReuseUserMessage"
import { forceViewportReset } from "@/hooks/useVisualViewport"
import { contextUsageSnapshot } from "@/lib/contextUsage"
import { ws } from "@/lib/websocket"
import { mentionKey } from "@/lib/api/mentions"
import { cn } from "@/lib/utils"
import { getSessionDisplayTitle } from "@/lib/utils/sessionTitle"
import { ChatComposer } from "@/components/chat/ChatComposer"
import { type ContextActionState } from "@/components/chat/ContextActionStatus"
import { LoadingState } from "@/components/shared"
import { LlmSetupGuide } from "@/components/llm/LlmSetupGuide"
import type { ChatAttachment, ChatContentNode, ChatImage, ChatReference } from "@/types"
import type { SkillSummary } from "@/types/skill"
import {
  getActiveBackendSupportsMultimodal,
  useIsDesktop,
  useVisionCompanion,
  type TokenUsageSnapshot,
} from "./chat/chatHelpers"
import { useChatStreamController } from "./chat/useChatStreamController"
import { useChatSessionLifecycle } from "./chat/useChatSessionLifecycle"
import { useChatDraftLifecycle } from "./chat/useChatDraftLifecycle"
import { useChatSend } from "./chat/useChatSend"
import { useChatActions } from "./chat/useChatActions"
import { ChatSidebarHost } from "./chat/ChatSidebarHost"
import { ChatMobileHeader } from "./chat/ChatMobileHeader"
import { ChatViewportContent } from "./chat/ChatViewportContent"
import { ChatComposerDock } from "./chat/ChatComposerDock"
import { ChatInspectorHost } from "./chat/ChatInspectorHost"

export function ChatPage() {
  const { t } = useTranslation(["common", "chat"])
  const { sessionId: urlSessionId } = useParams<{ sessionId?: string }>()
  const urlSessionIdRef = useRef(urlSessionId)
  urlSessionIdRef.current = urlSessionId
  const navigate = useNavigate()
  const [searchParams, setSearchParams] = useSearchParams()
  const { handleError } = useErrorHandler()

  const llmBackends = useStore((state) => state.llmBackends)
  const llmBackendLoading = useStore((state) => state.llmBackendLoading)
  const everLoadedBackendsRef = useRef(false)
  const activeBackendId = useStore((state) => state.activeBackendId)
  const activateBackend = useStore((state) => state.activateBackend)
  const loadBackends = useStore((state) => state.loadBackends)

  const {
    sessionId,
    messages,
    clearMessages,
    loadSessions,
    isLoadingSession,
    refreshCurrentSession,
  } = useStore(
    (s) => ({
      sessionId: s.sessionId,
      messages: s.messages,
      clearMessages: s.clearMessages,
      loadSessions: s.loadSessions,
      isLoadingSession: s.isLoadingSession,
      refreshCurrentSession: s.refreshCurrentSession,
    }),
    shallow,
  )

  const sessionIdRef = useRef(sessionId)
  sessionIdRef.current = sessionId

  const addMessage = useStore((s) => s.addMessage)
  const createSession = useStore((s) => s.createSession)
  const switchSession = useStore((s) => s.switchSession)
  const hasEarlierHistory = useStore((s) => s.hasEarlierHistory)
  const loadEarlierHistory = useStore((s) => s.loadEarlierHistory)
  const user = useStore((s) => s.user)
  const sessions = useStore((state) => state.sessions)
  const sessionsHasMore = useStore((state) => state.sessionsHasMore)

  const [input, setInput] = useState("")
  const [lastTokenUsage, setLastTokenUsage] = useState<TokenUsageSnapshot | null>(null)
  const [isCompacting, setIsCompacting] = useState(false)
  const [contextAction, setContextAction] = useState<ContextActionState | null>(null)
  const [sidebarOpen, setSidebarOpen] = useState(false)
  const pageSidebarSlot = usePageSidebarSlot()

  const [attachedImages, setAttachedImages] = useState<ChatImage[]>([])
  const [chatReferences, setChatReferences] = useState<ChatReference[]>([])
  const [chatContentNodes, setChatContentNodes] = useState<ChatContentNode[]>([])
  const [selectedSkill, setSelectedSkill] = useState<SkillSummary | null>(null)
  const [invalidRefs, setInvalidRefs] = useState<Record<string, string>>({})

  const isDesktop = useIsDesktop()
  const [inspectedAttachment, setInspectedAttachment] = useState<ChatAttachment | null>(null)
  useEffect(() => {
    setInspectedAttachment(null)
  }, [urlSessionId, isDesktop])

  const handleInspectAttachment = useCallback((att: ChatAttachment) => {
    setInspectedAttachment((prev) => (prev?.id === att.id ? null : att))
  }, [])

  const messagesEndRef = useRef<HTMLDivElement>(null)
  const inputRef = useRef<HTMLTextAreaElement>(null)
  const editorHostRef = useRef<HTMLElement | null>(null)

  const {
    isStreaming,
    streamingMessageId,
    streamingContent,
    streamingThinking,
    streamingToolCalls,
    pendingAuthorizeConfirms,
    pendingBulkDeleteConfirm,
    roundContents,
    streamingRoundThinking,
    currentRound,
    isAutoContinuing,
    streamStartedAt,
    activeBackgroundTasks,
    deferredBackgroundTaskIds,
    bgAutoWakeSuppressed,
    beginTurn,
    markCancelRequested,
    hardReset,
    dismissAuthorizeConfirm,
    dismissBulkDeleteConfirm,
    stopBackgroundTask,
    clearDeferredBackgroundTasks,
    activeToolRound,
    connectionState,
    setResumedPendingStream,
  } = useChatStreamController({
    sessionId,
    urlSessionId,
    addMessage,
    switchSession,
    refreshCurrentSession,
    setLastTokenUsage,
    isCompacting,
    setIsCompacting,
    contextAction,
    setContextAction,
  })

  const {
    sessionsLoaded, loadingEarlier, scrollContainerRef, isPinnedToBottomRef, showScrollPill,
    setShowScrollPill, handleScroll, scrollToBottom, handleLoadEarlier,
  } = useChatSessionLifecycle({
    urlSessionId, sessionId, activeBackendId, sessions, sessionsHasMore, messages, streamingContent,
    streamingToolCallCount: streamingToolCalls.length, isAutoContinuing,
    activeBackgroundTaskCount: activeBackgroundTasks.length, loadBackends, loadSessions,
    switchSession, clearMessages, loadEarlierHistory, navigate, handleError,
    setInspectedAttachment, setLastTokenUsage,
  })

  const { handleReuseUserMessage, cancelPendingReuse } = useReuseUserMessage({
    getGuardSessionKey: () => urlSessionIdRef.current || "new",
    getDraftSessionId: () => sessionIdRef.current || "new",
    onApplyFields: (fields) => {
      setInput(fields.message)
      setChatReferences(fields.references)
      setChatContentNodes(fields.contentNodes)
      setSelectedSkill(fields.skill)
      setInvalidRefs({})
    },
    editorHostRef,
    inputRef,
  })

  const { composerDraftRef } = useChatDraftLifecycle({
    urlSessionId,
    urlSessionIdRef,
    searchParams,
    setSearchParams,
    input,
    setInput,
    chatReferences,
    setChatReferences,
    chatContentNodes,
    setChatContentNodes,
    attachedImages,
    selectedSkill,
    setSelectedSkill,
    setIsCompacting,
    isStreaming,
    isLoadingSession,
    inputRef,
    cancelPendingReuse,
  })

  const isWelcomeMode = !urlSessionId
  const supportsMultimodal = getActiveBackendSupportsMultimodal(llmBackends, activeBackendId)
  const { imagesAllowed, visionDelegate } = useVisionCompanion(supportsMultimodal)

  const {
    handleSend,
    handleConfirmAuthorize,
    handleConfirmBulkDelete,
    handleCancelBulkDelete,
    handleKeyDown,
  } = useChatSend({
    urlSessionId,
    urlSessionIdRef,
    sessionId,
    isWelcomeMode,
    input,
    setInput,
    attachedImages,
    setAttachedImages,
    chatReferences,
    setChatReferences,
    chatContentNodes,
    setChatContentNodes,
    selectedSkill,
    setSelectedSkill,
    setInvalidRefs,
    composerDraftRef,
    inputRef,
    editorHostRef,
    isPinnedToBottomRef,
    setShowScrollPill,
    isStreaming,
    isLoadingSession,
    isCompacting,
    setIsCompacting,
    setContextAction,
    imagesAllowed,
    createSession,
    addMessage,
    beginTurn,
    clearDeferredBackgroundTasks,
    hardReset,
    pendingAuthorizeConfirms,
    dismissAuthorizeConfirm,
    dismissBulkDeleteConfirm,
    cancelPendingReuse,
    navigate,
    handleError,
  })

  const {
    handleQuickAction,
    handleCancelRequest,
    handleCompact,
    handleClearContext,
    handleAttachReference,
  } = useChatActions({
    sessionId,
    isStreaming,
    isCompacting,
    setIsCompacting,
    setContextAction,
    setLastTokenUsage,
    setInspectedAttachment,
    setResumedPendingStream,
    clearMessages,
    addMessage,
    markCancelRequested,
    hardReset,
    dismissBulkDeleteConfirm,
    clearDeferredBackgroundTasks,
    composerDraftRef,
    setInput,
    setChatReferences,
    setChatContentNodes,
    setInvalidRefs,
    inputRef,
    editorHostRef,
  })

  const handleBackdropClick = useCallback(() => {
    forceViewportReset()
    if (document.activeElement instanceof HTMLElement) {
      document.activeElement.blur()
    }
  }, [])

  const filteredMessages = useMemo(
    () => messages.filter((msg) => !msg.isPartial),
    [messages],
  )
  const hasMessages = filteredMessages.length > 0 || isStreaming

  const contextUsage = useMemo(() => {
    if (messages.length === 0 || isWelcomeMode) return null
    const activeBackend = llmBackends.find((b) => b.id === activeBackendId)
    return contextUsageSnapshot(
      lastTokenUsage,
      activeBackend?.capabilities?.max_context,
      messages.length,
    )
  }, [messages, isWelcomeMode, llmBackends, activeBackendId, lastTokenUsage])

  const noLlmContent = (() => {
    if (llmBackends && llmBackends.length > 0) return null
    const knownConfigured = localStorage.getItem("neomind_has_llm_backends") === "1"
    if (knownConfigured && (llmBackendLoading || !everLoadedBackendsRef.current)) {
      everLoadedBackendsRef.current = true
      return <LoadingState variant="page" />
    }
    if (llmBackendLoading && !everLoadedBackendsRef.current) {
      return <LoadingState variant="page" />
    }
    everLoadedBackendsRef.current = true
    return <LlmSetupGuide />
  })()

  const mobileChatTitle = noLlmContent
    ? t("common:llmGuide.title")
    : getSessionDisplayTitle(
        sessions.find((session) => session.sessionId === urlSessionId),
        t("chat:input.newChat"),
      )

  const composerEl = (
    <ChatComposer
      value={input}
      onChange={setInput}
      onSend={() => handleSend()}
      onKeyDown={handleKeyDown}
      textareaRef={inputRef}
      editorHostRef={editorHostRef}
      placeholder={t("chat:input.placeholder")}
      isStreaming={isStreaming}
      onCancel={handleCancelRequest}
      attachments={attachedImages}
      onAttachmentsChange={setAttachedImages}
      references={chatReferences}
      contentNodes={chatContentNodes}
      onReferencesChange={(refs) => {
        setChatReferences(refs)
        setInvalidRefs((prev) => {
          const keep: Record<string, string> = {}
          for (const r of refs) {
            const k = mentionKey(r.type, r.id)
            if (prev[k]) keep[k] = prev[k]
          }
          return keep
        })
      }}
      onContentNodesChange={setChatContentNodes}
      invalidRefs={invalidRefs}
      supportsMultimodal={imagesAllowed}
      visionDelegate={visionDelegate}
      backends={llmBackends}
      activeBackendId={activeBackendId}
      onActivateBackend={activateBackend}
      onRefreshBackends={() => {
        void loadBackends({ minIntervalMs: 2_000, silent: true })
      }}
      contextUsage={contextUsage}
      onCompact={sessionId ? handleCompact : undefined}
      onClearContext={sessionId ? handleClearContext : undefined}
      compacting={isCompacting}
      selectedSkill={selectedSkill}
      onSelectedSkillChange={setSelectedSkill}
      maxHeight={isDesktop ? 160 : 120}
      minHeight={44}
    />
  )

  const chatColumnRef = useRef<HTMLDivElement>(null)
  const composerDockRef = useRef<HTMLDivElement>(null)
  const showComposerDock = !isWelcomeMode && !noLlmContent

  useLayoutEffect(() => {
    const col = chatColumnRef.current
    if (!col) return
    if (!showComposerDock) {
      col.style.setProperty("--chat-dock-height", "0px")
      return
    }
    const dock = composerDockRef.current
    if (!dock) return
    let prevDockHeight = Math.ceil(dock.getBoundingClientRect().height)
    const syncDockHeight = () => {
      const h = Math.ceil(dock.getBoundingClientRect().height)
      col.style.setProperty("--chat-dock-height", `${h}px`)
      if (h > prevDockHeight && isPinnedToBottomRef.current) {
        requestAnimationFrame(() => {
          const el = scrollContainerRef.current
          if (el && isPinnedToBottomRef.current) {
            el.scrollTop = el.scrollHeight
          }
        })
      }
      prevDockHeight = h
    }
    syncDockHeight()
    if (typeof ResizeObserver === "undefined") return
    const ro = new ResizeObserver(syncDockHeight)
    ro.observe(dock)
    return () => {
      ro.disconnect()
    }
  }, [showComposerDock, isPinnedToBottomRef, scrollContainerRef])

  return (
    <>
      <div
        className={cn(
          "chat-mobile-shell fixed left-0 flex flex-row overflow-hidden bg-background transition-[right] duration-normal ease-out",
          isDesktop && "safe-top",
        )}
        style={{
          left: "calc(var(--app-sidebar-width, 0px) + var(--page-sidebar-width, 0px))",
          right: isDesktop ? "var(--dock-chat-width, 0px)" : "0px",
          top: "var(--visual-viewport-offset-top, 0px)",
          height: "var(--app-height, 100dvh)",
        }}
      >
        <ChatSidebarHost
          isDesktop={isDesktop}
          hasSessionsOrActive={sessions.length > 0 || !isWelcomeMode}
          sessionsLoaded={sessionsLoaded}
          sidebarOpen={sidebarOpen}
          onCloseMobileSidebar={() => setSidebarOpen(false)}
          pageSidebarSlot={pageSidebarSlot}
        />

        <div
          ref={chatColumnRef}
          className="relative flex min-h-0 flex-1 flex-col overflow-hidden"
        >
          {!isDesktop && (
            <ChatMobileHeader
              sidebarOpen={sidebarOpen}
              onOpenSidebar={() => setSidebarOpen(true)}
              title={mobileChatTitle}
              showNewChatAction={!noLlmContent}
              onNewChat={async () => {
                const id = await createSession()
                if (id) navigate(`/chat/${id}`)
              }}
            />
          )}

          <ChatViewportContent
            noLlmContent={noLlmContent}
            isWelcomeMode={isWelcomeMode}
            sessionsLoaded={sessionsLoaded}
            isLoadingSession={isLoadingSession}
            urlSessionId={urlSessionId}
            sessionId={sessionId}
            hasMessages={hasMessages}
            isDesktop={isDesktop}
            onBackdropClick={handleBackdropClick}
            onQuickAction={handleQuickAction}
            composerEl={composerEl}
            scrollContainerRef={scrollContainerRef}
            onScroll={handleScroll}
            filteredMessages={filteredMessages}
            user={user}
            isStreaming={isStreaming}
            isAutoContinuing={isAutoContinuing}
            streamingContent={streamingContent}
            streamingThinking={streamingThinking}
            streamingRoundThinking={streamingRoundThinking}
            streamingToolCalls={streamingToolCalls}
            roundContents={roundContents}
            currentRound={currentRound}
            streamStartedAt={streamStartedAt}
            streamingMessageId={streamingMessageId}
            hasEarlierHistory={hasEarlierHistory}
            loadingEarlier={loadingEarlier}
            onLoadEarlier={handleLoadEarlier}
            messagesEndRef={messagesEndRef}
            onReuseUserMessage={handleReuseUserMessage}
            onAttachReference={handleAttachReference}
            onInspectAttachment={isDesktop ? handleInspectAttachment : undefined}
            activeAttachmentId={isDesktop ? (inspectedAttachment?.id ?? null) : null}
            activeBackgroundTasks={activeBackgroundTasks}
            bgAutoWakeSuppressed={bgAutoWakeSuppressed}
            onStopBackgroundTask={stopBackgroundTask}
            showScrollPill={showScrollPill}
            onScrollToBottom={scrollToBottom}
          />

          {showComposerDock && (
            <ChatComposerDock
              dockRef={composerDockRef}
              connectionState={connectionState}
              onManualReconnect={() => ws.manualReconnect()}
              isStreaming={isStreaming}
              isLoadingSession={isLoadingSession}
              isCompacting={isCompacting}
              activeToolRound={activeToolRound}
              contextAction={contextAction}
              pendingBulkDeleteConfirm={pendingBulkDeleteConfirm}
              onConfirmBulkDelete={handleConfirmBulkDelete}
              onCancelBulkDelete={handleCancelBulkDelete}
              pendingAuthorizeConfirms={pendingAuthorizeConfirms}
              onConfirmAuthorize={handleConfirmAuthorize}
              deferredBackgroundTaskIds={deferredBackgroundTaskIds}
              onContinueDeferred={() => {
                void handleSend(undefined, { message: t("chat:backgroundTask.continuePrompt") })
              }}
              composerEl={composerEl}
            />
          )}
        </div>
      </div>

      {isDesktop && !isWelcomeMode && inspectedAttachment && (
        <ChatInspectorHost
          attachment={inspectedAttachment}
          onClose={() => setInspectedAttachment(null)}
          onAttachReference={handleAttachReference}
        />
      )}
    </>
  )
}
