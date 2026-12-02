import { describe, it, expect, beforeAll, beforeEach, vi } from 'vitest'
import { render, screen, act } from '@testing-library/react'
import { getDynamicIcon } from '@/lib/dynamicIcons'
import { getIconForEntity } from '@/design-system/icons'
import { formatYAxisTick, computeYAxisWidth } from '@/components/dashboard/shared/TimeSeriesChartCore'
import { LEDIndicator } from '../LEDIndicator'
import { ProgressBar } from '../ProgressBar'
import { Sparkline } from '../Sparkline'
import { BarChart } from '../BarChart'
import { PieChart } from '../PieChart'
import { ValueCard } from '../ValueCard'
import type { DataSource } from '@/types/dashboard'

const mockUseDataSource = vi.fn()

vi.mock('@/hooks/useDataSource', () => ({
  useDataSource: (...args: unknown[]) => mockUseDataSource(...args),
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
  mockUseDataSource.mockReset()
  mockUseDataSource.mockReturnValue({
    data: null,
    sources: [],
    loading: false,
    error: null,
    dataType: 'telemetry',
  })
})

describe('Stage 2 Built-in Widget Fixes & Upgrades', () => {
  describe('LEDIndicator', () => {
    it('matches boolean string values on true/on/1 and false/off/0', () => {
      const ds = { type: 'device-metric', sourceId: 'd1', metricId: 'online' } as unknown as DataSource
      const rules = [
        { values: 'true,on,1', state: 'on' as const, label: 'Online' },
        { values: 'false,off,0', state: 'off' as const, label: 'Offline' },
      ]

      mockUseDataSource.mockReturnValue({ data: true, sources: [ds], loading: false, error: null })
      const first = render(<LEDIndicator dataSource={ds} rules={rules} title="Relay" />)
      expect(screen.getByText('Online')).toBeInTheDocument()
      first.unmount()

      mockUseDataSource.mockReturnValue({ data: false, sources: [ds], loading: false, error: null })
      render(<LEDIndicator dataSource={ds} rules={rules} title="Relay" />)
      expect(screen.getByText('Offline')).toBeInTheDocument()
    })

    it('renders pill and badge-card variants cleanly', () => {
      const ds = { type: 'device-metric', sourceId: 'd1', metricId: 'state' } as unknown as DataSource
      mockUseDataSource.mockReturnValue({ data: 'active', sources: [ds], loading: false, error: null })
      const { rerender } = render(<LEDIndicator dataSource={ds} title="Status Pill" variant="pill" />)
      expect(screen.getByText('Status Pill')).toBeInTheDocument()

      rerender(<LEDIndicator dataSource={ds} title="Status Card" variant="badge-card" />)
      expect(screen.getByText('Status Card')).toBeInTheDocument()
    })

    it('supports dynamic {{value}} passthrough labels on badge-card fallback rules (e.g. Wi-Fi SSID)', () => {
      const ds = { type: 'system', source: 'system', id: 'host', field: 'wifi_ssid' } as unknown as DataSource
      const rules = [
        { values: 'Offline', state: 'error' as const, label: 'Offline' },
        { values: 'Wired', state: 'off' as const, label: 'Wired' },
        { values: 'WiFi Active', state: 'on' as const, label: 'Connected' },
        { state: 'on' as const, label: '{{value}}' },
      ]

      mockUseDataSource.mockReturnValue({ data: 'Wired', sources: [ds], loading: false, error: null })
      const view = render(<LEDIndicator dataSource={ds} rules={rules} title="Wi-Fi" variant="badge-card" />)
      expect(screen.getByText('Wired')).toBeInTheDocument()
      view.unmount()

      mockUseDataSource.mockReturnValue({ data: 'Offline', sources: [ds], loading: false, error: null })
      const errView = render(<LEDIndicator dataSource={ds} rules={rules} title="Wi-Fi" variant="badge-card" />)
      expect(screen.getByText('Offline')).toBeInTheDocument()
      errView.unmount()

      mockUseDataSource.mockReturnValue({ data: 'CamThink-5G', sources: [ds], loading: false, error: null })
      render(<LEDIndicator dataSource={ds} rules={rules} title="Wi-Fi" variant="badge-card" />)
      expect(screen.getByText('CamThink-5G')).toBeInTheDocument()
    })
  })

  describe('ProgressBar', () => {
    it('respects dataMapping.thresholds when explicit threshold props are omitted and uses color-mix glow', () => {
      const { container } = render(
        <ProgressBar
          value={82}
          max={100}
          title="CPU"
          variant="icon"
          dataMapping={{
            thresholds: {
              warning: { operator: '>=', value: 50 },
              error: { operator: '>=', value: 80 },
            },
          }}
        />
      )
      expect(screen.getByText('82%')).toBeInTheDocument()
      const styledEls = Array.from(container.querySelectorAll('[style]'))
      const hasColorMix = styledEls.some((el) => (el.getAttribute('style') || '').includes('color-mix'))
      const hasBrokenOklch = styledEls.some((el) => /oklch\([^)]+\)\s*25%/.test(el.getAttribute('style') || ''))
      expect(hasColorMix).toBe(true)
      expect(hasBrokenOklch).toBe(false)
    })

    it('renders segmented variant and target marker', () => {
      const segView = render(
        <ProgressBar
          value={55}
          max={100}
          title="Disk"
          variant="segmented"
        />
      )
      expect(screen.getByText('55%')).toBeInTheDocument()
      const segTrack = segView.container.querySelector('[data-progress-segmented="true"]')
      expect(segTrack).toBeTruthy()
      expect(segTrack?.querySelectorAll('[data-segment-state]').length).toBe(20)
      segView.unmount()

      const customMaxView = render(
        <ProgressBar
          value={32}
          max={64}
          title="Memory"
          variant="segmented"
        />
      )
      expect(screen.getByText(/32\/64/)).toBeInTheDocument()
      expect(screen.getByText(/\(50%\)/)).toBeInTheDocument()
      customMaxView.unmount()

      const { container } = render(
        <ProgressBar
          value={55}
          max={100}
          target={75}
          title="Disk Target"
          variant="default"
        />
      )
      expect(screen.getByText('55%')).toBeInTheDocument()
      const marker = container.querySelector('[style*="left: 75%"]')
      expect(marker).toBeTruthy()
      const fillBar = container.querySelector('.h-full.rounded-full.transition-all') as HTMLElement | null
      expect(fillBar).toBeTruthy()
      expect(parseFloat(fillBar!.style.width)).toBeCloseTo(55)
      expect(fillBar!.getAttribute('style') || '').not.toContain('linear-gradient')
    })

    it('keeps symmetric top/bottom vertical centering padding for default and segmented cards', () => {
      const { container: segWrap } = render(
        <ProgressBar value={85.7} max={100} title="Disk Usage" variant="segmented" size="md" />
      )
      const segRoot = segWrap.firstElementChild as HTMLElement
      expect(segRoot.className).toContain('justify-center')
      expect(segRoot.className).toContain('py-2')
      expect(segRoot.className).not.toContain('p-4')
      const segHeader = segRoot.querySelector('.flex.items-center.justify-between')
      expect(segHeader).toBeTruthy()

      const { container: defSmWrap } = render(
        <ProgressBar value={40} max={100} title="CPU Load" variant="default" size="sm" />
      )
      const defRoot = defSmWrap.firstElementChild as HTMLElement
      expect(defRoot.className).toContain('justify-center')
      expect(defRoot.className).toContain('py-1.5')
      expect(defRoot.className).not.toContain('p-3')
      expect(defRoot.querySelector('.flex-1.min-h-0.flex.items-center')).toBeNull()
    })
  })

  describe('Sparkline', () => {
    it('renders a dot + dashed baseline for single-point data instead of a blank box', () => {
      const { container } = render(<Sparkline data={[42]} width={120} height={36} />)
      const svg = container.querySelector('svg')
      expect(svg).toBeTruthy()
      expect(svg?.querySelector('line[stroke-dasharray="3 3"]')).toBeTruthy()
      expect(container.querySelector('.rounded-full')).toBeTruthy()
    })

    it('supports colorMode="auto" and produces unique gradient ids per instance', () => {
      const { container } = render(
        <div>
          <Sparkline data={[10, 20, 30]} colorMode="auto" fill width={120} height={36} />
          <Sparkline data={[30, 20, 10]} colorMode="auto" fill width={120} height={36} />
        </div>
      )
      const grads = Array.from(container.querySelectorAll('linearGradient'))
      const ids = grads.map((g) => g.getAttribute('id')).filter(Boolean)
      expect(ids.length).toBe(2)
      expect(new Set(ids).size).toBe(2)
    })
  })

  describe('BarChart', () => {
    it('renders ErrorState when dataSource errors', () => {
      const ds = { type: 'device-metric', sourceId: 'd1', metricId: 'power' } as unknown as DataSource
      mockUseDataSource.mockReturnValue({
        data: null,
        sources: [ds],
        loading: false,
        error: new Error('Request failed'),
      })
      render(<BarChart dataSource={ds} title="Power" />)
      expect(screen.getByText('defaultStates.failedToLoad')).toBeInTheDocument()
    })

    it('parses numeric string telemetry arrays instead of dropping or rendering EmptyState', () => {
      const ds = { type: 'device-metric', sourceId: 'd1', metricId: 'power' } as unknown as DataSource
      mockUseDataSource.mockReturnValue({
        data: [
          { label: 'A', value: '23.5' },
          { label: 'B', value: '41.2' },
        ],
        sources: [ds],
        loading: false,
        error: null,
      })
      render(<BarChart dataSource={ds} title="Power" />)
      expect(screen.queryByText(/noData/i)).not.toBeInTheDocument()
      expect(screen.getByText('Power')).toBeInTheDocument()
    })

    it('renders multi-source scalar arrays cleanly in BarChart and PieChart with resolved labels', () => {
      const dsList = [
        { type: 'system', source: 'system', id: 'host', field: 'used_memory_gb', metricId: 'used_memory_gb', mode: 'latest' },
        { type: 'system', source: 'system', id: 'host', field: 'available_memory_gb', metricId: 'available_memory_gb', mode: 'latest' },
      ] as unknown as DataSource[]
      mockUseDataSource.mockReturnValue({
        data: [6.4, 9.6],
        sources: dsList,
        loading: false,
        error: null,
      })

      const barView = render(<BarChart dataSource={dsList} title="Resource Distribution" />)
      expect(screen.queryByText(/noData/i)).not.toBeInTheDocument()
      expect(screen.getByText('Resource Distribution')).toBeInTheDocument()
      barView.unmount()

      render(<PieChart dataSource={dsList} title="Memory Allocation" showLegend={false} />)
      expect(screen.queryByText(/noData/i)).not.toBeInTheDocument()
      expect(screen.getByText('Memory Allocation')).toBeInTheDocument()
    })
  })

  describe('ValueCard', () => {
    it('renders description across variants and formats bytes/duration/percent/compact', () => {
      const ds = { type: 'device-metric', sourceId: 'd1', metricId: 'mem' } as unknown as DataSource

      mockUseDataSource.mockReturnValue({ data: 1536, sources: [ds], loading: false, error: null })
      const first = render(
        <ValueCard dataSource={ds} title="Memory" description="Active heap" variant="hero" valueFormat="bytes" />
      )
      expect(screen.getByText('1.5 KB')).toBeInTheDocument()
      expect(screen.getByText('Active heap')).toBeInTheDocument()
      first.unmount()

      mockUseDataSource.mockReturnValue({ data: 3665, sources: [ds], loading: false, error: null })
      const second = render(
        <ValueCard dataSource={ds} title="Uptime" description="System clock" variant="sparkline-bg" valueFormat="duration" />
      )
      expect(screen.getByText('1h 1m')).toBeInTheDocument()
      expect(screen.getByText('System clock')).toBeInTheDocument()
      second.unmount()

      mockUseDataSource.mockReturnValue({
        data: [{ timestamp: 1, value: 300 }, { timestamp: 2, value: 345 }],
        sources: [ds],
        loading: false,
        error: null,
      })
      const sparkLive = render(
        <ValueCard dataSource={ds} title="NeoMind RAM" variant="sparkline-bg" unit="MB" />
      )
      const sparkPath = sparkLive.container.querySelector('[data-sparkline-band="true"] path[fill="none"]')
      expect(sparkPath).not.toBeNull()
      expect(sparkPath?.getAttribute('stroke')).not.toContain('oklch(')
      sparkLive.unmount()

      expect(getDynamicIcon('sparkles')).toBeTruthy()
      expect(getDynamicIcon('clock')).toBeTruthy()
      expect(getDynamicIcon('globe')).toBeTruthy()
      expect(getIconForEntity('wifi_ssid')).not.toBe(getIconForEntity('unknown_xyz'))
      expect(getIconForEntity('bluetooth_status')).not.toBe(getIconForEntity('cellular_status'))
      expect(formatYAxisTick(2200, 'KB/s')).toBe('2.2kKB/s')
      expect(computeYAxisWidth([{ series0: 2200 }], 1, 'KB/s')).toBeGreaterThanOrEqual(44)

      mockUseDataSource.mockReturnValue({ data: 2500, sources: [ds], loading: false, error: null })
      const third = render(
        <ValueCard dataSource={ds} title="Requests" valueFormat="compact" warningThreshold={2000} />
      )
      expect(screen.getByText('2.5K')).toBeInTheDocument()
      third.unmount()

      mockUseDataSource.mockReturnValue({ data: 87.5, sources: [ds], loading: false, error: null })
      render(
        <ValueCard dataSource={ds} title="Load" valueFormat="percent" dangerThreshold={80} />
      )
      expect(screen.getByText('87.5 %')).toBeInTheDocument()
    })

    it('keeps card background on minimal variant, removes top stripe on hero, and renders non-numeric values safely', () => {
      const ds = { type: 'transform', source: 'ai', id: 'agt_ocr', field: 'service', mode: 'latest' } as unknown as DataSource

      // 1) minimal variant keeps bg-card (never transparent), stays centered, & renders long OCR string safely
      mockUseDataSource.mockReturnValue({ data: 'NEXT DAY SERVICE', sources: [ds], loading: false, error: null })
      const minView = render(<ValueCard dataSource={ds} title="Service" variant="minimal" />)
      const cardEl = minView.container.firstElementChild as HTMLElement
      expect(cardEl.className).toContain('bg-card')
      expect(cardEl.className).toContain('justify-center')
      expect(cardEl.className).not.toContain('justify-between')
      expect(screen.getByText('NEXT DAY SERVICE')).toBeInTheDocument()
      minView.unmount()

      // default variant keeps title + value centered together (never split by justify-between)
      mockUseDataSource.mockReturnValue({ data: '192.168.31.25', sources: [ds], loading: false, error: null })
      const defView = render(<ValueCard dataSource={ds} title="Host IP" variant="default" />)
      const defEl = defView.container.firstElementChild as HTMLElement
      expect(defEl.className).toContain('justify-center')
      expect(defEl.className).not.toContain('justify-between')
      defView.unmount()

      // 2) hero variant renders leading-zero code verbatim without top color border
      mockUseDataSource.mockReturnValue({ data: '00158923', sources: [ds], loading: false, error: null })
      const heroView = render(<ValueCard dataSource={ds} title="Waybill" variant="hero" />)
      const heroEl = heroView.container.firstElementChild as HTMLElement
      expect(heroEl.style.borderTopWidth).toBe('')
      expect(screen.getByText('00158923')).toBeInTheDocument()
      heroView.unmount()

      // 3) boolean and plain object without .value never emit [object Object] or append numeric unit
      mockUseDataSource.mockReturnValue({ data: true, sources: [ds], loading: false, error: null })
      const boolView = render(<ValueCard dataSource={ds} title="Gate" unit="°C" variant="default" />)
      expect(screen.getByText('True')).toBeInTheDocument()
      expect(screen.queryByText(/°C/)).not.toBeInTheDocument()
      boolView.unmount()

      mockUseDataSource.mockReturnValue({ data: { carrier: 'DPD', ok: true }, sources: [ds], loading: false, error: null })
      const payloadView = render(<ValueCard dataSource={ds} title="Payload" variant="compact" />)
      expect(screen.queryByText(/\[object Object\]/)).not.toBeInTheDocument()
      expect(screen.getByText('{"carrier":"DPD","ok":true}')).toBeInTheDocument()
      payloadView.unmount()

      // 4) showTrend uses valid CSS indicator color (not Tailwind class literal 'text-success')
      mockUseDataSource.mockReturnValue({
        data: [
          { timestamp: 1, value: 10 },
          { timestamp: 2, value: 20 },
        ],
        sources: [ds],
        loading: false,
        error: null,
      })
      render(<ValueCard dataSource={ds} title="Throughput" showTrend variant="hero" />)
      const trendNumberEl = screen.getByTitle('20') as HTMLElement
      expect(trendNumberEl.style.color).not.toBe('')
      expect(trendNumberEl.style.color).not.toContain('text-')
    })

    it('renders structured unit typography, OKLCH color-mix icon tinting, and smooth non-overlapping sparkline-bg curves', () => {
      const ds = { type: 'device-metric', sourceId: 'd1', metricId: 'mem' } as unknown as DataSource
      mockUseDataSource.mockReturnValue({ data: 1536, sources: [ds], loading: false, error: null })

      const { container, rerender } = render(
        <ValueCard
          dataSource={ds}
          title="Memory"
          valueFormat="bytes"
          icon="cpu"
          iconColor="oklch(0.65 0.18 300)"
          variant="default"
        />
      )
      expect(screen.getByText('1.5 KB')).toBeInTheDocument()
      expect(screen.getByTitle('1.5 KB')).toBeInTheDocument()
      const unitEl = container.querySelector('[data-kpi-unit="true"]')
      expect(unitEl).not.toBeNull()
      expect(unitEl?.textContent?.trim()).toBe('KB')

      const tintedIcon = container.querySelector('[style*="color-mix"]') as HTMLElement | null
      expect(tintedIcon).not.toBeNull()
      expect(tintedIcon?.style.backgroundColor).not.toContain('NaN')

      mockUseDataSource.mockReturnValue({
        data: [
          { timestamp: 1, value: 12 },
          { timestamp: 2, value: 18 },
          { timestamp: 3, value: 15 },
          { timestamp: 4, value: 24 },
        ],
        sources: [ds],
        loading: false,
        error: null,
      })
      rerender(
        <ValueCard
          dataSource={ds}
          title="Bandwidth"
          unit="MB/s"
          variant="sparkline-bg"
          showTrend
        />
      )
      const sparkSvg = container.querySelector('svg[data-sparkline-band="true"]')
      expect(sparkSvg).not.toBeNull()
      expect(sparkSvg?.getAttribute('class')).toContain('h-[42%]')
      const paths = sparkSvg?.querySelectorAll('path') ?? []
      expect(paths.length).toBeGreaterThanOrEqual(2)
      expect(paths[1].getAttribute('d')).toContain(' C ')
    })

    it('renders geometric placeholder capsules instead of -- in unbound/empty states and supports compact h=1 default layout', () => {
      // 1) Unbound default variant omits uninvited icon box and shows geometric capsule placeholder + bindSource pill
      mockUseDataSource.mockReturnValue({ data: null, sources: [], loading: false, error: null })
      const unboundView = render(<ValueCard title="Temperature" variant="default" showTrend />)
      const unboundRoot = unboundView.container.firstElementChild as HTMLElement
      expect(unboundRoot.getAttribute('data-kpi-empty')).toBe('unbound')
      expect(unboundView.container.querySelector('[data-kpi-icon="true"]')).toBeNull()
      expect(unboundView.container.querySelector('[data-metric-placeholder="true"]')).not.toBeNull()
      expect(screen.queryByText('--')).not.toBeInTheDocument()
      expect(unboundView.container.querySelector('[data-kpi-trend-preview="true"]')).not.toBeNull()
      unboundView.unmount()

      // 2) Unbound default without showTrend displays quiet bindSource status pill in header
      const unboundQuietView = render(<ValueCard title="Temperature" variant="default" />)
      expect(unboundQuietView.container.querySelector('[data-kpi-status-pill="true"]')?.textContent).toBe('dualMode.bindSource')
      unboundQuietView.unmount()

      // 3) Unbound sparkline-bg previews subtle sparkline curve
      const previewSparkView = render(<ValueCard title="Traffic" variant="sparkline-bg" />)
      expect(previewSparkView.container.querySelector('[data-sparkline-preview="true"]')).not.toBeNull()
      previewSparkView.unmount()

      // 4) Bound empty state shows no-data attribute, geometric capsule with unit, and zero '--'
      const ds = { type: 'device-metric', sourceId: 'd1', metricId: 'temp' } as unknown as DataSource
      mockUseDataSource.mockReturnValue({ data: null, sources: [ds], loading: false, error: null })
      const emptyView = render(<ValueCard dataSource={ds} title="Room Temp" unit="°C" variant="default" />)
      const emptyRoot = emptyView.container.firstElementChild as HTMLElement
      expect(emptyRoot.getAttribute('data-kpi-empty')).toBe('no-data')
      expect(emptyView.container.querySelector('[data-metric-placeholder="true"]')).not.toBeNull()
      expect(emptyView.container.querySelector('[data-kpi-unit="true"]')?.textContent).toBe('°C')
      expect(screen.queryByText('--')).not.toBeInTheDocument()
      expect(emptyView.container.querySelector('[data-kpi-status-pill="true"]')?.textContent).toBe('defaultStates.noData')
      emptyView.unmount()

      // 5) Default variant with explicit icon places icon beside rows (never inside title row) so title stays slim
      mockUseDataSource.mockReturnValue({
        data: [
          { timestamp: 1, value: 20 },
          { timestamp: 2, value: 25 },
        ],
        sources: [ds],
        loading: false,
        error: null,
      })
      const activeView = render(<ValueCard dataSource={ds} title="CPU" icon="cpu" showTrend variant="default" />)
      const titleRow = activeView.container.querySelector('[data-kpi-title-row="true"]') as HTMLElement | null
      expect(titleRow).not.toBeNull()
      expect(titleRow?.querySelector('[data-kpi-icon="true"]')).toBeNull()
      expect(activeView.container.querySelector('[data-kpi-icon="true"]')).not.toBeNull()
      expect(titleRow?.textContent).toContain('CPU')
      expect(titleRow?.textContent).toContain('25%')
    })

    it('adapts ValueCard vertical symmetry and caps value scale by container height via ResizeObserver', () => {
      const ds = { type: 'device-metric', sourceId: 'd1', metricId: 'cpu' } as unknown as DataSource
      mockUseDataSource.mockReturnValue({ data: 82.5, sources: [ds], loading: false, error: null })

      const OriginalResizeObserver = globalThis.ResizeObserver
      let observerCb: ResizeObserverCallback | null = null
      globalThis.ResizeObserver = class {
        constructor(cb: ResizeObserverCallback) {
          observerCb = cb
        }
        observe() {}
        unobserve() {}
        disconnect() {}
      } as unknown as typeof ResizeObserver

      try {
        const { container } = render(
          <ValueCard dataSource={ds} title="CPU" unit="%" size="lg" variant="default" />
        )
        const root = container.firstElementChild as HTMLElement
        expect(root.getAttribute('data-kpi-height-tier')).toBe('standard')
        expect(root.className).toContain('py-3.5')
        expect(screen.getByTitle('82.5 %').className).toContain('leading-[1.15]')

        // Tight h=1 container (~60px): caps lg font down to text-xl and switches to centered symmetric tight padding
        act(() => {
          observerCb?.(
            [{ contentRect: { height: 60 } } as ResizeObserverEntry],
            {} as ResizeObserver,
          )
        })
        expect(root.getAttribute('data-kpi-height-tier')).toBe('tight')
        expect(root.className).toContain('py-2.5')
        expect(root.className).toContain('justify-center')
        expect(screen.getByTitle('82.5 %').className).toContain('text-xl')

        // Tall h>=3 container (~180px): scales lg up to text-4xl and py-4
        act(() => {
          observerCb?.(
            [{ contentRect: { height: 180 } } as ResizeObserverEntry],
            {} as ResizeObserver,
          )
        })
        expect(root.getAttribute('data-kpi-height-tier')).toBe('tall')
        expect(root.className).toContain('py-4')
        expect(screen.getByTitle('82.5 %').className).toContain('text-4xl')
      } finally {
        globalThis.ResizeObserver = OriginalResizeObserver
      }
    })

    it('renders icon-focus variant with prominent tinted squircle icon badge even without explicit icon/iconColor', () => {
      const ds = { type: 'device-metric', sourceId: 'd1', metricId: 'humidity' } as unknown as DataSource
      mockUseDataSource.mockReturnValue({ data: 64.2, sources: [ds], loading: false, error: null })

      const { container } = render(
        <ValueCard dataSource={ds} title="Humidity" unit="%" variant="icon" />
      )
      const root = container.firstElementChild as HTMLElement
      expect(root.getAttribute('data-kpi-variant')).toBe('icon')
      const iconBadge = container.querySelector('[data-kpi-icon="true"]') as HTMLElement | null
      expect(iconBadge).not.toBeNull()
      expect(iconBadge?.getAttribute('style') || '').toContain('color-mix')
      expect(screen.getByText('Humidity')).toBeInTheDocument()
      expect(screen.getByText('64.2 %')).toBeInTheDocument()
    })
  })
})
