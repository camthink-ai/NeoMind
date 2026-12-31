import { describe, it, expect, vi, beforeEach } from 'vitest'
import { act, fireEvent, render, renderHook, screen, waitFor } from '@testing-library/react'
import { UnifiedLLMBackendsTab } from '../UnifiedLLMBackendsTab'
import { DecisionGatewaySection } from '../backends/DecisionGatewaySection'
import { useBuiltinWizardState } from '../wizard/useBuiltinWizardState'

const mockLoadBackends = vi.fn().mockResolvedValue(undefined)
const mockToast = vi.fn()
const mockInvalidate = vi.fn()

vi.mock('@/store', () => ({
  useStore: Object.assign(
    (selector: (s: { user: { role: string } }) => unknown) => selector({ user: { role: 'admin' } }),
    { getState: () => ({ error: null, loadBackends: mockLoadBackends }) },
  ),
}))
vi.mock('@/hooks/useErrorHandler', () => ({ useErrorHandler: () => ({ handleError: vi.fn() }) }))
vi.mock('@/hooks/use-toast', () => ({ toast: (...args: unknown[]) => mockToast(...args) }))
vi.mock('@/hooks/use-confirm', () => ({ confirm: vi.fn().mockResolvedValue(true) }))
vi.mock('@/hooks/useEvents', () => ({ useEvents: () => ({ isConnected: false }) }))
vi.mock('@/lib/utils/async', () => ({
  fetchCache: { invalidate: (...args: unknown[]) => mockInvalidate(...args) },
}))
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
    getBuiltinModels: vi.fn(),
    downloadBuiltinLlm: vi.fn(),
    activateBuiltinLlm: vi.fn(),
    switchDecisionCompanion: vi.fn(),
    deleteBuiltinLlmModel: vi.fn(),
    getSystemOneStats: vi.fn(),
    updateSystemOnePolicy: vi.fn(),
  },
}))

import { api, fetchAPI } from '@/lib/api'

