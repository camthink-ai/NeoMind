import { describe, it, expect, beforeAll, beforeEach, vi } from 'vitest'
import { render, screen, fireEvent, waitFor } from '@testing-library/react'
import { GaugeChart } from '../GaugeChart'
import { SectionHeader } from '../SectionHeader'
import { KpiGroupCard } from '../KpiGroupCard'
import { DeviceCard } from '../DeviceCard'
import { StatusTable } from '../StatusTable'
import { CommandButton } from '../CommandButton'
import { AlertFeed } from '../AlertFeed'
import { ClockBanner } from '../ClockBanner'
import { MarkdownDisplay } from '../MarkdownDisplay'
import { ShareModeProvider } from '@/components/dashboard/ShareModeContext'
import { useStore } from '@/store'
import { indicatorColors } from '@/design-system/tokens/indicator'
import type { DataSource } from '@/types/dashboard'

const mockUseDataSource = vi.fn()
const mockSendCommand = vi.fn()
const mockGetDeviceCurrent = vi.fn()
const mockGetMessages = vi.fn()
const mockAcknowledgeMessage = vi.fn()

vi.mock('@/hooks/useDataSource', () => ({
  useDataSource: (...args: unknown[]) => mockUseDataSource(...args),
}))

vi.mock('@/hooks/useEvents', () => ({
  useEvents: () => ({ isConnected: true, events: [], clearEvents: vi.fn(), reconnect: vi.fn(), getEventsByType: () => [] }),
}))

vi.mock('@/hooks/use-toast', () => ({
  useToast: () => ({ toast: vi.fn() }),
}))

vi.mock('@/lib/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/lib/api')>()
  return {
    ...actual,
    api: {
      ...actual.api,
      sendCommand: (...args: unknown[]) => mockSendCommand(...args),
      getDeviceCurrent: (...args: unknown[]) => mockGetDeviceCurrent(...args),
      getMessages: (...args: unknown[]) => mockGetMessages(...args),
      acknowledgeMessage: (...args: unknown[]) => mockAcknowledgeMessage(...args),
      invokeExtension: vi.fn().mockResolvedValue({}),
      listExtensions: vi.fn().mockResolvedValue([]),
    },
  }
})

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
  mockUseDataSource.mockReset()
  mockUseDataSource.mockReturnValue({ data: null, sources: [], loading: false, error: null })
  mockSendCommand.mockReset().mockResolvedValue({ delivery_note: 'Dispatched' })
  mockGetDeviceCurrent.mockReset().mockResolvedValue({
    device: { id: 'dev-1', device_id: 'dev-1', name: 'Sensor A', device_type: 'sensor', adapter_type: 'mqtt', status: 'online', last_seen: '', online: true },
    metrics: {
      temp: { name: 'temp', display_name: 'Temperature', unit: '°C', data_type: 'float', value: 24.5, is_virtual: false },
    },
    commands: [
      { name: 'reboot', display_name: 'Reboot', parameters: [] },
    ],
  })
  mockGetMessages.mockReset().mockResolvedValue({
    messages: [
      {
        id: 'm1',
        category: 'alert',
        severity: 'warning',
        title: 'High CPU',
        message: 'CPU above 85%',
        source: 'dev-1',
        source_type: 'device',
        timestamp: new Date().toISOString(),
        status: 'active',
        tags: [],
      },
      {
        id: 'm2',
        category: 'alert',
        severity: 'critical',
        title: 'Offline Node',
        message: 'Gateway down',
        source: 'dev-2',
        source_type: 'device',
        timestamp: new Date().toISOString(),
        status: 'active',
        tags: [],
      },
    ],
    total: 2,
  })
  mockAcknowledgeMessage.mockReset().mockResolvedValue({ acknowledged: true, message_id: 'm1' })

  useStore.setState({
    devices: [
      {
        id: 'dev-1',
        name: 'Sensor A',
        device_type: 'sensor',
        adapter_type: 'mqtt',
        status: 'online',
        online: true,
        last_seen: new Date().toISOString(),
        current_values: { temp: 24.5 },
      },
      {
        id: 'dev-2',
        name: 'Gateway B',
        device_type: 'gateway',
        adapter_type: 'mqtt',
        status: 'offline',
        online: false,
        last_seen: new Date().toISOString(),
        current_values: {},
      },
    ] as unknown as ReturnType<typeof useStore.getState>['devices'],
    deviceTelemetry: {
      'dev-1': { temp: 24.5 },
    },
    alerts: [
      { id: 'a1', title: 'Warn', severity: 'warning', acknowledged: false },
    ] as unknown as ReturnType<typeof useStore.getState>['alerts'],
  })
})

