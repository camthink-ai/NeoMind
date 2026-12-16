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

vi.mock('@/lib/api', () => ({
  api: {
    getSessionHistory: (...args: unknown[]) => mockGetSessionHistory(...args),
    getPendingStream: (...args: unknown[]) => mockGetPendingStream(...args),
    listSkills: (...args: unknown[]) => mockListSkills(...args),
    getBuiltinLlmStatus: (...args: unknown[]) => mockGetBuiltinLlmStatus(...args),
    createSession: vi.fn(),
  },
}))

vi.mock('@/lib/websocket', () => ({
  ws: {
    setActiveBackend: vi.fn(),
    setSessionId: vi.fn(),
    stopTask: vi.fn(),
    onStateChange: () => () => {},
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
    beginTurn: vi.fn(),
    hardReset: vi.fn(),
    restore: vi.fn(),
    restoreIfBehind: vi.fn(),
    dismissAuthorizeConfirm: vi.fn(),
    dismissBulkDeleteConfirm: vi.fn(),
    stopBackgroundTask: vi.fn(),
    syncBackgroundTasks: vi.fn(),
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
})
