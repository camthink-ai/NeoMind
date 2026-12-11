import { describe, it, expect, vi, beforeEach } from 'vitest'
import { render, screen, fireEvent, waitFor } from '@testing-library/react'
import { ImBridgesTab } from '../ImBridgesTab'

vi.mock('@/store', () => ({
  useStore: (selector: (s: { user: { role: string } }) => unknown) =>
    selector({ user: { role: 'admin' } }),
}))

vi.mock('@/hooks/use-confirm', () => ({
  confirm: vi.fn().mockResolvedValue(true),
}))

vi.mock('@/lib/notify', () => ({
  notifySuccess: vi.fn(),
  notifyError: vi.fn(),
}))

vi.mock('@/hooks/useErrorHandler', () => ({
  useErrorHandler: () => ({
    handleError: vi.fn(),
  }),
}))

vi.mock('@/lib/api', () => ({
  api: {
    listImBridges: vi.fn(),
    listImAllowlist: vi.fn(),
    listImSessions: vi.fn(),
    listImInvites: vi.fn(),
    resetImSession: vi.fn(),
    removeImAllowed: vi.fn(),
    deleteImBridge: vi.fn(),
    createImInvite: vi.fn(),
    revokeImInvite: vi.fn(),
    createImBridge: vi.fn(),
  },
}))

import { api } from '@/lib/api'

describe('ImBridgesTab', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    vi.mocked(api.listImBridges).mockResolvedValue({
      bridges: [
        {
          id: 'feishu',
          platform: 'feishu',
          status: 'running',
        },
      ],
    })
    vi.mocked(api.listImAllowlist).mockResolvedValue({
      allowlist: ['oc_chat_1', 'oc_chat_2'],
    })
    vi.mocked(api.listImSessions).mockResolvedValue({
      sessions: [
        {
          chat_id: 'oc_chat_1',
          bound_agent_id: 'agent-ops',
          neo_session_id: 'sess-1',
          last_active: 1700000100,
          created_at: 1700000000,
        },
      ],
    })
    vi.mocked(api.listImInvites).mockResolvedValue({
      invites: [
        {
          token: 'inv-tok-1',
          created_at: 1700000000,
          used: true,
          bound_chat_id: 'oc_chat_1',
          bound_at: 1700000050,
        },
      ],
    })
    vi.mocked(api.resetImSession).mockResolvedValue({
      chat_id: 'oc_chat_1',
      reset: true,
    })
  })

  it('renders a 2-column monochrome list with chat/session summary counts', async () => {
    const { container } = render(<ImBridgesTab />)

    await waitFor(() => {
      expect(api.listImBridges).toHaveBeenCalledTimes(1)
    })

    // 2-column balanced grid, matching h-11 footers, and monochrome icon containers
    const grid = container.querySelector('.sm\\:grid-cols-2')
    expect(grid).toBeTruthy()
    expect(container.querySelectorAll('.h-11').length).toBe(2)
    expect(container.querySelector('.bg-info-light')).toBeNull()
    expect(container.querySelector('.bg-success-light')).toBeNull()

    // Localized connected status & chat/session counts on configured Feishu card
    expect(await screen.findByText('settings:im.connected')).toBeTruthy()
    expect(screen.getByText('settings:im.chatsSummary')).toBeTruthy()
    // Unconfigured Telegram card keeps aligned footer CTA
    expect(screen.getByText('settings:im.notConfigured')).toBeTruthy()
    expect(screen.getByText('settings:im.configureAction')).toBeTruthy()
  })

  it('places Connected Chats & Sessions above Invites in detail view and supports reset + refresh', async () => {
    render(<ImBridgesTab />)

    const manageBtn = await screen.findByRole('button', { name: 'settings:im.manage' })
    fireEvent.click(manageBtn)

    const chatsHeading = await screen.findByText('settings:im.allowlist')
    const invitesHeading = screen.getByText('settings:im.invites')

    // Primary section (Connected Chats & Sessions) comes before Invites
    expect(
      Boolean(chatsHeading.compareDocumentPosition(invitesHeading) & Node.DOCUMENT_POSITION_FOLLOWING),
    ).toBe(true)

    // Detail actions for refresh + mobile-accessible delete bridge
    expect(screen.getByRole('button', { name: 'settings:im.refresh' })).toBeTruthy()
    expect(screen.getByRole('button', { name: 'settings:im.deleteBridge' })).toBeTruthy()

    // Active session metadata and reset action
    expect(screen.getByText('agent-ops')).toBeTruthy()
    expect(screen.getByText('settings:im.activeSession')).toBeTruthy()
    expect(screen.getByText('settings:im.noActiveSessionYet')).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: 'settings:im.resetSession' }))
    await waitFor(() => {
      expect(api.resetImSession).toHaveBeenCalledWith('feishu', 'oc_chat_1')
    })

    // Refresh reloads detail endpoints
    const beforeRefreshCalls = vi.mocked(api.listImSessions).mock.calls.length
    fireEvent.click(screen.getByRole('button', { name: 'settings:im.refresh' }))
    await waitFor(() => {
      expect(vi.mocked(api.listImSessions).mock.calls.length).toBeGreaterThan(beforeRefreshCalls)
    })
  })
})
