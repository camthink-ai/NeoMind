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
  BuiltinModelWizard: ({ open, startInPicker }: { open: boolean; startInPicker?: boolean }) =>
    open ? <div data-testid="builtin-wizard-mock">{startInPicker ? 'picker' : 'default'}</div> : null,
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
    restartBuiltinLlm: vi.fn().mockResolvedValue({}),
    deleteBuiltinLlmModel: vi.fn().mockResolvedValue({ deleted: true }),
    runLlmDecision: vi.fn().mockResolvedValue({
      model: 'Intern-Decision-0.8B',
      answers: { ok: { type: 'noul', noul: 0.95 } },
      latency_ms: 88,
    }),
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
      if (path === '/llm-backends?include_decision=true') {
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
      expect(fetchAPI).toHaveBeenCalledWith('/llm-backends?include_decision=true')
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

  it('renders first-run built-in model banner with stacked header and footer actions when no backends are configured', async () => {
    vi.mocked(api.getBuiltinLlmStatus).mockResolvedValue({
      installed: false,
      model_id: null,
      server_state: 'not_configured',
      downloaded_bytes: null,
      total_bytes: null,
    })
    const baseFetch = vi.mocked(fetchAPI).getMockImplementation()!
    vi.mocked(fetchAPI).mockImplementation(async (path: string, ...args) => {
      if (path === '/llm-backends?include_decision=true') {
        return {
          backends: [],
          count: 0,
          active_id: null,
        }
      }
      return baseFetch(path, ...args)
    })

    const { container } = render(
      <UnifiedLLMBackendsTab
        onCreateBackend={onCreateBackend}
        onUpdateBackend={onUpdateBackend}
        onDeleteBackend={onDeleteBackend}
        onTestBackend={onTestBackend}
      />,
    )

    expect(await screen.findByText('plugins:llm.firstRunBannerTitle')).toBeTruthy()
    expect(screen.getByText('plugins:llm.firstRunBannerDesc')).toBeTruthy()

    const downloadBtn = screen.getByRole('button', { name: 'plugins:llm.emptyStateDownloadBuiltin' })
    const addOwnBtn = screen.getByRole('button', { name: 'plugins:llm.emptyStateAddOwnBackend' })

    const actionBar = downloadBtn.parentElement
    expect(actionBar).toBeTruthy()
    expect(actionBar).toBe(addOwnBtn.parentElement)
    expect(actionBar?.className).toContain('border-t')
    expect(actionBar?.className).not.toContain('shrink-0')

    expect(container.querySelectorAll('.h-11').length).toBe(3)
  })

  it('shows BuiltinLlmSection with byte progress instead of first-run banner while downloading on first run', async () => {
    vi.mocked(api.getBuiltinLlmStatus).mockResolvedValue({
      installed: false,
      model_id: 'sparkx2.6-1.7b',
      server_state: 'downloading',
      downloaded_bytes: 756 * 1024 * 1024,
      total_bytes: 1800 * 1024 * 1024,
    })
    const baseFetch = vi.mocked(fetchAPI).getMockImplementation()!
    vi.mocked(fetchAPI).mockImplementation(async (path: string, ...args) => {
      if (path === '/llm-backends?include_decision=true') {
        return {
          backends: [],
          count: 0,
          active_id: null,
        }
      }
      return baseFetch(path, ...args)
    })

    render(
      <UnifiedLLMBackendsTab
        onCreateBackend={onCreateBackend}
        onUpdateBackend={onUpdateBackend}
        onDeleteBackend={onDeleteBackend}
        onTestBackend={onTestBackend}
      />,
    )

    expect(await screen.findByText('plugins:llm.builtinWizardDownloadingHint')).toBeTruthy()
    expect(screen.queryByText('plugins:llm.firstRunBannerTitle')).toBeNull()
    expect(screen.getByText('756 MB / 1.8 GB')).toBeTruthy()
    expect(screen.getByRole('button', { name: 'plugins:llm.builtinViewDetails' })).toBeTruthy()
  })

  it('renders error pill and enabled restart button when installed built-in engine errors', async () => {
    vi.mocked(api.getBuiltinLlmStatus).mockResolvedValue({
      installed: true,
      model_id: 'sparkx2.6-1.7b',
      server_state: 'error',
      error: 'OOM killed',
      downloaded_bytes: null,
      total_bytes: null,
    })

    render(
      <UnifiedLLMBackendsTab
        onCreateBackend={onCreateBackend}
        onUpdateBackend={onUpdateBackend}
        onDeleteBackend={onDeleteBackend}
        onTestBackend={onTestBackend}
      />,
    )

    expect(await screen.findByText('Spark-X2.6-1.7B')).toBeTruthy()
    expect(screen.getByText('plugins:llm.builtinBadge')).toBeTruthy()
    expect(screen.getByText('plugins:llm.builtinError')).toBeTruthy()
    expect(screen.getByText(/plugins:llm\.builtinEngineError/)).toBeTruthy()

    const restartBtn = screen.getByRole('button', { name: 'plugins:llm.builtinRestart' })
    expect(restartBtn.hasAttribute('disabled')).toBe(false)
    expect(screen.queryByRole('button', { name: 'plugins:llm.builtinStop' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'plugins:llm.builtinActivate' })).toBeNull()
  })

  it('renders compact installed description and footer strip for active running built-in model', async () => {
    vi.mocked(api.getBuiltinLlmStatus).mockResolvedValue({
      installed: true,
      model_id: 'sparkx2.6-1.7b',
      server_state: 'running',
      ctx: 65536,
      kv_cache: 'q8_0',
      downloaded_bytes: null,
      total_bytes: null,
    })
    const baseFetch = vi.mocked(fetchAPI).getMockImplementation()!
    vi.mocked(fetchAPI).mockImplementation(async (path: string, ...args) => {
      if (path === '/llm-backends?include_decision=true') {
        return {
          backends: [
            {
              id: 'builtin-1',
              name: 'Spark-X2.6-1.7B',
              backend_type: 'llamacpp',
              endpoint: 'http://localhost:8080',
              model: 'Spark-X2.6-1.7B',
              is_builtin: true,
              api_key_configured: false,
            },
          ],
          count: 1,
          active_id: 'builtin-1',
        }
      }
      return baseFetch(path, ...args)
    })

    const { container } = render(
      <UnifiedLLMBackendsTab
        onCreateBackend={onCreateBackend}
        onUpdateBackend={onUpdateBackend}
        onDeleteBackend={onDeleteBackend}
        onTestBackend={onTestBackend}
      />,
    )

    expect(await screen.findByText('plugins:llm.builtinInstalledDesc')).toBeTruthy()
    expect(screen.getByText('plugins:llm.active')).toBeTruthy()
    expect(screen.getByRole('button', { name: 'plugins:llm.switchModel' })).toBeTruthy()
    expect(screen.getByRole('button', { name: 'plugins:llm.builtinStop' })).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'plugins:llm.builtinActivate' })).toBeNull()
    expect(container.querySelector('.border-t.border-border')).toBeTruthy()
  })

  it('shows external decision-only llamacpp instances with monochrome badges in detail view', async () => {
    const baseFetch = vi.mocked(fetchAPI).getMockImplementation()!
    vi.mocked(fetchAPI).mockImplementation(async (path: string, ...args) => {
      if (path === '/llm-backends?include_decision=true') {
        return {
          backends: [
            {
              id: 'ext-decision-1',
              name: 'Intern Decision Local',
              backend_type: 'llamacpp',
              endpoint: 'http://127.0.0.1:29395',
              model: 'Intern-Decision-0.8B',
              is_builtin: false,
              role: 'decision',
              api_key_configured: false,
              capabilities: {
                supports_streaming: false,
                supports_multimodal: true,
                supports_thinking: false,
                supports_tools: false,
                max_context: 4096,
                decision: {
                  decision_only: true,
                  supports_vision: true,
                  max_ctx: 4096,
                  primitives: ['noul', 'choice', 'score'],
                },
              },
            },
          ],
          count: 1,
          active_id: null,
        }
      }
      return baseFetch(path, ...args)
    })

    const { container } = render(
      <UnifiedLLMBackendsTab
        onCreateBackend={onCreateBackend}
        onUpdateBackend={onUpdateBackend}
        onDeleteBackend={onDeleteBackend}
        onTestBackend={onTestBackend}
      />,
    )

    const llamaCard = await screen.findByText('common:llm.providers.llamacpp')
    fireEvent.click(llamaCard)

    expect(await screen.findByText('Intern Decision Local')).toBeTruthy()
    expect(screen.getByText('Decision only')).toBeTruthy()
    expect(screen.getByText('Decision')).toBeTruthy()
    expect(screen.getByText('Vision')).toBeTruthy()
    expect(container.querySelector('.text-info')).toBeNull()
    expect(container.querySelector('.bg-success-light')).toBeNull()
    expect(container.querySelector('.border-success')).toBeNull()
  })

  it('renders builtin decision companion status and ignores builtin-decision-* when computing builtinIsActive', async () => {
    vi.mocked(api.getBuiltinLlmStatus).mockResolvedValue({
      installed: true,
      model_id: 'sparkx2.6-1.7b',
      server_state: 'running',
      ctx: 16384,
      kv_cache: 'q8_0',
      decision: {
        model_id: 'intern-decision-0.8b',
        name: 'Intern-Decision-0.8B',
        port: 29395,
        running: true,
        ctx: 4096,
      },
      downloaded_bytes: null,
      total_bytes: null,
    })
    const baseFetch = vi.mocked(fetchAPI).getMockImplementation()!
    vi.mocked(fetchAPI).mockImplementation(async (path: string, ...args) => {
      if (path === '/llm-backends?include_decision=true') {
        return {
          backends: [
            {
              id: 'builtin-decision-intern',
              name: 'Intern-Decision-0.8B',
              backend_type: 'llamacpp',
              endpoint: 'http://127.0.0.1:29395',
              model: 'Intern-Decision-0.8B',
              is_builtin: true,
              role: 'decision',
              api_key_configured: false,
            },
            {
              id: 'builtin-1',
              name: 'Spark-X2.6-1.7B',
              backend_type: 'llamacpp',
              endpoint: 'http://127.0.0.1:29393',
              model: 'Spark-X2.6-1.7B',
              is_builtin: true,
              api_key_configured: false,
            },
          ],
          count: 2,
          active_id: 'builtin-1',
        }
      }
      return baseFetch(path, ...args)
    })

    const { container } = render(
      <UnifiedLLMBackendsTab
        onCreateBackend={onCreateBackend}
        onUpdateBackend={onUpdateBackend}
        onDeleteBackend={onDeleteBackend}
        onTestBackend={onTestBackend}
      />,
    )

    expect(await screen.findByText('plugins:llm.decisionCompanionLabel')).toBeTruthy()
    expect(screen.getByText('Intern-Decision-0.8B')).toBeTruthy()
    // Main builtin must still resolve as active despite builtin-decision-* appearing first.
    expect(screen.getByText('plugins:llm.active')).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'plugins:llm.builtinActivate' })).toBeNull()
    expect(container.querySelector('.text-info')).toBeNull()
    expect(container.querySelector('.bg-success-light')).toBeNull()
    expect(container.querySelector('.border-success')).toBeNull()
  })

  it('opens the decision companion dialog to test and delete an installed decision companion', async () => {
    vi.mocked(api.getBuiltinLlmStatus).mockResolvedValue({
      installed: true,
      model_id: 'sparkx2.6-1.7b',
      server_state: 'running',
      ctx: 16384,
      kv_cache: 'q8_0',
      decision: {
        model_id: 'intern-decision-0.8b',
        name: 'Intern-Decision-0.8B',
        port: 29395,
        running: true,
        ctx: 4096,
      },
      downloaded_bytes: null,
      total_bytes: null,
    })

    const { container } = render(
      <UnifiedLLMBackendsTab
        onCreateBackend={onCreateBackend}
        onUpdateBackend={onUpdateBackend}
        onDeleteBackend={onDeleteBackend}
        onTestBackend={onTestBackend}
      />,
    )

    const chip = await screen.findByRole('button', { name: /plugins:llm\.decisionCompanionLabel/ })
    fireEvent.click(chip)

    expect(await screen.findByText('plugins:llm.decisionCompanionSettings')).toBeTruthy()
    expect(screen.getByText('http://127.0.0.1:29395/v1/systemone')).toBeTruthy()

    const testBtn = screen.getByRole('button', { name: 'plugins:llm.decisionCompanionTestBtn' })
    fireEvent.click(testBtn)
    await waitFor(() => {
      expect(api.runLlmDecision).toHaveBeenCalledWith(
        expect.objectContaining({
          backend_id: 'builtin-decision-intern-decision-0.8b',
        }),
      )
    })
    expect(await screen.findByText('plugins:llm.decisionCompanionTestOk')).toBeTruthy()

    const restartBtn = screen.getByRole('button', { name: 'plugins:llm.decisionCompanionRestart' })
    fireEvent.click(restartBtn)
    await waitFor(() => {
      expect(api.restartBuiltinLlm).toHaveBeenCalledWith({ decision_only: true })
    })

    // Re-open dialog after restart closed it so delete assertion runs cleanly
    fireEvent.click(await screen.findByRole('button', { name: /plugins:llm\.decisionCompanionLabel/ }))
    expect(await screen.findByText('plugins:llm.decisionCompanionSettings')).toBeTruthy()

    const deleteBtn = screen.getByRole('button', { name: /^(Delete|common:delete)$/i })
    fireEvent.click(deleteBtn)
    await waitFor(() => {
      expect(api.deleteBuiltinLlmModel).toHaveBeenCalledWith('intern-decision-0.8b')
    })

    expect(container.querySelector('.text-info')).toBeNull()
    expect(container.querySelector('.bg-success-light')).toBeNull()
    expect(container.querySelector('.border-success')).toBeNull()
  })

  it('shows a clickable not-installed decision companion chip that opens the model wizard picker', async () => {
    vi.mocked(api.getBuiltinLlmStatus).mockResolvedValue({
      installed: true,
      model_id: 'sparkx2.6-1.7b',
      server_state: 'running',
      ctx: 16384,
      kv_cache: 'q8_0',
      decision: null,
      downloaded_bytes: null,
      total_bytes: null,
    })

    const { container } = render(
      <UnifiedLLMBackendsTab
        onCreateBackend={onCreateBackend}
        onUpdateBackend={onUpdateBackend}
        onDeleteBackend={onDeleteBackend}
        onTestBackend={onTestBackend}
      />,
    )

    const chip = await screen.findByRole('button', {
      name: /plugins:llm\.decisionCompanionLabel.*plugins:llm\.decisionCompanionNotInstalled/,
    })
    fireEvent.click(chip)

    const wizard = await screen.findByTestId('builtin-wizard-mock')
    expect(wizard.textContent).toBe('picker')
    expect(container.querySelector('.text-info')).toBeNull()
    expect(container.querySelector('.bg-success-light')).toBeNull()
    expect(container.querySelector('.border-success')).toBeNull()
  })

  it('shows builtin card without duplicate first-run banner when only a stopped decision companion exists', async () => {
    vi.mocked(api.getBuiltinLlmStatus).mockResolvedValue({
      installed: false,
      model_id: null,
      server_state: 'not_configured',
      decision: {
        model_id: 'intern-decision-0.8b',
        name: 'Intern-Decision-0.8B',
        port: 29395,
        running: false,
        ctx: 4096,
      },
      downloaded_bytes: null,
      total_bytes: null,
    })
    const baseFetch = vi.mocked(fetchAPI).getMockImplementation()!
    vi.mocked(fetchAPI).mockImplementation(async (path: string, ...args) => {
      if (path === '/llm-backends?include_decision=true') {
        return {
          backends: [],
          count: 0,
          active_id: null,
        }
      }
      return baseFetch(path, ...args)
    })

    render(
      <UnifiedLLMBackendsTab
        onCreateBackend={onCreateBackend}
        onUpdateBackend={onUpdateBackend}
        onDeleteBackend={onDeleteBackend}
        onTestBackend={onTestBackend}
      />,
    )

    expect(await screen.findByText('plugins:llm.decisionCompanionLabel')).toBeTruthy()
    expect(screen.getByText('Intern-Decision-0.8B')).toBeTruthy()
    expect(screen.queryByText('plugins:llm.firstRunBannerTitle')).toBeNull()
  })
})
