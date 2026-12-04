import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { fetchAPI, getInFlightApiRequestCount, waitForApiIdle } from '../client'

const { notifyFromError, notifySuccess } = vi.hoisted(() => ({
  notifyFromError: vi.fn(),
  notifySuccess: vi.fn(),
}))

vi.mock('@/lib/notify', () => ({ notifyFromError, notifySuccess }))

interface Deferred<T> {
  promise: Promise<T>
  resolve: (value: T) => void
  reject: (reason?: unknown) => void
}

function createDeferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

function okJson(body: unknown = { ok: true }) {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { 'Content-Type': 'application/json' },
  })
}

const fetchMock = vi.fn<typeof fetch>()

describe('fetchAPI in-flight tracking & waitForApiIdle', () => {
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

  it('tracks concurrent in-flight requests and returns to 0 on success and failure', async () => {
    const req1 = createDeferred<Response>()
    const req2 = createDeferred<Response>()
    const req3 = createDeferred<Response>()
    fetchMock
      .mockReturnValueOnce(req1.promise)
      .mockReturnValueOnce(req2.promise)
      .mockReturnValueOnce(req3.promise)

    expect(getInFlightApiRequestCount()).toBe(0)

    const p1 = fetchAPI('/devices', { skipRetry: true, skipErrorToast: true })
    const p2 = fetchAPI('/stats/system', { skipRetry: true, skipErrorToast: true })
    const p3 = fetchAPI('/telemetry', { skipRetry: true, skipErrorToast: true })

    expect(getInFlightApiRequestCount()).toBe(3)

    req1.resolve(okJson())
    await p1
    expect(getInFlightApiRequestCount()).toBe(2)

    req2.resolve(new Response('bad', { status: 400 }))
    await expect(p2).rejects.toThrow()
    expect(getInFlightApiRequestCount()).toBe(1)

    req3.reject(new Error('network down'))
    await expect(p3).rejects.toThrow('network down')
    expect(getInFlightApiRequestCount()).toBe(0)
  })

  it('resolves waitForApiIdle after quietMs when no requests are active', async () => {
    let settled = false
    const idlePromise = waitForApiIdle({ quietMs: 200, timeoutMs: 2000 }).then(() => {
      settled = true
    })

    await vi.advanceTimersByTimeAsync(199)
    expect(settled).toBe(false)

    await vi.advanceTimersByTimeAsync(1)
    await idlePromise
    expect(settled).toBe(true)
  })

  it('waits for chained requests that start during the quiet window', async () => {
    const first = createDeferred<Response>()
    const chained = createDeferred<Response>()
    fetchMock
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(chained.promise)

    const p1 = fetchAPI('/devices', { skipRetry: true })
    let idleDone = false
    const idlePromise = waitForApiIdle({ quietMs: 200, timeoutMs: 3000 }).then(() => {
      idleDone = true
    })

    // First request resolves, starting quiet window
    first.resolve(okJson())
    await p1
    await vi.advanceTimersByTimeAsync(100)
    expect(idleDone).toBe(false)

    // A widget kicks off a chained request before quietMs elapses
    const p2 = fetchAPI('/telemetry', { skipRetry: true })
    expect(getInFlightApiRequestCount()).toBe(1)

    // Advancing past the original 200ms mark should NOT resolve because p2 is in-flight
    await vi.advanceTimersByTimeAsync(150)
    expect(idleDone).toBe(false)

    // Once p2 finishes, waitForApiIdle waits a fresh 200ms quiet window
    chained.resolve(okJson())
    await p2
    await vi.advanceTimersByTimeAsync(199)
    expect(idleDone).toBe(false)

    await vi.advanceTimersByTimeAsync(1)
    await idlePromise
    expect(idleDone).toBe(true)
  })

  it('resolves waitForApiIdle at timeoutMs even if a request stalls', async () => {
    const stalled = createDeferred<Response>()
    fetchMock.mockReturnValueOnce(stalled.promise)

    const pending = fetchAPI('/slow-endpoint', { skipRetry: true })
    let idleDone = false
    const idlePromise = waitForApiIdle({ quietMs: 200, timeoutMs: 500 }).then(() => {
      idleDone = true
    })

    await vi.advanceTimersByTimeAsync(499)
    expect(idleDone).toBe(false)

    await vi.advanceTimersByTimeAsync(1)
    await idlePromise
    expect(idleDone).toBe(true)

    // Clean up deferred promise so counter returns to 0 before next test
    stalled.resolve(okJson())
    await pending
    expect(getInFlightApiRequestCount()).toBe(0)
  })
})
