/**
 * Dashboard Layout Slice
 *
 * Component layout operations: add, move, batchUpdatePositions,
 * remove, duplicate. Accesses currentDashboard via get().
 * Uses scheduleSync from DashboardCrudSlice via get().
 */

import type { StateCreator } from 'zustand'
import type {
  DashboardComponent,
  ComponentPosition,
  DataSource,
} from '@/types/dashboard'
import {
  generateId,
  cleanupAgentForComponent,
} from './dashboardHelpers'
import type { DashboardStore } from './dashboardHelpers'

const MAX_LAYOUT_HISTORY = 20

export interface LayoutHistoryState {
  past: DashboardComponent[][]
  future: DashboardComponent[][]
}

export interface DashboardLayoutSlice {
  layoutHistory: LayoutHistoryState
  canUndo: boolean
  canRedo: boolean
  addComponent: (component: Omit<DashboardComponent, 'id'>) => void
  moveComponent: (id: string, position: ComponentPosition) => void
  batchUpdatePositions: (positions: Array<{ id: string; position: ComponentPosition }>) => void
  removeComponent: (id: string) => void
  removeComponentsByDevice: (deviceId: string) => void
  duplicateComponent: (id: string) => void
  undo: () => void
  redo: () => void
  clearLayoutHistory: () => void
}

export const createDashboardLayoutSlice: StateCreator<
  DashboardStore, [], [], DashboardLayoutSlice
