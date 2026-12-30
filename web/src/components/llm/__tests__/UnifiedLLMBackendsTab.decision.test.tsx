import { describe, it, expect, vi, beforeEach } from 'vitest'
import { render, screen, fireEvent, waitFor } from '@testing-library/react'
import { UnifiedLLMBackendsTab } from '../UnifiedLLMBackendsTab'
import { DecisionCompanionDialog } from '../backends/DecisionCompanionDialog'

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
    getSystemOneStats: vi.fn().mockResolvedValue({
      runtime: {
        configured: true,
        model: 'd1-2b',
        supports_vision: true,
        decision_only: true,
        primitives: ['noul', 'choice', 'score', 'number', 'box', 'boxes'],
      },
      telemetry: {
        total_calls: 12,
        total_applied: 10,
        total_skipped: 2,
        total_errors: 0,
        avg_latency_ms: 142.5,
        by_pillar: {
          alert_triage: { calls: 4, applied: 4, skipped: 0, errors: 0, total_latency_ms: 380, avg_latency_ms: 95, action_counts: {} },
          skill_routing: { calls: 8, applied: 6, skipped: 2, errors: 0, total_latency_ms: 1330, avg_latency_ms: 166.25, action_counts: {} },
        },
        recent: [],
      },
      pillars_config: {
        alert_triage: { mode: 'auto', threshold: 0.75, timeout_ms: 5000 },
        patrol_gate: { mode: 'auto', threshold: 0.25, timeout_ms: 5000 },
        injection_guard: { mode: 'auto', threshold: 0.65, timeout_ms: 4000 },
        skill_routing: { mode: 'auto', threshold: 0.5, timeout_ms: 3000 },
        stop_gate: { mode: 'auto', threshold: 0.55, timeout_ms: 5000 },
        device_discovery: { mode: 'auto', threshold: 0.55, timeout_ms: 5000 },
        memory_gate: { mode: 'auto', threshold: 0.45, timeout_ms: 5000 },
      },
    }),
    updateSystemOnePolicy: vi.fn(),
  },
}))

import { api, fetchAPI } from '@/lib/api'

