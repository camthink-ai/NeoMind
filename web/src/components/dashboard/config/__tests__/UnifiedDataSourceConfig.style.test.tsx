import { describe, it, expect, beforeEach, vi } from 'vitest'
import { render, screen, fireEvent, waitFor } from '@testing-library/react'
import { UnifiedDataSourceConfig } from '../UnifiedDataSourceConfig'

const mockListUnifiedDataSources = vi.fn()

const createInitialStoreState = () => ({
  devices: [] as Array<Record<string, unknown>>,
  deviceTypes: [] as Array<Record<string, unknown>>,
  extensions: [] as Array<Record<string, unknown>>,
  extensionDataSources: [] as Array<Record<string, unknown>>,
  extensionsLoading: false,
  fetchDevices: vi.fn(),
  fetchDeviceTypes: vi.fn(),
  fetchExtensions: vi.fn().mockResolvedValue(undefined),
  setExtensionDataSources: vi.fn((sources: Array<Record<string, unknown>>) => {
    mockStoreState.extensionDataSources = sources
  }),
})

let mockStoreState = createInitialStoreState()

vi.mock('@/store', () => ({
  useStore: (selector: (s: typeof mockStoreState) => unknown) => selector(mockStoreState),
}))

vi.mock('@/hooks/useDataAvailability', () => ({
  useDataAvailability: () => ({
    availability: new Map(),
    summaries: new Map(),
    loading: false,
    checkDevice: vi.fn(),
  }),
}))

vi.mock('@/hooks/useMobile', () => ({
  useIsMobile: () => false,
  useSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
}))

vi.mock('@/lib/api', () => ({
  api: {
    listUnifiedDataSources: (...args: unknown[]) => mockListUnifiedDataSources(...args),
  },
}))

describe('UnifiedDataSourceConfig visual system', () => {
  beforeEach(() => {
    mockStoreState = createInitialStoreState()
    mockListUnifiedDataSources.mockReset()
    mockListUnifiedDataSources.mockResolvedValue({ data: [] })
  })

  it('renders unified pill category bar and consistent selected option card styling', () => {
    const handleChange = vi.fn()
    const { container } = render(
      <UnifiedDataSourceConfig
        allowedTypes={['device-metric', 'system']}
        value={{ type: 'system', source: 'system', id: 'host', field: 'cpu_usage', metricId: 'cpu_usage' }}
        onChange={handleChange}
      />
    )

    const categoryBar = container.querySelector('[data-ds-category-bar]')
    expect(categoryBar).not.toBeNull()
    const buttons = Array.from(categoryBar!.querySelectorAll('button'))
    expect(buttons.length).toBeGreaterThanOrEqual(2)
    expect(buttons[0].className).toContain('h-8')
    expect(buttons[0].className).toContain('bg-primary')
    expect(buttons[0].className).toContain('text-primary-foreground')

    // Switch to System category and select CPU metric
    const systemTab = buttons[1]
    fireEvent.click(systemTab)

    const optionCards = Array.from(container.querySelectorAll('[data-ds-option-card]'))
    expect(optionCards.length).toBeGreaterThan(0)
    // cpu_usage should already reflect selected unified styling
    expect(optionCards[0].className).toContain('bg-primary-light')
    expect(optionCards[0].className).toContain('border-primary')
  })

  it('surfaces metrics from ext.metrics metadata even before extensionDataSources is populated and allows selecting them', () => {
    mockStoreState.extensions = [
      {
        id: 'weather-ext',
        name: 'Weather Station',
        version: '1.0.0',
        state: 'Running',
        health_status: 'healthy',
        commands: [],
        metrics: [
          {
            name: 'outdoor_temp',
            display_name: 'Outdoor Temp',
            data_type: 'float',
            unit: '°C',
            required: false,
          },
        ],
      },
    ]

    const handleChange = vi.fn()
    render(<UnifiedDataSourceConfig allowedTypes={['extension']} onChange={handleChange} />)

    fireEvent.click(screen.getByText('Weather Station'))
    expect(screen.getByText('Outdoor Temp')).toBeInTheDocument()
    expect(screen.queryByText('No metrics available')).not.toBeInTheDocument()

    fireEvent.click(screen.getByText('Outdoor Temp'))
    expect(handleChange).toHaveBeenCalledWith(
      expect.objectContaining({
        type: 'extension',
        extensionId: 'weather-ext',
        extensionMetric: 'produce:outdoor_temp',
        source: 'extension',
        id: 'weather-ext',
        field: 'produce:outdoor_temp',
      })
    )
  })

  it('fetches extension data sources via listUnifiedDataSources when store extensionDataSources is empty', async () => {
    mockStoreState.extensions = [
      {
        id: 'yolo-ext',
        name: 'YOLO Detector',
        version: '1.0.0',
        state: 'Running',
        health_status: 'healthy',
        commands: [],
        metrics: [],
      },
    ]
    mockListUnifiedDataSources.mockResolvedValue({
      data: [
        {
          id: 'extension:yolo-ext:detections',
          source_type: 'extension',
          source_name: 'yolo-ext',
          source_display_name: 'YOLO Detector',
          field: 'detections',
          field_display_name: 'Detections Count',
          data_type: 'integer',
          unit: 'objs',
          description: 'Detected objects',
        },
      ],
    })

    const handleChange = vi.fn()
    const { rerender } = render(<UnifiedDataSourceConfig allowedTypes={['extension']} onChange={handleChange} />)

    await waitFor(() => {
      expect(mockListUnifiedDataSources).toHaveBeenCalledWith({
        limit: 500,
        skip_telemetry: 'true',
        source_type: 'extension',
      })
      expect(mockStoreState.setExtensionDataSources).toHaveBeenCalledWith([
        expect.objectContaining({
          id: 'extension:yolo-ext:detections',
          extension_id: 'yolo-ext',
          field: 'detections',
          display_name: 'Detections Count',
          unit: 'objs',
        }),
      ])
    })

    rerender(<UnifiedDataSourceConfig allowedTypes={['extension']} onChange={handleChange} className="refreshed" />)
    fireEvent.click(screen.getByText('YOLO Detector'))
    expect(screen.getByText('Detections Count')).toBeInTheDocument()
  })
})
