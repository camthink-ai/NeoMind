import type { ReactNode } from 'react'
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, render, renderHook } from '@testing-library/react'
import { ShareModeProvider } from '../../ShareModeContext'
import { useChartDimensions, useStaggeredData } from '../chartHooks'
import { TimeSeriesChartCore } from '../TimeSeriesChartCore'
import { BarChart } from '../../generic/BarChart'
import { PieChart } from '../../generic/PieChart'

vi.mock('@/hooks/useDataSource', () => ({
  useDataSource: () => ({
    data: null,
    sources: [],
    loading: false,
    error: null,
    dataType: 'telemetry',
  }),
}))

interface RechartsMockProps {
  children?: ReactNode
  isAnimationActive?: boolean
  animationDuration?: number
}

vi.mock('recharts', () => {
  const Container = (tag: string) =>
    function MockRechartsContainer({ children }: { children?: ReactNode }) {
      return <div data-recharts={tag}>{children}</div>
    }

  const Series = (tag: string) =>
    function MockRechartsSeries({ children, isAnimationActive, animationDuration }: RechartsMockProps) {
      return (
        <div
          data-recharts-series={tag}
          data-animate={String(Boolean(isAnimationActive))}
          data-duration={String(animationDuration ?? '')}
        >
          {children}
        </div>
      )
    }

  const Noop = () => null

  return {
    LineChart: Container('LineChart'),
    AreaChart: Container('AreaChart'),
    BarChart: Container('BarChart'),
    PieChart: Container('PieChart'),
    Line: Series('Line'),
    Area: Series('Area'),
    Bar: Series('Bar'),
    Pie: Series('Pie'),
    XAxis: Noop,
    YAxis: Noop,
    CartesianGrid: Noop,
    Tooltip: Noop,
    Legend: Noop,
    ReferenceLine: Noop,
    Cell: Noop,
  }
})

let origClientWidth: PropertyDescriptor | undefined
let origClientHeight: PropertyDescriptor | undefined

beforeAll(() => {
  if (typeof globalThis.ResizeObserver === 'undefined') {
    globalThis.ResizeObserver = class {
      observe() {}
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver
  }
})

beforeEach(() => {
  origClientWidth = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientWidth')
  origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')
  Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => 400 })
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => 240 })
})

afterEach(() => {
  if (origClientWidth) {
    Object.defineProperty(HTMLElement.prototype, 'clientWidth', origClientWidth)
  } else {
    Reflect.deleteProperty(HTMLElement.prototype, 'clientWidth')
  }
  if (origClientHeight) {
    Object.defineProperty(HTMLElement.prototype, 'clientHeight', origClientHeight)
  } else {
    Reflect.deleteProperty(HTMLElement.prototype, 'clientHeight')
  }
})

describe('Snapshot mode chart rendering guarantees', () => {
  it('useStaggeredData returns updated data synchronously in snapshot mode and staggers in normal mode', () => {
    vi.useFakeTimers()
    try {
      const snapshotWrapper = ({ children }: { children: ReactNode }) => (
        <ShareModeProvider value={{ isShared: true, allowInteractive: false, isSnapshot: true }}>
          {children}
        </ShareModeProvider>
      )

      const { result: snapResult, rerender: rerenderSnap } = renderHook(
        ({ data }) => useStaggeredData(data, 5),
        { initialProps: { data: [1, 2] }, wrapper: snapshotWrapper },
      )
      expect(snapResult.current).toEqual([1, 2])

      rerenderSnap({ data: [3, 4, 5] })
      // Immediate availability without awaiting 6 RAF frames
      expect(snapResult.current).toEqual([3, 4, 5])

      const { result: normalResult, rerender: rerenderNormal } = renderHook(
        ({ data }) => useStaggeredData(data, 3),
        { initialProps: { data: [1, 2] } },
      )
      rerenderNormal({ data: [9, 10] })
      // In normal mode, update is deferred across RAFs rather than synchronous
      expect(normalResult.current).toEqual([1, 2])

      act(() => {
        vi.runAllTimers()
      })
      expect(normalResult.current).toEqual([9, 10])
    } finally {
      vi.useRealTimers()
    }
  })

  it('useChartDimensions measures immediately on mount when isSnapshot is true', () => {
    function Probe() {
      const { ref, width, height } = useChartDimensions()
      return <div ref={ref} data-dims={`${width}x${height}`} />
    }

    const { container } = render(
      <ShareModeProvider value={{ isShared: true, allowInteractive: false, isSnapshot: true }}>
        <Probe />
      </ShareModeProvider>,
    )

    const el = container.querySelector('[data-dims]')
    expect(el?.getAttribute('data-dims')).toBe('400x240')
  })

  it('disables Recharts animations on TimeSeriesChartCore, BarChart, and PieChart in snapshot mode', () => {
    const series = [{ name: 'CPU', data: [10, 20, 30] }]
    const labels = ['10:00', '10:01', '10:02']
    const categorical = [
      { name: 'A', value: 12 },
      { name: 'B', value: 24 },
    ]

    const { container: snapContainer } = render(
      <ShareModeProvider value={{ isShared: true, allowInteractive: false, isSnapshot: true }}>
        <TimeSeriesChartCore mode="line" fillArea series={series} labels={labels} height={240} />
        <TimeSeriesChartCore mode="area" series={series} labels={labels} height={240} />
        <BarChart data={categorical} height={240} />
        <PieChart data={categorical} height={240} />
      </ShareModeProvider>,
    )

    const snapSeries = Array.from(snapContainer.querySelectorAll('[data-recharts-series]'))
    expect(snapSeries.length).toBeGreaterThanOrEqual(5)
    for (const node of snapSeries) {
      expect(node.getAttribute('data-animate')).toBe('false')
      expect(node.getAttribute('data-duration')).toBe('0')
    }
  })

  it('keeps Recharts animations active outside snapshot mode', () => {
    vi.useFakeTimers()
    try {
      const { container } = render(
        <ShareModeProvider value={{ isShared: true, allowInteractive: false, isSnapshot: false }}>
          <TimeSeriesChartCore
            mode="area"
            series={[{ name: 'MEM', data: [40, 50] }]}
            labels={['10:00', '10:01']}
            height={240}
          />
        </ShareModeProvider>,
      )

      act(() => {
        vi.runAllTimers()
      })

      const areaNode = container.querySelector('[data-recharts-series="Area"]')
      expect(areaNode).not.toBeNull()
      expect(areaNode?.getAttribute('data-animate')).toBe('true')
      expect(areaNode?.getAttribute('data-duration')).toBe('800')
    } finally {
      vi.useRealTimers()
    }
  })
})
