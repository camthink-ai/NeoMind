import { describe, it, expect, beforeAll, beforeEach, vi } from 'vitest'
import { render, screen, waitFor } from '@testing-library/react'
import { MemoryRouter, useNavigate } from 'react-router-dom'
import { useEffect } from 'react'
import { PanelChatView } from '../PanelChatView'
import { pickPageAssistant, profileFingerprint, writeStoredPanelSession } from '../pageAssistant'

const mockGetSessionHistory = vi.fn()
const mockGetPendingStream = vi.fn()
const mockListSkills = vi.fn()
const mockGetBuiltinLlmStatus = vi.fn()
const mockCreateSession = vi.fn()

const mockExtensionPages = [
  {
    extension_id: 'vision-hub',
    type: 'VisionConsolePage',
    title: '视觉中心',
    title_i18n: { zh: '视觉中心', en: 'Vision Hub' },
    description: '边缘视觉中心',
    description_i18n: { zh: '边缘视觉中心', en: 'Edge Vision Hub' },
    route: '/vision/console',
    nav_section: 'main',
    nav_label: '视觉控制台',
    nav_label_i18n: { zh: '视觉控制台', en: 'Vision Hub' },
    icon: 'focus',
    bundle_url: '/api/extensions/vision-hub/assets/frontend/vision-hub-frontend.umd.cjs',
    export_name: 'VisionConsole',
    global_name: 'VisionHubFrontend',
  },
]

vi.mock('@/hooks/useExtensionPages', () => ({
  useExtensionPages: () => ({
    loading: false,
    pages: mockExtensionPages,
    refresh: vi.fn(),
  }),
  resolveLocalizedText: (fallback: string, map?: Record<string, string> | null, lang?: string) => {
    if (!map || !lang) return fallback
    const key = lang.toLowerCase().split(/[-_]/)[0]
    return map[lang.toLowerCase()] || map[key] || fallback
  },
  getExtensionPageTitle: (p: { title: string; title_i18n?: Record<string, string> | null }, lang?: string) =>
    (lang && p.title_i18n?.[lang.toLowerCase().split(/[-_]/)[0]]) || p.title,
  getExtensionPageLabel: (p: { nav_label: string | null; nav_label_i18n?: Record<string, string> | null; title: string }, lang?: string) =>
    (lang && p.nav_label_i18n?.[lang.toLowerCase().split(/[-_]/)[0]]) || p.nav_label || p.title,
  getExtensionPageDescription: (p: { description: string; description_i18n?: Record<string, string> | null }, lang?: string) =>
    (lang && p.description_i18n?.[lang.toLowerCase().split(/[-_]/)[0]]) || p.description,
}))

vi.mock('@/lib/api', () => ({
  api: {
    getSessionHistory: (...args: unknown[]) => mockGetSessionHistory(...args),
    getPendingStream: (...args: unknown[]) => mockGetPendingStream(...args),
    listSkills: (...args: unknown[]) => mockListSkills(...args),
    getBuiltinLlmStatus: (...args: unknown[]) => mockGetBuiltinLlmStatus(...args),
    createSession: (...args: unknown[]) => mockCreateSession(...args),
  },
}))

vi.mock('@/lib/websocket', () => ({
  ws: {
    setActiveBackend: vi.fn(),
    setSessionId: vi.fn(),
    stopTask: vi.fn(),
    onStateChange: () => () => {},
    onConnection: () => () => {},
  },
}))

vi.mock('@/hooks/useChatStream', () => ({
  useChatStream: () => ({
    isStreaming: false,
    hasReceivedEvent: false,
    isStreamingRef: { current: false },
    streamingMessageId: null,
    streamingContent: '',
    streamingThinking: '',
    streamingToolCalls: [],
    pendingAuthorizeConfirms: [],
    pendingBulkDeleteConfirm: null,
    roundContents: {},
    streamingRoundThinking: '',
    currentRound: 0,
    isAutoContinuing: false,
    activeBackgroundTasks: [],
    deferredBackgroundTaskIds: [],
    bgAutoWakeSuppressed: false,
    beginTurn: vi.fn(),
    hardReset: vi.fn(),
    restore: vi.fn(),
    restoreIfBehind: vi.fn(),
    dismissAuthorizeConfirm: vi.fn(),
    dismissBulkDeleteConfirm: vi.fn(),
    stopBackgroundTask: vi.fn(),
    syncBackgroundTasks: vi.fn(),
    clearDeferredBackgroundTasks: vi.fn(),
  }),
}))

