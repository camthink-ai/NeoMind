import { useEffect, type Dispatch, type SetStateAction } from "react"
import { api } from "@/lib/api"
import { ws } from "@/lib/websocket"
import type { ContextActionState } from "@/components/chat/ContextActionStatus"

interface UseCompactionRecoveryOptions {
  isCompacting: boolean
  sessionId: string | null
  urlSessionId: string | undefined
  refreshCurrentSession: () => Promise<void>
  setContextAction: Dispatch<SetStateAction<ContextActionState | null>>
  setIsCompacting: Dispatch<SetStateAction<boolean>>
}

export function useCompactionRecovery({
  isCompacting,
  sessionId,
  urlSessionId,
  refreshCurrentSession,
  setContextAction,
  setIsCompacting,
}: UseCompactionRecoveryOptions) {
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
}
