import type { ReactNode, RefObject } from "react"
import { useTranslation } from "react-i18next"
import { Loader2 } from "lucide-react"
import { cn } from "@/lib/utils"
import { WelcomeArea } from "@/components/chat/WelcomeArea"
import { ChatMessages } from "@/components/chat/ChatMessages"
import { ChatScrollPill } from "@/components/chat/ChatScrollPill"
import type {
  BackgroundTaskInfo,
  ChatAttachment,
  ChatReference,
  Message,
  ToolCall,
  UserInfo,
} from "@/types"

interface ChatViewportContentProps {
  noLlmContent: ReactNode
  isWelcomeMode: boolean
  sessionsLoaded: boolean
  isLoadingSession: boolean
  urlSessionId: string | undefined
  sessionId: string | null
  hasMessages: boolean
  isDesktop: boolean
  onBackdropClick: () => void
  onQuickAction: (prompt: string) => void
  composerEl: ReactNode
  scrollContainerRef: RefObject<HTMLDivElement>
  onScroll: () => void
  filteredMessages: Message[]
  user: UserInfo | null
  isStreaming: boolean
  isAutoContinuing?: boolean
  streamingContent: string
  streamingThinking: string
  streamingRoundThinking: Record<number, string>
  streamingToolCalls: ToolCall[]
  roundContents: Record<number, string>
  currentRound: number
  streamStartedAt?: number | null
  streamingMessageId: string | null
  hasEarlierHistory: boolean
  loadingEarlier: boolean
  onLoadEarlier: () => void
  messagesEndRef: RefObject<HTMLDivElement>
  onReuseUserMessage: (message: Message) => void
  onAttachReference: (ref: ChatReference) => void
  onInspectAttachment?: (attachment: ChatAttachment) => void
  activeAttachmentId: string | null
  activeBackgroundTasks?: BackgroundTaskInfo[]
  bgAutoWakeSuppressed?: boolean
  onStopBackgroundTask?: (taskId: string) => void
  showScrollPill: boolean
  onScrollToBottom: () => void
}

function isInteractiveTarget(target: EventTarget | null): boolean {
  return Boolean(
    (target as HTMLElement | null)?.closest(
      'button, a, input, textarea, [role="button"], [data-chat-composer]',
    ),
  )
}

