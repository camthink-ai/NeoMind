import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest'
import { useStore } from '@/store'
import type { Dashboard, DashboardComponent } from '@/types/dashboard'

function makeEmptyDashboard(id: string, name: string, components: DashboardComponent[] = []): Dashboard {
  return {
    id,
    name,
    layout: { columns: 12, rows: 'auto', breakpoints: { lg: 1200, md: 996, sm: 768, xs: 0 } },
    components,
    createdAt: 1700000000000,
    updatedAt: 1700000000000,
  }
}

const sampleComponent: Omit<DashboardComponent, 'id'> = {
  type: 'value-card',
  title: 'Temp',
  position: { x: 0, y: 0, w: 3, h: 2 },
  config: {},
}

describe('Dashboard Layout Undo/Redo', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    const d1 = makeEmptyDashboard('dash-1', 'Primary')
    const d2 = makeEmptyDashboard('dash-2', 'Secondary')
    useStore.setState({
      dashboards: [d1, d2],
      currentDashboardId: d1.id,
      currentDashboard: d1,
      layoutHistory: { past: [], future: [] },
      canUndo: false,
      canRedo: false,
    })
  })

  afterEach(() => {
    vi.clearAllTimers()
    vi.useRealTimers()
  })

  it('undoes and redoes addComponent', () => {
    const store = useStore.getState()
    expect(store.canUndo).toBe(false)
    expect(store.canRedo).toBe(false)

    store.addComponent(sampleComponent)
    expect(useStore.getState().currentDashboard?.components).toHaveLength(1)
    expect(useStore.getState().canUndo).toBe(true)
    expect(useStore.getState().canRedo).toBe(false)

    useStore.getState().undo()
    expect(useStore.getState().currentDashboard?.components).toHaveLength(0)
    expect(useStore.getState().canUndo).toBe(false)
    expect(useStore.getState().canRedo).toBe(true)

    useStore.getState().redo()
    expect(useStore.getState().currentDashboard?.components).toHaveLength(1)
    expect(useStore.getState().canUndo).toBe(true)
    expect(useStore.getState().canRedo).toBe(false)
  })

  it('undoes and redoes batchUpdatePositions and removeComponent', () => {
    useStore.getState().addComponent(sampleComponent)
    const compId = useStore.getState().currentDashboard!.components[0].id

    useStore.getState().batchUpdatePositions([
      { id: compId, position: { x: 4, y: 2, w: 6, h: 4 } },
    ])
    expect(useStore.getState().currentDashboard!.components[0].position).toMatchObject({ x: 4, y: 2, w: 6, h: 4 })

    useStore.getState().undo()
    expect(useStore.getState().currentDashboard!.components[0].position).toMatchObject({ x: 0, y: 0, w: 3, h: 2 })

    useStore.getState().redo()
    expect(useStore.getState().currentDashboard!.components[0].position).toMatchObject({ x: 4, y: 2, w: 6, h: 4 })

    useStore.getState().removeComponent(compId)
    expect(useStore.getState().currentDashboard?.components).toHaveLength(0)

    useStore.getState().undo()
    expect(useStore.getState().currentDashboard?.components).toHaveLength(1)
    expect(useStore.getState().currentDashboard?.components[0].id).toBe(compId)
  })

  it('caps undo history at 20 entries', () => {
    for (let i = 0; i < 25; i++) {
      useStore.getState().addComponent({ ...sampleComponent, title: `Card ${i}` })
    }
    expect(useStore.getState().currentDashboard?.components).toHaveLength(25)
    expect(useStore.getState().layoutHistory.past.length).toBe(20)

    let undoCount = 0
    while (useStore.getState().canUndo) {
      useStore.getState().undo()
      undoCount++
    }
    expect(undoCount).toBe(20)
    expect(useStore.getState().currentDashboard?.components).toHaveLength(5)
  })

  it('clears layoutHistory when switching or creating dashboards', async () => {
    useStore.getState().addComponent(sampleComponent)
    expect(useStore.getState().canUndo).toBe(true)

    await useStore.getState().setCurrentDashboard('dash-2')
    expect(useStore.getState().currentDashboardId).toBe('dash-2')
    expect(useStore.getState().canUndo).toBe(false)
    expect(useStore.getState().canRedo).toBe(false)

    useStore.getState().addComponent(sampleComponent)
    expect(useStore.getState().canUndo).toBe(true)

    await useStore.getState().createDashboard({
      name: 'Brand New',
      layout: { columns: 12, rows: 'auto', breakpoints: { lg: 1200, md: 996, sm: 768, xs: 0 } },
      components: [],
    })
    expect(useStore.getState().currentDashboard?.name).toBe('Brand New')
    expect(useStore.getState().canUndo).toBe(false)
    expect(useStore.getState().canRedo).toBe(false)
  })
})