describe('Stage 3 Built-in Widgets & Direct Controls', () => {
  it('GaugeChart renders arc, semi, ring variants with thresholds and non-overlapping min/max labels', () => {
    const { container, rerender } = render(
      <GaugeChart title="Disk" value={92} min={0} max={100} unit="%" variant="arc" showNeedle />
    )
    expect(screen.getByText(/92/)).toBeInTheDocument()
    const arcSvg = container.querySelector('svg')
    expect(arcSvg?.getAttribute('viewBox')).toBe('0 0 200 148')
    const arcMinLabel = Array.from(container.querySelectorAll('text')).find((el) => el.textContent === '0')
    const arcMaxLabel = Array.from(container.querySelectorAll('text')).find((el) => el.textContent === '100')
    expect(Number(arcMinLabel?.getAttribute('y'))).toBeGreaterThanOrEqual(130)
    expect(Number(arcMaxLabel?.getAttribute('y'))).toBeGreaterThanOrEqual(130)

    const paths = container.querySelectorAll('path')
    expect(paths.length).toBeGreaterThanOrEqual(2)
    expect(paths[1].getAttribute('stroke')).toBe(indicatorColors.error.base)
    expect(container.querySelector('line')).toBeTruthy()

    rerender(<GaugeChart title="Memory" value={45} min={0} max={100} variant="semi" />)
    expect(container.querySelector('svg')?.getAttribute('viewBox')).toBe('0 0 200 120')
    const semiMinLabel = Array.from(container.querySelectorAll('text')).find((el) => el.textContent === '0')
    const semiMaxLabel = Array.from(container.querySelectorAll('text')).find((el) => el.textContent === '100')
    expect(Number(semiMinLabel?.getAttribute('y'))).toBeGreaterThanOrEqual(100)
    expect(Number(semiMaxLabel?.getAttribute('y'))).toBeGreaterThanOrEqual(100)

    rerender(<GaugeChart title="Disk" value={60} variant="ring" />)
    expect(container.querySelector('svg')?.getAttribute('viewBox')).toBe('0 0 160 160')

    // Bound empty state renders geometric SVG capsule placeholder instead of '--'
    const ds = { type: 'device-metric', sourceId: 'd1', metricId: 'disk' } as unknown as DataSource
    mockUseDataSource.mockReturnValue({ data: null, sources: [ds], loading: false, error: null })
    rerender(<GaugeChart dataSource={ds} title="Disk" variant="arc" />)
    expect(container.querySelector('[data-metric-placeholder="true"]')).not.toBeNull()
    expect(screen.queryByText('--')).not.toBeInTheDocument()
  })

  it('SectionHeader renders bar, divider, and banner variants cleanly without left vertical stripe', () => {
    const { container, rerender } = render(
      <SectionHeader title="Cluster" subtitle="Edge Nodes" badgeText="3 online" variant="bar" />
    )
    expect(screen.getByText('Cluster')).toBeInTheDocument()
    expect(screen.getByText('Edge Nodes')).toBeInTheDocument()
    expect(screen.getByText('3 online')).toBeInTheDocument()
    expect(container.querySelector('.w-1')).toBeNull()

    rerender(<SectionHeader title="Alerts" subtitle="Recent feed" variant="divider" />)
    expect(screen.getByText('Alerts')).toBeInTheDocument()
    expect(screen.getByText('Recent feed')).toBeInTheDocument()
    expect(container.querySelector('[data-section-variant="divider"]')).not.toBeNull()
    expect(container.querySelectorAll('.h-px').length).toBe(2)

    rerender(<SectionHeader title="Banner" variant="banner" />)
    expect(screen.getByText('Banner')).toBeInTheDocument()
  })

  it('KpiGroupCard renders multi-source metrics and fallback preview', () => {
    render(<KpiGroupCard title="Preview KPIs" />)
    expect(screen.getByText('CPU')).toBeInTheDocument()

    const dsList = [
      { type: 'system', source: 'system', id: 'host', field: 'cpu_usage', metricId: 'cpu_usage' },
      { type: 'system', source: 'system', id: 'host', field: 'memory_percent', metricId: 'memory_percent' },
    ] as unknown as DataSource[]
    mockUseDataSource.mockReturnValue({
      data: [41.2, 68.4],
      sources: dsList,
      loading: false,
      error: null,
    })
    const { container } = render(<KpiGroupCard dataSource={dsList} title="Host Resources" />)
    expect(screen.getByText('41.2')).toBeInTheDocument()
    expect(screen.getByText('68.4')).toBeInTheDocument()
    const header = container.querySelector('[data-widget-header="true"]')
    expect(header?.className).toContain('mb-3')
  })

  it('KpiGroupCard shows skeletons on initial empty load, preserves values during refresh, and resets when dataSource changes', () => {
    const dsList = [
      { type: 'system', source: 'system', id: 'host', field: 'cpu_usage', metricId: 'cpu_usage' },
      { type: 'system', source: 'system', id: 'host', field: 'memory_percent', metricId: 'memory_percent' },
    ] as unknown as DataSource[]

    // 1) Initial loading with [null, null] shows skeleton instead of '--'
    mockUseDataSource.mockReturnValue({ data: [null, null], sources: dsList, loading: true, error: null })
    const { container, rerender } = render(<KpiGroupCard dataSource={dsList} title="Host Resources" />)
    expect(screen.queryByText('--')).not.toBeInTheDocument()

    // 2) Live values arrive (shallow new array ref keeps sourcesKey stable across memo)
    mockUseDataSource.mockReturnValue({ data: [12.4, 88.0], sources: dsList, loading: false, error: null })
    rerender(<KpiGroupCard dataSource={[...dsList]} title="Host Resources" />)
    expect(screen.getByText('12.4')).toBeInTheDocument()
    expect(screen.getByText('88')).toBeInTheDocument()

    // 3) Refresh temporarily returns [null, '-'] -> previous valid values are preserved, no '--'
    mockUseDataSource.mockReturnValue({ data: [null, '-'], sources: dsList, loading: true, error: null })
    rerender(<KpiGroupCard dataSource={[...dsList]} title="Host Resources" />)
    expect(screen.getByText('12.4')).toBeInTheDocument()
    expect(screen.getByText('88')).toBeInTheDocument()
    expect(screen.queryByText('--')).not.toBeInTheDocument()

    // 4) Changing dataSource resets stale cache cleanly and renders placeholder capsules instead of '--'
    const otherDs = [
      { type: 'system', source: 'system', id: 'host', field: 'disk_usage_percent', metricId: 'disk_usage_percent' },
      { type: 'system', source: 'system', id: 'neomind', field: 'process_cpu_percent', metricId: 'process_cpu_percent' },
    ] as unknown as DataSource[]
    mockUseDataSource.mockReturnValue({ data: [null, null], sources: otherDs, loading: false, error: null })
    rerender(<KpiGroupCard dataSource={otherDs} title="Host Resources" />)
    expect(screen.queryByText('12.4')).not.toBeInTheDocument()
    expect(screen.queryByText('--')).not.toBeInTheDocument()
    expect(container.querySelectorAll('[data-metric-placeholder="true"]').length).toBe(2)
  })

  it('KpiGroupCard renders borderless default tiles, minimal hairline cells, severity dots, and trend pills', () => {
    const dsList = [
      { type: 'device-metric', sourceId: 'd1', metricId: 'temp' },
      { type: 'device-metric', sourceId: 'd1', metricId: 'load' },
    ] as unknown as DataSource[]
    mockUseDataSource.mockReturnValue({
      data: [
        [
          { timestamp: 1, value: 40 },
          { timestamp: 2, value: 82 },
        ],
        [
          { timestamp: 1, value: 50 },
          { timestamp: 2, value: 95 },
        ],
      ],
      sources: dsList,
      loading: false,
      error: null,
    })

    const { container, rerender } = render(
      <KpiGroupCard
        dataSource={dsList}
        title="Cluster KPIs"
        cardStyle="default"
        items={[
          { label: 'Temp', unit: '°C', warningThreshold: 80, dangerThreshold: 90 },
          { label: 'Load', unit: '%', warningThreshold: 70, dangerThreshold: 90 },
        ]}
      />
    )

    const defaultCells = container.querySelectorAll('[data-kpi-cell-style="default"]')
    expect(defaultCells.length).toBe(2)
    expect(defaultCells[0].className).not.toContain('border-border')
    expect(container.querySelector('[data-kpi-severity="warning"]')).not.toBeNull()
    expect(container.querySelector('[data-kpi-severity="error"]')).not.toBeNull()
    expect(container.querySelectorAll('[data-kpi-delta="true"]').length).toBe(2)

    rerender(
      <KpiGroupCard
        dataSource={dsList}
        title="Cluster KPIs"
        cardStyle="minimal"
        items={[
          { label: 'Temp', unit: '°C', warningThreshold: 80, dangerThreshold: 90 },
          { label: 'Load', unit: '%', warningThreshold: 70, dangerThreshold: 90 },
        ]}
      />
    )
    const minimalCells = container.querySelectorAll('[data-kpi-cell-style="minimal"]')
    expect(minimalCells.length).toBe(2)
    expect(minimalCells[0].className).toContain('border-l-2')
  })

  it('KpiGroupCard wraps columns and stacks vertically based on container width', async () => {
    const callbacks = new Set<(entries: ResizeObserverEntry[]) => void>()
    const OriginalResizeObserver = globalThis.ResizeObserver
    globalThis.ResizeObserver = class {
      private cb: (entries: ResizeObserverEntry[]) => void
      constructor(cb: ResizeObserverCallback) {
        this.cb = cb as unknown as (entries: ResizeObserverEntry[]) => void
        callbacks.add(this.cb)
      }
      observe() {}
      unobserve() {}
      disconnect() {
        callbacks.delete(this.cb)
      }
    } as unknown as typeof ResizeObserver

    const triggerWidth = async (width: number) => {
      const entry = { contentRect: { width, height: 180 } } as unknown as ResizeObserverEntry
      for (const cb of callbacks) cb([entry])
    }

    try {
      const dsList = [
        { type: 'system', source: 'system', id: 'neomind', field: 'devices_total', metricId: 'devices_total' },
        { type: 'system', source: 'system', id: 'neomind', field: 'agents_total', metricId: 'agents_total' },
        { type: 'system', source: 'system', id: 'neomind', field: 'rules_total', metricId: 'rules_total' },
        { type: 'system', source: 'system', id: 'neomind', field: 'transforms_total', metricId: 'transforms_total' },
        { type: 'system', source: 'system', id: 'neomind', field: 'messages_total', metricId: 'messages_total' },
        { type: 'system', source: 'system', id: 'neomind', field: 'llm_backends_total', metricId: 'llm_backends_total' },
      ] as unknown as DataSource[]
      mockUseDataSource.mockReturnValue({
        data: [18, 10, 1, 3, 22, 6],
        sources: dsList,
        loading: false,
        error: null,
      })

      const { container, rerender } = render(
        <KpiGroupCard dataSource={dsList} title="Platform Overview" variant="icon" columns={3} />
      )

      await triggerWidth(600)
      await waitFor(() => {
        const grid = container.querySelector('[data-kpi-group-variant="icon"]')
        expect(grid?.getAttribute('data-kpi-cols')).toBe('3')
        expect(grid?.className).toContain('grid-cols-3')
      })

      await triggerWidth(320)
      await waitFor(() => {
        const grid = container.querySelector('[data-kpi-group-variant="icon"]')
        expect(grid?.getAttribute('data-kpi-cols')).toBe('2')
        expect(grid?.className).toContain('grid-cols-2')
      })

      await triggerWidth(200)
      await waitFor(() => {
        const grid = container.querySelector('[data-kpi-group-variant="icon"]')
        expect(grid?.getAttribute('data-kpi-cols')).toBe('1')
        expect(grid?.className).toContain('grid-cols-1')
      })

      rerender(<KpiGroupCard dataSource={dsList.slice(0, 3)} title="Platform Overview" variant="divided" columns={3} />)
      await triggerWidth(180)
      await waitFor(() => {
        const divided = container.querySelector('[data-kpi-group-variant="divided"]')
        expect(divided?.getAttribute('data-kpi-cols')).toBe('1')
        expect(divided?.className).toContain('grid-cols-1')
        expect(divided?.className).toContain('divide-y')
      })
    } finally {
      globalThis.ResizeObserver = OriginalResizeObserver
    }
  })

  it('DeviceCard renders a clean single-line header, displays metrics, and enforces ShareMode read-only command protection', async () => {
    const ds = { type: 'device', source: 'device', id: 'dev-1', sourceId: 'dev-1' } as unknown as DataSource
    const first = render(<DeviceCard dataSource={ds} quickCommands={['reboot']} />)
    expect(screen.getByText('Sensor A')).toBeInTheDocument()
    expect(screen.getByText('24.5')).toBeInTheDocument()
    expect(first.container.textContent).not.toContain('visualDashboard.lastSeen:')

    const cmdBtn = screen.getByRole('button', { name: /reboot/i })
    fireEvent.click(cmdBtn)
    await waitFor(() => {
      expect(mockSendCommand).toHaveBeenCalledWith('dev-1', 'reboot', {})
    })
    first.unmount()

    render(
      <ShareModeProvider value={{ isShared: true, allowInteractive: false }}>
        <DeviceCard dataSource={ds} quickCommands={['reboot']} />
      </ShareModeProvider>
    )
    expect(screen.getByRole('button', { name: /reboot/i })).toBeDisabled()
  })

  it('DeviceCard prioritizes media stage when image metric exists and keeps raw URLs out of metric tiles', async () => {
    mockGetDeviceCurrent.mockResolvedValue({
      device: {
        id: 'cam-1',
        device_id: 'cam-1',
        name: 'Smart Cam',
        online: true,
        last_seen: new Date().toISOString(),
      },
      metrics: {
        snapshot_image: {
          name: 'snapshot_image',
          display_name: 'Snapshot',
          unit: '',
          data_type: 'binary',
          value: '/api/images/cam1.jpg',
          is_virtual: false,
        },
        battery: {
          name: 'battery',
          display_name: 'Battery',
          unit: '%',
          data_type: 'integer',
          value: 92,
          is_virtual: false,
        },
        rssi: {
          name: 'rssi',
          display_name: 'RSSI',
          unit: 'dBm',
          data_type: 'integer',
          value: -61,
          is_virtual: false,
        },
      },
      commands: [],
    })

    const ds = { type: 'device', source: 'device', id: 'cam-1', sourceId: 'cam-1' } as unknown as DataSource
    const { container } = render(<DeviceCard dataSource={ds} />)

    await waitFor(() => {
      const stage = container.querySelector('[data-device-media-stage]')
      expect(stage).not.toBeNull()
      const img = stage!.querySelector('img')
      expect(img).not.toBeNull()
      expect(img!.getAttribute('src')).toContain('/api/images/cam1.jpg')
    })

    expect(screen.getByText('Battery')).toBeInTheDocument()
    expect(screen.getByText('92 %')).toBeInTheDocument()
    expect(screen.getByText('RSSI')).toBeInTheDocument()
    expect(screen.queryByText('/api/images/cam1.jpg')).not.toBeInTheDocument()
  })

  it('DeviceCard caps footer buttons at 2, opens searchable "+N" command palette, and dispatches parameterized commands', async () => {
    mockSendCommand.mockClear()
    mockGetDeviceCurrent.mockResolvedValue({
      device: {
        id: 'dev-1',
        device_id: 'dev-1',
        name: 'Sensor A',
        online: true,
        last_seen: new Date().toISOString(),
      },
      metrics: {
        temp: {
          name: 'temp',
          display_name: 'Temp',
          unit: '°C',
          data_type: 'float' as const,
          value: 24.5,
          is_virtual: false,
        },
      },
      commands: [
        { name: 'capture', display_name: 'Capture Frame', parameters: [] },
        { name: 'reboot', display_name: 'Reboot Device', parameters: [] },
        { name: 'sync_time', display_name: 'Sync Clock', parameters: [] },
        { name: 'calibrate', display_name: 'Calibrate Sensor', parameters: [] },
        { name: 'clear_log', display_name: 'Clear Logs', parameters: [] },
        {
          name: 'set_interval',
          display_name: 'Set Report Interval',
          parameters: [
            {
              name: 'seconds',
              display_name: 'Seconds',
              data_type: 'integer',
              required: true,
              default_value: 30,
            },
          ],
        },
      ],
    })

    const ds = { type: 'device', source: 'device', id: 'dev-1', sourceId: 'dev-1' } as unknown as DataSource
    const { container } = render(<DeviceCard dataSource={ds} />)

    await waitFor(() => {
      expect(screen.getByText('Capture Frame')).toBeInTheDocument()
      expect(screen.getByText('Reboot Device')).toBeInTheDocument()
    })
    // Overflow commands stay behind "+4" trigger instead of wrapping footer
    expect(screen.queryByText('Sync Clock')).not.toBeInTheDocument()
    const moreBtn = container.querySelector('[data-device-more-commands]') as HTMLElement | null
    expect(moreBtn).not.toBeNull()
    expect(moreBtn!.textContent).toContain('+4')

    // Open command palette popover
    fireEvent.click(moreBtn!)
    await waitFor(() => {
      expect(screen.getByText('Set Report Interval')).toBeInTheDocument()
      expect(screen.getByPlaceholderText('visualDashboard.searchCommands')).toBeInTheDocument()
    })

    // Trigger parameterized command -> opens UnifiedFormDialog with seeded defaults
    fireEvent.click(screen.getByText('Set Report Interval'))
    await waitFor(() => {
      expect(screen.getByText('Seconds')).toBeInTheDocument()
    })
    fireEvent.click(screen.getByRole('button', { name: 'commandButton.send' }))

    await waitFor(() => {
      expect(mockSendCommand).toHaveBeenCalledWith('dev-1', 'set_interval', { seconds: 30 })
    })
  })

  it('DeviceCard caps visible scalar metrics below media and opens searchable "+N" all-metrics popover', async () => {
    mockGetDeviceCurrent.mockResolvedValue({
      device: {
        id: 'cam-2',
        device_id: 'cam-2',
        name: 'AI Edge Cam',
        online: true,
        last_seen: new Date().toISOString(),
      },
      metrics: {
        snapshot_image: { name: 'snapshot_image', display_name: 'Snapshot', unit: '', data_type: 'binary', value: '/api/images/cam2.jpg', is_virtual: false },
        battery: { name: 'battery', display_name: 'Battery', unit: '%', data_type: 'integer', value: 91, is_virtual: false },
        rssi: { name: 'rssi', display_name: 'RSSI', unit: 'dBm', data_type: 'integer', value: -58, is_virtual: false },
        temp: { name: 'temp', display_name: 'Temp', unit: '°C', data_type: 'float', value: 36.2, is_virtual: false },
        humidity: { name: 'humidity', display_name: 'Humidity', unit: '%', data_type: 'float', value: 49.0, is_virtual: false },
        cpu_load: { name: 'cpu_load', display_name: 'CPU Load', unit: '%', data_type: 'float', value: 22.5, is_virtual: false },
        fps: { name: 'fps', display_name: 'FPS', unit: '', data_type: 'integer', value: 30, is_virtual: false },
        uptime: { name: 'uptime', display_name: 'Uptime', unit: 'h', data_type: 'integer', value: 144, is_virtual: false },
      },
      commands: [],
    })

    const ds = { type: 'device', source: 'device', id: 'cam-2', sourceId: 'cam-2' } as unknown as DataSource
    const { container } = render(<DeviceCard dataSource={ds} />)

    await waitFor(() => {
      expect(screen.getByText('Battery')).toBeInTheDocument()
      expect(container.querySelector('[data-device-more-metrics]')).not.toBeNull()
    })

    // With media present: first 4 scalar metrics show inline, remaining 3 go into +3 metrics popover
    expect(screen.queryByText('CPU Load')).not.toBeInTheDocument()
    const moreMetricsBtn = container.querySelector('[data-device-more-metrics]') as HTMLElement
    expect(moreMetricsBtn.textContent).toContain('+3')

    fireEvent.click(moreMetricsBtn)
    await waitFor(() => {
      expect(screen.getByText('CPU Load')).toBeInTheDocument()
      expect(screen.getByText('Uptime')).toBeInTheDocument()
      expect(screen.getByPlaceholderText('visualDashboard.searchMetrics')).toBeInTheDocument()
    })
  })

  it('StatusTable renders metrics rows with sparklines/units and supports device fleet search + offline filter', () => {
    const sysMetrics = [
      { type: 'system', source: 'system', id: 'host', field: 'cpu_usage', metricId: 'cpu_usage', mode: 'timeseries' },
      { type: 'system', source: 'system', id: 'neomind', field: 'uptime_secs', metricId: 'uptime_secs', mode: 'timeseries' },
    ] as unknown as DataSource[]
    mockUseDataSource.mockReturnValue({
      data: [
        [
          { timestamp: 1000, value: 18.2 },
          { timestamp: 2000, value: 36.4 },
          { timestamp: 3000, value: 44.8 },
        ],
        [
          { timestamp: 1000, value: 3665 },
          { timestamp: 2000, value: 3725 },
        ],
      ],
      sources: sysMetrics,
      loading: false,
      error: null,
    })
    const metricsView = render(<StatusTable dataSource={sysMetrics} tableMode="metrics" title="System Telemetry" showSparkline />)
    const hookOpts = mockUseDataSource.mock.calls[mockUseDataSource.mock.calls.length - 1]?.[1] as {
      sourceTransform?: (ds: DataSource) => DataSource & { params?: Record<string, unknown> }
      preserveMultiple?: boolean
    }
    expect(hookOpts?.preserveMultiple).toBe(true)
    expect(typeof hookOpts?.sourceTransform).toBe('function')
    expect(hookOpts?.sourceTransform?.(sysMetrics[0])?.params?.includeRawPoints).toBe(true)
    expect(screen.getByText('CPU Usage')).toBeInTheDocument()
    expect(screen.getByText(/44\.8/)).toBeInTheDocument()
    expect(screen.getByText('1h 2m')).toBeInTheDocument()
    expect(metricsView.container.querySelectorAll('polyline').length).toBeGreaterThanOrEqual(2)
    metricsView.unmount()

    render(<StatusTable tableMode="devices" title="Fleet" />)
    expect(screen.getByText('Sensor A')).toBeInTheDocument()
    expect(screen.getByText('Gateway B')).toBeInTheDocument()

    fireEvent.click(screen.getByText('visualDashboard.offlineOnly'))
    expect(screen.queryByText('Sensor A')).not.toBeInTheDocument()
    expect(screen.getByText('Gateway B')).toBeInTheDocument()

    fireEvent.change(screen.getByPlaceholderText('visualDashboard.searchDevices'), {
      target: { value: 'nonexistent' },
    })
    expect(screen.queryByText('Gateway B')).not.toBeInTheDocument()
  })

  it('StatusTable displays human-readable device, extension, and system source names and capsule placeholders instead of raw IDs or --', () => {
    useStore.setState({
      deviceTypes: [
        {
          device_type: 'sensor',
          name: 'Env Sensor',
          metrics: [{ name: 'temp', display_name: 'Room Temperature', unit: '°C', data_type: 'float' }],
          commands: [],
        },
      ] as unknown as ReturnType<typeof useStore.getState>['deviceTypes'],
      extensions: [
        { id: 'ext-weather', name: 'Weather Station', metrics: [], commands: [], state: 'running', health_status: 'healthy', version: '1.0.0' },
      ] as unknown as ReturnType<typeof useStore.getState>['extensions'],
      extensionDataSources: [
        {
          id: 'extension:ext-weather:humidity',
          extension_id: 'ext-weather',
          command: 'read',
          field: 'produce:humidity',
          display_name: 'Outdoor Humidity',
          data_type: 'number' as const,
          unit: '%',
          description: '',
          aggregatable: true,
          default_agg_func: 'avg',
        },
      ],
    })

    const mixedSources = [
      { type: 'telemetry', source: 'device', sourceId: 'dev-1', id: 'dev-1', metricId: 'temp', field: 'temp' },
      { type: 'extension', source: 'extension', extensionId: 'ext-weather', id: 'ext-weather', extensionMetric: 'produce:humidity', field: 'produce:humidity' },
      { type: 'system', source: 'system', id: 'host', field: 'cpu_usage', metricId: 'cpu_usage' },
      { type: 'system', source: 'system', id: 'neomind', field: 'uptime_secs', metricId: 'uptime_secs' },
    ] as unknown as DataSource[]

    mockUseDataSource.mockReturnValue({
      data: [23.4, null, 41.2, 3665],
      sources: mixedSources,
      loading: false,
      error: null,
    })

    const { container } = render(
      <StatusTable dataSource={mixedSources} tableMode="metrics" title="Live Sources" />
    )

    // Source column resolves human names rather than raw IDs
    const sourceBadges = Array.from(container.querySelectorAll('[data-status-source="true"]')).map((el) => el.textContent)
    expect(sourceBadges).toEqual(['Sensor A', 'Weather Station', 'Host', 'NeoMind'])
    expect(sourceBadges).not.toContain('dev-1')
    expect(sourceBadges).not.toContain('ext-weather')

    // Metric column uses deviceType / extensionDataSource display_name cleanly
    expect(screen.getByText('Room Temperature')).toBeInTheDocument()
    expect(screen.getByText('Outdoor Humidity')).toBeInTheDocument()
    expect(screen.getByText('°C')).toBeInTheDocument()

    // Empty value renders geometric capsule placeholder instead of '--'
    expect(container.querySelector('[data-metric-placeholder="true"]')).not.toBeNull()
    expect(screen.queryByText('--')).not.toBeInTheDocument()

    useStore.setState({ deviceTypes: [], extensions: [], extensionDataSources: [] })
  })

  it('CommandButton direct control modes (switch, slider, segmented) send payloads and honor read-only share mode', async () => {
    const ds = {
      type: 'command',
      source: 'device',
      id: 'dev-1',
      sourceId: 'dev-1',
      command: 'setState',
      field: 'setState',
    } as unknown as DataSource

    const first = render(
      <CommandButton dataSource={ds} title="Relay Switch" controlMode="switch" paramName="enabled" />
    )
    fireEvent.click(screen.getByRole('switch'))
    await waitFor(() => {
      expect(mockSendCommand).toHaveBeenCalledWith('dev-1', 'setState', { enabled: true })
    })
    first.unmount()

    mockSendCommand.mockClear()
    const second = render(
      <CommandButton
        dataSource={ds}
        title="Fan Mode"
        controlMode="segmented"
        paramName="mode"
        presets={[
          { label: 'Eco', value: 'eco' },
          { label: 'Turbo', value: 'turbo' },
        ]}
      />
    )
    fireEvent.click(screen.getByText('Turbo'))
    await waitFor(() => {
      expect(mockSendCommand).toHaveBeenCalledWith('dev-1', 'setState', { mode: 'turbo' })
    })
    second.unmount()

    render(
      <ShareModeProvider value={{ isShared: true, allowInteractive: false }}>
        <CommandButton dataSource={ds} title="ReadOnly Switch" controlMode="switch" />
      </ShareModeProvider>
    )
    expect(screen.getByRole('switch')).toBeDisabled()
  })

  it('AlertFeed fetches messages, filters by severity, uses clean cards without left color stripes, and hides acknowledge in read-only share mode', async () => {
    const first = render(<AlertFeed title="Ops Alerts" severityFilter="warning" />)
    await waitFor(() => {
      expect(screen.getByText('High CPU')).toBeInTheDocument()
    })
    const alertCard = screen.getByText('High CPU').closest('div.rounded-lg') as HTMLElement | null
    expect(alertCard).not.toBeNull()
    expect(alertCard!.className).not.toContain('border-l-')
    expect(alertCard!.style.borderLeftWidth).toBe('')
    expect(screen.queryByText('Offline Node')).not.toBeInTheDocument()
    fireEvent.click(screen.getByLabelText('visualDashboard.acknowledge'))
    await waitFor(() => {
      expect(mockAcknowledgeMessage).toHaveBeenCalledWith('m1')
    })
    first.unmount()

    render(
      <ShareModeProvider value={{ isShared: true, allowInteractive: false }}>
        <AlertFeed title="Shared Alerts" />
      </ShareModeProvider>
    )
    await waitFor(() => {
      expect(screen.getByText('High CPU')).toBeInTheDocument()
    })
    expect(screen.queryByLabelText('visualDashboard.acknowledge')).not.toBeInTheDocument()
  })

  it('ClockBanner renders time and system fleet summary badges across all variants', () => {
    const { container, rerender } = render(
      <ClockBanner title="NOC Wall" subtitle="Live Status" hourFormat="24h" showSystemSummary />
    )
    expect(container.querySelector('[data-clock-variant="default"]')).not.toBeNull()
    expect(screen.getByText('NOC Wall')).toBeInTheDocument()
    expect(screen.getByText(/1\/2 visualDashboard\.onlineDevices/)).toBeInTheDocument()
    expect(screen.getByText(/1 visualDashboard\.activeAlerts/)).toBeInTheDocument()

    rerender(<ClockBanner title="NOC Wall" subtitle="Live Status" variant="centered" showSystemSummary />)
    expect(container.querySelector('[data-clock-variant="centered"]')).not.toBeNull()
    expect(screen.getByText('NOC Wall')).toBeInTheDocument()

    rerender(<ClockBanner title="Edge Cluster" subtitle="Online" variant="split" showSystemSummary />)
    expect(container.querySelector('[data-clock-variant="split"]')).not.toBeNull()
    expect(screen.getByText('Edge Cluster')).toBeInTheDocument()

    rerender(<ClockBanner title="Minimal Clock" variant="minimal" showSystemSummary />)
    expect(container.querySelector('[data-clock-variant="minimal"]')).not.toBeNull()
    expect(screen.getByText(/1\/2 visualDashboard\.onlineDevices/)).toBeInTheDocument()
  })

  it('CommandButton dialog & slider modes use redesigned controls without corner warning dots', () => {
    const ds = {
      type: 'command',
      source: 'device',
      id: 'dev-1',
      sourceId: 'dev-1',
      command: 'setTarget',
      field: 'setTarget',
    } as unknown as DataSource

    const sliderView = render(
      <CommandButton
        dataSource={ds}
        title="Target Humidity"
        controlMode="slider"
        min={0}
        max={100}
        unit="%"
      />
    )
    expect(sliderView.container.querySelector('.bg-warning')).toBeNull()
    expect(screen.getByRole('slider')).toBeInTheDocument()
    sliderView.unmount()

    const dialogView = render(
      <CommandButton dataSource={ds} title="Reboot Device" label="Reboot Now" />
    )
    expect(dialogView.container.querySelector('.bg-warning')).toBeNull()
    expect(screen.getByRole('button', { name: /Reboot Device/ })).toBeInTheDocument()
  })

  it('MarkdownDisplay renders styles, preserves title in empty state, and opens inline images in MediaLightbox', () => {
    const { container, rerender } = render(<MarkdownDisplay title="Release Notes" content={'- Ready'} />)
    expect(screen.getByText('Release Notes')).toBeInTheDocument()
    expect(screen.getByText('Ready')).toBeInTheDocument()
    expect(container.querySelector('[data-markdown-variant="default"]')).not.toBeNull()

    // Empty state preserves title inside WidgetCardFrame
    rerender(<MarkdownDisplay title="Release Notes" content="" variant="callout" />)
    expect(screen.getByText('Release Notes')).toBeInTheDocument()
    expect(screen.getByText('markdownDisplay.noContent')).toBeInTheDocument()
    expect(container.querySelector('[data-markdown-variant="callout"]')).not.toBeNull()
    expect(container.querySelector('[style*="color-mix"]')).not.toBeNull()

    // Compact variant + inline image triggers MediaLightbox portal
    rerender(
      <MarkdownDisplay
        title="Snapshot Note"
        variant="compact"
        content={'![Gate Camera](https://example.com/gate.jpg)'}
      />
    )
    expect(container.querySelector('[data-markdown-variant="compact"]')).not.toBeNull()
    const imgBtn = screen.getByRole('button', { name: 'Gate Camera' })
    fireEvent.click(imgBtn)
    expect(document.querySelector('[data-media-lightbox="true"]')).not.toBeNull()
    fireEvent.click(screen.getByLabelText('close'))
    expect(document.querySelector('[data-media-lightbox="true"]')).toBeNull()
  })

  it('KpiGroupCard renders more than 6 metrics without truncating the source list', () => {
    const dsList = Array.from({ length: 8 }, (_, idx) => ({
      type: 'device-metric',
      source: 'device',
      sourceId: 'dev-1',
      metricId: `m${idx + 1}`,
      field: `m${idx + 1}`,
    })) as unknown as DataSource[]
    mockUseDataSource.mockReturnValue({
      data: [10, 20, 30, 40, 50, 60, 70, 80],
      sources: dsList,
      loading: false,
      error: null,
    })

    const { container } = render(
      <KpiGroupCard
        dataSource={dsList}
        title="Full Fleet KPIs"
        items={dsList.map((_: unknown, idx: number) => ({ label: `Metric ${idx + 1}` }))}
      />
    )
    expect(container.querySelectorAll('[data-kpi-cell-style]').length).toBe(8)
    expect(screen.getByText('Metric 7')).toBeInTheDocument()
    expect(screen.getByText('Metric 8')).toBeInTheDocument()
    expect(screen.getByText('80')).toBeInTheDocument()
  })

  it('KpiGroupCard renders divided, list, icon, and featured variants with consistent data and severity states', () => {
    const dsList = [
      { type: 'system', source: 'system', id: 'host', field: 'cpu_usage', metricId: 'cpu_usage' },
      { type: 'system', source: 'system', id: 'host', field: 'memory_percent', metricId: 'memory_percent' },
      { type: 'device-metric', sourceId: 'd1', metricId: 'temp', field: 'temperature' },
    ] as unknown as DataSource[]
    mockUseDataSource.mockReturnValue({
      data: [92.4, 61.5, 24.8],
      sources: dsList,
      loading: false,
      error: null,
    })
    const itemCfgs = [
      { label: 'CPU Load', unit: '%', dangerThreshold: 90 },
      { label: 'Memory', unit: '%' },
      { label: 'Room Temp', unit: '°C' },
    ]

    const { container, rerender } = render(
      <KpiGroupCard dataSource={dsList} title="Telemetry" variant="divided" items={itemCfgs} />
    )
    expect(container.querySelector('[data-kpi-group-variant="divided"]')).not.toBeNull()
    expect(screen.getByText('CPU Load')).toBeInTheDocument()
    expect(screen.getByText('92.4')).toBeInTheDocument()
    expect(container.querySelector('[data-kpi-severity="error"]')).not.toBeNull()

    rerender(<KpiGroupCard dataSource={dsList} title="Telemetry" variant="list" items={itemCfgs} />)
    const listRoot = container.querySelector('[data-kpi-group-variant="list"]')
    expect(listRoot).not.toBeNull()
    expect(listRoot?.className).toContain('divide-y')
    expect(screen.getByText('Memory')).toBeInTheDocument()

    rerender(<KpiGroupCard dataSource={dsList} title="Telemetry" variant="icon" items={itemCfgs} />)
    expect(container.querySelector('[data-kpi-group-variant="icon"]')).not.toBeNull()
    const iconBadges = container.querySelectorAll('[data-kpi-icon="true"]')
    expect(iconBadges.length).toBe(3)
    expect(iconBadges[0].getAttribute('data-kpi-icon-tone')).toBe('error')
    expect(iconBadges[0].getAttribute('style') || '').toContain('color-mix')
    expect(iconBadges[1].getAttribute('data-kpi-icon-tone')).toBe('neutral')
    expect(iconBadges[1].className).toContain('border-border')
    expect(iconBadges[1].getAttribute('style') || '').toBe('')
    expect(iconBadges[2].getAttribute('data-kpi-icon-tone')).toBe('neutral')

    rerender(<KpiGroupCard dataSource={dsList} title="Telemetry" variant="featured" items={itemCfgs} />)
    expect(container.querySelector('[data-kpi-group-variant="featured"]')).not.toBeNull()
    const primaryCard = container.querySelector('[data-kpi-featured-primary="true"]')
    expect(primaryCard).not.toBeNull()
    expect(primaryCard?.textContent).toContain('CPU Load')
    expect(primaryCard?.textContent).toContain('92.4')
    expect(screen.getByText('Room Temp')).toBeInTheDocument()
  })

  it('DeviceCard filters stale selectedMetrics/quickCommands and clears old device state on device switch', async () => {
    mockGetDeviceCurrent
      .mockResolvedValueOnce({
        device: { id: 'dev-1', device_id: 'dev-1', name: 'Sensor A', device_type: 'sensor', adapter_type: 'mqtt', status: 'online', last_seen: '', online: true },
        metrics: {
          old_metric: { name: 'old_metric', display_name: 'Old Metric', unit: 'rpm', data_type: 'integer', value: 1200, is_virtual: false },
        },
        commands: [
          { name: 'old_cmd', display_name: 'Old Command', parameters: [] },
        ],
      })
      .mockResolvedValueOnce({
        device: { id: 'dev-2', device_id: 'dev-2', name: 'Gateway B', device_type: 'gateway', adapter_type: 'mqtt', status: 'online', last_seen: '', online: true },
        metrics: {
          voltage: { name: 'voltage', display_name: 'Voltage', unit: 'V', data_type: 'float', value: 12.6, is_virtual: false },
        },
        commands: [
          { name: 'restart_gw', display_name: 'Restart GW', parameters: [] },
        ],
      })

    const ds1 = { type: 'device', source: 'device', id: 'dev-1', sourceId: 'dev-1' } as unknown as DataSource
    const { rerender } = render(
      <DeviceCard dataSource={ds1} selectedMetrics={['old_metric']} quickCommands={['old_cmd']} />
    )

    await waitFor(() => {
      expect(screen.getByText('Old Metric')).toBeInTheDocument()
      expect(screen.getByRole('button', { name: /Old Command/ })).toBeInTheDocument()
    })

    // Switching dataSource to dev-2 (even while carrying stale selectedMetrics/quickCommands)
    // immediately clears dev-1 state and filters out non-existent dev-1 fields once dev-2 loads.
    const ds2 = { type: 'device', source: 'device', id: 'dev-2', sourceId: 'dev-2' } as unknown as DataSource
    rerender(
      <DeviceCard dataSource={ds2} selectedMetrics={['old_metric']} quickCommands={['old_cmd']} />
    )
    expect(screen.queryByText('Old Metric')).not.toBeInTheDocument()

    await waitFor(() => {
      expect(screen.getByText('Voltage')).toBeInTheDocument()
      expect(screen.getByText('12.6 V')).toBeInTheDocument()
      expect(screen.getByRole('button', { name: /Restart GW/ })).toBeInTheDocument()
    })
    expect(screen.queryByText('Old Metric')).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /old_cmd|Old Command/ })).not.toBeInTheDocument()
  })

  it('DeviceCard opens image lightbox globally in a portal with zoom controls and closes on Escape', async () => {
    mockGetDeviceCurrent.mockResolvedValue({
      device: { id: 'cam-1', device_id: 'cam-1', name: 'Smart Cam', online: true, last_seen: new Date().toISOString() },
      metrics: {
        snapshot_image: {
          name: 'snapshot_image',
          display_name: 'Snapshot',
          unit: '',
          data_type: 'binary',
          value: '/api/images/cam1.jpg',
          is_virtual: false,
        },
      },
      commands: [],
    })

    const ds = { type: 'device', source: 'device', id: 'cam-1', sourceId: 'cam-1' } as unknown as DataSource
    const { container } = render(<DeviceCard dataSource={ds} />)

    await waitFor(() => {
      expect(container.querySelector('[data-device-media-stage]')).not.toBeNull()
    })

    fireEvent.click(screen.getByLabelText('visualDashboard.fullscreen'))

    // Lightbox mounts via global portal OUTSIDE the DeviceCard container
    expect(container.querySelector('[data-device-media-lightbox="true"]')).toBeNull()
    const portalLightbox = document.querySelector('[data-device-media-lightbox="true"]')
    expect(portalLightbox).not.toBeNull()

    expect(document.querySelector('[data-lightbox-zoom]')?.textContent).toBe('100%')
    fireEvent.click(screen.getByLabelText('Zoom in'))
    expect(document.querySelector('[data-lightbox-zoom]')?.textContent).toBe('150%')

    fireEvent.click(screen.getByLabelText('Zoom out'))
    expect(document.querySelector('[data-lightbox-zoom]')?.textContent).toBe('100%')

    fireEvent.keyDown(window, { key: 'Escape' })
    expect(document.querySelector('[data-device-media-lightbox="true"]')).toBeNull()
  })
})
