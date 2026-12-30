/// Rendering and interaction tests for the redesigned CloudAiAddDialog:
/// dual-protocol vendor presets, segmented protocol switching, collapsible
/// Advanced context window drawer, and clean state resets across edit/add modes.
import { describe, it, expect, vi, beforeEach } from 'vitest'
import { render, screen, fireEvent, waitFor } from '@testing-library/react'
import { CloudAiAddDialog, type CloudAiEditTarget } from '../CloudAiAddDialog'

vi.mock('@/lib/api', () => ({
  api: {
    lookupModelCapabilities: vi.fn(),
  },
}))

import { api } from '@/lib/api'

function makeTarget(overrides: Partial<CloudAiEditTarget> = {}): CloudAiEditTarget {
  return {
    id: 'backend-1',
    name: 'My Cloud',
    backend_type: 'openai',
    endpoint: 'https://api.openai.com/v1',
    model: 'gpt-4.1',
    api_key_configured: true,
    max_context: 65536,
    ...overrides,
  }
}

describe('CloudAiAddDialog', () => {
  const onOpenChange = vi.fn()
  const onSubmit = vi.fn()

  beforeEach(() => {
    onOpenChange.mockReset()
    onSubmit.mockReset()
    onSubmit.mockResolvedValue(undefined)
    vi.mocked(api.lookupModelCapabilities).mockReset()
    vi.mocked(api.lookupModelCapabilities).mockResolvedValue({
      model: 'gpt-6-luna',
      matched_registry: true,
      max_context: 1_047_576,
      supports_multimodal: true,
      supports_thinking: false,
      supports_tools: true,
    })
  })

  it('populates max_context in edit mode and clears it when editing a target without max_context', () => {
    const { rerender } = render(
      <CloudAiAddDialog
        open
        onOpenChange={onOpenChange}
        onSubmit={onSubmit}
        editing={makeTarget({ max_context: 65536 })}
      />,
    )

    // Edit mode with max_context auto-expands Advanced
    const ctxInput = screen.getByTestId('cloud-ctx-input') as HTMLInputElement
    expect(ctxInput.value).toBe('65536')

    rerender(
      <CloudAiAddDialog
        open
        onOpenChange={onOpenChange}
        onSubmit={onSubmit}
        editing={makeTarget({ id: 'backend-2', name: 'No Ctx', max_context: undefined })}
      />,
    )

    // Without max_context, Advanced collapses and badge resets to Auto
    expect(screen.queryByTestId('cloud-ctx-input')).toBeNull()
    expect(screen.getByText(/cloudCtxBadgeAuto|Context: Auto/)).toBeTruthy()

    // Expanding Advanced confirms the input itself is cleared
    fireEvent.click(screen.getByRole('button', { name: /cloudAdvanced|Advanced/ }))
    expect((screen.getByTestId('cloud-ctx-input') as HTMLInputElement).value).toBe('')
  })

  it('clears max_context when reopening in add mode after editing an instance', () => {
    const { rerender } = render(
      <CloudAiAddDialog
        open
        onOpenChange={onOpenChange}
        onSubmit={onSubmit}
        editing={makeTarget({ max_context: 131072 })}
      />,
    )

    expect((screen.getByTestId('cloud-ctx-input') as HTMLInputElement).value).toBe('131072')

    rerender(
      <CloudAiAddDialog
        open={false}
        onOpenChange={onOpenChange}
        onSubmit={onSubmit}
        editing={null}
      />,
    )
    rerender(
      <CloudAiAddDialog
        open
        onOpenChange={onOpenChange}
        onSubmit={onSubmit}
        editing={null}
      />,
    )

    // Advanced starts collapsed in add mode and ctx is empty
    expect(screen.queryByTestId('cloud-ctx-input')).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: /cloudAdvanced|Advanced/ }))
    expect((screen.getByTestId('cloud-ctx-input') as HTMLInputElement).value).toBe('')
  })

  it('supports dual-protocol presets without clobbering manual endpoint edits', () => {
    render(
      <CloudAiAddDialog
        open
        onOpenChange={onOpenChange}
        onSubmit={onSubmit}
        editing={null}
      />,
    )

    // Pick GLM preset (starts on OpenAI-compatible)
    fireEvent.click(screen.getByRole('button', { name: 'GLM' }))
    const endpointInput = screen.getByPlaceholderText('https://…') as HTMLInputElement
    expect(endpointInput.value).toBe('https://open.bigmodel.cn/api/paas/v4')

    // Switch protocol to Anthropic → GLM automatically maps to its Anthropic endpoint
    fireEvent.click(screen.getByRole('radio', { name: /anthropic/i }))
    expect(endpointInput.value).toBe('https://open.bigmodel.cn/api/anthropic')
    expect(screen.getByText(/cloudEndpointAutoV1|\/v1 auto/)).toBeTruthy()

    // Manual endpoint override is preserved on subsequent protocol switch
    fireEvent.change(endpointInput, { target: { value: 'https://my.gateway.internal/v1' } })
    fireEvent.click(screen.getByRole('radio', { name: /openai/i }))
    expect(endpointInput.value).toBe('https://my.gateway.internal/v1')
  })

  it('syncs highlighted preset pill when switching away from a single-protocol preset', () => {
    render(
      <CloudAiAddDialog
        open
        onOpenChange={onOpenChange}
        onSubmit={onSubmit}
        editing={null}
      />,
    )

    // Default open starts on OpenAI preset
    const openaiPill = screen.getByRole('button', { name: 'OpenAI' })
    const anthropicPill = screen.getByRole('button', { name: 'Anthropic' })
    expect(openaiPill.getAttribute('aria-pressed')).toBe('true')

    // Switch protocol to Anthropic → OpenAI doesn't support Anthropic, so pill syncs to Anthropic
    fireEvent.click(screen.getByRole('radio', { name: /anthropic/i }))
    expect(openaiPill.getAttribute('aria-pressed')).toBe('false')
    expect(anthropicPill.getAttribute('aria-pressed')).toBe('true')
    expect((screen.getByPlaceholderText('https://…') as HTMLInputElement).value).toBe(
      'https://api.anthropic.com/v1',
    )
  })

  it('submits numeric max_context when entered and omits it when cleared or non-positive', async () => {
    const { rerender } = render(
      <CloudAiAddDialog
        open
        onOpenChange={onOpenChange}
        onSubmit={onSubmit}
        editing={null}
      />,
    )

    fireEvent.change(screen.getByPlaceholderText('my-cloud-llm'), {
      target: { value: 'Qwen Cloud' },
    })

    // Expand Advanced and enter numeric context window
    fireEvent.click(screen.getByRole('button', { name: /cloudAdvanced|Advanced/ }))
    fireEvent.change(screen.getByTestId('cloud-ctx-input'), { target: { value: '131072' } })
    expect((screen.getByTestId('cloud-ctx-input') as HTMLInputElement).value).toBe('131072')

    const apiKeyInputs = document.querySelectorAll('input[type="password"]')
    expect(apiKeyInputs.length).toBeGreaterThan(0)
    fireEvent.change(apiKeyInputs[0], { target: { value: 'sk-secret-123' } })

    fireEvent.click(screen.getByRole('button', { name: 'Add' }))

    await waitFor(() => {
      expect(onSubmit).toHaveBeenCalledTimes(1)
    })

    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({
        name: 'Qwen Cloud',
        backend_type: 'openai',
        max_context: 131072,
      }),
      undefined,
    )

    onSubmit.mockClear()
    rerender(
      <CloudAiAddDialog
        open
        onOpenChange={onOpenChange}
        onSubmit={onSubmit}
        editing={makeTarget({ max_context: 200000 })}
      />,
    )
    fireEvent.change(screen.getByTestId('cloud-ctx-input'), { target: { value: '0' } })
    fireEvent.click(screen.getByRole('button', { name: 'Save' }))

    await waitFor(() => {
      expect(onSubmit).toHaveBeenCalledTimes(1)
    })
    expect(onSubmit.mock.calls[0][0]).not.toHaveProperty('max_context')

    onSubmit.mockClear()
    fireEvent.change(screen.getByTestId('cloud-ctx-input'), { target: { value: '-100' } })
    fireEvent.click(screen.getByRole('button', { name: 'Save' }))

    await waitFor(() => {
      expect(onSubmit).toHaveBeenCalledTimes(1)
    })
    expect(onSubmit.mock.calls[0][0]).not.toHaveProperty('max_context')
  })

  it('displays debounced live model capabilities and context window preview', async () => {
    vi.mocked(api.lookupModelCapabilities).mockImplementation(async (m) => ({
      model: m,
      matched_registry: true,
      max_context: 991_808,
      supports_multimodal: true,
      supports_thinking: true,
      supports_tools: true,
    }))

    render(
      <CloudAiAddDialog
        open
        onOpenChange={onOpenChange}
        onSubmit={onSubmit}
        editing={null}
      />,
    )

    fireEvent.click(screen.getByRole('button', { name: 'Qwen' }))

    await waitFor(() => {
      expect(api.lookupModelCapabilities).toHaveBeenCalledWith('qwen3.5-plus', 'openai')
    })

    const preview = await screen.findByTestId('cloud-model-preview')
    expect(preview.className).toContain('flex-wrap')
    expect(preview.className).not.toContain('truncate')
    expect(preview.textContent).toContain('992K')
    expect(preview.textContent).toContain('Vision')
    expect(preview.textContent).toContain('Thinking')
    expect(preview.textContent).toContain('Tools')
    expect(screen.getByText(/992K/)).toBeTruthy()
  })

  it('omits default temperature and top_p in edit mode so backend sampling overrides are preserved', async () => {
    render(
      <CloudAiAddDialog
        open
        onOpenChange={onOpenChange}
        onSubmit={onSubmit}
        editing={makeTarget({ max_context: 131072 })}
      />,
    )

    fireEvent.click(screen.getByRole('button', { name: 'Save' }))

    await waitFor(() => {
      expect(onSubmit).toHaveBeenCalledTimes(1)
    })
    const submitted = onSubmit.mock.calls[0][0] as Record<string, unknown>
    expect(submitted.max_context).toBe(131072)
    expect(submitted).not.toHaveProperty('temperature')
    expect(submitted).not.toHaveProperty('top_p')
  })
})
