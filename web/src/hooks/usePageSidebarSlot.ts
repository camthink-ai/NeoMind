import { useEffect, useState } from "react"

/**
 * Resolve the shell's page-sidebar slot element. Watches the DOM: the slot
 * unmounts/remounts when the window crosses the mobile breakpoint.
 */
export function usePageSidebarSlot(): HTMLElement | null {
  const [slot, setSlot] = useState<HTMLElement | null>(null)
  useEffect(() => {
    const update = () => setSlot(document.getElementById("page-sidebar-slot"))
    update()
    const observer = new MutationObserver(update)
    observer.observe(document.body, { childList: true, subtree: true })
    return () => observer.disconnect()
  }, [])
  return slot
}
