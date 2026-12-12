import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ApiError, fetchAPI, isApiError } from '../client'

const { notifyFromError, notifySuccess } = vi.hoisted(() => ({
  notifyFromError: vi.fn(),
  notifySuccess: vi.fn(),
}))
vi.mock('@/lib/notify', () => ({ notifyFromError, notifySuccess }))

const fetchMock = vi.fn<typeof fetch>()

function hangOnAbort() {
  return vi.fn<typeof fetch>((_input, init) => {
    return new Promise<Response>((_resolve, reject) => {
      const signal = init?.signal
      if (signal?.aborted) {
        reject(signal.reason ?? new DOMException('Aborted', 'AbortError'))
        return
      }
      signal?.addEventListener(
        'abort',
        () => reject(signal.reason ?? new DOMException('Aborted', 'AbortError')),
        { once: true },
      )
    })
  })
}

describe('fetchAPI — T29 timeouts, Retry-After, and ApiError', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    fetchMock.mockReset()
    notifyFromError.mockReset()
    vi.stubGlobal('fetch', fetchMock)
  })

  afterEach(() => {
    vi.unstubAllGlobals()
    vi.useRealTimers()
  })

  it('aborts hung GET requests after the 30s default read timeout', async () => {
    const hanging = hangOnAbort()
    vi.stubGlobal('fetch', hanging)

    const call = fetchAPI('/devices')
    const rejected = expect(call).rejects.toThrow()
    await vi.advanceTimersByTimeAsync(29_999)
    expect(hanging).toHaveBeenCalledTimes(1)
    await vi.advanceTimersByTimeAsync(2)
    await rejected
  })

  it('aborts hung POST requests after the 120s default write timeout', async () => {
    const hanging = hangOnAbort()
    vi.stubGlobal('fetch', hanging)

    let settled = false
    const call = fetchAPI('/devices', { method: 'POST' }).catch((e) => {
      settled = true
      throw e
    })
    const rejected = expect(call).rejects.toThrow()

    await vi.advanceTimersByTimeAsync(119_999)
    expect(settled).toBe(false)

    await vi.advanceTimersByTimeAsync(2)
    await rejected
    expect(settled).toBe(true)
  })

  it('disables the timeout when timeoutMs is 0 while still honoring caller signal', async () => {
    const hanging = hangOnAbort()
    vi.stubGlobal('fetch', hanging)

    const caller = new AbortController()
    let settled = false
    const call = fetchAPI('/builtin-llm/upload-model', {
      method: 'POST',
      timeoutMs: 0,
      signal: caller.signal,
    }).catch((e) => {
      settled = true
      throw e
    })
    const rejected = expect(call).rejects.toThrow()

    await vi.advanceTimersByTimeAsync(300_000)
    expect(settled).toBe(false)

    caller.abort(new DOMException('Cancelled', 'AbortError'))
    await rejected
    expect(settled).toBe(true)
  })

  it('honors numeric Retry-After on 429 and caps at 10s', async () => {
    vi.setSystemTime(new Date('2026-01-01T00:00:00Z'))
    fetchMock
      .mockResolvedValueOnce(
        new Response('slow down', {
          status: 429,
          headers: { 'Retry-After': '2' },
        }),
      )
      .mockResolvedValueOnce(
        new Response('way too fast', {
          status: 429,
          headers: { 'Retry-After': '60' },
        }),
      )
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ ok: true }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        }),
      )

    const call = fetchAPI<{ ok: boolean }>('/devices')

    // First Retry-After is 2s
    await vi.advanceTimersByTimeAsync(1_999)
    expect(fetchMock).toHaveBeenCalledTimes(1)
    await vi.advanceTimersByTimeAsync(1)
    expect(fetchMock).toHaveBeenCalledTimes(2)

    // Second Retry-After is 60s, capped at 10s
    await vi.advanceTimersByTimeAsync(9_999)
    expect(fetchMock).toHaveBeenCalledTimes(2)
    await vi.advanceTimersByTimeAsync(1)
    expect(fetchMock).toHaveBeenCalledTimes(3)

    await expect(call).resolves.toEqual({ ok: true })
  })

  it('honors HTTP-date Retry-After on 429', async () => {
    vi.setSystemTime(new Date('2026-01-01T00:00:00Z'))
    const retryDate = new Date('2026-01-01T00:00:04Z').toUTCString()
    fetchMock
      .mockResolvedValueOnce(
        new Response('slow down', {
          status: 429,
          headers: { 'Retry-After': retryDate },
        }),
      )
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ ok: true }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        }),
      )

    const call = fetchAPI<{ ok: boolean }>('/devices')
    await vi.advanceTimersByTimeAsync(3_999)
    expect(fetchMock).toHaveBeenCalledTimes(1)
    await vi.advanceTimersByTimeAsync(2)
    expect(fetchMock).toHaveBeenCalledTimes(2)
    await expect(call).resolves.toEqual({ ok: true })
  })

  it('throws typed ApiError with status, code, and hint across failure modes', async () => {
    fetchMock.mockResolvedValueOnce(
      new Response(
        JSON.stringify({ code: 'DEVICE_OFFLINE', message: 'Device is offline', hint: 'Check MQTT' }),
        { status: 400, headers: { 'Content-Type': 'application/json' } },
      ),
    )

    try {
      await fetchAPI('/devices/1/command', { method: 'POST' })
      expect.unreachable('should reject')
    } catch (err) {
      expect(err).toBeInstanceOf(ApiError)
      expect(isApiError(err)).toBe(true)
      if (isApiError(err)) {
        expect(err.status).toBe(400)
        expect(err.code).toBe('DEVICE_OFFLINE')
        expect(err.hint).toBe('Check MQTT')
        expect(err.message).toBe('DEVICE_OFFLINE: Device is offline\nCheck MQTT')
      }
    }

    fetchMock.mockResolvedValueOnce(
      new Response(
        JSON.stringify({ success: false, data: null, error: { code: 'NOT_FOUND', message: 'Missing' } }),
        { status: 200, headers: { 'Content-Type': 'application/json' } },
      ),
    )

    try {
      await fetchAPI('/sessions/missing', { method: 'POST' })
      expect.unreachable('should reject')
    } catch (err) {
      expect(isApiError(err)).toBe(true)
      if (isApiError(err)) {
        expect(err.status).toBe(200)
        expect(err.code).toBe('NOT_FOUND')
        expect(err.message).toBe('Missing')
      }
    }
  })
})
