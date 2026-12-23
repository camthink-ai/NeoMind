import { useEffect, useState, type Dispatch, type MutableRefObject, type SetStateAction } from "react"
import { useTranslation } from "react-i18next"
import { generateId } from "@/lib/id"
import { ws } from "@/lib/websocket"
import { api } from "@/lib/api"
import { mergeMessagesForDisplay as mergeAssistantMessages } from "@/lib/messageUtils"
import type { RestoreExtras } from "@/hooks/useChatStream"
import type { BackgroundTaskInfo, Message } from "@/types"
import { syncPanelHistoryPreservingKeys } from "./panelMessageHelpers"
import type { ContextActionState } from "../ContextActionStatus"

interface UsePanelConnectionGuardsOptions {
  resumedPendingPanel: string | null
  setResumedPendingPanel: Dispatch<SetStateAction<string | null>>
  panelSessionIdRef: MutableRefObject<string | null>
  isStreamingRef: MutableRefObject<boolean>
  sendInProgressRef: MutableRefObject<boolean>
  historySyncEpochRef: MutableRefObject<number>
  bumpHistorySyncEpoch: () => number
  restore: (content: string, thinking: string, extras?: RestoreExtras) => void
  restoreIfBehind: (content: string, thinking: string, extras?: RestoreExtras) => void
  syncBackgroundTasks: (tasks?: BackgroundTaskInfo[], autoWakeSuppressed?: boolean) => void
  hardReset: () => void
  setPanelMessages: Dispatch<SetStateAction<Message[]>>
  addPanelMessage: (msg: Message) => void
  isCompacting: boolean
  isCompactingRef: MutableRefObject<boolean>
  setIsCompacting: Dispatch<SetStateAction<boolean>>
  setContextAction: Dispatch<SetStateAction<ContextActionState | null>>
  onStreamResyncRef: MutableRefObject<() => void>
  supportsMultimodal: boolean
}

