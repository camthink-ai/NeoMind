import { createContext, useCallback, useContext, useMemo, useState, type ReactNode } from "react"

export type MobileActionsSlot = "header" | "content"

export interface MobileHeaderActionsContextValue {
  /** Register a node under `id` in the given slot. Returns an unregister function. */
  register: (slot: MobileActionsSlot, id: string, node: ReactNode) => () => void
}

export const MobileHeaderActionsContext = createContext<MobileHeaderActionsContextValue | null>(null)

export function useMobileHeaderActionsRegistry() {
  const [headerEntries, setHeaderEntries] = useState<Record<string, ReactNode>>({})
  const [contentEntries, setContentEntries] = useState<Record<string, ReactNode>>({})

  const register = useCallback(
    (slot: MobileActionsSlot, id: string, node: ReactNode) => {
      const setEntries = slot === "header" ? setHeaderEntries : setContentEntries
      setEntries((prev) => ({ ...prev, [id]: node }))
      return () =>
        setEntries((prev) => {
          if (!(id in prev)) return prev
          const next = { ...prev }
          delete next[id]
          return next
        })
    },
    [],
  )

  const value = useMemo<MobileHeaderActionsContextValue>(
    () => ({ register }),
    [register],
  )

  const collectedHeader = Object.values(headerEntries)
  const collectedContent = Object.values(contentEntries)

  return { value, collectedHeader, collectedContent }
}

export function useMobileHeaderActionsRegistrar() {
  return useContext(MobileHeaderActionsContext)
}