vi.mock('@/store', () => {
  const state = {
    llmBackends: [{ id: 'b1', name: 'Local', backend_type: 'ollama', capabilities: {} }],
    llmBackendLoading: false,
    loadBackends: vi.fn(),
    activeBackendId: 'b1',
    activateBackend: vi.fn(),
    pendingChatAttachment: null,
    consumePendingChatAttachment: vi.fn(),
    user: { id: 'u1', role: 'admin' },
    dashboards: [
      { id: 'dash-1', name: 'Ops Board', components: [] },
      { id: 'dash-2', name: 'Line B', components: [] },
    ],
  }
  const useStore = (selector?: (s: typeof state) => unknown) =>
    selector ? selector(state) : state
  useStore.getState = () => state
  return { useStore }
})

vi.mock('@/store/selectors', () => ({
  selectLlmBackendState: (s: { llmBackends: unknown[]; llmBackendLoading: boolean }) => ({
    llmBackends: s.llmBackends,
    llmBackendLoading: s.llmBackendLoading,
  }),
  selectChatActions: (s: { loadBackends: () => void }) => ({ loadBackends: s.loadBackends }),
}))

vi.mock('../ChatMessages', () => ({
  ChatMessages: ({ messages }: { messages: Array<{ id: string; content: string }> }) => (
    <div data-testid="panel-chat-messages">
      {messages.map((m) => (
        <div key={m.id}>{m.content}</div>
      ))}
    </div>
  ),
}))

vi.mock('../ChatComposer', () => ({
  ChatComposer: () => <div data-testid="panel-chat-composer" />,
}))

vi.mock('@/components/llm/BuiltinModelWizard', () => ({
  BuiltinModelWizard: () => null,
}))

vi.mock('../AuthorizeConfirmBar', () => ({
  AuthorizeConfirmBar: () => null,
}))

vi.mock('../BulkDeleteConfirmCard', () => ({
  BulkDeleteConfirmCard: () => null,
}))

vi.mock('../ChatScrollPill', () => ({
  ChatScrollPill: () => null,
}))

beforeAll(() => {
  if (typeof HTMLElement !== 'undefined') {
    HTMLElement.prototype.scrollIntoView = vi.fn()
  }
})

beforeEach(() => {
  localStorage.clear()
  mockGetSessionHistory.mockReset()
  mockGetPendingStream.mockReset().mockResolvedValue({ hasPending: false })
  mockListSkills.mockReset().mockResolvedValue({ skills: [] })
  mockGetBuiltinLlmStatus.mockReset().mockResolvedValue({ companion: { running: false } })
})

function TestHarness({ to }: { to?: string }) {
  const navigate = useNavigate()
  useEffect(() => {
    if (to) navigate(to, { replace: true })
  }, [to, navigate])
  return <PanelChatView onClose={vi.fn()} onStreamingChange={vi.fn()} />
}

