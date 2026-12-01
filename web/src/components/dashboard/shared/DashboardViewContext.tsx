import { createContext, useContext, useMemo, useState, useCallback, type ReactNode } from 'react'
import { bumpTelemetryRefreshEpoch } from '@/hooks/useDataSource/fetch'

export type DashboardDensity = 'compact' | 'normal' | 'spacious'

export interface DashboardViewContextValue {
  density: DashboardDensity
  setDensity: (density: DashboardDensity) => void
  refreshEpoch: number
  bumpRefreshEpoch: () => void
}

const noop = () => {}

const DEFAULT_VIEW_CONTEXT: DashboardViewContextValue = {
  density: 'normal',
  setDensity: noop,
  refreshEpoch: 0,
  bumpRefreshEpoch: noop,
}

const DashboardViewContext = createContext<DashboardViewContextValue>(DEFAULT_VIEW_CONTEXT)

export interface DashboardViewProviderProps {
  children: ReactNode
  density?: DashboardDensity
  onDensityChange?: (density: DashboardDensity) => void
  refreshEpoch?: number
  onBumpRefreshEpoch?: () => void
}

export function DashboardViewProvider({
  children,
  density: controlledDensity,
  onDensityChange,
  refreshEpoch: controlledRefreshEpoch,
  onBumpRefreshEpoch,
}: DashboardViewProviderProps) {
  const [internalDensity, setInternalDensity] = useState<DashboardDensity>('normal')
  const [internalRefreshEpoch, setInternalRefreshEpoch] = useState(0)

  const density = controlledDensity !== undefined ? controlledDensity : internalDensity
  const refreshEpoch = controlledRefreshEpoch !== undefined ? controlledRefreshEpoch : internalRefreshEpoch

  const setDensity = useCallback((next: DashboardDensity) => {
    setInternalDensity(next)
    onDensityChange?.(next)
  }, [onDensityChange])

  const bumpRefreshEpoch = useCallback(() => {
    if (onBumpRefreshEpoch) {
      onBumpRefreshEpoch()
      return
    }
    bumpTelemetryRefreshEpoch()
    setInternalRefreshEpoch((e) => e + 1)
  }, [onBumpRefreshEpoch])

  const value = useMemo<DashboardViewContextValue>(() => ({
    density,
    setDensity,
    refreshEpoch,
    bumpRefreshEpoch,
  }), [density, setDensity, refreshEpoch, bumpRefreshEpoch])

  return (
    <DashboardViewContext.Provider value={value}>
      {children}
    </DashboardViewContext.Provider>
  )
}

export function useDashboardView(): DashboardViewContextValue {
  return useContext(DashboardViewContext)
}
