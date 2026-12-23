import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type Dispatch,
  type SetStateAction,
} from "react"
import { useTranslation } from "react-i18next"
import { useStore } from "@/store"
import { useToast } from "@/hooks/use-toast"
import { useChatStream, type RestoreExtras } from "@/hooks/useChatStream"
import { generateId } from "@/lib/id"
import { ws, type ConnectionState } from "@/lib/websocket"
import { api } from "@/lib/api"
import { normalizeTimestampMs } from "@/lib/utils/format"
import type { ContextActionState } from "@/components/chat/ContextActionStatus"
import type { Message } from "@/types"
import {
  WELCOME_DETACHED,
  persistTokenUsage,
  type TokenUsageSnapshot,
} from "./chatHelpers"

interface UseChatStreamControllerOptions {
  sessionId: string | null
  urlSessionId: string | undefined
  addMessage: (message: Message) => void
  switchSession: (sessionId: string) => Promise<void>
  refreshCurrentSession: () => Promise<void>
  setLastTokenUsage: Dispatch<SetStateAction<TokenUsageSnapshot | null>>
  isCompacting: boolean
  setIsCompacting: Dispatch<SetStateAction<boolean>>
  contextAction: ContextActionState | null
  setContextAction: Dispatch<SetStateAction<ContextActionState | null>>
}

