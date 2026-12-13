import { describe, it, expect, vi, beforeEach, beforeAll } from 'vitest'
import { render, screen, fireEvent, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import type { MessageChannel } from '@/types'

beforeAll(() => {
  if (typeof globalThis.IntersectionObserver === 'undefined') {
    globalThis.IntersectionObserver = class {
      observe = vi.fn()
      unobserve = vi.fn()
      disconnect = vi.fn()
    } as unknown as typeof IntersectionObserver
  }
  if (typeof globalThis.ResizeObserver === 'undefined') {
    globalThis.ResizeObserver = class {
      observe = vi.fn()
      unobserve = vi.fn()
      disconnect = vi.fn()
    } as unknown as typeof ResizeObserver
  }
})

// Swap Radix Select for a native <select> so jsdom tests can switch options deterministically.
vi.mock('@/components/ui/select', async () => {
  const React = await import('react')
  return {
    Select: ({ value, onValueChange, children }: {
      value?: string
      onValueChange?: (v: string) => void
      children: React.ReactNode
    }) => (
      <select
        data-testid="native-select"
        value={value ?? ''}
        onChange={(e) => onValueChange?.(e.target.value)}
      >
        {children}
      </select>
    ),
    SelectTrigger: ({ children }: { children?: React.ReactNode }) => <>{children}</>,
    SelectValue: () => null,
    SelectContent: ({ children }: { children?: React.ReactNode }) => <>{children}</>,
    SelectItem: ({ value, children }: { value: string; children?: React.ReactNode }) => (
      <option value={value}>{children}</option>
    ),
  }
})

vi.mock('@/components/ui/dropdown-menu', () => ({
  DropdownMenu: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
  DropdownMenuTrigger: ({ children }: { children: React.ReactNode }) => <>{children}</>,
  DropdownMenuContent: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
  DropdownMenuItem: ({ children, onClick, disabled }: {
    children: React.ReactNode
    onClick?: (e: React.MouseEvent<HTMLButtonElement>) => void
    disabled?: boolean
  }) => (
    <button type="button" onClick={onClick} disabled={disabled}>
      {children}
    </button>
  ),
}))

const mockToast = vi.fn()
vi.mock('@/hooks/use-toast', () => ({
  useToast: () => ({ toast: mockToast }),
}))

const mockIsMobile = vi.fn(() => false)
vi.mock('@/hooks/useMobile', () => ({
  useIsMobile: () => mockIsMobile(),
  useSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
}))

vi.mock('@/hooks/useDataVersion', () => ({
  useDataVersion: () => 0,
}))

vi.mock('@/hooks/useLiveMessageRefresh', () => ({
  useLiveMessageRefresh: vi.fn(),
}))

import { api } from '@/lib/api'
import { ChannelEditorDialog } from '@/components/messages/ChannelEditorDialog'
import { CreateMessageDialog } from '@/components/messages/CreateMessageDialog'
import MessagesPage from '@/pages/messages'

describe('Messages P0/P1 fixes', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    mockIsMobile.mockReturnValue(false)
    vi.spyOn(api, 'getMessages').mockResolvedValue({ messages: [], total: 0 } as never)
    vi.spyOn(api, 'listMessageChannels').mockResolvedValue({
      channels: [],
      count: 0,
      stats: { total: 0, enabled: 0, disabled: 0, by_type: {} },
    } as never)
    vi.spyOn(api, 'getMessageChain').mockRejectedValue(new Error('not found'))
  })

  describe('ChannelEditorDialog webhook auth handling', () => {
    it('clears Authorization header when switching webhook auth from bearer to none', async () => {
      const updateSpy = vi.spyOn(api, 'updateMessageChannel').mockResolvedValue({
        message: 'updated',
        message_zh: '已更新',
        channel: {} as never,
      })

      const editingChannel: MessageChannel = {
        name: 'my-webhook',
        channel_type: 'webhook',
        enabled: true,
        config: {
          url: 'https://example.com/hook',
          headers: {
            Authorization: 'Bearer secret-token',
            'X-Custom-Trace': 'trace-1',
          },
          timeout_secs: 30,
        },
      }

      render(
        <ChannelEditorDialog
          open
          onOpenChange={vi.fn()}
          editingChannel={editingChannel}
          onSaved={vi.fn()}
        />,
      )

      const authSelect = screen.getByTestId('native-select') as HTMLSelectElement
      expect(authSelect.value).toBe('bearer')

      fireEvent.change(authSelect, { target: { value: 'none' } })
      fireEvent.click(screen.getByRole('button', { name: 'common:save' }))

      await waitFor(() => {
        expect(updateSpy).toHaveBeenCalledTimes(1)
      })

      const [channelName, payload] = updateSpy.mock.calls[0]
      expect(channelName).toBe('my-webhook')
      expect(payload.headers).toEqual({ 'X-Custom-Trace': 'trace-1' })
      expect((payload.headers as Record<string, unknown>).Authorization).toBeUndefined()
      expect(Object.keys(payload).some((k) => k.startsWith('_'))).toBe(false)
    })

    it('sends empty headers object when bearer auth without extra headers is switched to none', async () => {
      const updateSpy = vi.spyOn(api, 'updateMessageChannel').mockResolvedValue({
        message: 'updated',
        message_zh: '已更新',
        channel: {} as never,
      })

      const editingChannel: MessageChannel = {
        name: 'bearer-only',
        channel_type: 'webhook',
        enabled: true,
        config: {
          url: 'https://example.com/hook',
          headers: {
            Authorization: 'Bearer secret-token',
          },
        },
      }

      render(
        <ChannelEditorDialog
          open
          onOpenChange={vi.fn()}
          editingChannel={editingChannel}
          onSaved={vi.fn()}
        />,
      )

      const authSelect = screen.getByTestId('native-select') as HTMLSelectElement
      fireEvent.change(authSelect, { target: { value: 'none' } })
      fireEvent.click(screen.getByRole('button', { name: 'common:save' }))

      await waitFor(() => {
        expect(updateSpy).toHaveBeenCalledTimes(1)
      })
      expect(updateSpy.mock.calls[0][1].headers).toEqual({})
    })

    it('detects existing API key header on edit and removes it when switched to none', async () => {
      const updateSpy = vi.spyOn(api, 'updateMessageChannel').mockResolvedValue({
        message: 'updated',
        message_zh: '已更新',
        channel: {} as never,
      })

      const editingChannel: MessageChannel = {
        name: 'api-key-hook',
        channel_type: 'webhook',
        enabled: true,
        config: {
          url: 'https://example.com/hook',
          headers: {
            'X-API-Key': 'key-123',
          },
        },
      }

      render(
        <ChannelEditorDialog
          open
          onOpenChange={vi.fn()}
          editingChannel={editingChannel}
          onSaved={vi.fn()}
        />,
      )

      const authSelect = screen.getByTestId('native-select') as HTMLSelectElement
      expect(authSelect.value).toBe('apikey')

      fireEvent.change(authSelect, { target: { value: 'none' } })
      fireEvent.click(screen.getByRole('button', { name: 'common:save' }))

      await waitFor(() => {
        expect(updateSpy).toHaveBeenCalledTimes(1)
      })
      expect(updateSpy.mock.calls[0][1].headers).toEqual({})
    })
  })

  describe('CreateMessageDialog state lifecycle', () => {
    it('resets form inputs after closing and reopening', () => {
      const onCreate = vi.fn().mockResolvedValue(undefined)
      const { rerender } = render(
        <CreateMessageDialog open onOpenChange={vi.fn()} onCreate={onCreate} />,
      )

      const titleInput = screen.getByPlaceholderText('messages.formTitle.placeholder') as HTMLInputElement
      const bodyInput = screen.getByPlaceholderText('messages.content.placeholder') as HTMLTextAreaElement

      fireEvent.change(titleInput, { target: { value: 'Unsaved Title' } })
      fireEvent.change(bodyInput, { target: { value: 'Unsaved Body' } })
      expect(titleInput.value).toBe('Unsaved Title')
      expect(bodyInput.value).toBe('Unsaved Body')

      rerender(<CreateMessageDialog open={false} onOpenChange={vi.fn()} onCreate={onCreate} />)
      rerender(<CreateMessageDialog open onOpenChange={vi.fn()} onCreate={onCreate} />)

      expect((screen.getByPlaceholderText('messages.formTitle.placeholder') as HTMLInputElement).value).toBe('')
      expect((screen.getByPlaceholderText('messages.content.placeholder') as HTMLTextAreaElement).value).toBe('')
    })

    it('keeps form inputs and stays open when onCreate rejects', async () => {
      const onOpenChange = vi.fn()
      const onCreate = vi.fn().mockRejectedValue(new Error('Create failed'))

      render(
        <CreateMessageDialog open onOpenChange={onOpenChange} onCreate={onCreate} />,
      )

      const titleInput = screen.getByPlaceholderText('messages.formTitle.placeholder') as HTMLInputElement
      const bodyInput = screen.getByPlaceholderText('messages.content.placeholder') as HTMLTextAreaElement

      fireEvent.change(titleInput, { target: { value: 'Alert Title' } })
      fireEvent.change(bodyInput, { target: { value: 'Alert Body' } })

      fireEvent.click(screen.getByRole('button', { name: 'common:create' }))

      await waitFor(() => {
        expect(onCreate).toHaveBeenCalledTimes(1)
      })

      expect(onOpenChange).not.toHaveBeenCalledWith(false)
      expect(titleInput.value).toBe('Alert Title')
      expect(bodyInput.value).toBe('Alert Body')
    })
  })

  describe('MessagesPage channel fixes', () => {
    it('empty-state Add Channel opens ChannelEditorDialog instead of CreateMessageDialog', async () => {
      render(
        <MemoryRouter initialEntries={['/messages/channels']}>
          <MessagesPage />
        </MemoryRouter>,
      )

      await waitFor(() => {
        expect(api.listMessageChannels).toHaveBeenCalled()
      })

      const addButtons = screen.getAllByRole('button', { name: 'messages.channels.create' })
      // Click the empty-state CTA button (last one rendered inside the empty state)
      fireEvent.click(addButtons[addButtons.length - 1])

      expect(screen.getByText('messages.channels.createChannel')).toBeInTheDocument()
      expect(screen.queryByText('messages.createTitle')).not.toBeInTheDocument()
    })

    it('clicking desktop channel Test button does not open the View Channel dialog', async () => {
      const channel: MessageChannel = {
        name: 'ops-webhook',
        channel_type: 'webhook',
        enabled: true,
        config: { url: 'https://example.com/hook' },
      }
      vi.spyOn(api, 'listMessageChannels').mockResolvedValue({
        channels: [channel],
        count: 1,
        stats: { total: 1, enabled: 1, disabled: 0, by_type: { webhook: 1 } },
      } as never)
      const testSpy = vi.spyOn(api, 'testMessageChannel').mockResolvedValue({
        success: true,
        message: 'OK',
        message_zh: '成功',
        duration_ms: 12,
      })

      render(
        <MemoryRouter initialEntries={['/messages/channels']}>
          <MessagesPage />
        </MemoryRouter>,
      )

      const testButtons = await screen.findAllByRole('button', { name: 'messages.channels.test' })
      fireEvent.click(testButtons[0])

      await waitFor(() => {
        expect(testSpy).toHaveBeenCalledWith('ops-webhook')
      })

      expect(screen.queryByText('Channel Details')).not.toBeInTheDocument()
    })

    it('disables Filter save button and surfaces error when getChannelFilter fails', async () => {
      const channel: MessageChannel = {
        name: 'ops-webhook',
        channel_type: 'webhook',
        enabled: true,
        config: { url: 'https://example.com/hook' },
      }
      vi.spyOn(api, 'listMessageChannels').mockResolvedValue({
        channels: [channel],
        count: 1,
        stats: { total: 1, enabled: 1, disabled: 0, by_type: { webhook: 1 } },
      } as never)
      vi.spyOn(api, 'getChannelFilter').mockRejectedValue(new Error('Filter backend unavailable'))
      const updateFilterSpy = vi.spyOn(api, 'updateChannelFilter').mockResolvedValue({} as never)

      render(
        <MemoryRouter initialEntries={['/messages/channels']}>
          <MessagesPage />
        </MemoryRouter>,
      )

      await screen.findAllByText('ops-webhook')

      const configureItems = await screen.findAllByRole('button', { name: 'messages.channels.configureFilter' })
      fireEvent.click(configureItems[0])

      await waitFor(() => {
        expect(screen.getByText('Filter backend unavailable')).toBeInTheDocument()
      })

      const saveButton = screen.getByRole('button', { name: 'save' })
      expect(saveButton).toBeDisabled()
      fireEvent.click(saveButton)
      expect(updateFilterSpy).not.toHaveBeenCalled()
    })

    it('masks sensitive config fields in View Channel dialog and uses i18n labels', async () => {
      const channel: MessageChannel = {
        name: 'tg-channel',
        channel_type: 'telegram',
        enabled: true,
        config: {
          bot_token: '123456:ABCDEF_SECRET_TOKEN',
          chat_id: '-100999888',
          url: 'https://alice:s3cr3t@example.com/webhook/long-secret-path-token?api_key=mysecretkey123&env=prod',
          webhook_url: 'https://api.telegram.org/bot123456789:ABCDEFabcdef/sendMessage',
          headers: {
            Authorization: 'Bearer super-secret-bearer',
            'X-Trace': 'trace-ok',
          },
        },
      }
      vi.spyOn(api, 'listMessageChannels').mockResolvedValue({
        channels: [channel],
        count: 1,
        stats: { total: 1, enabled: 1, disabled: 0, by_type: { telegram: 1 } },
      } as never)

      render(
        <MemoryRouter initialEntries={['/messages/channels']}>
          <MessagesPage />
        </MemoryRouter>,
      )

      const channelNameCells = await screen.findAllByText('tg-channel')
      fireEvent.click(channelNameCells[0])

      expect(await screen.findByText('messages.channels.channelDetails')).toBeInTheDocument()
      expect(screen.getByText('messages.channels.botToken')).toBeInTheDocument()
      expect(screen.getByText('messages.channels.chatId')).toBeInTheDocument()
      expect(screen.queryByText(/ABCDEF_SECRET_TOKEN/)).not.toBeInTheDocument()
      expect(screen.queryByText(/super-secret-bearer/)).not.toBeInTheDocument()
      expect(screen.queryByText(/mysecretkey123/)).not.toBeInTheDocument()
      expect(screen.queryByText(/alice/)).not.toBeInTheDocument()
      expect(screen.queryByText(/s3cr3t/)).not.toBeInTheDocument()
      expect(screen.queryByText(/long-secret-path-token/)).not.toBeInTheDocument()
      expect(screen.queryByText(/123456789:ABCDEFabcdef/)).not.toBeInTheDocument()
      expect(screen.getByText(/env=prod/)).toBeInTheDocument()
      expect(screen.getByText(/trace-ok/)).toBeInTheDocument()
    })
  })
})
