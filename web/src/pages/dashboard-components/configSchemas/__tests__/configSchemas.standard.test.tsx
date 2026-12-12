import type React from 'react'
import { describe, it, expect, beforeAll, vi } from 'vitest'
import { render, screen, fireEvent } from '@testing-library/react'
import { generateConfigSchema } from '../index'
import type { SchemaContext } from '../types'
import { ComponentConfigDialog } from '@/components/dashboard/config/ComponentConfigDialog'
import { DataTransformConfig } from '@/components/dashboard/config/DataTransformConfig'
import { DualModeSourceField } from '@/components/dashboard/config/DualModeSourceField'
import { FullScreenDialog } from '@/components/automation/dialog/FullScreenDialog'
import type { TFunction } from 'i18next'

vi.mock('@/hooks/useMobile', () => ({
  useIsMobile: () => false,
  useSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
}))

vi.mock('@/hooks/useDataSource', () => ({
  useDataSource: () => ({
    data: null,
    sources: [],
    loading: false,
    error: null,
    dataType: 'telemetry',
  }),
}))

vi.mock('@/components/dashboard/registry/ComponentRenderer', () => ({
  default: ({ component }: { component: { type: string } }) => (
    <div data-testid="mock-component-renderer">{component.type}</div>
  ),
}))

vi.mock('@/components/dashboard/config/UnifiedDataSourceConfig', () => ({
  UnifiedDataSourceConfig: () => <div data-testid="mock-unified-datasource" />,
}))