export function ChatViewportContent({
  noLlmContent,
  isWelcomeMode,
  sessionsLoaded,
  isLoadingSession,
  urlSessionId,
  sessionId,
  hasMessages,
  isDesktop,
  onBackdropClick,
  onQuickAction,
  composerEl,
  scrollContainerRef,
  onScroll,
  filteredMessages,
  user,
  isStreaming,
  isAutoContinuing,
  streamingContent,
  streamingThinking,
  streamingRoundThinking,
  streamingToolCalls,
  roundContents,
  currentRound,
  streamStartedAt,
  streamingMessageId,
  hasEarlierHistory,
  loadingEarlier,
  onLoadEarlier,
  messagesEndRef,
  onReuseUserMessage,
  onAttachReference,
  onInspectAttachment,
  activeAttachmentId,
  activeBackgroundTasks,
  bgAutoWakeSuppressed,
  onStopBackgroundTask,
  showScrollPill,
  onScrollToBottom,
}: ChatViewportContentProps) {
  const { t } = useTranslation(["common", "chat"])

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      {noLlmContent ? (
        noLlmContent
      ) : isWelcomeMode && !sessionsLoaded ? (
        <div className="flex min-h-0 flex-1 items-center justify-center">
          <div className="flex items-center gap-2 text-muted-foreground">
            <Loader2 className="h-5 w-5 animate-spin" />
            <span className="text-sm">{t("common:loading")}</span>
          </div>
        </div>
      ) : isWelcomeMode ? (
        <div
          className={cn(
            "touch-scroll flex min-h-0 flex-1 flex-col overflow-y-auto px-4 pb-[calc(0.75rem+env(safe-area-inset-bottom,0px))] sm:px-6 sm:py-6",
            isDesktop
              ? "pt-14"
              : "pt-[calc(4rem+env(safe-area-inset-top,0px)+var(--titlebar-inset,0px)+0.5rem)]",
          )}
          onClick={(e) => {
            if (isInteractiveTarget(e.target)) return
            onBackdropClick()
          }}
        >
          <WelcomeArea className="min-h-full" onQuickAction={onQuickAction}>
            {composerEl}
          </WelcomeArea>
        </div>
      ) : isLoadingSession || (urlSessionId && sessionId !== urlSessionId) ? (
        <div
          className={cn(
            "min-h-0 flex-1 overflow-y-auto px-4",
            isDesktop
              ? "pt-12 pb-[calc(var(--chat-dock-height,7.5rem)+0.75rem)]"
              : "pt-[calc(4rem+env(safe-area-inset-top,0px)+var(--titlebar-inset,0px)+0.5rem)] pb-[calc(var(--chat-dock-height,5.5rem)+0.5rem)]",
          )}
        >
          <div className="max-w-3xl mx-auto space-y-4 sm:space-y-6">
            <div className="flex gap-2 sm:gap-3 justify-end animate-pulse">
              <div className="max-w-[85%] sm:max-w-[80%]">
                <div className="rounded-lg px-3 py-2 sm:px-4 sm:py-3 bg-muted">
                  <div className="h-4 w-48 bg-muted rounded" />
                </div>
              </div>
              <div className="flex-shrink-0 w-6 h-6 sm:w-8 sm:h-8 rounded-lg bg-muted" />
            </div>
            <div className="flex gap-2 sm:gap-3 justify-start animate-pulse">
              <div className="flex-shrink-0 w-6 h-6 sm:w-8 sm:h-8 rounded-lg bg-muted" />
              <div className="max-w-[85%] sm:max-w-[80%]">
                <div className="rounded-lg px-3 py-2 sm:px-4 sm:py-3 bg-muted">
                  <div className="space-y-2">
                    <div className="h-4 w-full bg-muted rounded" />
                    <div className="h-4 w-3/4 bg-muted rounded" />
                    <div className="h-4 w-1/2 bg-muted rounded" />
                  </div>
                </div>
              </div>
            </div>
            <div className="flex gap-2 sm:gap-3 justify-end animate-pulse">
              <div className="max-w-[85%] sm:max-w-[80%]">
                <div className="rounded-lg px-3 py-2 sm:px-4 sm:py-3 bg-muted">
                  <div className="h-4 w-32 bg-muted rounded" />
                </div>
              </div>
              <div className="flex-shrink-0 w-6 h-6 sm:w-8 sm:h-8 rounded-lg bg-muted" />
            </div>
          </div>
        </div>
      ) : hasMessages ? (
        <div className="relative min-h-0 flex-1">
          <div
            ref={scrollContainerRef}
            onScroll={onScroll}
            className={cn(
              "touch-scroll h-full overflow-y-auto px-4",
              isDesktop
                ? "pt-6 md:pt-20 pb-[calc(var(--chat-dock-height,7.5rem)+0.75rem)]"
                : "pt-[calc(4rem+env(safe-area-inset-top,0px)+var(--titlebar-inset,0px)+0.5rem)] pb-[calc(var(--chat-dock-height,5.5rem)+0.5rem)]",
            )}
            onClick={(e) => {
              if (isInteractiveTarget(e.target)) return
              onBackdropClick()
            }}
          >
            <ChatMessages
              messages={filteredMessages}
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
              onLoadEarlier={onLoadEarlier}
              endRef={messagesEndRef}
              onReuseUserMessage={onReuseUserMessage}
              onAttachReference={onAttachReference}
              onInspectAttachment={onInspectAttachment}
              activeAttachmentId={activeAttachmentId}
              activeBackgroundTasks={activeBackgroundTasks}
              bgAutoWakeSuppressed={bgAutoWakeSuppressed}
              onStopBackgroundTask={onStopBackgroundTask}
            />
          </div>
          <ChatScrollPill
            visible={showScrollPill}
            hasNewContent={isStreaming}
            onClick={onScrollToBottom}
            className={
              isDesktop
                ? "bottom-[calc(var(--chat-dock-height,7.5rem)+0.75rem)]"
                : "bottom-[calc(var(--chat-dock-height,5.5rem)+0.5rem)]"
            }
          />
        </div>
      ) : (
        <div
          className={cn(
            "flex min-h-0 flex-1 items-center justify-center px-4",
            isDesktop
              ? "pt-6 pb-[calc(var(--chat-dock-height,7.5rem)+0.75rem)]"
              : "pt-[calc(4rem+env(safe-area-inset-top,0px)+var(--titlebar-inset,0px))] pb-[calc(var(--chat-dock-height,5.5rem)+0.5rem)]",
          )}
          onClick={(e) => {
            if (isInteractiveTarget(e.target)) return
            onBackdropClick()
          }}
        >
          <div className="max-w-md space-y-2 text-center">
            <div>
              <h3 className="text-xl font-semibold tracking-tight">{t("chat:input.newChat")}</h3>
              <p className="text-sm text-muted-foreground mt-1">
                {t("chat:input.startNewConversation")}
              </p>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
