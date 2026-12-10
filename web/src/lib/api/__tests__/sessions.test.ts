import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { onUnauthorized } from '../client'
import { sessionsApi } from '../sessions'

const fetchMock = vi.fn<typeof fetch>()

describe('sessionsApi.downloadChatFile', () => {
  beforeEach(() => {
    fetchMock.mockReset()
    vi.stubGlobal('fetch', fetchMock)
  })

  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('throws clean HTTP status error on non-JSON 502 HTML responses instead of SyntaxError', async () => {
    fetchMock.mockResolvedValue(
      new Response('<html><body>502 Bad Gateway</body></html>', { status: 502 }),
    )

    await expect(sessionsApi.downloadChatFile('src/app.ts', 'app.ts')).rejects.toThrow(
      'Failed to download file (502)',
    )
  })

  it('invokes registered onUnauthorized callbacks on 401 responses', async () => {
    const unauthCb = vi.fn()
    const unsubscribe = onUnauthorized(unauthCb)
    fetchMock.mockResolvedValue(new Response('', { status: 401 }))

    try {
      await expect(sessionsApi.downloadChatFile('src/app.ts', 'app.ts')).rejects.toThrow(
        'Failed to download file (401)',
      )
      expect(unauthCb).toHaveBeenCalledTimes(1)
    } finally {
      unsubscribe()
    }
  })
})
