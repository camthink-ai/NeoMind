import { describe, it, expect, vi, beforeEach } from 'vitest'
import { render, screen, fireEvent, waitFor } from '@testing-library/react'
import { UnifiedLLMBackendsTab } from '../UnifiedLLMBackendsTab'

vi.mock('@/store', () => ({
  useStore: Object.assign(
    (selector: (s: { user: { role: string } }) => unknown) =>
      selector({ user: { role: 'admin' } }),
    {
      getState: () => ({
        error: null,
        loadBackends: vi.fn(),
      }),
    },
  ),
}))

vi.mock('@/hooks/useErrorHandler', () => ({
  useErrorHandler: () => ({ handleError: vi.fn() }),
}))

vi.mock('@/hooks/use-toast', () => ({
  toast: vi.fn(),
}))

vi.mock('@/hooks/use-confirm', () => ({
  confirm: vi.fn().mockResolvedValue(true),
}))

vi.mock('@/components/llm/CloudAiAddDialog', () => ({
  CloudAiAddDialog: () => null,
}))

vi.mock('@/components/llm/LocalLlmConfigDialog', () => ({
  LocalLlmConfigDialog: () => null,
}))

vi.mock('@/components/llm/BuiltinModelWizard', () => ({
  BuiltinModelWizard: () => null,
}))

vi.mock('@/components/llm/RuntimeUpgradeDialog', () => ({
  RuntimeUpgradeDialog: () => null,
}))

vi.mock('@/components/plugins/UniversalPluginConfigDialog', () => ({
  UniversalPluginConfigDialog: () => null,
  API_KEY_MASK: '********',
}))

vi.mock('@/lib/api', () => ({
  fetchAPI: vi.fn(),
  api: {
    getBuiltinLlmStatus: vi.fn(),
  },
}))

import { api, fetchAPI } from '@/lib/api'

describe('UnifiedLLMBackendsTab', () => {
  const onCreateBackend = vi.fn().mockResolvedValue('new-id')
  const onUpdateBackend = vi.fn().mockResolvedValue(true)
  const onDeleteBackend = vi.fn().mockResolvedValue(true)
  const onTestBackend = vi.fn().mockResolvedValue({ success: true, latency_ms: 42 })

  beforeEach(() => {
    vi.clearAllMocks()
    vi.mocked(api.getBuiltinLlmStatus).mockRejectedValue(new Error('not enabled'))
    vi.mocked(fetchAPI).mockImplementation(async (path: string) => {
      if (path === '/llm-backends/types') {
        return {
          types: [
            {
              id: 'ollama',
              name: 'Ollama',
              description: 'Local Ollama',
              requires_api_key: false,
              supports_streaming: true,
              default_model: 'qwen3.5:9b',
              default_endpoint: 'http://localhost:11434',
            },
            {
              id: 'llamacpp',
              name: 'llama.cpp',
              description: 'Local llama.cpp',
              requires_api_key: false,
              supports_streaming: true,
              default_model: 'local',
              default_endpoint: 'http://localhost:8080',
            },
            {
              id: 'openai',
              name: 'OpenAI-compatible',
              description: 'OpenAI API',
              requires_api_key: true,
              supports_streaming: true,
              default_model: 'gpt-4.1',
              default_endpoint: 'https://api.openai.com/v1',
            },
          ],
        }
      }
      if (path === '/llm-backends') {
        return {
          backends: [
            {
              id: 'cloud-1',
              name: 'Claude Primary',
              backend_type: 'anthropic',
              endpoint: 'https://api.anthropic.com/v1',
              model: 'claude-sonnet-4',
              is_builtin: false,
              api_key_configured: true,
              capabilities: {
                supports_streaming: true,
                supports_multimodal: true,
                supports_thinking: true,
                supports_tools: true,
                max_context: 131_072,
              },
            },
          ],
          count: 1,
          active_id: 'cloud-1',
        }
      }
      return {}
    })
  })

  it('renders 3 monochrome provider cards with h-11 footers and no text-info/bg-success-light classes', async () => {
    const { container } = render(
      <UnifiedLLMBackendsTab
        onCreateBackend={onCreateBackend}
        onUpdateBackend={onUpdateBackend}
        onDeleteBackend={onDeleteBackend}
        onTestBackend={onTestBackend}
      />,
    )

    await waitFor(() => {
      expect(fetchAPI).toHaveBeenCalledWith('/llm-backends')
    })

    const grid = container.querySelector('.lg\\:grid-cols-3')
    expect(grid).toBeTruthy()
    expect(container.querySelectorAll('.h-11').length).toBe(3)
    expect(container.querySelector('.text-info')).toBeNull()
    expect(container.querySelector('.bg-success-light')).toBeNull()

    expect(await screen.findByText('common:llm.providers.ollama')).toBeTruthy()
    expect(screen.getByText('common:llm.providers.llamacpp')).toBeTruthy()
    expect(screen.getByText('plugins:llm.protocol.cloudai.name')).toBeTruthy()
  })

  it('renders Cloud AI detail view as a monochrome grouped list with compact capability pills and tests connections', async () => {
    const { container } = render(
      <UnifiedLLMBackendsTab
        onCreateBackend={onCreateBackend}
        onUpdateBackend={onUpdateBackend}
        onDeleteBackend={onDeleteBackend}
        onTestBackend={onTestBackend}
      />,
    )

    const cloudCard = await screen.findByText('plugins:llm.protocol.cloudai.name')
    fireEvent.click(cloudCard)

    expect(await screen.findByRole('button', { name: 'plugins:llm.refresh' })).toBeTruthy()
    expect(screen.getByRole('button', { name: 'plugins:llm.addInstance' })).toBeTruthy()
    expect(container.querySelector('.border-success')).toBeNull()

    expect(screen.getByText('Claude Primary')).toBeTruthy()
    expect(screen.getByText('claude-sonnet-4')).toBeTruthy()
    expect(screen.getByText('131K')).toBeTruthy()
    expect(screen.getByText('Vision')).toBeTruthy()
    expect(screen.getByText('Thinking')).toBeTruthy()
    expect(screen.getByText('Tools')).toBeTruthy()

    const testBtn = screen.getByRole('button', { name: 'plugins:testConnection' })
    expect(screen.getByRole('button', { name: 'plugins:edit' })).toBeTruthy()
    expect(screen.getByRole('button', { name: 'plugins:delete' })).toBeTruthy()

    fireEvent.click(testBtn)
    await waitFor(() => {
      expect(onTestBackend).toHaveBeenCalledWith('cloud-1')
    })
    expect(await screen.findByText(/42ms/)).toBeTruthy()
  })
})
