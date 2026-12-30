/// Rendering and interaction tests for LocalLlmConfigDialog (Ollama & llama.cpp).
/// Verifies auto-detection, monochrome capability rows (no rainbow icon classes),
/// collapsible sampling parameters, optimistic capability overrides, and API key masking.
import { describe, it, expect, vi, beforeEach } from 'vitest'
import { render, screen, fireEvent, waitFor } from '@testing-library/react'
import { LocalLlmConfigDialog } from '../LocalLlmConfigDialog'
import { API_KEY_MASK, type PluginInstance } from '@/components/plugins/UniversalPluginConfigDialog'

vi.mock('@/lib/api', () => ({
  api: {
    listOllamaModels: vi.fn(),
    listLlamaCppServerInfo: vi.fn(),
    updateLlmBackendCapabilitiesOverride: vi.fn(),
    updateLlmBackend: vi.fn(),
  },
}))

const mockToast = vi.fn()
const mockHandleError = vi.fn()
const mockShowSuccess = vi.fn()

vi.mock('@/hooks/use-toast', () => ({
  useToast: () => ({ toast: mockToast }),
}))

vi.mock('@/hooks/useErrorHandler', () => ({
  useErrorHandler: () => ({ handleError: mockHandleError, showSuccess: mockShowSuccess }),
}))

import { api } from '@/lib/api'

