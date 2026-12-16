import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type Dispatch,
  type SetStateAction,
} from "react"
import type { NavigateFunction } from "react-router-dom"
import { ws } from "@/lib/websocket"
import {
  shouldPruneTokenUsageCache,
  shouldRedirectMissingSession,
} from "@/lib/sessionRedirect"
import type { ErrorHandlerOptions } from "@/hooks/useErrorHandler"
import type { StandardError } from "@/lib/errors"
import type { ChatAttachment, ChatSession, Message } from "@/types"
import { readStoredTokenUsage, type TokenUsageSnapshot } from "./chatHelpers"

interface UseChatSessionLifecycleOptions {
  urlSessionId: string | undefined
  sessionId: string | null
  activeBackendId: string | null
  sessions: ChatSession[]
  sessionsHasMore: boolean
  messages: Message[]
  streamingContent: string
  streamingToolCallCount?: number
  isAutoContinuing?: boolean
  activeBackgroundTaskCount?: number
  loadBackends: () => void
  loadSessions: () => Promise<void>
  switchSession: (sessionId: string) => Promise<void>
  clearMessages: () => void
  loadEarlierHistory: () => Promise<boolean>
  navigate: NavigateFunction
  handleError: (error: StandardError, options?: ErrorHandlerOptions) => void
  setInspectedAttachment: Dispatch<SetStateAction<ChatAttachment | null>>
  setLastTokenUsage: Dispatch<SetStateAction<TokenUsageSnapshot | null>>
}

export function useChatSessionLifecycle({
  urlSessionId,
  sessionId,
  activeBackendId,
  sessions,
  sessionsHasMore,
  messages,
  streamingContent,
  streamingToolCallCount = 0,
  isAutoContinuing = false,
  activeBackgroundTaskCount = 0,
  loadBackends,
  loadSessions,
  switchSession,
  clearMessages,
  loadEarlierHistory,
  navigate,
  handleError,
  setInspectedAttachment,
  setLastTokenUsage,
}: UseChatSessionLifecycleOptions) {
  const hasLoadedBackends = useRef(false)
  const [sessionsLoaded, setSessionsLoaded] = useState(false)
  const [loadingEarlier, setLoadingEarlier] = useState(false)

  const scrollContainerRef = useRef<HTMLDivElement>(null)
  const isPinnedToBottomRef = useRef(true)
  const [showScrollPill, setShowScrollPill] = useState(false)
  const debouncedScrollRef = useRef<ReturnType<typeof setTimeout> | null>(null)

  useEffect(() => {
    if (!hasLoadedBackends.current) {
      hasLoadedBackends.current = true
      loadBackends()
      loadSessions().then(() => setSessionsLoaded(true))
    }
  }, [loadBackends, loadSessions])

  useEffect(() => {
    return () => {
      if (document.activeElement instanceof HTMLElement) {
        document.activeElement.blur()
      }
    }
  }, [])

  useEffect(() => {
    const handleFocus = () => {
      loadBackends()
    }
    window.addEventListener("focus", handleFocus)
    return () => window.removeEventListener("focus", handleFocus)
  }, [loadBackends])

  useEffect(() => {
    if (!shouldPruneTokenUsageCache(sessions, sessionsHasMore)) return
    const live = new Set(sessions.map((s) => s.sessionId))
    try {
      const stale: string[] = []
      for (let i = 0; i < localStorage.length; i++) {
        const key = localStorage.key(i)
        if (key?.startsWith("neomind:tokenUsage:")) {
          const sid = key.slice("neomind:tokenUsage:".length)
          if (!live.has(sid)) stale.push(key)
        }
      }
      stale.forEach((k) => localStorage.removeItem(k))
    } catch {
      /* storage unavailable */
    }
  }, [sessions, sessionsHasMore])

  useEffect(() => {
    if (urlSessionId) {
      isPinnedToBottomRef.current = true
      switchSession(urlSessionId).catch((err) => {
        handleError(err, { operation: "Load session from URL", showToast: false })
      })
    } else {
      clearMessages()
      setInspectedAttachment(null)
    }
    setLastTokenUsage(readStoredTokenUsage(urlSessionId))
  }, [
    urlSessionId,
    switchSession,
    handleError,
    clearMessages,
    setInspectedAttachment,
    setLastTokenUsage,
  ])

  useEffect(() => {
    if (!sessionsLoaded) return
    const currentPath = window.location.pathname
    if (
      shouldRedirectMissingSession({
        urlSessionId,
        sessionsLoaded,
        sessions,
        sessionsHasMore,
      })
    ) {
      navigate("/chat", { replace: true })
      return
    }
    if (currentPath === "/") {
      navigate("/chat", { replace: true })
    }
  }, [urlSessionId, sessions, sessionsHasMore, navigate, sessionsLoaded])

  useEffect(() => {
    if (sessionId) {
      ws.setSessionId(sessionId)
    }
  }, [sessionId])

  useEffect(() => {
    ws.setActiveBackend(activeBackendId)
  }, [activeBackendId])

  const handleScroll = useCallback(() => {
    const container = scrollContainerRef.current
    if (!container) return
    const distanceFromBottom = container.scrollHeight - container.scrollTop - container.clientHeight
    isPinnedToBottomRef.current = distanceFromBottom < 80
    setShowScrollPill(distanceFromBottom > 120)
  }, [])

  const scrollToBottom = useCallback(() => {
    const container = scrollContainerRef.current
    if (container) {
      isPinnedToBottomRef.current = true
      setShowScrollPill(false)
      container.scrollTo({ top: container.scrollHeight, behavior: "smooth" })
    }
  }, [])

  useEffect(() => {
    isPinnedToBottomRef.current = true
    setShowScrollPill(false)
  }, [urlSessionId])

  useEffect(() => {
    if (!isPinnedToBottomRef.current) return
    if (debouncedScrollRef.current) {
      clearTimeout(debouncedScrollRef.current)
    }
    debouncedScrollRef.current = setTimeout(() => {
      scrollToBottom()
    }, 100)
    return () => {
      if (debouncedScrollRef.current) {
        clearTimeout(debouncedScrollRef.current)
      }
    }
  }, [
    messages,
    streamingContent,
    streamingToolCallCount,
    isAutoContinuing,
    activeBackgroundTaskCount,
    scrollToBottom,
  ])

  const handleLoadEarlier = useCallback(async () => {
    if (loadingEarlier) return
    setLoadingEarlier(true)
    const container = scrollContainerRef.current
    const prevHeight = container?.scrollHeight ?? 0
    const prevTop = container?.scrollTop ?? 0
    try {
      const loaded = await loadEarlierHistory()
      if (loaded && container) {
        requestAnimationFrame(() => {
          container.scrollTop = prevTop + (container.scrollHeight - prevHeight)
        })
      }
    } finally {
      setLoadingEarlier(false)
    }
  }, [loadingEarlier, loadEarlierHistory])

  return {
    sessionsLoaded,
    loadingEarlier,
    scrollContainerRef,
    isPinnedToBottomRef,
    showScrollPill,
    setShowScrollPill,
    handleScroll,
    scrollToBottom,
    handleLoadEarlier,
  }
}