> = (set, get) => {
  function commitDashboard(
    components: DashboardComponent[],
    extra?: Partial<DashboardStore>,
    recordHistory: boolean = true,
  ): void {
    const { currentDashboard, dashboards, layoutHistory } = get() as DashboardStore & DashboardLayoutSlice
    if (!currentDashboard) return
    let nextHistory = layoutHistory
    if (recordHistory) {
      const snapshot = structuredClone(currentDashboard.components)
      const past = [...(layoutHistory?.past ?? []), snapshot].slice(-MAX_LAYOUT_HISTORY)
      nextHistory = { past, future: [] }
    }
    const updatedDashboard = { ...currentDashboard, components, updatedAt: Date.now() }
    const updatedDashboards = dashboards.map((d) => d.id === currentDashboard.id ? updatedDashboard : d)
    set({
      dashboards: updatedDashboards,
      currentDashboard: updatedDashboard,
      ...(nextHistory ? {
        layoutHistory: nextHistory,
        canUndo: nextHistory.past.length > 0,
        canRedo: nextHistory.future.length > 0,
      } : {}),
      ...extra,
    })
    get().scheduleSync(updatedDashboard)
  }

  return {
    layoutHistory: { past: [], future: [] },
    canUndo: false,
    canRedo: false,

    undo() {
      const { currentDashboard, dashboards, layoutHistory } = get() as DashboardStore & DashboardLayoutSlice
      if (!currentDashboard || !layoutHistory || layoutHistory.past.length === 0) return
      const previous = layoutHistory.past[layoutHistory.past.length - 1]
      const nextPast = layoutHistory.past.slice(0, -1)
      const nextFuture = [structuredClone(currentDashboard.components), ...layoutHistory.future].slice(0, MAX_LAYOUT_HISTORY)
      const updatedDashboard = { ...currentDashboard, components: structuredClone(previous), updatedAt: Date.now() }
      const updatedDashboards = dashboards.map((d) => d.id === currentDashboard.id ? updatedDashboard : d)
      const nextHistory = { past: nextPast, future: nextFuture }
      set({
        dashboards: updatedDashboards,
        currentDashboard: updatedDashboard,
        layoutHistory: nextHistory,
        canUndo: nextPast.length > 0,
        canRedo: nextFuture.length > 0,
      })
      get().scheduleSync(updatedDashboard)
    },

    redo() {
      const { currentDashboard, dashboards, layoutHistory } = get() as DashboardStore & DashboardLayoutSlice
      if (!currentDashboard || !layoutHistory || layoutHistory.future.length === 0) return
      const next = layoutHistory.future[0]
      const nextFuture = layoutHistory.future.slice(1)
      const nextPast = [...layoutHistory.past, structuredClone(currentDashboard.components)].slice(-MAX_LAYOUT_HISTORY)
      const updatedDashboard = { ...currentDashboard, components: structuredClone(next), updatedAt: Date.now() }
      const updatedDashboards = dashboards.map((d) => d.id === currentDashboard.id ? updatedDashboard : d)
      const nextHistory = { past: nextPast, future: nextFuture }
      set({
        dashboards: updatedDashboards,
        currentDashboard: updatedDashboard,
        layoutHistory: nextHistory,
        canUndo: nextPast.length > 0,
        canRedo: nextFuture.length > 0,
      })
      get().scheduleSync(updatedDashboard)
    },

    clearLayoutHistory() {
      set({
        layoutHistory: { past: [], future: [] },
        canUndo: false,
        canRedo: false,
      })
    },
    addComponent(component) {
      const { currentDashboard } = get()
      if (!currentDashboard) return
      const newComponent = { ...component, id: generateId() } as DashboardComponent
      commitDashboard([...currentDashboard.components, newComponent])
    },

    moveComponent(id, position) {
      const { currentDashboard } = get()
      if (!currentDashboard) return
      if (!currentDashboard.components.some((c) => c.id === id)) return

      // Validate position values: clamp negative coords and enforce minimum dimensions
      const validated = { ...position }
      if (validated.x !== undefined && validated.x < 0) validated.x = 0
      if (validated.y !== undefined && validated.y < 0) validated.y = 0
      if (validated.w !== undefined && validated.w < 1) validated.w = 1
      if (validated.h !== undefined && validated.h < 1) validated.h = 1

      commitDashboard(currentDashboard.components.map((c) =>
        c.id === id ? { ...c, position: { ...c.position, ...validated } } : c,
      ))
    },

    batchUpdatePositions(positions) {
      const { currentDashboard } = get()
      if (!currentDashboard || positions.length === 0) return
      const posMap = new Map(positions.map((p) => [p.id, p.position]))
      let changed = false
      const updatedComponents = currentDashboard.components.map((c) => {
        const newPos = posMap.get(c.id)
        if (newPos) { changed = true; return { ...c, position: newPos } }
        return c
      })
      if (changed) commitDashboard(updatedComponents)
    },

    removeComponent(id) {
      const { currentDashboard, selectedComponent, configComponentId } = get()
      if (!currentDashboard) return
      const removed = currentDashboard.components.find((c) => c.id === id)
      cleanupAgentForComponent(removed)
      // Generic resource cleanup: components may store resource IDs in config
      if (removed) {
        const compConfig = 'config' in removed ? (removed.config as Record<string, unknown> | undefined) : undefined
        if (compConfig?._transformId && typeof compConfig._transformId === 'string') {
          const neomind = window.neomind as
            | (typeof window.neomind & { deleteTransform?: (id: string) => Promise<unknown> })
            | undefined
          if (neomind?.deleteTransform) {
            neomind.deleteTransform(compConfig._transformId).catch(() => {})
          }
        }
      }
      commitDashboard(
        currentDashboard.components.filter((c) => c.id !== id),
        {
          selectedComponent: selectedComponent === id ? null : selectedComponent,
          configComponentId: configComponentId === id ? null : configComponentId,
        },
      )
    },

    removeComponentsByDevice(deviceId) {
      const { currentDashboard, selectedComponent, configComponentId } = get()
      if (!currentDashboard) return
      const matches = (comp: DashboardComponent): boolean => {
        const ds = comp.dataSource
        if (!ds) return false
        const sources: DataSource[] = Array.isArray(ds) ? ds : [ds]
        return sources.some((s) => s.sourceId === deviceId || (s.type === 'device' && s.property && s.sourceId === deviceId))
      }
      const toKeep: DashboardComponent[] = []
      let removedSelected = false
      let removedConfig = false
      for (const comp of currentDashboard.components) {
        if (matches(comp)) {
          cleanupAgentForComponent(comp)
          if (selectedComponent === comp.id) removedSelected = true
          if (configComponentId === comp.id) removedConfig = true
        } else {
          toKeep.push(comp)
        }
      }
      if (toKeep.length === currentDashboard.components.length) return
      commitDashboard(toKeep, {
        selectedComponent: removedSelected ? null : selectedComponent,
        configComponentId: removedConfig ? null : configComponentId,
      })
    },

    duplicateComponent(id) {
      const { currentDashboard } = get()
      if (!currentDashboard) return
      const original = currentDashboard.components.find((c) => c.id === id)
      if (!original) return
      const newComponent = {
        ...structuredClone(original),
        id: generateId(),
        position: { ...original.position, y: original.position.y + original.position.h },
      } as DashboardComponent
      commitDashboard([...currentDashboard.components, newComponent])
    },
  }
}
