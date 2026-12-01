import { createContext, useContext, useMemo, useState, useCallback, type ReactNode } from 'react'
import type { DashboardComponent, TimeWindowConfig } from '@/types/dashboard'
import { bumpTelemetryRefreshEpoch } from '@/hooks/useDataSource/fetch'

export type DashboardDensity = 'compact' | 'normal' | 'spacious'

export interface DashboardViewContextValue {
  globalTimeWindow: TimeWindowConfig | null
  setGlobalTimeWindow: (tw: TimeWindowConfig | null) => void
  density: DashboardDensity
  setDensity: (density: DashboardDensity) => void
  refreshEpoch: number
  bumpRefreshEpoch: () => void
  onExpandComponent?: (component: DashboardComponent) => void
}

const noop = () => {}

const DEFAULT_VIEW_CONTEXT: DashboardViewContextValue = {
  globalTimeWindow: null,
  setGlobalTimeWindow: noop,
  density: 'normal',
  setDensity: noop,
  refreshEpoch: 0,
  bumpRefreshEpoch: noop,
}

const DashboardViewContext = createContext<DashboardViewContextValue>(DEFAULT_VIEW_CONTEXT)

export interface DashboardViewProviderProps {
  children: ReactNode
  globalTimeWindow?: TimeWindowConfig | null
  onGlobalTimeWindowChange?: (tw: TimeWindowConfig | null) => void
  density?: DashboardDensity
  onDensityChange?: (density: DashboardDensity) => void
  refreshEpoch?: number
  onBumpRefreshEpoch?: () => void
  onExpandComponent?: (component: DashboardComponent) => void
}

export function DashboardViewProvider({
  children,
  globalTimeWindow: controlledTimeWindow,
  onGlobalTimeWindowChange,
  density: controlledDensity,
  onDensityChange,
  refreshEpoch: controlledRefreshEpoch,
  onBumpRefreshEpoch,
  onExpandComponent,
}: DashboardViewProviderProps) {
  const [internalTimeWindow, setInternalTimeWindow] = useState<TimeWindowConfig | null>(null)
  const [internalDensity, setInternalDensity] = useState<DashboardDensity>('normal')
  const [internalRefreshEpoch, setInternalRefreshEpoch] = useState(0)

  const globalTimeWindow = controlledTimeWindow !== undefined ? controlledTimeWindow : internalTimeWindow
  const density = controlledDensity !== undefined ? controlledDensity : internalDensity
  const refreshEpoch = controlledRefreshEpoch !== undefined ? controlledRefreshEpoch : internalRefreshEpoch

  const setGlobalTimeWindow = useCallback((tw: TimeWindowConfig | null) => {
    setInternalTimeWindow(tw)
    onGlobalTimeWindowChange?.(tw)
  }, [onGlobalTimeWindowChange])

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
    globalTimeWindow,
    setGlobalTimeWindow,
    density,
    setDensity,
    refreshEpoch,
    bumpRefreshEpoch,
    onExpandComponent,
  }), [globalTimeWindow, setGlobalTimeWindow, density, setDensity, refreshEpoch, bumpRefreshEpoch, onExpandComponent])

  return (
    <DashboardViewContext.Provider value={value}>
      {children}
    </DashboardViewContext.Provider>
  )
}

export function useDashboardView(): DashboardViewContextValue {
  return useContext(DashboardViewContext)
}
