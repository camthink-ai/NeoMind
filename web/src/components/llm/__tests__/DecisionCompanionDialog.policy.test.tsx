import { describe, it, expect, vi, beforeEach } from 'vitest'
import { render, screen, fireEvent, waitFor } from '@testing-library/react'
import { UnifiedLLMBackendsTab } from '../UnifiedLLMBackendsTab'
import { DecisionGatewaySection } from '../backends/DecisionGatewaySection'

// jsdom polyfills required by Radix Select
if (typeof Element !== 'undefined') {
  if (!Element.prototype.hasPointerCapture) Element.prototype.hasPointerCapture = () => false
  if (!Element.prototype.releasePointerCapture) Element.prototype.releasePointerCapture = () => {}
  if (!Element.prototype.scrollIntoView) Element.prototype.scrollIntoView = () => {}
}

vi.mock('@/store', () => ({
  useStore: Object.assign(
    (selector: (s: { user: { role: string } }) => unknown) => selector({ user: { role: 'admin' } }),
    { getState: () => ({ error: null, loadBackends: vi.fn() }) },
  ),
}))
vi.mock('@/hooks/useErrorHandler', () => ({ useErrorHandler: () => ({ handleError: vi.fn() }) }))
vi.mock('@/hooks/use-toast', () => ({ toast: vi.fn() }))
vi.mock('@/hooks/use-confirm', () => ({ confirm: vi.fn().mockResolvedValue(true) }))
vi.mock('@/components/llm/CloudAiAddDialog', () => ({ CloudAiAddDialog: () => null }))
vi.mock('@/components/llm/LocalLlmConfigDialog', () => ({ LocalLlmConfigDialog: () => null }))
vi.mock('@/components/llm/BuiltinModelWizard', () => ({ BuiltinModelWizard: () => null }))
vi.mock('@/components/llm/RuntimeUpgradeDialog', () => ({ RuntimeUpgradeDialog: () => null }))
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
      model: 'd1-2b',
      answers: { ok: { type: 'noul', noul: 0.95 } },
      latency_ms: 88,
    }),
    getSystemOneStats: vi.fn(),
    updateSystemOnePolicy: vi.fn(),
  },
}))

import { api, fetchAPI } from '@/lib/api'

const builtinWithDecision = {
  installed: true,
  model_id: 'sparkx2.6-1.7b',
  server_state: 'running' as const,
  ctx: 16384,
  kv_cache: 'q8_0' as const,
  decision: {
    model_id: 'd1-2b',
    name: 'LiquidAI d1-2B (2B Decision)',
    port: 29395,
    running: true,
    ctx: 8192,
  },
  downloaded_bytes: null,
  total_bytes: null,
}

const makeDecisionInstance = (id: string, name: string, endpoint: string) => ({
  id,
  name,
  backend_type: 'llamacpp',
  endpoint,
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
})

const makeStats = (overrides: Record<string, unknown> = {}) => ({
  runtime: {
    configured: true,
    active: true,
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
      alert_triage: {
        calls: 4,
        applied: 4,
        skipped: 0,
        errors: 0,
        total_latency_ms: 380,
        avg_latency_ms: 95,
        action_counts: {},
      },
    },
    recent: [],
  },
  pillars_config: {
    alert_triage: { mode: 'auto', threshold: 0.75, timeout_ms: 5000 },
    patrol_gate: { mode: 'auto', threshold: 0.25, timeout_ms: 5000 },
  },
  ...overrides,
})

