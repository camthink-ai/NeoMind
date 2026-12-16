import { useCallback, useRef } from "react"
import { ERROR_GRACE_MS, STREAM_IDLE_MS, STREAM_TOTAL_MS } from "./chatStreamHelpers"

interface UseChatStreamWatchdogOptions {
  isStreamingRef: React.MutableRefObject<boolean>
  onStallReset: () => void
  onStalled: (reason: string) => void
}

export function useChatStreamWatchdog({
  isStreamingRef,
  onStallReset,
  onStalled,
}: UseChatStreamWatchdogOptions) {
  const watchdogRef = useRef<ReturnType<typeof setInterval> | null>(null)
  const lastEventAtRef = useRef(0)
  const turnStartAtRef = useRef(0)
  const errorAtRef = useRef<number | null>(null)

  const onStallResetRef = useRef(onStallReset)
  onStallResetRef.current = onStallReset
  const onStalledRef = useRef(onStalled)
  onStalledRef.current = onStalled

  const stopWatchdog = useCallback(() => {
    if (watchdogRef.current !== null) {
      clearInterval(watchdogRef.current)
      watchdogRef.current = null
    }
    errorAtRef.current = null
  }, [])

  /** Start the terminal-frame watchdog for a turn. Every event refreshes
   *  lastEventAtRef; the interval settles the view if the server goes silent
   *  (restart mid-turn) or sends Error without ever following with end —
   *  the spinner that used to require a page refresh/session switch. */
  const startWatchdog = useCallback(() => {
    stopWatchdog()
    turnStartAtRef.current = Date.now()
    lastEventAtRef.current = Date.now()
    watchdogRef.current = setInterval(() => {
      if (!isStreamingRef.current) {
        stopWatchdog()
        return
      }
      const now = Date.now()
      if (errorAtRef.current !== null && now - errorAtRef.current > ERROR_GRACE_MS) {
        stopWatchdog()
        onStallResetRef.current()
        onStalledRef.current("error without terminal event")
        return
      }
      if (now - lastEventAtRef.current > STREAM_IDLE_MS) {
        stopWatchdog()
        onStallResetRef.current()
        onStalledRef.current("stream idle")
        return
      }
      if (now - turnStartAtRef.current > STREAM_TOTAL_MS) {
        stopWatchdog()
        onStallResetRef.current()
        onStalledRef.current("stream total timeout")
      }
    }, 5000)
  }, [isStreamingRef, stopWatchdog])

  const recordWatchdogEvent = useCallback((isProgress: boolean) => {
    lastEventAtRef.current = Date.now()
    if (isProgress) errorAtRef.current = null
  }, [])

  const markWatchdogError = useCallback(() => {
    errorAtRef.current = Date.now()
  }, [])

  const armWatchdogOnRestore = useCallback(() => {
    lastEventAtRef.current = Date.now()
    if (watchdogRef.current === null) startWatchdog()
  }, [startWatchdog])

  return {
    stopWatchdog,
    startWatchdog,
    recordWatchdogEvent,
    markWatchdogError,
    armWatchdogOnRestore,
  }
}
