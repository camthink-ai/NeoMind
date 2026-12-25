import { describe, it, expect, vi, beforeEach } from 'vitest'
import { render, screen, fireEvent, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import type { Extension } from '@/types'

const mockState = {
  extensions: [] as Extension[],
  extensionsLoading: false,
  isAuthenticated: true,
  fetchExtensions: vi.fn(),
  unregisterExtension: vi.fn(),
  reloadExtension: vi.fn(),
  getExtensionHealth: vi.fn().mockResolvedValue(null),
  getExtensionStats: vi.fn().mockResolvedValue(null),
  getExtensionLogs: vi.fn().mockResolvedValue([]),
  executeExtensionCommand: vi.fn(),
}

vi.mock('@/store', () => ({
  useStore: (selector: (s: typeof mockState) => unknown) => selector(mockState),
}))

vi.mock('@/hooks/use-toast', () => ({
  useToast: () => ({ toast: vi.fn() }),
}))

vi.mock('@/components/dashboard/registry/DynamicRegistry', () => ({
  dynamicRegistry: {
    unregisterExtension: vi.fn(),
  },
}))

vi.mock('@/lib/api', () => ({
  api: {
    get: vi.fn(),
    post: vi.fn(),
    put: vi.fn(),
    getMetricData: vi.fn(),
    setExtensionAiEnabled: vi.fn(),
    setExtensionCommandEnabled: vi.fn(),
    listSkills: vi.fn().mockResolvedValue({ skills: [], total: 0 }),
  },
}))

import { api } from '@/lib/api'
import { getSettingsNavGroups } from '../settingsNavConfig'
import { ExtensionsSettingsTab } from '../ExtensionsSettingsTab'

const renderTab = () =>
  render(
    <MemoryRouter>
      <ExtensionsSettingsTab />
    </MemoryRouter>,
  )

function makeExtension(overrides: Partial<Extension> = {}): Extension {
  return {
    id: 'weather-forecast',
    name: 'Weather Forecast',
    version: '1.2.0',
    description: 'Real-time weather forecasts for Edge AI workflows.',
    author: 'CamThink',
    state: 'Running',
    commands: [{ id: 'get_weather', display_name: 'Get Weather', description: 'Get weather' }],
    metrics: [{ name: 'temp_c', display_name: 'Temperature', data_type: 'float', unit: 'C' }],
    ai_enabled: true,
    ...overrides,
  } as Extension
}

describe('ExtensionsSettingsTab & SettingsNav integration', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    mockState.extensions = [
      makeExtension(),
      makeExtension({
        id: 'ocr-analyzer',
        name: 'OCR Analyzer',
        version: '0.9.1',
        description: 'Extract text from camera frames.',
        state: 'Running',
        ai_enabled: false,
        commands: [],
        metrics: [],
      }),
    ]
    mockState.extensionsLoading = false
    mockState.fetchExtensions.mockResolvedValue(undefined)
    mockState.unregisterExtension.mockResolvedValue(true)
    mockState.reloadExtension.mockResolvedValue(true)
    vi.mocked(api.get).mockResolvedValue({ extensions: [], total: 0, config: {}, schema: {} })
  })

  it('places extensions in the AI & Capabilities group after web-search', () => {
    const t = ((key: string) => key) as never
    const groups = getSettingsNavGroups(t, { isAdmin: true })
    const aiGroup = groups.find((g) => g.id === 'ai')
    expect(aiGroup).toBeDefined()
    expect(aiGroup?.items.map((item) => item.value)).toEqual([
      'llm',
      'ai-memory',
      'web-search',
      'extensions',
    ])
  })

  it('fetches extensions on mount and renders monochrome 2-col cards without hidden dialogs', () => {
    const { container } = renderTab()

    expect(mockState.fetchExtensions).toHaveBeenCalledTimes(1)
    expect(screen.getByText('Weather Forecast')).toBeInTheDocument()
    expect(screen.getByText('OCR Analyzer')).toBeInTheDocument()
    expect(screen.getByText('AI off')).toBeInTheDocument()

    // Grid uses Settings 2-column responsive layout and monochrome cards without drop shadows.
    const grid = container.querySelector('.sm\\:grid-cols-2')
    expect(grid).toBeInTheDocument()
    const card = screen.getByRole('button', { name: /Weather Forecast/i })
    expect(card.className).toContain('shadow-none')
    expect(card.className).toContain('rounded-xl')

    // No pre-mounted hidden dialogs exist in the DOM while closed.
    expect(document.querySelectorAll('[role="dialog"]').length).toBe(0)
  })

  it('filters cards via the toolbar search input', () => {
    renderTab()

    const searchInput = screen.getByRole('searchbox', {
      name: 'Search extensions and commands...',
    })
    fireEvent.change(searchInput, { target: { value: 'ocr' } })

    expect(screen.queryByText('Weather Forecast')).not.toBeInTheDocument()
    expect(screen.getByText('OCR Analyzer')).toBeInTheDocument()
  })

  it('opens Upload, Marketplace, and Details dialogs above SettingsDialog (z >= 110)', async () => {
    renderTab()

    // Upload dialog (UnifiedFormDialog z-[110])
    fireEvent.click(screen.getByRole('button', { name: 'Upload' }))
    const uploadDialog = await screen.findByRole('dialog')
    expect(uploadDialog.className).toContain('z-[110]')
    fireEvent.click(screen.getByRole('button', { name: /cancel/i }))

    await waitFor(() => {
      expect(document.querySelectorAll('[role="dialog"]').length).toBe(0)
    })

    // Marketplace dialog (FullScreenDialog zIndex={110})
    fireEvent.click(screen.getByRole('button', { name: 'Marketplace' }))
    const marketDialog = await screen.findByRole('dialog')
    expect(marketDialog).toHaveStyle({ zIndex: '110' })
    fireEvent.keyDown(window, { key: 'Escape' })

    await waitFor(() => {
      expect(document.querySelectorAll('[role="dialog"]').length).toBe(0)
    })

    // Extension details dialog (FullScreenDialog zIndex={110})
    fireEvent.click(screen.getByRole('button', { name: /Weather Forecast/i }))
    const detailsDialog = await screen.findByRole('dialog')
    expect(detailsDialog).toHaveStyle({ zIndex: '110' })
  })
})