vi.mock('@/store', () => {
  const state = {
    devices: [],
    deviceTypes: [],
    extensions: [],
    agents: [],
    transforms: [],
    rules: [],
    currentDashboard: null,
    deviceTelemetry: {},
    fetchDevices: vi.fn().mockResolvedValue(undefined),
    fetchDeviceTypes: vi.fn().mockResolvedValue(undefined),
    fetchExtensions: vi.fn().mockResolvedValue(undefined),
    fetchAgents: vi.fn().mockResolvedValue(undefined),
    fetchTransforms: vi.fn().mockResolvedValue(undefined),
    fetchRules: vi.fn().mockResolvedValue(undefined),
  }
  const useStore = (selector?: (s: typeof state) => unknown) =>
    selector ? selector(state) : state
  useStore.getState = () => state
  return { useStore }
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

function makeCtx(): SchemaContext {
  return {
    setConfigTitle: vi.fn(),
    selectedComponent: null,
    updateComponent: vi.fn(),
    setComponentConfig: vi.fn(),
    t: ((key: string) => key) as unknown as TFunction,
    agents: [{ id: 'a1', name: 'Agent 1', status: 'idle' }],
    currentDashboard: null,
    setCenterPickerOpen: vi.fn(),
    setMapEditorBindings: vi.fn(),
    setMapEditorOpen: vi.fn(),
    setLayerEditorBindings: vi.fn(),
    setLayerEditorOpen: vi.fn(),
    agentsLoading: false,
    visionModels: [],
    visionModelsLoading: false,
  }
}

const ALL_BUILT_IN_TYPES = [
  'value-card',
  'counter',
  'metric-card',
  'sparkline',
  'progress-bar',
  'led-indicator',
  'gauge',
  'kpi-group',
  'line-chart',
  'area-chart',
  'bar-chart',
  'pie-chart',
  'toggle-switch',
  'image-display',
  'image-history',
  'web-display',
  'markdown-display',
  'video-display',
  'section-header',
  'status-table',
  'clock-banner',
  'map-display',
  'custom-layer',
  'agent-monitor-widget',
  'ai-analyst',
  'device-card',
  'alert-feed',
] as const

const DATA_BOUND_TYPES = ALL_BUILT_IN_TYPES.filter(
  (t) => t !== 'section-header' && t !== 'clock-banner' && t !== 'alert-feed'
)

describe('Standardized Component Config Schemas & Dialog', () => {
  it('generates schemas for all built-in registry entries', () => {
    const ctx = makeCtx()
    for (const type of ALL_BUILT_IN_TYPES) {
      const schema = generateConfigSchema(type, {}, ctx)
      expect(schema, `schema missing for ${type}`).not.toBeNull()
    }
  })

  it('provides dataSourceSections for every data-bound widget including spatial and agent monitor', () => {
    const ctx = makeCtx()
    for (const type of DATA_BOUND_TYPES) {
      const schema = generateConfigSchema(type, {}, ctx)
      expect(schema?.dataSourceSections?.length ?? 0, `dataSourceSections missing for ${type}`).toBeGreaterThan(0)
    }
  })

  it('renders unified Config tab with exactly one Title input and no duplicate/missing title fields across widgets', () => {
    const ctx = makeCtx()
    const representativeTypes = [
      'gauge',
      'value-card',
      'clock-banner',
      'agent-monitor-widget',
      'image-display',
      'image-history',
      'web-display',
      'markdown-display',
      'video-display',
      'map-display',
      'custom-layer',
      'status-table',
      'device-card',
      'alert-feed',
    ]

    for (const type of representativeTypes) {
      const schema = generateConfigSchema(type, { title: 'Sample Title' }, ctx)
      const { unmount } = render(
        <ComponentConfigDialog
          open={true}
          onClose={vi.fn()}
          onSave={vi.fn()}
          title="Sample Title"
          onTitleChange={vi.fn()}
          configSchema={schema}
          componentType={type}
          previewConfig={{ title: 'Sample Title' }}
          showTitleInDisplay={true}
        />
      )

      const previewPane = document.querySelector('[data-preview-pane]')
      const editorPane = document.querySelector('[data-editor-pane]')
      expect(previewPane, `${type} desktop preview pane should exist`).not.toBeNull()
      expect(editorPane, `${type} desktop editor pane should exist`).not.toBeNull()
      expect(previewPane?.className).toContain('flex-1')
      expect(previewPane?.className).toContain('min-w-0')
      expect(editorPane?.className).toContain('flex-1')
      expect(editorPane?.className).toContain('min-w-0')

      const sectionCards = document.querySelectorAll('[data-config-section-card]')
      expect(sectionCards.length, `${type} should render grouped config section cards`).toBeGreaterThanOrEqual(1)
      expect(sectionCards[0].className).toContain('rounded-xl')
      expect(sectionCards[0].className).toContain('bg-card')
      expect(document.querySelector('.border-border\\/60')).toBeNull()

      const tabs = screen.getAllByRole('tab')
      const tabLabels = tabs.map((tab) => tab.textContent)
      expect(tabLabels[0], `${type} first tab`).toBe('componentConfig.config')
      expect(tabs[0].getAttribute('data-state'), `${type} active tab`).toBe('active')
      expect(tabLabels, `${type} should not split Style/Display into separate tabs`).not.toContain('componentConfig.style')
      expect(tabLabels, `${type} should not split Style/Display into separate tabs`).not.toContain('componentConfig.display')

      if ((DATA_BOUND_TYPES as readonly string[]).includes(type)) {
        expect(tabLabels, `${type} should expose Data Source tab`).toContain('componentConfig.dataSource')
      }

      const titleInputs = document.querySelectorAll('#component-title-display')
      expect(titleInputs.length, `${type} primary title input count`).toBe(1)

      // Media schemas must not emit a duplicate config.title input inside Display subsection
      const duplicateLabels = screen.queryAllByText('visualDashboard.title')
      expect(duplicateLabels.length, `${type} duplicate title input`).toBe(0)

      if (type === 'map-display') {
        expect(screen.getByText('visualDashboard.minZoom')).toBeTruthy()
        expect(screen.getAllByText('visualDashboard.maxZoom').length).toBe(1)
      }

      if (type === 'value-card') {
        expect(screen.queryByText('visualDashboard.iconType')).toBeNull()
        expect(screen.getByText('visualDashboard.icon')).toBeTruthy()
      }

      unmount()
    }
  })

  it('recovers active tab back to config when conditional datasource tab disappears (status-table metrics -> devices)', () => {
    const ctx = makeCtx()
    const metricsSchema = generateConfigSchema('status-table', { tableMode: 'metrics' }, ctx)

    const { rerender } = render(
      <ComponentConfigDialog
        open={true}
        onClose={vi.fn()}
        onSave={vi.fn()}
        title="Status"
        onTitleChange={vi.fn()}
        configSchema={metricsSchema}
        componentType="status-table"
        previewConfig={{ tableMode: 'metrics' }}
        showTitleInDisplay={true}
      />
    )

    const dsTab = screen.getByRole('tab', { name: 'componentConfig.dataSource' })
    fireEvent.mouseDown(dsTab)
    fireEvent.click(dsTab)

    const devicesSchema = generateConfigSchema('status-table', { tableMode: 'devices' }, ctx)
    rerender(
      <ComponentConfigDialog
        open={true}
        onClose={vi.fn()}
        onSave={vi.fn()}
        title="Status"
        onTitleChange={vi.fn()}
        configSchema={devicesSchema}
        componentType="status-table"
        previewConfig={{ tableMode: 'devices' }}
        showTitleInDisplay={true}
      />
    )

    expect(screen.queryByRole('tab', { name: 'componentConfig.dataSource' })).toBeNull()
    const configTab = screen.getByRole('tab', { name: 'componentConfig.config' })
    expect(configTab.getAttribute('data-state')).toBe('active')
  })

  it('exposes interactive WxH grid size steppers and style-linked recommended size apply button in preview footer', () => {
    const ctx = makeCtx()
    const onSizeChange = vi.fn()
    const progressSchema = generateConfigSchema('progress-bar', { variant: 'circular' }, ctx)

    render(
      <ComponentConfigDialog
        open={true}
        onClose={vi.fn()}
        onSave={vi.fn()}
        title="Circular Progress"
        onTitleChange={vi.fn()}
        configSchema={progressSchema}
        componentType="progress-bar"
        previewConfig={{ variant: 'circular' }}
        position={{ x: 0, y: 0, w: 4, h: 1 }}
        onSizeChange={onSizeChange}
        showTitleInDisplay={true}
      />
    )

    const sizeControls = document.querySelector('[data-preview-size-controls]')
    expect(sizeControls).not.toBeNull()
    expect(screen.getByText('visualDashboard.cardSize')).toBeInTheDocument()
    const increaseHeightBtn = screen.getByLabelText('Increase grid height')
    expect(increaseHeightBtn.className).toContain('h-9')
    expect(increaseHeightBtn.className).toContain('w-9')
    expect(document.querySelector('[data-preview-grid-w]')?.textContent).toBe('4')
    expect(document.querySelector('[data-preview-grid-h]')?.textContent).toBe('1')

    fireEvent.click(increaseHeightBtn)
    expect(onSizeChange).toHaveBeenCalledWith(4, 2)

    const recommendedBtn = document.querySelector('[data-apply-recommended-size]') as HTMLElement | null
    expect(recommendedBtn).not.toBeNull()
    expect(recommendedBtn!.textContent).toContain('2×2')
    fireEvent.click(recommendedBtn!)
    expect(onSizeChange).toHaveBeenCalledWith(2, 2)
  })

  it('raises getKpiGroupSchema maxSources above 6 and clears stale DeviceCard fields on device switch only', () => {
    const kpiSchema = generateConfigSchema('kpi-group', { variant: 'featured' }, makeCtx())
    const kpiDsSection = kpiSchema?.dataSourceSections?.[0] as { props?: { maxSources?: number } } | undefined
    expect(kpiDsSection?.props?.maxSources).toBe(50)

    const kpiStyleSection = kpiSchema?.styleSections?.[0]
    if (kpiStyleSection && kpiStyleSection.type === 'custom') {
      const styleView = render(<>{kpiStyleSection.render()}</>)
      const combos = styleView.container.querySelectorAll('[role="combobox"]')
      expect(combos.length).toBe(4)
      expect(combos[0].textContent).toContain('visualDashboard.kpiStyles.featured')
      styleView.unmount()
    }

    const kpiListSchema = generateConfigSchema('kpi-group', { variant: 'list' }, makeCtx())
    const kpiListStyle = kpiListSchema?.styleSections?.[0]
    if (kpiListStyle && kpiListStyle.type === 'custom') {
      const listView = render(<>{kpiListStyle.render()}</>)
      expect(listView.container.querySelectorAll('[role="combobox"]').length).toBe(3)
      listView.unmount()
    }

    let currentState: Record<string, unknown> = {
      deviceId: 'dev-1',
      dataSource: { type: 'device', id: 'dev-1', sourceId: 'dev-1' },
      selectedMetrics: ['temp', 'humidity'],
      quickCommands: ['reboot'],
    }
    const ctx = {
      ...makeCtx(),
      setComponentConfig: (updater: React.SetStateAction<Record<string, unknown>>) => {
        currentState = typeof updater === 'function' ? updater(currentState) : updater
      },
    } as SchemaContext

    const deviceSchema = generateConfigSchema('device-card', currentState, ctx)
    const dsSection = deviceSchema?.dataSourceSections?.[0] as { props?: { onChange?: (ds: unknown) => void } } | undefined
    expect(typeof dsSection?.props?.onChange).toBe('function')

    // Calling onChange with the SAME device preserves selectedMetrics & quickCommands
    dsSection?.props?.onChange?.({ type: 'device', id: 'dev-1', sourceId: 'dev-1' })
    expect(currentState.selectedMetrics).toEqual(['temp', 'humidity'])
    expect(currentState.quickCommands).toEqual(['reboot'])

    // Switching to a DIFFERENT device clears stale deviceId, selectedMetrics, and quickCommands
    dsSection?.props?.onChange?.({ type: 'device', id: 'dev-2', sourceId: 'dev-2' })
    expect(currentState.dataSource).toEqual({ type: 'device', id: 'dev-2', sourceId: 'dev-2' })
    expect(currentState.deviceId).toBeUndefined()
    expect(currentState.selectedMetrics).toBeUndefined()
    expect(currentState.quickCommands).toBeUndefined()
  })

  it('renders standard UI Calendar & Time pickers instead of raw datetime-local for DataTransformConfig custom range', () => {
    const startSec = Math.floor(new Date(2026, 5, 10, 8, 15).getTime() / 1000)
    const endSec = Math.floor(new Date(2026, 5, 11, 14, 30).getTime() / 1000)
    const onChange = vi.fn()

    const { container } = render(
      <DataTransformConfig
        chartType="line"
        dataSource={{
          type: 'telemetry',
          sourceId: 'dev-1',
          metricId: 'temp',
          timeWindow: { type: 'custom', startTime: startSec, endTime: endSec },
        }}
        onChange={onChange}
      />
    )

    expect(container.querySelector('input[type="datetime-local"]')).toBeNull()
    expect(container.querySelector('[data-custom-time-range="true"]')).not.toBeNull()

    const startDateBtn = container.querySelector('[data-custom-date="startTime"]')
    const endDateBtn = container.querySelector('[data-custom-date="endTime"]')
    expect(startDateBtn?.textContent).toContain('2026-06-10')
    expect(endDateBtn?.textContent).toContain('2026-06-11')

    const endTimeInput = container.querySelector('[data-custom-time="endTime"]') as HTMLInputElement | null
    expect(endTimeInput).not.toBeNull()
    expect(endTimeInput?.value).toBe('14:30')

    fireEvent.change(endTimeInput!, { target: { value: '18:45' } })
    expect(onChange).toHaveBeenCalledWith(
      expect.objectContaining({
        timeWindow: expect.objectContaining({
          type: 'custom',
          startTime: startSec,
          endTime: Math.floor(new Date(2026, 5, 11, 18, 45).getTime() / 1000),
        }),
      })
    )
  })

  it('normalizes raw aggregate for value-card, exposes full time windows/aggregations, and uses standard card form spacing', () => {
    const onChange = vi.fn()
    const dtView = render(
      <DataTransformConfig
        chartType="card"
        dataSource={{
          type: 'telemetry',
          sourceId: 'dev-1',
          metricId: 'temp',
          aggregate: 'raw',
          timeWindow: { type: 'last_1hour' },
        }}
        onChange={onChange}
      />
    )
    const { container, rerender } = dtView

    // Normalizes legacy 'raw' to 'latest' and never leaves the Aggregation Select blank
    expect(onChange).toHaveBeenCalledWith(expect.objectContaining({ aggregateExt: 'latest' }))
    const triggers = container.querySelectorAll('[role="combobox"]')
    expect(triggers.length).toBe(2)
    expect(triggers[1].textContent).toContain('dataTransform.aggregate.latest')
    triggers.forEach((tr) => {
      expect(tr.className).toContain('bg-background')
      expect(tr.className).toContain('h-9')
    })

    // Consistent gap-2 label-to-control spacing inside Field wrappers
    const fieldEls = container.querySelectorAll('.flex.flex-col')
    expect(fieldEls.length).toBeGreaterThanOrEqual(2)
    fieldEls.forEach((el) => {
      expect(el.className).toContain('gap-2')
    })

    // Allows sum/min/max/count and custom range for value-card (not locked into simplified mode)
    rerender(
      <DataTransformConfig
        chartType="card"
        dataSource={{
          type: 'telemetry',
          sourceId: 'dev-1',
          metricId: 'temp',
          aggregateExt: 'sum',
          timeWindow: { type: 'custom', startTime: 1700000000, endTime: 1700003600 },
        }}
        onChange={onChange}
      />
    )
    expect(container.querySelector('[data-custom-time-range="true"]')).not.toBeNull()
    expect(container.querySelectorAll('[role="combobox"]')[1].textContent).toContain('dataTransform.aggregate.sum')
    dtView.unmount()

    // ValueCard style schema exposes 'icon' focus variant & ComponentConfigDialog wraps Transform in ConfigSectionCard
    const valueSchema = generateConfigSchema('value-card', { variant: 'icon' }, makeCtx())
    const styleRender = valueSchema?.styleSections?.[0]
    if (styleRender && styleRender.type === 'custom') {
      const styleView = render(<>{styleRender.render()}</>)
      const styleCombos = styleView.container.querySelectorAll('[role="combobox"]')
      expect(styleCombos.length).toBeGreaterThanOrEqual(2)
      expect(styleCombos[1].textContent).toContain('visualDashboard.iconCard')
      styleView.unmount()
    }

    const dialogView = render(
      <ComponentConfigDialog
        open={true}
        onClose={vi.fn()}
        onSave={vi.fn()}
        title="Power"
        onTitleChange={vi.fn()}
        configSchema={valueSchema}
        componentType="value-card"
        previewConfig={{ variant: 'icon' }}
        previewDataSource={{ type: 'telemetry', sourceId: 'dev-1', metricId: 'power', aggregate: 'raw' }}
        showTitleInDisplay={true}
      />
    )
    fireEvent.click(screen.getByRole('tab', { name: 'componentConfig.transform' }))
    expect(document.querySelector('[data-config-section-card]')).not.toBeNull()
    dialogView.unmount()
  })

  it('opens DualModeSourceField picker above FullScreenDialog with z-[110] and isolates Escape from closing parent dialog', () => {
    const onParentOpenChange = vi.fn()
    const wrapper = render(
      <FullScreenDialog open={true} onOpenChange={onParentOpenChange}>
        <DualModeSourceField
          inputType="text"
          value=""
          onValueChange={vi.fn()}
          onDataSourceChange={vi.fn()}
          label="Markdown Content"
        />
      </FullScreenDialog>
    )

    fireEvent.click(screen.getByRole('button', { name: 'dualMode.bindDataSourceInstead' }))
    const dialogs = document.querySelectorAll('[role="dialog"]')
    // Parent FullScreenDialog (z=100) + nested DualModeSourceField picker dialog (z=110)
    expect(dialogs.length).toBeGreaterThanOrEqual(2)
    const nestedDialog = Array.from(dialogs).find((el) =>
      el.className.includes('z-[110]')
    ) as HTMLElement | undefined
    expect(nestedDialog).toBeDefined()
    expect(nestedDialog?.style.zIndex).toBe('110')

    // Pressing Escape dismisses ONLY the nested picker without dismissing parent FullScreenDialog
    fireEvent.keyDown(document.body, { key: 'Escape' })
    expect(onParentOpenChange).not.toHaveBeenCalled()
    expect(document.querySelectorAll('[role="dialog"]').length).toBe(1)
    wrapper.unmount()

    // Verify getClockBannerSchema and getMarkdownDisplaySchema style selectors
    const clockSchema = generateConfigSchema('clock-banner', { variant: 'centered' }, makeCtx())
    const clockStyle = clockSchema?.styleSections?.[0]
    if (clockStyle && clockStyle.type === 'custom') {
      const v = render(<>{clockStyle.render()}</>)
      expect(v.container.querySelectorAll('[role="combobox"]')[0].textContent).toContain('visualDashboard.clockStyles.centered')
      v.unmount()
    }

    const mdSchema = generateConfigSchema('markdown-display', { variant: 'callout' }, makeCtx())
    const mdStyle = mdSchema?.styleSections?.[0]
    if (mdStyle && mdStyle.type === 'custom') {
      const v = render(<>{mdStyle.render()}</>)
      const combos = v.container.querySelectorAll('[role="combobox"]')
      // cardStyle is hidden in callout mode (2 combos: Style + Size)
      expect(combos.length).toBe(2)
      expect(combos[0].textContent).toContain('visualDashboard.markdownStyles.callout')
      v.unmount()
    }
  })
})