const unconfiguredStats = {
  runtime: {
    configured: false,
    active: false,
    model: null,
    supports_vision: false,
    decision_only: false,
    primitives: [],
  },
  telemetry: {
    total_calls: 4,
    total_applied: 2,
    total_skipped: 2,
    total_errors: 0,
    avg_latency_ms: 40,
    by_pillar: {},
    recent: [],
  },
  pillars_config: {
    alert_triage: { mode: 'auto', threshold: 0.75, timeout_ms: 5000 },
  },
  gateway: {
    global_enabled: true,
    runtime_detached: false,
    circuit_state: 'closed' as const,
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
}

describe('Decision companion post-delete lifecycle & status sync', () => {
  beforeEach(() => {
    vi.clearAllMocks()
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

  it('shows Inactive chip (not Not installed or first-run banner) when decision models remain on disk with decision=null', async () => {
    vi.mocked(api.getBuiltinLlmStatus).mockResolvedValue({
      installed: false,
      model_id: null,
      server_state: 'not_configured',
      decision: null,
      installed_decision_models: ['vllm-d3-lite'],
      downloaded_bytes: null,
      total_bytes: null,
    })

    render(
      <UnifiedLLMBackendsTab
        onCreateBackend={vi.fn()}
        onUpdateBackend={vi.fn()}
        onDeleteBackend={vi.fn()}
        onTestBackend={vi.fn()}
      />,
    )

    expect(await screen.findByText('plugins:llm.decisionCompanionDisabled')).toBeTruthy()
    expect(screen.queryByText('plugins:llm.decisionCompanionNotInstalled')).toBeNull()
    expect(screen.queryByText('plugins:llm.firstRunBannerTitle')).toBeNull()
  })

  it('syncs cache, parent callback, store, and surfaces errors in useBuiltinWizardState.deleteCompanionModel', async () => {
    vi.mocked(api.getBuiltinLlmStatus).mockResolvedValue({
      installed: true,
      model_id: 'sparkx2.6-1.7b',
      server_state: 'running',
      decision: null,
      installed_decision_models: [],
      downloaded_bytes: null,
      total_bytes: null,
    })
    vi.mocked(api.getBuiltinModels).mockResolvedValue({
      models: [],
      default_model_id: null,
      catalog_fallback: false,
    })
    vi.mocked(api.deleteBuiltinLlmModel).mockResolvedValueOnce({ deleted: true })

    const onActivated = vi.fn()
    const onModelsChanged = vi.fn()
    const { result, unmount } = renderHook(() =>
      useBuiltinWizardState({
        open: true,
        hasActiveBackend: true,
        isBuiltinActive: true,
        startInPicker: true,
        onActivated,
        onModelsChanged,
      }),
    )

    await waitFor(() => expect(result.current.modelsLoaded).toBe(true))

    await act(async () => {
      await result.current.deleteCompanionModel('d1-2b')
    })

    expect(api.deleteBuiltinLlmModel).toHaveBeenCalledWith('d1-2b')
    expect(mockInvalidate).toHaveBeenCalledWith('llmBackends')
    // Companion delete must refresh via onModelsChanged without firing main-model onActivated.
    expect(onModelsChanged).toHaveBeenCalledTimes(1)
    expect(onActivated).not.toHaveBeenCalled()
    expect(mockLoadBackends).toHaveBeenCalledTimes(1)

    vi.mocked(api.deleteBuiltinLlmModel).mockRejectedValueOnce(new Error('409 upgrade active'))
    await act(async () => {
      await result.current.deleteCompanionModel('d1-2b')
    })
    expect(mockToast).toHaveBeenCalledWith(
      expect.objectContaining({ title: '409 upgrade active', variant: 'destructive' }),
    )
    unmount()
  })

  it('companion-only install and companion install with existing main model never auto-activate chat or land on broken ready CTA', async () => {
    const decisionCatalog = [
      {
        id: 'd1-2b',
        name: 'd1-2B',
        file_name: 'd1-2b.gguf',
        size_bytes: 1_500_000_000,
        quant: 'Q4_K_M',
        default_ctx: 4096,
        min_ram_mb: 2048,
        memory_ok: true,
        recommended: true,
        vision: true,
        role: 'decision' as const,
        notes: 'Decision companion',
        installed: false,
        eligible: true,
      },
    ]
    // Main builtin model IS installed & running, while Cloud AI is active (hasActiveBackend=false simulates indicator worst case).
    vi.mocked(api.getBuiltinModels).mockResolvedValue({
      models: decisionCatalog,
      default_model_id: null,
      catalog_fallback: false,
    })
    vi.mocked(api.downloadBuiltinLlm).mockResolvedValue({
      started: true,
      already_running: false,
      already_installed: false,
    })
    vi.mocked(api.getBuiltinLlmStatus)
      .mockResolvedValueOnce({
        installed: true,
        model_id: 'sparkx2.6-1.7b',
        server_state: 'running',
        decision: null,
        installed_decision_models: [],
        downloaded_bytes: null,
        total_bytes: null,
      })
      .mockResolvedValue({
        installed: true,
        model_id: 'sparkx2.6-1.7b',
        server_state: 'running',
        decision: {
          model_id: 'd1-2b',
          name: 'd1-2B',
          running: true,
          port: 29395,
        },
        installed_decision_models: ['d1-2b'],
        downloaded_bytes: 100,
        total_bytes: 100,
      })

    const onActivated = vi.fn()
    const onModelsChanged = vi.fn()
    const { result, unmount } = renderHook(() =>
      useBuiltinWizardState({
        open: true,
        hasActiveBackend: false,
        isBuiltinActive: false,
        startInPicker: true,
        onActivated,
        onModelsChanged,
      }),
    )

    await waitFor(() => expect(result.current.modelsLoaded).toBe(true))
    await act(async () => {
      await result.current.handleStartDownload('d1-2b')
    })

    // Trigger next status poll resolution
    await waitFor(() => expect(result.current.phase).toBe('idle'), { timeout: 4000 })
    expect(api.activateBuiltinLlm).not.toHaveBeenCalled()
    expect(onActivated).not.toHaveBeenCalled()
    expect(onModelsChanged).toHaveBeenCalled()
    unmount()
  })

  it('retries the exact failed decision switch instead of restarting main engine', async () => {
    vi.mocked(api.getBuiltinLlmStatus).mockResolvedValue({
      installed: false,
      model_id: null,
      server_state: 'not_configured',
      decision: null,
      installed_decision_models: ['d1-2b'],
      downloaded_bytes: null,
      total_bytes: null,
    })
    vi.mocked(api.getBuiltinModels).mockResolvedValue({
      models: [],
      default_model_id: null,
      catalog_fallback: false,
    })
    vi.mocked(api.switchDecisionCompanion)
      .mockRejectedValueOnce(new Error('decision spawn failed'))
      .mockResolvedValueOnce({ restarted: true, already_running: false })

    const { result, unmount } = renderHook(() =>
      useBuiltinWizardState({
        open: true,
        hasActiveBackend: false,
        isBuiltinActive: false,
        startInPicker: true,
      }),
    )

    await waitFor(() => expect(result.current.modelsLoaded).toBe(true))
    await act(async () => {
      await result.current.switchDecisionCompanion('d1-2b')
    })
    expect(result.current.phase).toBe('error')

    await act(async () => {
      result.current.handleRetry()
    })
    await waitFor(() => expect(api.switchDecisionCompanion).toHaveBeenCalledTimes(2))
    expect(api.switchDecisionCompanion).toHaveBeenLastCalledWith('d1-2b')
    expect(result.current.phase).toBe('idle')
    unmount()
  })

  it('renders Detached badge and disables pillar controls when runtime_detached is true, and disables vision_fastpath when supports_vision is false', async () => {
    vi.mocked(api.getSystemOneStats).mockResolvedValueOnce({
      ...unconfiguredStats,
      runtime: {
        configured: true,
        active: false,
        model: 'd1-2b-text',
        supports_vision: false,
        decision_only: true,
        primitives: ['noul', 'choice'],
      },
      pillars_config: {
        alert_triage: { mode: 'auto', threshold: 0.75, timeout_ms: 5000 },
        vision_fastpath: { mode: 'auto', threshold: 0.55, timeout_ms: 5000 },
      },
      gateway: {
        ...unconfiguredStats.gateway,
        global_enabled: true,
        runtime_detached: true,
      },
    })

    const { unmount } = render(<DecisionGatewaySection isAdmin />)
    expect(await screen.findByTestId('decision-gateway-detached-badge')).toBeTruthy()
    expect(screen.getByTestId('pillar-mode-alert_triage').hasAttribute('data-disabled')).toBe(true)
    expect(screen.getByTestId('pillar-mode-vision_fastpath').hasAttribute('data-disabled')).toBe(
      true,
    )
    expect(screen.getByTestId('pillar-vision-unsupported-vision_fastpath')).toBeTruthy()
    unmount()

    // Attached text-only model: alert_triage is enabled, but vision_fastpath stays disabled.
    vi.mocked(api.getSystemOneStats).mockResolvedValueOnce({
      ...unconfiguredStats,
      runtime: {
        configured: true,
        active: true,
        model: 'd1-2b-text',
        supports_vision: false,
        decision_only: true,
        primitives: ['noul', 'choice'],
      },
      pillars_config: {
        alert_triage: { mode: 'auto', threshold: 0.75, timeout_ms: 5000 },
        vision_fastpath: { mode: 'auto', threshold: 0.55, timeout_ms: 5000 },
      },
      gateway: {
        ...unconfiguredStats.gateway,
        global_enabled: true,
        runtime_detached: false,
      },
    })

    render(<DecisionGatewaySection isAdmin />)
    await screen.findByTestId('decision-telemetry-card')
    expect(screen.getByTestId('pillar-mode-alert_triage').hasAttribute('data-disabled')).toBe(false)
    expect(screen.getByTestId('pillar-mode-vision_fastpath').hasAttribute('data-disabled')).toBe(
      true,
    )
    expect(screen.getByTestId('pillar-vision-unsupported-vision_fastpath')).toBeTruthy()
  })

  it('re-fetches DecisionGatewaySection on window focus and hides after external deletion, and never renders an ON switch when runtime is unconfigured', async () => {
    vi.mocked(api.getSystemOneStats)
      .mockResolvedValueOnce({
        ...unconfiguredStats,
        runtime: { ...unconfiguredStats.runtime, configured: true, active: true, model: 'd1-2b' },
      })
      .mockResolvedValueOnce(unconfiguredStats)

    const { unmount } = render(<DecisionGatewaySection isAdmin />)
    expect(await screen.findByTestId('decision-telemetry-card')).toBeTruthy()

    // External CLI/tab deletion -> returning focus re-fetches and hides section
    fireEvent(window, new Event('focus'))
    await waitFor(() => {
      expect(screen.queryByTestId('decision-telemetry-card')).toBeNull()
    })
    unmount()

    // Even if hasDecisionBackend is explicitly passed while runtime.configured is false,
    // never show an interactive ON Switch.
    vi.mocked(api.getSystemOneStats).mockResolvedValueOnce(unconfiguredStats)
    render(<DecisionGatewaySection isAdmin hasDecisionBackend />)
    expect(await screen.findByTestId('decision-telemetry-card')).toBeTruthy()
    expect(screen.queryByTestId('decision-gateway-global-switch')).toBeNull()
    expect(screen.getByText('plugins:llm.decisionCompanionNotInstalled')).toBeTruthy()
  })
})
