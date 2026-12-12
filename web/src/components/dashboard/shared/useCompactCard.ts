import { useLayoutEffect, useRef, useState } from 'react'

/** Below this card height the stacked icon + two-line states cram. */
const COMPACT_THRESHOLD_PX = 132

/**
 * Dashboard grid cells vary per widget — the same state must collapse to a
 * single quiet line on short cards instead of cramming icon + two lines.
 */
export function useCompactCard<T extends HTMLElement>() {
  const ref = useRef<T>(null)
  const [compact, setCompact] = useState(false)
  useLayoutEffect(() => {
    const el = ref.current
    if (!el) return
    const ro = new ResizeObserver(([entry]) => {
      setCompact(entry.contentRect.height < COMPACT_THRESHOLD_PX)
    })
    ro.observe(el)
    return () => ro.disconnect()
  }, [])
  return { ref, compact }
}
