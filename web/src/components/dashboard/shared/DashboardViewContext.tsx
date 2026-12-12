import { useMemo, useState, useCallback, type ReactNode } from 'react'
import { bumpTelemetryRefreshEpoch } from '@/hooks/useDataSource/fetch'
import {
  DashboardViewContext,
  type DashboardDensity,
  type DashboardViewContextValue,
} from './dashboardView'

export type { DashboardDensity, DashboardViewContextValue }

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
