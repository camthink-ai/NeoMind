import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import {
  __resetExternalLinkStateForTests,
  installTauriExternalLinkHandler,
  openExternalUrl,
} from '../externalLink'

const mockInvoke = vi.fn()
const mockIsTauriEnv = vi.fn()

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}))

vi.mock('../api', () => ({
  isTauriEnv: () => mockIsTauriEnv(),
}))

describe('externalLink', () => {
  const originalOpen = window.open

  beforeEach(() => {
    vi.clearAllMocks()
    __resetExternalLinkStateForTests()
    window.open = vi.fn()
  })

  afterEach(() => {
    window.open = originalOpen
  })

  it('invokes native open_external_url in Tauri for http(s) URLs', async () => {
    mockIsTauriEnv.mockReturnValue(true)
    mockInvoke.mockResolvedValueOnce(undefined)

    const url = 'https://wiki.camthink.ai/docs/neomind/user-guide/ai-chat/#chat-from-telegram--feishu-im-bridges'
    await openExternalUrl(url)

    expect(mockInvoke).toHaveBeenCalledWith('open_external_url', { url })
    expect(window.open).not.toHaveBeenCalled()
  })

  it('falls back to plugin:shell|open when open_external_url fails', async () => {
    mockIsTauriEnv.mockReturnValue(true)
    mockInvoke
      .mockRejectedValueOnce(new Error('command not registered'))
      .mockResolvedValueOnce(undefined)

    await openExternalUrl('https://wiki.camthink.ai/docs/neomind')

    expect(mockInvoke).toHaveBeenNthCalledWith(1, 'open_external_url', {
      url: 'https://wiki.camthink.ai/docs/neomind',
    })
    expect(mockInvoke).toHaveBeenNthCalledWith(2, 'plugin:shell|open', {
      path: 'https://wiki.camthink.ai/docs/neomind',
    })
    expect(window.open).not.toHaveBeenCalled()
  })

  it('ignores non-http(s) URLs such as javascript:', async () => {
    mockIsTauriEnv.mockReturnValue(true)

    await openExternalUrl('javascript:alert(1)')

    expect(mockInvoke).not.toHaveBeenCalled()
    expect(window.open).not.toHaveBeenCalled()
  })

  it('dedupes rapid duplicate calls to openExternalUrl within 400ms', async () => {
    mockIsTauriEnv.mockReturnValue(true)
    mockInvoke.mockResolvedValue(undefined)

    const url = 'https://wiki.camthink.ai/docs/neomind/rapid'
    await openExternalUrl(url)
    await openExternalUrl(url)

    expect(mockInvoke).toHaveBeenCalledTimes(1)
  })

  it('intercepts clicks on external anchors in Tauri only once even if installed twice', async () => {
    mockIsTauriEnv.mockReturnValue(true)
    mockInvoke.mockResolvedValue(undefined)

    const cleanup1 = installTauriExternalLinkHandler()
    const cleanup2 = installTauriExternalLinkHandler()
    const anchor = document.createElement('a')
    anchor.href = 'https://wiki.camthink.ai/docs/neomind/user-guide/ai-chat/'
    anchor.target = '_blank'
    document.body.appendChild(anchor)

    const clickEvent = new MouseEvent('click', { bubbles: true, cancelable: true, button: 0 })
    const dispatchResult = anchor.dispatchEvent(clickEvent)

    expect(dispatchResult).toBe(false)
    await vi.waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledTimes(1)
    })
    expect(mockInvoke).toHaveBeenCalledWith('open_external_url', {
      url: 'https://wiki.camthink.ai/docs/neomind/user-guide/ai-chat/',
    })

    anchor.remove()
    cleanup1()
    cleanup2()
  })
})