describe('DecisionGatewaySection and DecisionCompanionDialog', () => {
  const onCreateBackend = vi.fn().mockResolvedValue('new-id')
  const onUpdateBackend = vi.fn().mockResolvedValue(true)
  const onDeleteBackend = vi.fn().mockResolvedValue(true)
  const onTestBackend = vi.fn().mockResolvedValue({ success: true, latency_ms: 42 })

  const renderTab = () =>
    render(
      <UnifiedLLMBackendsTab
        onCreateBackend={onCreateBackend}
        onUpdateBackend={onUpdateBackend}
        onDeleteBackend={onDeleteBackend}
        onTestBackend={onTestBackend}
      />,
    )

  beforeEach(() => {
    vi.clearAllMocks()
    vi.mocked(api.getBuiltinLlmStatus).mockResolvedValue(builtinWithDecision)
    vi.mocked(api.getSystemOneStats).mockResolvedValue(makeStats())
    vi.mocked(api.updateSystemOnePolicy).mockResolvedValue(makeStats())
    vi.mocked(fetchAPI).mockImplementation(async (path: string) => {
      if (path === '/llm-backends/types') {
        return {
          types: [
            {
              id: 'llamacpp',
              name: 'llama.cpp',
              description: 'Local llama.cpp',
              requires_api_key: false,
              supports_streaming: true,
              default_model: 'local',
              default_endpoint: 'http://localhost:8080',
            },
          ],
        }
      }
      if (path === '/llm-backends?include_decision=true') {
        return { backends: [], count: 0, active_id: null }
      }
      return {}
    })
  })

  it('renders global Switch, Radix Select, and gateway ops inside DecisionGatewaySection', async () => {
    const baseStats = makeStats({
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
    })
    vi.mocked(api.getSystemOneStats).mockResolvedValue(baseStats)
    vi.mocked(api.updateSystemOnePolicy).mockResolvedValue(baseStats)

    const { container } = render(<DecisionGatewaySection isAdmin />)
    const card = await screen.findByTestId('decision-telemetry-card')
    expect(card).toHaveTextContent('plugins:llm.decisionCompanionTelemetryTitle')
    expect(card).toHaveTextContent('plugins:llm.pillarAlertTriage')
    expect(card).toHaveTextContent('plugins:llm.pillarMemoryGate')
    expect(card.querySelector('select')).toBeNull()
    expect(screen.queryByTestId('pillar-mode-pre_turn_intent')).toBeNull()
    expect(screen.getByTestId('pillar-mode-patrol_gate')).toHaveTextContent(
      'plugins:llm.decisionModeAuto',
    )

    // Global Switch toggles global_enabled
    fireEvent.click(screen.getByTestId('decision-gateway-global-switch'))
    await waitFor(() => {
      expect(api.updateSystemOnePolicy).toHaveBeenCalledWith({ global_enabled: false })
    })

    // NeoMind Radix Select changes alert_triage mode to shadow
    fireEvent.click(screen.getByTestId('pillar-mode-alert_triage'))
    fireEvent.click(
      await screen.findByRole('option', { name: 'plugins:llm.decisionModeShadow' }),
    )
    await waitFor(() => {
      expect(api.updateSystemOnePolicy).toHaveBeenCalledWith({
        pillars: { alert_triage: { mode: 'shadow' } },
      })
    })

    // Gateway ops buttons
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

  it('expands collapsible per-pillar tuning and hides mutations for non-admin users', async () => {
    vi.mocked(api.getSystemOneStats).mockResolvedValue(
      makeStats({
        pillars_config: {
          alert_triage: { mode: 'auto', threshold: 0.75, timeout_ms: 5000 },
          injection_guard: { mode: 'auto', threshold: 0.6499999761581421, timeout_ms: 2500 },
        },
      }),
    )

    const { rerender } = render(<DecisionGatewaySection isAdmin />)
    fireEvent.click(await screen.findByTestId('decision-tuning-toggle'))

    const injInput = (await screen.findByTestId(
      'pillar-threshold-injection_guard',
    )) as HTMLInputElement
    expect(injInput.value).toBe('0.65')

    fireEvent.change(screen.getByTestId('pillar-threshold-alert_triage'), {
      target: { value: '0.6' },
    })
    fireEvent.change(screen.getByTestId('pillar-timeout-alert_triage'), {
      target: { value: '2500' },
    })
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

    rerender(<DecisionGatewaySection isAdmin={false} />)
    expect(screen.queryByTestId('decision-tuning-toggle')).toBeNull()
    expect(screen.queryByTestId('pillar-mode-alert_triage')).toBeNull()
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
          backends: [makeDecisionInstance('ext-decision-9', 'Remote d1-2B', 'http://10.0.0.5:29395')],
          count: 1,
          active_id: null,
        }
      }
      return baseFetch(path, ...args)
    })

    renderTab()
    fireEvent.click(
      await screen.findByRole('button', {
        name: /plugins:llm\.decisionCompanionLabel.*Remote d1-2B/,
      }),
    )
    expect(await screen.findByTestId('decision-external-card')).toBeTruthy()
    expect(screen.getByText('plugins:llm.decisionCompanionExternalBadge')).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: 'plugins:llm.decisionCompanionTestBtn' }))
    await waitFor(() => {
      expect(api.runLlmDecision).toHaveBeenCalledWith(
        expect.objectContaining({ backend_id: 'ext-decision-9' }),
      )
    })

    fireEvent.click(screen.getByRole('button', { name: /^(Cancel|common:cancel)$/i }))
    fireEvent.click(await screen.findByText('common:llm.providers.llamacpp'))
    fireEvent.click(await screen.findByTestId('decision-settings-ext-decision-9'))
    expect(await screen.findByTestId('decision-external-card')).toBeTruthy()
  })

  it('focuses external instance in hybrid mode and disables Test when detached', async () => {
    const baseFetch = vi.mocked(fetchAPI).getMockImplementation()!
    vi.mocked(fetchAPI).mockImplementation(async (path: string, ...args) => {
      if (path === '/llm-backends?include_decision=true') {
        return {
          backends: [makeDecisionInstance('ext-hybrid-1', 'LAN VLX Decision', 'http://10.0.0.9:29500')],
          count: 1,
          active_id: null,
        }
      }
      return baseFetch(path, ...args)
    })
    vi.mocked(api.getSystemOneStats).mockResolvedValue(
      makeStats({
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
      }),
    )

    renderTab()
    fireEvent.click(await screen.findByText('common:llm.providers.llamacpp'))
    fireEvent.click(await screen.findByTestId('decision-settings-ext-hybrid-1'))
    expect(await screen.findByTestId('decision-external-card')).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'plugins:llm.decisionCompanionRestart' })).toBeNull()
    expect(screen.queryByTestId('decision-telemetry-card')).toBeNull()

    await waitFor(() => {
      const testBtn = screen.getByRole('button', {
        name: 'plugins:llm.decisionCompanionTestBtn',
      }) as HTMLButtonElement
      expect(testBtn.disabled).toBe(true)
    })
  })

  it('ignores stale runLlmDecision responses after dialog closes', async () => {
    let resolveTest!: (v: { model: string; answers: Record<string, never>; latency_ms: number }) => void
    vi.mocked(api.runLlmDecision).mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveTest = resolve
        }),
    )

    renderTab()
    const chip = await screen.findByRole('button', { name: /plugins:llm\.decisionCompanionLabel/ })
    fireEvent.click(chip)
    fireEvent.click(await screen.findByRole('button', { name: 'plugins:llm.decisionCompanionTestBtn' }))
    fireEvent.click(screen.getByRole('button', { name: /^(Cancel|common:cancel)$/i }))

    fireEvent.click(chip)
    resolveTest({ model: 'd1-2b', answers: {}, latency_ms: 999 })
    await waitFor(() => {
      expect(screen.queryByText(/999/)).toBeNull()
    })
  })

  it('marks vision_fastpath as requiring vision when the active decision model is text-only', async () => {
    vi.mocked(api.getSystemOneStats).mockResolvedValue({
      runtime: {
        configured: true,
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

    render(<DecisionGatewaySection isAdmin hasDecisionBackend />)

    const badge = await screen.findByTestId('pillar-vision-unsupported-vision_fastpath')
    expect(badge.textContent).toBe('plugins:llm.pillarRequiresVision')
  })

  it('hides DecisionGatewaySection when no decision model is configured even with prior telemetry and overrides', async () => {
    vi.mocked(api.getSystemOneStats).mockResolvedValue({
      runtime: {
        configured: false,
        active: false,
        model: null,
        supports_vision: false,
        decision_only: false,
        primitives: [],
      },
      telemetry: {
        total_calls: 12,
        total_applied: 4,
        total_skipped: 8,
        total_errors: 0,
        avg_latency_ms: 95,
        by_pillar: {},
        recent: [],
      },
      pillars_config: {
        alert_triage: { mode: 'shadow', threshold: 0.75, timeout_ms: 5000 },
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
        pillars_override: { alert_triage: { mode: 'shadow' } },
      },
    })

    render(<DecisionGatewaySection isAdmin />)

    await waitFor(() => {
      expect(api.getSystemOneStats).toHaveBeenCalledTimes(1)
    })
    expect(screen.queryByTestId('decision-telemetry-card')).toBeNull()
  })
})