describe('UnifiedLLMBackendsTab decision companion', () => {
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

    const footer = screen.getByTestId('decision-companion-footer')
    const footerButtons = Array.from(footer.querySelectorAll('button')).map((b) =>
      b.textContent?.trim(),
    )
    expect(footerButtons).toEqual([
      'Delete',
      'Cancel',
      'plugins:llm.decisionCompanionTestBtn',
      'plugins:llm.decisionCompanionRestart',
    ])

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

  it('displays extended d1-2b primitives with monochrome styling in DecisionCompanionDialog', async () => {
    vi.mocked(api.getBuiltinLlmStatus).mockResolvedValue({
      installed: true,
      model_id: 'sparkx2.6-1.7b',
      server_state: 'running',
      ctx: 16384,
      kv_cache: 'q8_0',
      decision: {
        model_id: 'd1-2b',
        name: 'LiquidAI d1-2B (2B Decision)',
        port: 29395,
        running: true,
        ctx: 8192,
        primitives: ['noul', 'choice', 'score', 'number', 'box', 'boxes'],
        supports_vision: true,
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

    expect(await screen.findByText('noul · choice · score · number · box · boxes')).toBeTruthy()
    expect(await screen.findByTestId('decision-vision-status')).toHaveTextContent(
      'plugins:llm.decisionCompanionVisionReady',
    )
    const telemetryCard = await screen.findByTestId('decision-telemetry-card')
    expect(telemetryCard).toHaveTextContent('plugins:llm.decisionCompanionTelemetryTitle')
    expect(telemetryCard).toHaveTextContent('plugins:llm.pillarAlertTriage')
    expect(telemetryCard).toHaveTextContent('plugins:llm.pillarMemoryGate')
    expect(telemetryCard).toHaveTextContent('4/4')
    expect(telemetryCard).toHaveTextContent('8/6')
    expect(container.querySelector('.text-info')).toBeNull()
    expect(container.querySelector('.bg-success-light')).toBeNull()
    expect(container.querySelector('.border-success')).toBeNull()
  })

  it('wires per-pillar mode select and gateway ops controls to updateSystemOnePolicy', async () => {
    const baseStats = {
      runtime: {
        configured: true,
        model: 'd1-2b',
        supports_vision: true,
        decision_only: true,
        primitives: ['noul', 'choice', 'score', 'number', 'box', 'boxes'],
      },
      telemetry: {
        total_calls: 12,
        total_applied: 10,
        total_skipped: 2,
        total_errors: 0,
        avg_latency_ms: 142.5,
        by_pillar: {
          alert_triage: { calls: 4, applied: 4, skipped: 0, errors: 0, total_latency_ms: 380, avg_latency_ms: 95, action_counts: {} },
        },
        recent: [],
      },
      pillars_config: {
        alert_triage: { mode: 'auto', threshold: 0.75, timeout_ms: 5000 },
        patrol_gate: { mode: 'auto', threshold: 0.25, timeout_ms: 5000 },
      },
      gateway: {
        global_enabled: true,
        runtime_detached: false,
        circuit_state: 'open' as const,
        consecutive_failures: 3,
        trip_count: 1,
        fast_rejected_total: 2,
        load_shed_total: 0,
        cache_hits: 5,
        cache_misses: 7,
        cache_entries: 4,
        fused_requests_total: 3,
        in_flight_total: 0,
        in_flight_p2: 0,
        calibration_profile: 'd1-2b-default',
        digest_pending_count: 2,
      },
    }
    vi.mocked(api.getBuiltinLlmStatus).mockResolvedValue({
      installed: true,
      model_id: 'sparkx2.6-1.7b',
      server_state: 'running',
      ctx: 16384,
      kv_cache: 'q8_0',
      decision: {
        model_id: 'd1-2b',
        name: 'LiquidAI d1-2B (2B Decision)',
        port: 29395,
        running: true,
        ctx: 8192,
      },
      downloaded_bytes: null,
      total_bytes: null,
    })
    vi.mocked(api.getSystemOneStats).mockResolvedValue(baseStats)
    vi.mocked(api.updateSystemOnePolicy).mockResolvedValue(baseStats)

    const { container } = render(
      <UnifiedLLMBackendsTab
        onCreateBackend={onCreateBackend}
        onUpdateBackend={onUpdateBackend}
        onDeleteBackend={onDeleteBackend}
        onTestBackend={onTestBackend}
      />,
    )

    fireEvent.click(await screen.findByRole('button', { name: /plugins:llm\.decisionCompanionLabel/ }))
    const patrolSelect = (await screen.findByTestId('pillar-mode-patrol_gate')) as HTMLSelectElement
    expect(patrolSelect.value).toBe('auto')
    expect(screen.queryByTestId('pillar-mode-pre_turn_intent')).toBeNull()
    const select = await screen.findByTestId('pillar-mode-alert_triage')
    fireEvent.change(select, { target: { value: 'shadow' } })
    await waitFor(() => {
      expect(api.updateSystemOnePolicy).toHaveBeenCalledWith({
        pillars: { alert_triage: { mode: 'shadow' } },
      })
    })

    fireEvent.click(screen.getByRole('button', { name: 'plugins:llm.decisionGatewayDetach' }))
    await waitFor(() => {
      expect(api.updateSystemOnePolicy).toHaveBeenCalledWith({ runtime_detached: true })
    })

    fireEvent.click(screen.getByRole('button', { name: 'plugins:llm.decisionGatewayResetCb' }))
    await waitFor(() => {
      expect(api.updateSystemOnePolicy).toHaveBeenCalledWith({ reset_circuit_breaker: true })
    })

    fireEvent.click(screen.getByRole('button', { name: 'plugins:llm.decisionGatewayClearCache' }))
    await waitFor(() => {
      expect(api.updateSystemOnePolicy).toHaveBeenCalledWith({ clear_cache: true })
    })

    fireEvent.click(screen.getByRole('button', { name: 'plugins:llm.decisionGatewayFlushDigest' }))
    await waitFor(() => {
      expect(api.updateSystemOnePolicy).toHaveBeenCalledWith({ flush_outreach_digest: true })
    })

    expect(container.querySelector('.text-info')).toBeNull()
    expect(container.querySelector('.bg-success-light')).toBeNull()
    expect(container.querySelector('.border-success')).toBeNull()
  })

  it('opens DecisionCompanionDialog for an external decision instance without a builtin model and from BackendDetailView', async () => {
    vi.mocked(api.getBuiltinLlmStatus).mockResolvedValue({
      installed: false,
      model_id: null,
      server_state: 'not_configured',
      decision: null,
      downloaded_bytes: null,
      total_bytes: null,
    })
    const baseFetch = vi.mocked(fetchAPI).getMockImplementation()!
    vi.mocked(fetchAPI).mockImplementation(async (path: string, ...args) => {
      if (path === '/llm-backends?include_decision=true') {
        return {
          backends: [
            {
              id: 'ext-decision-9',
              name: 'Remote d1-2B',
              backend_type: 'llamacpp',
              endpoint: 'http://10.0.0.5:29395',
              model: 'd1-2b',
              is_builtin: false,
              role: 'decision',
              api_key_configured: false,
              capabilities: {
                supports_streaming: false,
                supports_multimodal: true,
                supports_thinking: false,
                supports_tools: false,
                max_context: 8192,
                decision: {
                  decision_only: true,
                  supports_vision: true,
                  max_ctx: 8192,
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

    const chip = await screen.findByRole('button', {
      name: /plugins:llm\.decisionCompanionLabel.*Remote d1-2B/,
    })
    fireEvent.click(chip)

    expect(await screen.findByTestId('decision-external-card')).toBeTruthy()
    expect(screen.getByText('plugins:llm.decisionCompanionExternalBadge')).toBeTruthy()

    const testBtn = screen.getByRole('button', { name: 'plugins:llm.decisionCompanionTestBtn' })
    fireEvent.click(testBtn)
    await waitFor(() => {
      expect(api.runLlmDecision).toHaveBeenCalledWith(
        expect.objectContaining({ backend_id: 'ext-decision-9' }),
      )
    })

    fireEvent.click(screen.getByRole('button', { name: /^(Cancel|common:cancel)$/i }))

    fireEvent.click(await screen.findByText('common:llm.providers.llamacpp'))
    const detailSettingsBtn = await screen.findByTestId('decision-settings-ext-decision-9')
    fireEvent.click(detailSettingsBtn)
    expect(await screen.findByTestId('decision-external-card')).toBeTruthy()

    expect(container.querySelector('.text-info')).toBeNull()
    expect(container.querySelector('.bg-success-light')).toBeNull()
    expect(container.querySelector('.border-success')).toBeNull()
  })

  it('expands collapsible per-pillar tuning to apply and reset threshold and timeout_ms', async () => {
    const baseStats = {
      runtime: {
        configured: true,
        model: 'd1-2b',
        supports_vision: true,
        decision_only: true,
        primitives: ['noul', 'choice', 'score'],
      },
      telemetry: {
        total_calls: 5,
        total_applied: 5,
        total_skipped: 0,
        total_errors: 0,
        avg_latency_ms: 80,
        by_pillar: {
          alert_triage: { calls: 5, applied: 5, skipped: 0, errors: 0, total_latency_ms: 400, avg_latency_ms: 80, action_counts: {} },
        },
        recent: [],
      },
      pillars_config: {
        alert_triage: { mode: 'auto', threshold: 0.75, timeout_ms: 5000 },
      },
    }
    vi.mocked(api.getBuiltinLlmStatus).mockResolvedValue({
      installed: true,
      model_id: 'sparkx2.6-1.7b',
      server_state: 'running',
      ctx: 16384,
      kv_cache: 'q8_0',
      decision: {
        model_id: 'd1-2b',
        name: 'LiquidAI d1-2B (2B Decision)',
        port: 29395,
        running: true,
        ctx: 8192,
      },
      downloaded_bytes: null,
      total_bytes: null,
    })
    vi.mocked(api.getSystemOneStats).mockResolvedValue(baseStats)
    vi.mocked(api.updateSystemOnePolicy).mockResolvedValue(baseStats)

    const { container } = render(
      <UnifiedLLMBackendsTab
        onCreateBackend={onCreateBackend}
        onUpdateBackend={onUpdateBackend}
        onDeleteBackend={onDeleteBackend}
        onTestBackend={onTestBackend}
      />,
    )

    fireEvent.click(await screen.findByRole('button', { name: /plugins:llm\.decisionCompanionLabel/ }))
    fireEvent.click(await screen.findByTestId('decision-tuning-toggle'))

    const threshInput = await screen.findByTestId('pillar-threshold-alert_triage')
    const timeoutInput = screen.getByTestId('pillar-timeout-alert_triage')
    fireEvent.change(threshInput, { target: { value: '0.6' } })
    fireEvent.change(timeoutInput, { target: { value: '2500' } })
    fireEvent.click(screen.getByTestId('pillar-apply-alert_triage'))

    await waitFor(() => {
      expect(api.updateSystemOnePolicy).toHaveBeenCalledWith({
        pillars: { alert_triage: { threshold: 0.6, timeout_ms: 2500 } },
      })
    })

    fireEvent.click(screen.getByTestId('pillar-reset-alert_triage'))
    await waitFor(() => {
      expect(api.updateSystemOnePolicy).toHaveBeenCalledWith({
        pillars: { alert_triage: { mode: 'default', threshold: 0, timeout_ms: 0 } },
      })
    })

    expect(container.querySelector('.text-info')).toBeNull()
    expect(container.querySelector('.bg-success-light')).toBeNull()
    expect(container.querySelector('.border-success')).toBeNull()
  })

  it('rounds f32 thresholds cleanly, focuses external instance in hybrid mode, and disables Test when detached', async () => {
    vi.mocked(api.getBuiltinLlmStatus).mockResolvedValue({
      installed: true,
      model_id: 'sparkx2.6-1.7b',
      server_state: 'running',
      ctx: 16384,
      kv_cache: 'q8_0',
      decision: {
        model_id: 'd1-2b',
        name: 'LiquidAI d1-2B (2B Decision)',
        port: 29395,
        running: true,
        ctx: 8192,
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
              id: 'ext-hybrid-1',
              name: 'LAN VLX Decision',
              backend_type: 'llamacpp',
              endpoint: 'http://10.0.0.9:29500',
              model: 'd1-2b',
              is_builtin: false,
              role: 'decision',
              api_key_configured: false,
              capabilities: {
                supports_streaming: false,
                supports_multimodal: true,
                supports_thinking: false,
                supports_tools: false,
                max_context: 8192,
                decision: {
                  decision_only: true,
                  supports_vision: true,
                  max_ctx: 8192,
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
    vi.mocked(api.getSystemOneStats).mockResolvedValue({
      runtime: {
        configured: true,
        active: true,
        model: 'd1-2b',
        supports_vision: true,
        decision_only: true,
        primitives: ['noul', 'choice', 'score'],
      },
      telemetry: {
        total_calls: 2,
        total_applied: 2,
        total_skipped: 0,
        total_errors: 0,
        avg_latency_ms: 45,
        by_pillar: {},
        recent: [],
      },
      pillars_config: {
        injection_guard: { mode: 'auto', threshold: 0.6499999761581421, timeout_ms: 2500 },
      },
      gateway: {
        global_enabled: true,
        runtime_detached: false,
        circuit_state: 'closed',
        consecutive_failures: 0,
        trip_count: 0,
        fast_rejected_total: 0,
        load_shed_total: 0,
        cache_hits: 0,
        cache_misses: 0,
        cache_entries: 0,
        fused_requests_total: 0,
        in_flight_total: 0,
        in_flight_p2: 0,
        calibration_profile: 'd1-2b-default',
      },
    })

    render(
      <UnifiedLLMBackendsTab
        onCreateBackend={onCreateBackend}
        onUpdateBackend={onUpdateBackend}
        onDeleteBackend={onDeleteBackend}
        onTestBackend={onTestBackend}
      />,
    )

    // Navigate into llamacpp detail view and open decision settings for the external instance
    fireEvent.click(await screen.findByText('common:llm.providers.llamacpp'))
    fireEvent.click(await screen.findByTestId('decision-settings-ext-hybrid-1'))

    expect(await screen.findByTestId('decision-external-card')).toBeTruthy()
    // Builtin-only actions must stay hidden when focusing an external instance
    expect(screen.queryByRole('button', { name: 'plugins:llm.decisionCompanionRestart' })).toBeNull()

    // Noisy f32 threshold renders cleanly as '0.65'
    fireEvent.click(await screen.findByTestId('decision-tuning-toggle'))
    const threshInput = (await screen.findByTestId('pillar-threshold-injection_guard')) as HTMLInputElement
    expect(threshInput.value).toBe('0.65')

    // Test button targets the external backend rather than builtin-decision-d1-2b
    fireEvent.click(screen.getByRole('button', { name: 'plugins:llm.decisionCompanionTestBtn' }))
    await waitFor(() => {
      expect(api.runLlmDecision).toHaveBeenCalledWith(
        expect.objectContaining({ backend_id: 'ext-hybrid-1' }),
      )
    })

    // Detaching runtime disables the Test button immediately
    vi.mocked(api.updateSystemOnePolicy).mockResolvedValue({
      runtime: {
        configured: true,
        active: false,
        model: 'd1-2b',
        supports_vision: true,
        decision_only: true,
        primitives: ['noul', 'choice', 'score'],
      },
      telemetry: {
        total_calls: 2,
        total_applied: 2,
        total_skipped: 0,
        total_errors: 0,
        avg_latency_ms: 45,
        by_pillar: {},
        recent: [],
      },
      pillars_config: {
        injection_guard: { mode: 'auto', threshold: 0.65, timeout_ms: 2500 },
      },
      gateway: {
        global_enabled: true,
        runtime_detached: true,
        circuit_state: 'closed',
        consecutive_failures: 0,
        trip_count: 0,
        fast_rejected_total: 0,
        load_shed_total: 0,
        cache_hits: 0,
        cache_misses: 0,
        cache_entries: 0,
        fused_requests_total: 0,
        in_flight_total: 0,
        in_flight_p2: 0,
        calibration_profile: 'd1-2b-default',
      },
    })
    fireEvent.click(
      screen.getByRole('button', { name: 'plugins:llm.decisionGatewayDetach' }),
    )
    await waitFor(() => {
      const testBtn = screen.getByRole('button', {
        name: 'plugins:llm.decisionCompanionTestBtn',
      }) as HTMLButtonElement
      expect(testBtn.disabled).toBe(true)
    })
  })

  it('marks vision_fastpath as requiring vision when the active decision model is text-only', async () => {
    vi.mocked(api.getSystemOneStats).mockResolvedValue({
      runtime: {
        configured: true,
        active: true,
        model: 'text-only-decider-2b',
        supports_vision: false,
        decision_only: true,
        primitives: ['noul', 'choice', 'score'],
      },
      telemetry: {
        total_calls: 1,
        total_applied: 1,
        total_skipped: 0,
        total_errors: 0,
        avg_latency_ms: 20,
        by_pillar: {},
        recent: [],
      },
      pillars_config: {
        vision_fastpath: { mode: 'auto', threshold: 0.35, timeout_ms: 10000 },
      },
      gateway: {
        global_enabled: true,
        runtime_detached: false,
        circuit_state: 'closed',
        consecutive_failures: 0,
        trip_count: 0,
        fast_rejected_total: 0,
        load_shed_total: 0,
        cache_hits: 0,
        cache_misses: 0,
        cache_entries: 0,
        fused_requests_total: 0,
        in_flight_total: 0,
        in_flight_p2: 0,
        calibration_profile: 'default',
      },
    })

    render(
      <DecisionCompanionDialog
        open
        onOpenChange={vi.fn()}
        builtinStatus={
          {
            running: true,
            decision: {
              installed: true,
              running: true,
              model_id: 'text-only-decider-2b',
              supports_vision: false,
            },
          } as unknown as Parameters<typeof DecisionCompanionDialog>[0]['builtinStatus']
        }
        invalidateAndSyncStore={vi.fn().mockResolvedValue(undefined)}
        onOpenWizardPicker={vi.fn()}
      />,
    )

    const badge = await screen.findByTestId('pillar-vision-unsupported-vision_fastpath')
    expect(badge.textContent).toBe('plugins:llm.pillarRequiresVision')
  })
})