export function usePanelConnectionGuards({
  resumedPendingPanel,
  setResumedPendingPanel,
  panelSessionIdRef,
  isStreamingRef,
  sendInProgressRef,
  historySyncEpochRef,
  bumpHistorySyncEpoch,
  restore,
  restoreIfBehind,
  syncBackgroundTasks,
  hardReset,
  setPanelMessages,
  addPanelMessage,
  isCompacting,
  isCompactingRef,
  setIsCompacting,
  setContextAction,
  onStreamResyncRef,
  supportsMultimodal,
}: UsePanelConnectionGuardsOptions) {
  const { t } = useTranslation(["chat", "common"])

  useEffect(() => {
    onStreamResyncRef.current = () => {
      const sid = panelSessionIdRef.current
      if (!sid) return
      api
        .getPendingStream(sid)
        .then((result) => {
          if (panelSessionIdRef.current !== sid) return
          syncBackgroundTasks(result?.runningBackgroundTasks, result?.autoWakeSuppressed)
          if (result?.hasPending) {
            const extras = {
              toolCalls: result.toolCalls,
              roundContents: result.roundContents,
              currentRound: result.currentRound,
              isAutoContinue: result.isAutoContinue,
            }
            if (isStreamingRef.current) {
              restoreIfBehind(result.content || "", result.thinking || "", extras)
            } else {
              restore(result.content || "", result.thinking || "", extras)
            }
            setResumedPendingPanel(sid)
          } else {
            if (isStreamingRef.current && !sendInProgressRef.current) {
              setResumedPendingPanel(null)
              hardReset()
            }
            if (!sendInProgressRef.current) {
              const epoch = bumpHistorySyncEpoch()
              api
                .getSessionHistory(sid, undefined, { skipErrorToast: true })
                .then((r) => {
                  if (
                    panelSessionIdRef.current !== sid ||
                    historySyncEpochRef.current !== epoch ||
                    isStreamingRef.current ||
                    sendInProgressRef.current
                  ) {
                    return
                  }
                  setPanelMessages((prev) => syncPanelHistoryPreservingKeys(prev, r.messages || []))
                })
                .catch(() => {})
            }
          }
        })
        .catch(() => {})
    }
  }, [
    onStreamResyncRef,
    panelSessionIdRef,
    setResumedPendingPanel,
    restore,
    restoreIfBehind,
    hardReset,
    syncBackgroundTasks,
    isStreamingRef,
    sendInProgressRef,
    historySyncEpochRef,
    bumpHistorySyncEpoch,
    setPanelMessages,
  ])

  // Reconnect recovery for side panel (e.g. idle bg task finished while offline)
  useEffect(() => {
    let cancelled = false
    const unsubscribe = ws.onConnection?.((connected, isReconnect) => {
      const sid = panelSessionIdRef.current
      if (!connected || !isReconnect || !sid) return
      api
        .getPendingStream(sid)
        .then((result) => {
          if (cancelled || panelSessionIdRef.current !== sid) return
          syncBackgroundTasks(result?.runningBackgroundTasks, result?.autoWakeSuppressed)
          if (result?.hasPending) {
            const extras = {
              toolCalls: result.toolCalls,
              roundContents: result.roundContents,
              currentRound: result.currentRound,
              isAutoContinue: result.isAutoContinue,
            }
            if (isStreamingRef.current) {
              restoreIfBehind(result.content || "", result.thinking || "", extras)
            } else {
              restore(result.content || "", result.thinking || "", extras)
            }
            setResumedPendingPanel(sid)
          } else {
            const wasStreaming = isStreamingRef.current
            if (wasStreaming && !sendInProgressRef.current) {
              setResumedPendingPanel(null)
              hardReset()
            }
            if ((wasStreaming || !isStreamingRef.current) && !sendInProgressRef.current) {
              const epoch = bumpHistorySyncEpoch()
              api
                .getSessionHistory(sid, undefined, { skipErrorToast: true })
                .then((r) => {
                  if (
                    cancelled ||
                    panelSessionIdRef.current !== sid ||
                    historySyncEpochRef.current !== epoch ||
                    isStreamingRef.current ||
                    sendInProgressRef.current
                  ) {
                    return
                  }
                  setPanelMessages((prev) => syncPanelHistoryPreservingKeys(prev, r.messages || []))
                })
                .catch(() => {})
            }
          }
        })
        .catch(() => {})
    })
    return () => {
      cancelled = true
      void unsubscribe?.()
    }
  }, [
    panelSessionIdRef,
    restore,
    restoreIfBehind,
    hardReset,
    syncBackgroundTasks,
    setResumedPendingPanel,
    isStreamingRef,
    sendInProgressRef,
    historySyncEpochRef,
    bumpHistorySyncEpoch,
    setPanelMessages,
  ])

  // Detached-turn poll for a resumed panel turn
  useEffect(() => {
    if (!resumedPendingPanel) return
    if (panelSessionIdRef.current !== resumedPendingPanel) {
      setResumedPendingPanel(null)
      return
    }
    let stopped = false
    let lastLen = -1
    let stallTicks = 0
    const timer = setInterval(() => {
      if (stopped) return
      api.getPendingStream(resumedPendingPanel).then((result) => {
        if (stopped || panelSessionIdRef.current !== resumedPendingPanel) return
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
            setResumedPendingPanel(null)
            hardReset()
            const epoch = bumpHistorySyncEpoch()
            api
              .getSessionHistory(resumedPendingPanel, undefined, { skipErrorToast: true })
              .then((r) => {
                if (
                  stopped ||
                  panelSessionIdRef.current !== resumedPendingPanel ||
                  historySyncEpochRef.current !== epoch ||
                  isStreamingRef.current ||
                  sendInProgressRef.current
                ) {
                  return
                }
                setPanelMessages((prev) => syncPanelHistoryPreservingKeys(prev, r.messages || []))
              })
              .catch(() => {})
          }
        } else {
          setResumedPendingPanel(null)
          hardReset()
          const epoch = bumpHistorySyncEpoch()
          api
            .getSessionHistory(resumedPendingPanel, undefined, { skipErrorToast: true })
            .then((r) => {
              if (
                stopped ||
                panelSessionIdRef.current !== resumedPendingPanel ||
                historySyncEpochRef.current !== epoch ||
                isStreamingRef.current ||
                sendInProgressRef.current
              ) {
                return
              }
              setPanelMessages(mergeAssistantMessages(r.messages || []))
            })
            .catch(() => {})
        }
      }).catch(() => {
        if (stopped) return
        stallTicks += 1
        if (stallTicks >= 20) {
          setResumedPendingPanel(null)
          hardReset()
          const epoch = bumpHistorySyncEpoch()
          api
            .getSessionHistory(resumedPendingPanel, undefined, { skipErrorToast: true })
            .then((r) => {
              if (
                stopped ||
                panelSessionIdRef.current !== resumedPendingPanel ||
                historySyncEpochRef.current !== epoch ||
                isStreamingRef.current ||
                sendInProgressRef.current
              ) {
                return
              }
              setPanelMessages((prev) => syncPanelHistoryPreservingKeys(prev, r.messages || []))
            })
            .catch(() => {})
        }
      })
    }, 3000)
    return () => {
      stopped = true
      clearInterval(timer)
    }
  }, [
    resumedPendingPanel,
    setResumedPendingPanel,
    panelSessionIdRef,
    restoreIfBehind,
    syncBackgroundTasks,
    hardReset,
    isStreamingRef,
    sendInProgressRef,
    historySyncEpochRef,
    bumpHistorySyncEpoch,
    setPanelMessages,
  ])

  // Surface persistent WS connection failures (3s persistence guard)
  useEffect(() => {
    let firstInvocation = true
    let killTimer: ReturnType<typeof setTimeout> | null = null
    const clearKillTimer = () => {
      if (killTimer) {
        clearTimeout(killTimer)
        killTimer = null
      }
    }
    const unsubscribe = ws.onStateChange((state) => {
      if (firstInvocation) {
        firstInvocation = false
        return
      }
      if (!isStreamingRef.current) return
      const bad = state.status === "error" || state.status === "disconnected" || state.status === "reconnecting"
      if (!bad) {
        clearKillTimer()
        return
      }
      if (panelSessionIdRef.current) {
        setResumedPendingPanel(panelSessionIdRef.current)
      }
      if (killTimer) return
      killTimer = setTimeout(() => {
        killTimer = null
        if (!isStreamingRef.current) return
        hardReset()
        const content = state.errorMessage
          ? `**${t("chat:connection.authFailed")}**\n\n${state.errorMessage}`
          : t("chat:connection.interruptedSaved")
        addPanelMessage({
          id: generateId(),
          role: "assistant",
          content,
          timestamp: Math.floor(Date.now() / 1000),
        })
      }, 3000)
    })
    return () => {
      clearKillTimer()
      void unsubscribe()
    }
  }, [addPanelMessage, t, hardReset, isStreamingRef, panelSessionIdRef, setResumedPendingPanel])

  // Recovery & safety guard for panel `isCompacting` (180s cap + GET /api/sessions/:id reconcile)
  useEffect(() => {
    if (!isCompacting) return
    let cancelled = false
    const safetyTimer = window.setTimeout(() => {
      if (cancelled) return
      setIsCompacting(false)
      setContextAction((prev) => (prev?.phase === "running" ? { phase: "failed" } : prev))
    }, 180_000)

    const reconcile = () => {
      const sid = panelSessionIdRef.current
      if (!sid || cancelled || !isCompactingRef.current) return
      api.getSession(sid).then((res) => {
        if (cancelled) return
        if (res && res.isCompacting === false) {
          setIsCompacting(false)
          setContextAction((prev) => (prev?.phase === "running" ? null : prev))
          api
            .getSessionHistory(sid, undefined, { skipErrorToast: true })
            .then((r) => {
              if (!cancelled && !isStreamingRef.current && panelSessionIdRef.current === sid) {
                setPanelMessages(mergeAssistantMessages(r.messages || []))
              }
            })
            .catch(() => {})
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
  }, [
    isCompacting,
    isCompactingRef,
    isStreamingRef,
    panelSessionIdRef,
    setContextAction,
    setIsCompacting,
    setPanelMessages,
  ])

  // Vision companion poll when active backend is text-only
  const needCompanionPoll = !supportsMultimodal
  const [companionRunning, setCompanionRunning] = useState(false)
  useEffect(() => {
    let alive = true
    const check = () =>
      api
        .getBuiltinLlmStatus()
        .then((s) => {
          if (alive) setCompanionRunning(s?.companion?.running === true)
        })
        .catch(() => {})
    check()
    if (!needCompanionPoll) {
      return () => {
        alive = false
      }
    }
    const timer = window.setInterval(check, 8000)
    window.addEventListener("focus", check)
    return () => {
      alive = false
      window.clearInterval(timer)
      window.removeEventListener("focus", check)
    }
  }, [needCompanionPoll])

  return { companionRunning }
}
