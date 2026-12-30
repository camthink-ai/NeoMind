/// Probe, decision-backend, offline-edit, and inline-override lifecycle tests
/// for LocalLlmConfigDialog.
import { describe, it, expect, vi, beforeEach } from 'vitest'
import { render, screen, fireEvent, waitFor } from '@testing-library/react'
import { LocalLlmConfigDialog } from '../LocalLlmConfigDialog'
import type { PluginInstance } from '@/components/plugins/UniversalPluginConfigDialog'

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

describe('LocalLlmConfigDialog probes and decision backends', () => {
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