describe('LocalLlmConfigDialog', () => {
  const onOpenChange = vi.fn()
  const onCreate = vi.fn()
  const onUpdate = vi.fn()
  const onRefresh = vi.fn()

  beforeEach(() => {
    vi.clearAllMocks()
    onCreate.mockResolvedValue('new-id')
    onUpdate.mockResolvedValue(undefined)
    onRefresh.mockResolvedValue(undefined)
  })

  it('fetches Ollama models on open, auto-fills name, uses monochrome icons, and submits sampling params', async () => {
    vi.mocked(api.listOllamaModels).mockResolvedValue({
      count: 1,
      models: [
        {
          name: 'qwen3.5:9b',
          size: 6_600_000_000,
          supports_multimodal: true,
          supports_thinking: true,
          supports_tools: true,
          max_context: 32768,
        },
      ],
    })

    render(
      <LocalLlmConfigDialog
        open
        onOpenChange={onOpenChange}
        backendType="ollama"
        onCreate={onCreate}
        onUpdate={onUpdate}
        onRefresh={onRefresh}
      />,
    )

    // Auto-filled instance name from first fetched model
    let nameInput!: HTMLInputElement
    await waitFor(() => {
      expect(screen.getByText(/localConnectedModels|Connected/)).toBeTruthy()
      nameInput = screen.getByPlaceholderText(/instanceNamePlaceholder|My Instance/) as HTMLInputElement
      expect(nameInput.value).toBe('qwen3.5:9b')
    })

    // Monochrome capability icons (none of the rainbow accent classes should appear)
    expect(document.querySelector('.text-accent-purple')).toBeNull()
    expect(document.querySelector('.text-accent-orange')).toBeNull()
    expect(document.querySelector('.text-accent-cyan')).toBeNull()
    expect(document.querySelector('.text-info')).toBeNull()

    // Sampling Parameters starts collapsed; expand and change temperature
    expect(screen.queryByText(/localTemperature|Temperature/)).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: /localSamplingParams|Sampling Parameters/ }))
    const inputs = document.querySelectorAll('input')
    // inputs: [endpoint, instanceName, temperature, topP, topK]
    const tempInput = inputs[2] as HTMLInputElement
    fireEvent.change(tempInput, { target: { value: '0.4' } })

    fireEvent.click(screen.getByRole('button', { name: /create|Create/i }))

    await waitFor(() => {
      expect(onCreate).toHaveBeenCalledWith(
        'qwen3.5:9b',
        expect.objectContaining({
          endpoint: 'http://localhost:11434',
          model: 'qwen3.5:9b',
          temperature: 0.4,
          top_p: 0.9,
          top_k: 20,
          capabilities: expect.objectContaining({
            supports_multimodal: true,
            supports_thinking: true,
            supports_tools: true,
            max_context: 32768,
          }),
        }),
      )
    })
  })

  it('probes llama.cpp server via Detect button and submits detected model with optional API key', async () => {
    vi.mocked(api.listLlamaCppServerInfo).mockResolvedValue({
      status: 'ok',
      health: { status: 'ok', latency_ms: 12 },
      server: {
        model_name: 'Qwen3.5-9B-Q8_0.gguf',
        n_ctx: 32768,
        total_slots: 1,
        version: 'b5120',
      },
      capabilities: {
        supports_streaming: true,
        supports_multimodal: true,
        supports_thinking: true,
        supports_tools: true,
        max_context: 32768,
      },
    })

    render(
      <LocalLlmConfigDialog
        open
        onOpenChange={onOpenChange}
        backendType="llamacpp"
        onCreate={onCreate}
        onUpdate={onUpdate}
        onRefresh={onRefresh}
      />,
    )

    fireEvent.click(screen.getByRole('button', { name: /localDetect|Detect/ }))

    await waitFor(() => {
      expect(screen.getByText('Qwen3.5-9B-Q8_0.gguf')).toBeTruthy()
    })

    // Auto-filled name from detected GGUF model
    const nameInput = screen.getByPlaceholderText(/instanceNamePlaceholder|My Instance/) as HTMLInputElement
    expect(nameInput.value).toBe('Qwen3.5-9B-Q8_0.gguf')

    // Expand Advanced to supply bearer key
    fireEvent.click(screen.getByRole('button', { name: /cloudAdvanced|Advanced/ }))
    const passwordInput = document.querySelector('input[type="password"]') as HTMLInputElement
    fireEvent.change(passwordInput, { target: { value: 'local-secret' } })

    fireEvent.click(screen.getByRole('button', { name: /create|Create/i }))

    await waitFor(() => {
      expect(onCreate).toHaveBeenCalledWith(
        'Qwen3.5-9B-Q8_0.gguf',
        expect.objectContaining({
          endpoint: 'http://127.0.0.1:8080',
          model: 'Qwen3.5-9B-Q8_0.gguf',
          api_key: 'local-secret',
        }),
      )
    })
  })

  it('handles edit mode vision override without refreshing parent and preserves masked API key', async () => {
    vi.mocked(api.listLlamaCppServerInfo).mockResolvedValue({
      status: 'ok',
      health: { status: 'ok', latency_ms: 8 },
      server: { model_name: 'model.gguf', n_ctx: 16384, total_slots: 1 },
      capabilities: {
        supports_streaming: true,
        supports_multimodal: true,
        supports_thinking: false,
        supports_tools: true,
        max_context: 16384,
      },
    })
    vi.mocked(api.updateLlmBackendCapabilitiesOverride).mockResolvedValue({
      id: 'llama-1',
      supports_multimodal: false,
      multimodal_user_override: false,
      multimodal_source: 'user_override',
      message: 'ok',
    })

    const editing: PluginInstance & { capabilities?: unknown; api_key_configured?: boolean } = {
      id: 'llama-1',
      name: 'Lab GPU',
      plugin_type: 'llamacpp',
      enabled: true,
      running: true,
      api_key_configured: true,
      config: {
        endpoint: 'http://192.168.1.50:8080',
        model: 'model.gguf',
        temperature: 0.5,
        top_p: 0.85,
        top_k: 30,
      },
      capabilities: {
        supports_multimodal: true,
        supports_thinking: false,
        supports_tools: true,
        max_context: 16384,
      },
    }

    render(
      <LocalLlmConfigDialog
        open
        onOpenChange={onOpenChange}
        backendType="llamacpp"
        editingInstance={editing}
        onCreate={onCreate}
        onUpdate={onUpdate}
        onRefresh={onRefresh}
      />,
    )

    await waitFor(() => {
      expect(screen.getByText('model.gguf')).toBeTruthy()
    })

    // Toggle Vision switch → PATCHes override directly without calling onRefresh
    const visionSwitch = screen.getByRole('switch')
    fireEvent.click(visionSwitch)

    await waitFor(() => {
      expect(api.updateLlmBackendCapabilitiesOverride).toHaveBeenCalledWith('llama-1', {
        multimodal: false,
      })
    })
    expect(onRefresh).not.toHaveBeenCalled()

    // Save without touching masked API key → payload omits api_key
    fireEvent.click(screen.getByRole('button', { name: /cloudAdvanced|Advanced/ }))
    const pwd = document.querySelector('input[type="password"]') as HTMLInputElement
    expect(pwd.value).toBe(API_KEY_MASK)

    fireEvent.click(screen.getByRole('button', { name: /save|Save/i }))

    await waitFor(() => {
      expect(onUpdate).toHaveBeenCalledWith(
        'llama-1',
        expect.objectContaining({
          name: 'Lab GPU',
          endpoint: 'http://192.168.1.50:8080',
          temperature: 0.5,
          top_p: 0.85,
          top_k: 30,
        }),
      )
    })
    expect(onUpdate.mock.calls[0][1]).not.toHaveProperty('api_key')
  })

  it('preserves reasoning control after llama.cpp probe and renders fallback item for unlisted Ollama model', async () => {
    vi.mocked(api.listLlamaCppServerInfo).mockResolvedValue({
      status: 'ok',
      health: { status: 'ok', latency_ms: 9 },
      server: { model_name: 'qwen3.gguf', n_ctx: 32768, total_slots: 1 },
      capabilities: {
        supports_streaming: true,
        supports_multimodal: false,
        supports_thinking: true,
        supports_tools: true,
        max_context: 32768,
      },
    })

    const llamaEditing: PluginInstance & { capabilities?: unknown } = {
      id: 'llama-thinking',
      name: 'Thinking Server',
      plugin_type: 'llamacpp',
      enabled: true,
      running: true,
      config: { endpoint: 'http://127.0.0.1:8080', model: 'qwen3.gguf', thinking_effort: 'high' },
      capabilities: {
        supports_multimodal: false,
        supports_thinking: true,
        supports_tools: true,
        max_context: 32768,
        reasoning: { control: 'boolean', default_enabled: true },
      },
    }

    const { rerender } = render(
      <LocalLlmConfigDialog
        open
        onOpenChange={onOpenChange}
        backendType="llamacpp"
        editingInstance={llamaEditing}
        onCreate={onCreate}
        onUpdate={onUpdate}
        onRefresh={onRefresh}
      />,
    )

    await waitFor(() => {
      expect(screen.getByText('qwen3.gguf')).toBeTruthy()
    })

    // Thinking Effort Select stays interactive (not downgraded to read-only badge after probe)
    expect(screen.getByRole('combobox', { name: /capabilityThinking/i })).toBeTruthy()

    // Switch to Ollama edit mode with a saved model missing from live tags list
    vi.mocked(api.listOllamaModels).mockResolvedValue({
      count: 1,
      models: [
        {
          name: 'qwen3.5:9b',
          size: 6_600_000_000,
          supports_multimodal: true,
          supports_thinking: true,
          supports_tools: true,
          max_context: 32768,
        },
      ],
    })

    const ollamaEditing: PluginInstance & { capabilities?: unknown } = {
      id: 'ollama-legacy',
      name: 'Legacy Ollama',
      plugin_type: 'ollama',
      enabled: true,
      running: true,
      config: { endpoint: 'http://localhost:11434', model: 'legacy:7b' },
      capabilities: {
        supports_multimodal: false,
        supports_thinking: false,
        supports_tools: true,
        max_context: 8192,
      },
    }

    rerender(
      <LocalLlmConfigDialog
        open
        onOpenChange={onOpenChange}
        backendType="ollama"
        editingInstance={ollamaEditing}
        onCreate={onCreate}
        onUpdate={onUpdate}
        onRefresh={onRefresh}
      />,
    )

    await waitFor(() => {
      expect(screen.getByText('legacy:7b')).toBeTruthy()
    })
  })

  it('ignores stale out-of-order Ollama probe results, disables submit on blank endpoint, and clamps negative sampling params', async () => {
    type OllamaModelsResult = Awaited<ReturnType<typeof api.listOllamaModels>>
    let resolveStale!: (value: OllamaModelsResult) => void
    const stalePromise = new Promise<OllamaModelsResult>((resolve) => {
      resolveStale = resolve
    })

    vi.mocked(api.listOllamaModels)
      .mockReturnValueOnce(stalePromise)
      .mockResolvedValueOnce({
        count: 1,
        models: [
          {
            name: 'fresh-model:8b',
            supports_multimodal: false,
            supports_thinking: true,
            supports_tools: true,
            max_context: 16384,
          },
        ],
      })

    render(
      <LocalLlmConfigDialog
        open
        onOpenChange={onOpenChange}
        backendType="ollama"
        onCreate={onCreate}
        onUpdate={onUpdate}
        onRefresh={onRefresh}
      />,
    )

    // Change endpoint and trigger a second refresh while the first request is still pending
    const endpointInput = screen.getByPlaceholderText('http://localhost:11434') as HTMLInputElement
    fireEvent.change(endpointInput, { target: { value: 'http://10.0.0.2:11434' } })
    fireEvent.click(screen.getByRole('button', { name: /refresh|Refresh/i }))

    await waitFor(() => {
      expect(screen.getByText('fresh-model:8b')).toBeTruthy()
    })

    // Resolve the slower first request — must be ignored and never overwrite fresh-model:8b
    resolveStale({
      count: 1,
      models: [
        {
          name: 'stale-model:1b',
          supports_multimodal: false,
          supports_thinking: false,
          supports_tools: false,
          max_context: 4096,
        },
      ],
    })
    await Promise.resolve()
    expect(screen.queryByText('stale-model:1b')).toBeNull()

    // Blank endpoint disables submit; restoring endpoint re-enables
    fireEvent.change(endpointInput, { target: { value: '   ' } })
    const createBtn = screen.getByRole('button', { name: /create|Create/i })
    expect(createBtn.hasAttribute('disabled')).toBe(true)

    fireEvent.change(endpointInput, { target: { value: 'http://10.0.0.2:11434' } })
    expect(createBtn.hasAttribute('disabled')).toBe(false)

    // Out-of-bounds negative top_k falls back safely to 20
    fireEvent.click(screen.getByRole('button', { name: /localSamplingParams|Sampling Parameters/ }))
    const inputs = document.querySelectorAll('input')
    // inputs: [endpoint, instanceName, temperature, topP, topK]
    fireEvent.change(inputs[4], { target: { value: '-5' } })
    fireEvent.click(createBtn)

    await waitFor(() => {
      expect(onCreate).toHaveBeenCalledWith(
        'fresh-model:8b',
        expect.objectContaining({ top_k: 20 }),
      )
    })
  })

  it('rounds Rust f32 float drift in Sampling Parameters preview and keeps label on one line', async () => {
    vi.mocked(api.listOllamaModels).mockResolvedValue({
      count: 1,
      models: [
        {
          name: 'qwen3.5:9b',
          supports_multimodal: false,
          supports_thinking: false,
          supports_tools: true,
          max_context: 32768,
        },
      ],
    })

    const editingInstance: PluginInstance = {
      id: 'ollama-f32',
      name: 'Ollama Local',
      plugin_type: 'ollama',
      enabled: true,
      running: true,
      config: {
        endpoint: 'http://localhost:11434',
        model: 'qwen3.5:9b',
        temperature: 0.699999988079071,
        top_p: 0.8999999761581421,
        top_k: 20,
      },
      capabilities: {
        supports_streaming: true,
        supports_multimodal: false,
        supports_thinking: false,
        supports_tools: true,
        max_context: 32768,
      },
    }

    render(
      <LocalLlmConfigDialog
        open
        onOpenChange={onOpenChange}
        backendType="ollama"
        editingInstance={editingInstance}
        onCreate={onCreate}
        onUpdate={onUpdate}
        onRefresh={vi.fn()}
      />,
    )

    const preview = await screen.findByText('temp 0.7 · top-p 0.9 · k 20')
    expect(preview.className).toContain('truncate')
    expect(preview.className).toContain('max-w-[60%]')

    const toggleBtn = screen.getByRole('button', { name: /localSamplingParams|Sampling Parameters/ })
    expect(toggleBtn.querySelector('.whitespace-nowrap')).toBeTruthy()

    fireEvent.click(toggleBtn)
    const inputs = document.querySelectorAll('input')
    // inputs: [endpoint, instanceName, temperature, topP, topK]
    expect((inputs[2] as HTMLInputElement).value).toBe('0.7')
    expect((inputs[3] as HTMLInputElement).value).toBe('0.9')
    expect((inputs[4] as HTMLInputElement).value).toBe('20')
  })

  it('probes a decision-only llama.cpp server, shows monochrome Decision badge, omits Thinking/Tools, and forwards decision caps', async () => {
    const decisionCaps = {
      decision_only: true,
      supports_vision: true,
      max_ctx: 4096,
      primitives: ['noul', 'choice', 'score'],
    }
    vi.mocked(api.listLlamaCppServerInfo).mockResolvedValue({
      status: 'ok',
      health: { status: 'ok', latency_ms: 8 },
      server: {
        model_name: 'Intern-Decision-0.8B',
        n_ctx: 4096,
      },
      capabilities: {
        supports_streaming: false,
        supports_multimodal: true,
        supports_thinking: false,
        supports_tools: false,
        decision: decisionCaps,
        max_context: 4096,
      },
    })

    render(
      <LocalLlmConfigDialog
        open
        onOpenChange={onOpenChange}
        backendType="llamacpp"
        onCreate={onCreate}
        onUpdate={onUpdate}
        onRefresh={onRefresh}
      />,
    )

    fireEvent.click(screen.getByRole('button', { name: /localDetect|Detect/ }))

    expect(await screen.findByText('Intern-Decision-0.8B')).toBeTruthy()
    expect(screen.getByText('Decision')).toBeTruthy()
    expect(screen.queryByText('plugins:llm.capabilityThinking')).toBeNull()
    expect(screen.queryByText('plugins:llm.capabilityTools')).toBeNull()

    expect(document.querySelector('.text-accent-purple')).toBeNull()
    expect(document.querySelector('.text-accent-orange')).toBeNull()
    expect(document.querySelector('.text-accent-cyan')).toBeNull()
    expect(document.querySelector('.text-info')).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: /create|Create/i }))

    await waitFor(() => {
      expect(onCreate).toHaveBeenCalledWith(
        'Intern-Decision-0.8B',
        expect.objectContaining({
          model: 'Intern-Decision-0.8B',
          capabilities: expect.objectContaining({
            supports_multimodal: true,
            supports_thinking: false,
            supports_tools: false,
            decision: decisionCaps,
          }),
        }),
      )
    })
  })

  it('clears stale probed capabilities when endpoint changes to an unprobed server', async () => {
    vi.mocked(api.listLlamaCppServerInfo).mockResolvedValueOnce({
      status: 'ok',
      health: { status: 'ok', latency_ms: 10 },
      server: { model_name: 'text-only.gguf', n_ctx: 8192 },
      capabilities: {
        supports_streaming: true,
        supports_multimodal: false,
        supports_thinking: false,
        supports_tools: true,
        max_context: 8192,
      },
    })

    render(
      <LocalLlmConfigDialog
        open
        onOpenChange={onOpenChange}
        backendType="llamacpp"
        onCreate={onCreate}
        onUpdate={onUpdate}
        onRefresh={onRefresh}
      />,
    )

    fireEvent.click(screen.getByRole('button', { name: /localDetect|Detect/ }))
    expect(await screen.findByText('text-only.gguf')).toBeTruthy()

    // Change endpoint to a different offline VL host without re-probing.
    const endpointInput = screen.getByDisplayValue('http://127.0.0.1:8080') as HTMLInputElement
    fireEvent.change(endpointInput, { target: { value: 'http://192.168.1.50:8080' } })
    expect(screen.queryByText('text-only.gguf')).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: /create|Create/i }))

    await waitFor(() => {
      expect(onCreate).toHaveBeenCalledTimes(1)
    })
    const payload = onCreate.mock.calls[0][1] as Record<string, unknown>
    expect(payload.endpoint).toBe('http://192.168.1.50:8080')
    expect(payload.capabilities).toBeUndefined()
    expect(payload.model).toBeUndefined()
  })

  it('omits stale decision capabilities and old model when editing llama.cpp endpoint to an offline host', async () => {
    vi.mocked(api.listLlamaCppServerInfo).mockRejectedValue(new Error('offline'))

    const decisionEditing: PluginInstance & { capabilities?: unknown } = {
      id: 'llama-decision-1',
      name: 'Decision Server',
      plugin_type: 'llamacpp',
      enabled: true,
      running: true,
      config: { endpoint: 'http://127.0.0.1:29395', model: 'd1-2b.gguf' },
      capabilities: {
        supports_streaming: false,
        supports_multimodal: true,
        supports_thinking: false,
        supports_tools: false,
        decision: {
          decision_only: true,
          supports_vision: true,
          max_ctx: 4096,
          primitives: ['noul', 'choice'],
        },
        max_context: 4096,
      },
    }

    render(
      <LocalLlmConfigDialog
        open
        onOpenChange={onOpenChange}
        backendType="llamacpp"
        editingInstance={decisionEditing}
        onCreate={onCreate}
        onUpdate={onUpdate}
        onRefresh={onRefresh}
      />,
    )

    // Switch endpoint to a different offline host — stale decision badge and caps must clear.
    const endpointInput = screen.getByDisplayValue('http://127.0.0.1:29395') as HTMLInputElement
    fireEvent.change(endpointInput, { target: { value: 'http://192.168.1.99:8080' } })
    expect(screen.queryByText('Decision')).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: /save|Save/i }))

    await waitFor(() => {
      expect(onUpdate).toHaveBeenCalledTimes(1)
    })
    const payload = onUpdate.mock.calls[0][1] as Record<string, unknown>
    expect(payload.endpoint).toBe('http://192.168.1.99:8080')
    expect(payload.capabilities).toBeUndefined()
    expect(payload.model).toBeUndefined()
  })

  it('includes supports_streaming on probed Ollama/llama.cpp submits and refreshes on close after inline override', async () => {
    vi.mocked(api.listLlamaCppServerInfo).mockResolvedValue({
      status: 'ok',
      health: { status: 'ok', latency_ms: 10 },
      server: { model_name: 'qwen.gguf', n_ctx: 16384, total_slots: 1 },
      capabilities: {
        supports_streaming: true,
        supports_multimodal: true,
        supports_thinking: false,
        supports_tools: true,
        max_context: 16384,
      },
    })
    vi.mocked(api.updateLlmBackendCapabilitiesOverride).mockResolvedValue({
      id: 'llama-stream',
      supports_multimodal: false,
      multimodal_user_override: false,
      multimodal_source: 'user_override',
      message: 'ok',
    })

    const editing: PluginInstance & { capabilities?: unknown } = {
      id: 'llama-stream',
      name: 'Stream Server',
      plugin_type: 'llamacpp',
      enabled: true,
      running: true,
      config: { endpoint: 'http://127.0.0.1:8080', model: 'qwen.gguf' },
      capabilities: {
        supports_streaming: true,
        supports_multimodal: true,
        supports_thinking: false,
        supports_tools: true,
        max_context: 16384,
      },
    }

    const { rerender } = render(
      <LocalLlmConfigDialog
        open
        onOpenChange={onOpenChange}
        backendType="llamacpp"
        editingInstance={editing}
        onCreate={onCreate}
        onUpdate={onUpdate}
        onRefresh={onRefresh}
      />,
    )

    await waitFor(() => {
      expect(screen.getByText('qwen.gguf')).toBeTruthy()
    })

    // Save sends supports_streaming: true from the live probe
    fireEvent.click(screen.getByRole('button', { name: /save|Save/i }))
    await waitFor(() => {
      expect(onUpdate).toHaveBeenCalledWith(
        'llama-stream',
        expect.objectContaining({
          capabilities: expect.objectContaining({
            supports_streaming: true,
            supports_tools: true,
          }),
        }),
      )
    })

    // Reopen, toggle inline Vision override, then close without Save → triggers onRefresh
    onRefresh.mockClear()
    rerender(
      <LocalLlmConfigDialog
        open={false}
        onOpenChange={onOpenChange}
        backendType="llamacpp"
        editingInstance={editing}
        onCreate={onCreate}
        onUpdate={onUpdate}
        onRefresh={onRefresh}
      />,
    )
    rerender(
      <LocalLlmConfigDialog
        open
        onOpenChange={onOpenChange}
        backendType="llamacpp"
        editingInstance={editing}
        onCreate={onCreate}
        onUpdate={onUpdate}
        onRefresh={onRefresh}
      />,
    )
    await waitFor(() => {
      expect(screen.getByText('qwen.gguf')).toBeTruthy()
    })
    fireEvent.click(screen.getByRole('switch'))
    await waitFor(() => {
      expect(api.updateLlmBackendCapabilitiesOverride).toHaveBeenCalledTimes(1)
    })
    expect(onRefresh).not.toHaveBeenCalled()

    rerender(
      <LocalLlmConfigDialog
        open={false}
        onOpenChange={onOpenChange}
        backendType="llamacpp"
        editingInstance={editing}
        onCreate={onCreate}
        onUpdate={onUpdate}
        onRefresh={onRefresh}
      />,
    )
    await waitFor(() => {
      expect(onRefresh).toHaveBeenCalledTimes(1)
    })
  })

  it('preserves saved Decision badge when editing an offline decision server without changing endpoint', async () => {
    vi.mocked(api.listLlamaCppServerInfo).mockRejectedValue(new Error('offline'))

    const decisionEditing: PluginInstance & { capabilities?: unknown } = {
      id: 'llama-decision-offline',
      name: 'Offline Decision',
      plugin_type: 'llamacpp',
      enabled: true,
      running: false,
      config: { endpoint: 'http://127.0.0.1:29395', model: 'd1-2b.gguf' },
      capabilities: {
        supports_streaming: false,
        supports_multimodal: true,
        supports_thinking: false,
        supports_tools: false,
        decision: {
          decision_only: true,
          supports_vision: true,
          max_ctx: 4096,
          primitives: ['noul', 'choice'],
        },
        max_context: 4096,
      },
    }

    render(
      <LocalLlmConfigDialog
        open
        onOpenChange={onOpenChange}
        backendType="llamacpp"
        editingInstance={decisionEditing}
        onCreate={onCreate}
        onUpdate={onUpdate}
        onRefresh={onRefresh}
      />,
    )

    await waitFor(() => {
      expect(api.listLlamaCppServerInfo).toHaveBeenCalledTimes(1)
    })
    // Unchanged offline endpoint keeps the saved Decision badge visible
    expect(screen.getByText(/cloudCapDecision|Decision/)).toBeTruthy()
  })
})