export function useChatStreamController({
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
}: UseChatStreamControllerOptions) {
  const { t } = useTranslation(["common", "chat"])
  const { toast } = useToast()
  const historyTruncatedStateRef = useRef<{
    sessionId: string
    lastDropped: number
    lastBucket: number
  } | null>(null)

  const [resumedPendingStream, setResumedPendingStream] = useState<string | null>(null)
  const [connectionState, setConnectionState] = useState<ConnectionState>({ status: "disconnected" })
  const onStreamResyncRef = useRef<() => void>(() => {})
  const activeSessionIdRef = useRef(sessionId)
  activeSessionIdRef.current = sessionId

  useEffect(() => {
    if (contextAction?.phase !== "done" && contextAction?.phase !== "failed") return
    const timer = window.setTimeout(() => setContextAction(null), 3200)
    return () => window.clearTimeout(timer)
  }, [contextAction, setContextAction])

  const stream = useChatStream({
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
    sessionId: urlSessionId ? sessionId : WELCOME_DETACHED,
    onCancelled: () => {
      setResumedPendingStream(null)
    },
    onStalled: () => {
      setResumedPendingStream(null)
      void refreshCurrentSession()
    },
    onEnd: (result) => {
      setResumedPendingStream(null)
      const emptyStatusOnly =
        !result.content &&
        !result.thinking &&
        result.toolCalls.length === 0 &&
        (result.goalStatus != null || result.endReason != null)
      if (result.interrupted || emptyStatusOnly) {
        const originSessionId = useStore.getState().sessionId
        void (async () => {
          const turnStart = useStore
            .getState()
            .messages.filter((m) => m.role === "user")
            .pop()?.timestamp
          await refreshCurrentSession()
          if (originSessionId && useStore.getState().sessionId !== originSessionId) {
            return
          }
          if (turnStart == null) return
          const turnStartMs = normalizeTimestampMs(turnStart)
          if (turnStartMs == null) return
          const generationMs = Date.now() - turnStartMs
          useStore.setState((s) => {
            if (originSessionId && s.sessionId !== originSessionId) {
              return s
            }
            const messages = [...s.messages]
            for (let i = messages.length - 1; i >= 0; i--) {
              if (messages[i].role === "assistant") {
                messages[i] = { ...messages[i], generationMs }
                break
              }
            }
            return { messages }
          })
        })()
        return
      }
      const completeMessage: Message = {
        id: result.id,
        role: "assistant",
        content: result.content,
        timestamp: Date.now(),
        generationMs: result.generationMs,
        thinking: result.thinking,
        tool_calls: result.toolCalls.length > 0 ? result.toolCalls : undefined,
        round_contents: result.roundContents,
        round_thinking: result.roundThinking,
        systemNotes: result.systemNotes,
        goalStatus: result.goalStatus,
        endReason: result.endReason,
        attachments: result.attachments,
      }
      addMessage(completeMessage)
      const droppedMessages =
        result.truncation?.droppedMessages ?? (result.historyTruncated ? 1 : 0)
      if (droppedMessages > 0 && sessionId) {
        const ratio =
          typeof result.truncation?.usageRatio === "number"
            ? result.truncation.usageRatio
            : typeof result.usageRatio === "number"
              ? result.usageRatio
              : undefined
        const bucket = ratio != null ? (ratio >= 0.8 ? 2 : ratio >= 0.6 ? 1 : 0) : 0
        const prev = historyTruncatedStateRef.current
        const shouldToast =
          !prev ||
          prev.sessionId !== sessionId ||
          droppedMessages >= prev.lastDropped + 5 ||
          bucket > prev.lastBucket
        if (shouldToast) {
          historyTruncatedStateRef.current = {
            sessionId,
            lastDropped: droppedMessages,
            lastBucket: Math.max(prev && prev.sessionId === sessionId ? prev.lastBucket : 0, bucket),
          }
          const title = ratio != null
            ? t("chat:context.historyTruncatedWithRatio", {
                count: droppedMessages,
                percent: Math.round(ratio * 100),
              })
            : t("chat:context.historyTruncated", { count: droppedMessages })
          toast({ title })
        }
      }
    },
    onError: (message) => {
      addMessage({
        id: generateId(),
        role: "assistant",
        content: `**Error**: ${message}`,
        timestamp: Date.now(),
      })
    },
    onWarning: (message) => {
      addMessage({
        id: generateId(),
        role: "assistant",
        content: `**Warning**: ${message}`,
        timestamp: Date.now(),
        isPartial: true,
      })
    },
    onTokenUsage: (usage, sid) => {
      setLastTokenUsage(usage)
      persistTokenUsage(sid || urlSessionId, usage)
    },
    onRawEvent: (data) => {
      if (
        (data.type === "session_created" || data.type === "session_switched") &&
        data.sessionId &&
        data.sessionId !== sessionId
      ) {
        void switchSession(data.sessionId)
      }
    },
    onStreamResync: () => onStreamResyncRef.current(),
  })

  const { hardReset, restore, restoreIfBehind, isStreaming, streamingToolCalls, syncBackgroundTasks } = stream

  const resumePending = useCallback(
    (
      sid: string,
      content: string,
      thinking: string,
      extras?: RestoreExtras & { currentRound?: number },
    ) => {
      hardReset()
      restore(content, thinking, extras)
      setResumedPendingStream(sid)
    },
    [hardReset, restore],
  )

  const activeToolRound =
    streamingToolCalls.length > 0
      ? (streamingToolCalls[streamingToolCalls.length - 1].round ?? null)
      : null

  useEffect(() => {
    let cancelled = false
    onStreamResyncRef.current = () => {
      if (!sessionId || !urlSessionId) return
      const targetSid = sessionId
      const wasStreaming = stream.isStreamingRef.current
      const startMsgs = useStore.getState().messages ?? []
      const startLen = startMsgs.length
      const startLastId = startMsgs[startLen - 1]?.id ?? null
      api.getPendingStream(targetSid).then((result) => {
        if (cancelled || activeSessionIdRef.current !== targetSid) return
        syncBackgroundTasks(result?.runningBackgroundTasks, result?.autoWakeSuppressed)
        if (result?.hasPending) {
          const extras: RestoreExtras = {
            toolCalls: result.toolCalls,
            roundContents: result.roundContents,
            currentRound: result.currentRound,
            isAutoContinue: result.isAutoContinue,
          }
          if (stream.isStreamingRef.current) {
            restoreIfBehind(result.content || "", result.thinking || "", extras)
            setResumedPendingStream(targetSid)
          } else {
            resumePending(targetSid, result.content || "", result.thinking || "", extras)
          }
        } else {
          const curMsgs = useStore.getState().messages ?? []
          const curLastId = curMsgs[curMsgs.length - 1]?.id ?? null
          const newLocalTurnStarted =
            (!wasStreaming && stream.isStreamingRef.current) ||
            curMsgs.length > startLen ||
            (curLastId !== startLastId && curMsgs.length >= startLen)
          if (newLocalTurnStarted) return
          if (wasStreaming && stream.isStreamingRef.current) {
            setResumedPendingStream(null)
            hardReset()
          }
          void refreshCurrentSession()
        }
      }).catch(() => {})
    }
    return () => {
      cancelled = true
    }
  }, [
    sessionId,
    urlSessionId,
    resumePending,
    restoreIfBehind,
    syncBackgroundTasks,
    hardReset,
    refreshCurrentSession,
    stream.isStreamingRef,
  ])

  // Pending-stream recovery, path 1: reconnect while viewing a session
  useEffect(() => {
    let cancelled = false
    const unsubscribe = ws.onConnection((connected, isReconnect) => {
      if (connected && isReconnect && sessionId && urlSessionId) {
        api.getPendingStream(sessionId).then((result) => {
          if (cancelled) return
          syncBackgroundTasks(result?.runningBackgroundTasks, result?.autoWakeSuppressed)
          if (result?.hasPending) {
            const extras: RestoreExtras = {
              toolCalls: result.toolCalls,
              roundContents: result.roundContents,
              currentRound: result.currentRound,
              isAutoContinue: result.isAutoContinue,
            }
            if (stream.isStreamingRef.current) {
              restoreIfBehind(result.content || "", result.thinking || "", extras)
              setResumedPendingStream(sessionId)
            } else {
              resumePending(sessionId, result.content || "", result.thinking || "", extras)
            }
          } else {
            if (stream.isStreamingRef.current) {
              setResumedPendingStream(null)
              hardReset()
            }
            // An idle or recently completed auto-continuation may have finished while disconnected.
            void refreshCurrentSession()
          }
        }).catch(() => {})
      }
    })
    return () => {
      cancelled = true
      void unsubscribe()
    }
  }, [sessionId, urlSessionId, resumePending, restoreIfBehind, hardReset, syncBackgroundTasks, refreshCurrentSession, stream.isStreamingRef])

  // Pending-stream recovery, path 2: session enter / mount / switch
  useEffect(() => {
    setResumedPendingStream(null)
    if (!sessionId || !urlSessionId) return
    let cancelled = false
    const optimisticTurn = useStore.getState().pendingTurnHint === sessionId
    if (optimisticTurn) {
      useStore.getState().setPendingTurnHint(null)
      if (!stream.isStreamingRef.current) {
        restore("", "", {})
      }
    }
    const OPTIMISTIC_PENDING_RETRIES = 5
    let attempts = 0
    let retryTimer: ReturnType<typeof setTimeout> | null = null
    const settleDeadTurn = () => {
      if (optimisticTurn && (!stream.isStreamingRef.current || stream.interruptedRef.current)) {
        hardReset()
        void refreshCurrentSession()
      }
    }
    const checkPending = () => {
      api.getPendingStream(sessionId).then((result) => {
        if (cancelled) return
        syncBackgroundTasks(result?.runningBackgroundTasks, result?.autoWakeSuppressed)
        if (result?.hasPending) {
          const extras: RestoreExtras = {
            toolCalls: result.toolCalls,
            roundContents: result.roundContents,
            currentRound: result.currentRound,
            isAutoContinue: result.isAutoContinue,
          }
          if (stream.isStreamingRef.current && !stream.interruptedRef.current) {
            restoreIfBehind(result.content || "", result.thinking || "", extras)
            setResumedPendingStream(sessionId)
          } else {
            resumePending(sessionId, result.content || "", result.thinking || "", extras)
          }
          return
        }
        if (optimisticTurn && !stream.isStreamingRef.current && attempts < OPTIMISTIC_PENDING_RETRIES) {
          attempts += 1
          retryTimer = setTimeout(checkPending, 1000)
          return
        }
        settleDeadTurn()
      }).catch(() => {
        if (cancelled) return
        if (optimisticTurn && !stream.isStreamingRef.current && attempts < OPTIMISTIC_PENDING_RETRIES) {
          attempts += 1
          retryTimer = setTimeout(checkPending, 1000)
          return
        }
        settleDeadTurn()
      })
    }
    checkPending()
    return () => {
      cancelled = true
      if (retryTimer) clearTimeout(retryTimer)
    }
  }, [sessionId, urlSessionId, resumePending, restore, restoreIfBehind, hardReset, refreshCurrentSession, syncBackgroundTasks, stream.isStreamingRef, stream.interruptedRef])

  // Detached-turn poll (3s interval, 60s stall cap)
  useEffect(() => {
    if (!resumedPendingStream || resumedPendingStream !== sessionId) return
    let stopped = false
    let lastLen = -1
    let stallTicks = 0
    const timer = setInterval(() => {
      if (stopped) return
      api.getPendingStream(resumedPendingStream).then((result) => {
        if (stopped) return
        syncBackgroundTasks(result?.runningBackgroundTasks, result?.autoWakeSuppressed)
        if (result?.hasPending) {
          const len =
            (result.content || "").length +
            (result.thinking || "").length +
            (result.toolCalls?.length ?? 0) +
            Object.values(result.roundContents || {}).reduce((a, b) => a + b.length, 0)
          if (len > lastLen) {
            lastLen = len
            stallTicks = 0
          } else if (result.isActive === true) {
            stallTicks = 0
          } else {
            stallTicks += 1
          }
          restoreIfBehind(result.content || "", result.thinking || "", {
            toolCalls: result.toolCalls,
            roundContents: result.roundContents,
            currentRound: result.currentRound,
            isAutoContinue: result.isAutoContinue,
          })
          if (stallTicks >= 20) {
            setResumedPendingStream(null)
            hardReset()
            void refreshCurrentSession()
          }
        } else {
          setResumedPendingStream(null)
          hardReset()
          void refreshCurrentSession()
        }
      }).catch(() => {
        if (stopped) return
        stallTicks += 1
        if (stallTicks >= 20) {
          setResumedPendingStream(null)
          hardReset()
          void refreshCurrentSession()
        }
      })
    }, 3000)
    return () => {
      stopped = true
      clearInterval(timer)
    }
  }, [resumedPendingStream, sessionId, restoreIfBehind, hardReset, refreshCurrentSession, syncBackgroundTasks])

  useEffect(() => {
    const unsubscribe = ws.onStateChange(setConnectionState)
    return () => {
      void unsubscribe()
    }
  }, [])

  useEffect(() => {
    if (connectionState.status === "connected") return
    if (!isStreaming || !sessionId || !urlSessionId) return
    setResumedPendingStream(sessionId)
  }, [connectionState.status, isStreaming, sessionId, urlSessionId])

  // Recovery & safety guard for `isCompacting`
  useEffect(() => {
    if (!isCompacting) return
    let cancelled = false
    const safetyTimer = window.setTimeout(() => {
      if (cancelled) return
      setIsCompacting(false)
      setContextAction((prev) => (prev?.phase === "running" ? { phase: "failed" } : prev))
    }, 180_000)

    const reconcile = () => {
      if (!sessionId || cancelled) return
      api.getSession(sessionId).then((res) => {
        if (cancelled) return
        if (res && res.isCompacting === false) {
          setIsCompacting(false)
          setContextAction((prev) => (prev?.phase === "running" ? null : prev))
          void refreshCurrentSession()
        }
      }).catch(() => {})
    }

    let firstInvocation = true
    let pollTimer: number | null = null
    const unsubscribe = ws.onStateChange((state) => {
      if (firstInvocation) {
        firstInvocation = false
        if (state.status !== "connected" && pollTimer === null) {
          pollTimer = window.setInterval(reconcile, 4000)
        }
        return
      }
      if (state.status === "connected") {
        if (pollTimer !== null) {
          window.clearInterval(pollTimer)
          pollTimer = null
        }
        reconcile()
      } else if (pollTimer === null) {
        pollTimer = window.setInterval(reconcile, 4000)
      }
    })
    return () => {
      cancelled = true
      window.clearTimeout(safetyTimer)
      if (pollTimer !== null) window.clearInterval(pollTimer)
      void unsubscribe()
    }
  }, [isCompacting, sessionId, refreshCurrentSession, setContextAction, setIsCompacting])

  useEffect(() => {
    if (!urlSessionId) return
    let cancelled = false
    api.getSession(urlSessionId).then((res) => {
      if (!cancelled && res?.isCompacting === true) {
        setIsCompacting(true)
        setContextAction((prev) => prev ?? { phase: "running" })
      }
    }).catch(() => {})
    return () => {
      cancelled = true
    }
  }, [urlSessionId, setContextAction, setIsCompacting])

  return {
    ...stream,
    activeToolRound,
    connectionState,
    setResumedPendingStream,
  }
}
