import { createContext, useContext } from 'react'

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

export const DashboardViewContext = createContext<DashboardViewContextValue>(DEFAULT_VIEW_CONTEXT)

export function useDashboardView(): DashboardViewContextValue {
  return useContext(DashboardViewContext)
}
