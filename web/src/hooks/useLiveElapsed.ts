import { useEffect, useState } from "react"

/** Format elapsed seconds calmly for running tools (`1s`, `12s`, `1m 05s`). */
function formatRunningSeconds(totalSecs: number): string {
  const secs = Math.max(1, Math.floor(totalSecs))
  if (secs < 60) return `${secs}s`
  const mins = Math.floor(secs / 60)
  const rem = secs % 60
  return `${mins}m ${String(rem).padStart(2, "0")}s`
}

/** Ticks every second while `active` is true to display live running duration. */
export function useLiveElapsed(startedAt: number | undefined, active: boolean): string {
  const [now, setNow] = useState(() => Date.now())

  useEffect(() => {
    if (!active || startedAt == null) return
    setNow(Date.now())
    const timer = window.setInterval(() => {
      setNow(Date.now())
    }, 1000)
    return () => window.clearInterval(timer)
  }, [active, startedAt])

  if (!active || startedAt == null) return ""
  const elapsedSecs = (now - startedAt) / 1000
  return formatRunningSeconds(elapsedSecs)
}
