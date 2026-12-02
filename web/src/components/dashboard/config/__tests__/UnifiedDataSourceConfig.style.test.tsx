import { describe, it, expect, vi } from 'vitest'
import { render, screen, fireEvent } from '@testing-library/react'
import { UnifiedDataSourceConfig } from '../UnifiedDataSourceConfig'

const mockStoreState = {
  devices: [],
  deviceTypes: [],
  extensions: [],
  extensionDataSources: [],
  extensionsLoading: false,
  fetchDevices: vi.fn(),
  fetchDeviceTypes: vi.fn(),
  fetchExtensions: vi.fn(),
  setExtensionDataSources: vi.fn(),
}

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
    listUnifiedDataSources: vi.fn().mockResolvedValue({ data: [] }),
  },
}))

describe('UnifiedDataSourceConfig visual system', () => {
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
})