describe('PanelChatView dashboard route session continuity', () => {
  it('keeps the active floating chat session across /visual-dashboard/:id -> /visual-dashboard -> /visual-dashboard/:other and switches on /devices', async () => {
    const dashAssistant = pickPageAssistant('/visual-dashboard/dash-1', 'en')
    const fp = profileFingerprint(dashAssistant)
    writeStoredPanelSession('visual-dashboard', 'sess-dash-123', fp)

    mockGetSessionHistory.mockImplementation(async (sid: string) => {
      if (sid === 'sess-dash-123') {
        return {
          messages: [
            { id: 'u1', role: 'user', content: 'Delete all dashboards', timestamp: 1000 },
            { id: 'a1', role: 'assistant', content: 'All dashboards have been deleted.', timestamp: 1001 },
          ],
        }
      }
      return { messages: [] }
    })

    const { rerender } = render(
      <MemoryRouter initialEntries={['/visual-dashboard/dash-1']}>
        <TestHarness />
      </MemoryRouter>
    )

    await waitFor(() => {
      expect(screen.getByText('Delete all dashboards')).toBeInTheDocument()
      expect(screen.getByText('All dashboards have been deleted.')).toBeInTheDocument()
    })
    expect(mockGetSessionHistory).toHaveBeenCalledTimes(1)

    // Simulate redirect to /visual-dashboard after deleting all dashboards
    rerender(
      <MemoryRouter initialEntries={['/visual-dashboard/dash-1']}>
        <TestHarness to="/visual-dashboard" />
      </MemoryRouter>
    )

    // Session messages stay intact and history is NOT reloaded/reset
    expect(screen.getByText('Delete all dashboards')).toBeInTheDocument()
    expect(screen.getByText('All dashboards have been deleted.')).toBeInTheDocument()
    expect(mockGetSessionHistory).toHaveBeenCalledTimes(1)

    // Simulate creating/opening another dashboard
    rerender(
      <MemoryRouter initialEntries={['/visual-dashboard/dash-1']}>
        <TestHarness to="/visual-dashboard/dash-2" />
      </MemoryRouter>
    )

    expect(screen.getByText('Delete all dashboards')).toBeInTheDocument()
    expect(mockGetSessionHistory).toHaveBeenCalledTimes(1)

    // Cross-domain navigation to /devices switches to the devices bucket
    rerender(
      <MemoryRouter initialEntries={['/visual-dashboard/dash-1']}>
        <TestHarness to="/devices" />
      </MemoryRouter>
    )

    await waitFor(() => {
      expect(screen.queryByText('Delete all dashboards')).not.toBeInTheDocument()
    })
  })

  it('syncPanelHistoryPreservingKeys refuses stale Phase 1 overwrite of Phase 1+2', async () => {
    const { syncPanelHistoryPreservingKeys } = await import('../panel/panelMessageHelpers')
    const prevMergedState = [
      { id: 'u1', role: 'user' as const, content: 'run', timestamp: 1000 },
      {
        id: 'local-a1',
        role: 'assistant' as const,
        content: 'Phase 1',
        tool_calls: [{ id: 'tc1', name: 'shell', arguments: {}, result: { background: true }, round: 1 }],
        generationMs: 500,
        timestamp: 1001,
      },
      {
        id: 'local-a2',
        role: 'assistant' as const,
        content: 'Phase 2 final',
        tool_calls: [{ id: 'bg_t1', name: 'task', arguments: { action: 'status', task_id: 't1' }, result: { exit_code: 0 }, round: 1 }],
        generationMs: 700,
        timestamp: 1002,
      },
    ]
    const stalePhase1History = prevMergedState.slice(0, 2)
    const result = syncPanelHistoryPreservingKeys(prevMergedState, stalePhase1History)
    expect(result).toHaveLength(2)
    expect(result[1].content).toBe('Phase 2 final')
    expect(result[1].tool_calls).toHaveLength(2)
  })

  it('recognizes /vision/console as ext:vision-hub, displays context label, and pins the extension skill', async () => {
    const extAssistant = pickPageAssistant('/vision/console', 'zh', mockExtensionPages)
    expect(extAssistant?.key).toBe('ext:vision-hub')
    mockListSkills.mockResolvedValue({
      skills: [
        {
          id: 'vision-hub',
          name: 'Vision Hub Edge Inference',
          category: 'extension',
          origin: 'extension',
          source_extension_id: 'vision-hub',
          priority: 70,
          token_budget: 1000,
          keywords: ['vision-hub'],
          body_length: 500,
        },
      ],
    })

    render(
      <MemoryRouter initialEntries={['/vision/console']}>
        <TestHarness />
      </MemoryRouter>
    )

    await waitFor(() => {
      expect(mockListSkills).toHaveBeenCalledTimes(1)
    })
    // i18n language in test env defaults to 'en' (or 'zh') — accept localized context title
    expect(screen.getByTitle(/Vision Hub|视觉中心/)).toBeInTheDocument()
  })
})
