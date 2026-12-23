import { describe, it, expect, beforeAll, beforeEach, vi } from 'vitest'
import { render, screen } from '@testing-library/react'
import ComponentRenderer from '../ComponentRenderer'
import { getComponentMeta } from '../registry'
import { ValueCard } from '../../generic/ValueCard'
import { BarChart } from '../../generic/BarChart'
import type { DashboardComponent, DataSource } from '@/types/dashboard'

const mockUseDataSource = vi.fn()

vi.mock('@/hooks/useDataSource', () => ({
  useDataSource: (...args: unknown[]) => mockUseDataSource(...args),
}))

// Capture props passed to LineChart so we can assert config vs display precedence directly.
const capturedLineChartProps = vi.fn()
vi.mock('../../generic/LineChart', () => ({
  LineChart: (props: Record<string, unknown>) => {
    capturedLineChartProps(props)
    return <div data-testid="mock-line-chart" data-color={String(props.color ?? '')} data-fill-area={String(props.fillArea ?? '')} />
  },
  AreaChart: (props: Record<string, unknown>) => <div data-testid="mock-area-chart" data-color={String(props.color ?? '')} />,
}))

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
  capturedLineChartProps.mockReset()
  mockUseDataSource.mockReset()
  mockUseDataSource.mockReturnValue({
    data: null,
    sources: [],
    loading: false,
    error: null,
    dataType: 'telemetry',
  })
})

describe('ComponentRenderer props precedence and aliases', () => {
  it('prefers config values over legacy display overrides', () => {
    const comp = {
      id: 'trend-1',
      type: 'line-chart',
      position: { x: 0, y: 0, w: 6, h: 4 },
      title: 'Network Trend',
      display: { fillArea: true, color: '#a170eb' },
      config: { fillArea: false, color: '#36b37e' },
    } as unknown as DashboardComponent

    render(<ComponentRenderer component={comp} />)
    const el = screen.getByTestId('mock-line-chart')
    expect(el).toHaveAttribute('data-color', '#36b37e')
    expect(el).toHaveAttribute('data-fill-area', 'false')
    expect(capturedLineChartProps).toHaveBeenCalledWith(
      expect.objectContaining({ color: '#36b37e', fillArea: false }),
    )
  })

  it('renders counter and metric-card aliases via ValueCard instead of UnknownComponent', () => {
    mockUseDataSource.mockReturnValue({
      data: 42,
      sources: [],
      loading: false,
      error: null,
    })

    for (const aliasType of ['counter', 'metric-card'] as const) {
      expect(getComponentMeta(aliasType as unknown as DashboardComponent['type'])?.type).toBe('value-card')
      const comp = {
        id: `alias-${aliasType}`,
        type: aliasType,
        position: { x: 0, y: 0, w: 2, h: 1 },
        title: `Alias ${aliasType}`,
        dataSource: { source: 'device', id: 'd1', field: 'count', mode: 'latest' },
      } as unknown as DashboardComponent

      const { unmount } = render(<ComponentRenderer component={comp} />)
      expect(screen.getByText('42')).toBeInTheDocument()
      expect(screen.queryByText(/Unknown/i)).not.toBeInTheDocument()
      unmount()
    }
  })

  it('uses color as fallback for ValueCard valueColor and prefers valueColor when both are set', () => {
    const ds = { source: 'device', id: 'd1', field: 'temp', mode: 'latest' } as unknown as DataSource
    mockUseDataSource.mockReturnValue({ data: 25.5, sources: [ds], loading: false, error: null })

    const { rerender } = render(
      <ValueCard dataSource={ds} title="Temp" color="#22c55e" />,
    )
    const valEl = screen.getByText('25.5')
    expect(valEl).toHaveStyle({ color: 'rgb(34, 197, 94)' })

    rerender(
      <ValueCard dataSource={ds} title="Temp" color="#22c55e" valueColor="#ef4444" />,
    )
    expect(screen.getByText('25.5')).toHaveStyle({ color: 'rgb(239, 68, 68)' })
  })

  it('renders BarChart with both vertical and horizontal layouts and unit prop', () => {
    const sample = [
      { name: 'A', value: 12 },
      { name: 'B', value: 34 },
    ]
    const { rerender } = render(
      <BarChart data={sample} title="CPU" layout="vertical" unit="%" />,
    )
    expect(screen.getByText('CPU')).toBeInTheDocument()

    rerender(
      <BarChart data={sample} title="CPU Horizontal" layout="horizontal" unit="%" />,
    )
    expect(screen.getByText('CPU Horizontal')).toBeInTheDocument()
  })
})
