/** HTTP client: base-URL resolution, auth token plumbing, fetchAPI. Split from api.ts 2026-09. */

// Polyfill for AbortSignal.timeout (for older WebKit/Safari)
if (typeof AbortSignal !== 'undefined' && !AbortSignal.timeout) {
  AbortSignal.timeout = function (ms: number): AbortSignal {
    const controller = new AbortController()
    setTimeout(() => controller.abort(new DOMException('TimeoutError', 'TimeoutError')), ms)
    return controller.signal
  }
}

import { notifyFromError, notifySuccess } from '../notify'
import { tokenManager as unifiedTokenManager } from '../auth'
import { setApiKey as _setApiKey, clearApiKey as _clearApiKey, getApiKey as _getApiKey, resetToDefault as _resetToDefault, buildWsUrl as _buildWsUrl } from '../urls'
import i18n from '../../i18n/config'

export function isTauriEnv(): boolean {
  return typeof window !== 'undefined' && '__TAURI__' in window
}

// Dynamic URL management — imported from urls.ts (re-exported for convenience)
export const setApiKey = _setApiKey
export const clearApiKey = _clearApiKey
export const getApiKey = _getApiKey
export const resetToDefault = _resetToDefault
export const buildWsUrl = _buildWsUrl

/**
 * Normalize any caller-supplied base to exactly one canonical form:
 * `<origin>/api` (no trailing slash).
 *
 * The /api-suffix convention has bitten three independent callers (this
 * frontend — CLAUDE.md gotcha #9 — the in-process Rust CLI, which
 * double-prefixed into /api/api/... and 404'd, and the eval harness).
 * Normalizing HERE means every source below — dynamic override, env var,
 * Tauri default, relative path — yields the same contract: paths passed to
 * fetch are suffix-free (e.g. `/settings/retention`).
 */
function normalizeApiBase(base: string): string {
  let b = base.trim().replace(/\/+$/, '')
  if (!b.endsWith('/api')) {
    b += '/api'
  }
  return b
}

/**
 * Get API base URL based on environment.
 * Supports runtime switching via setApiBase().
 */
export function getApiBase(): string {
  // Dynamic override takes priority (set by InstanceSlice)
  const dynamicBase = _dynamicApiBase
  if (dynamicBase) return normalizeApiBase(dynamicBase)

  // Check for explicit environment variable
  const envApiBase = import.meta.env.VITE_API_BASE_URL
  if (envApiBase) return normalizeApiBase(envApiBase)

  // Tauri desktop: direct connection
  if (isTauriEnv()) return 'http://localhost:9375/api'

  // Web (dev/prod): use relative path
  return '/api'
}

/** Get server origin URL based on environment */
export function getServerOrigin(): string {
  const base = getApiBase()
  try {
    const url = new URL(base)
    return url.origin
  } catch {
    if (typeof window !== 'undefined') return window.location.origin
    return 'http://localhost:9375'
  }
}

// Internal state for dynamic URL override
let _dynamicApiBase = ''

/** Set dynamic API base (used by InstanceSlice for instance switching) */
export function setApiBase(url: string): void {
  _dynamicApiBase = url
}

// ============================================================================
// Bridge for in-page dynamic components (marketplace bundles)
// ============================================================================

/**
 * Marketplace/extension component bundles evaluate in-page and build their
 * own absolute URLs from relative `/api/...` references (e.g. image srcs).
 * They cannot import this module, so expose a live getter on `window`: the
 * getter reads the CURRENT api base on every call, so it follows instance
 * switching (`setApiBase`) — the pre-bridge bundles hardcoded
 * `http://localhost:9375` in Tauri mode and broke every image whenever the
 * desktop app connected to a remote/cloud instance.
 */
if (typeof window !== 'undefined') {
  const w = window as typeof window & { __neomind?: { getServerOrigin: () => string } }
  w.__neomind = {
    getServerOrigin: () => getServerOrigin(),
  }
}

// ============================================================================
// 401 Handling Callback Registry
// ============================================================================

type UnauthorizedCallback = () => void
const unauthorizedCallbacks: Set<UnauthorizedCallback> = new Set()

export function onUnauthorized(callback: UnauthorizedCallback) {
  unauthorizedCallbacks.add(callback)
  return () => unauthorizedCallbacks.delete(callback)
}

// Trigger all registered callbacks when 401 is encountered
export function triggerUnauthorizedCallbacks() {
  unauthorizedCallbacks.forEach(cb => {
    try {
      cb()
    } catch (error) {
      console.error('Error in unauthorized callback:', error)
    }
  })
}

// Throttle 401 toasts: when a session expires, multiple concurrent API calls
// return 401 almost simultaneously. Only show one "Unauthorized" toast per window.
let lastUnauthorizedToastTime = 0
function shouldShowUnauthorizedToast(): boolean {
  const now = Date.now()
  if (now - lastUnauthorizedToastTime < 3000) {
    return false
  }
  lastUnauthorizedToastTime = now
  return true
}

// ============================================================================
// Re-export Token Manager from auth module
// ============================================================================

/**
 * Token Manager - unified authentication token management.
 * @deprecated Use `import { tokenManager } from '@/lib/auth'` instead.
 * This export is maintained for backward compatibility.
 */
export const tokenManager = unifiedTokenManager

// ============================================================================
// In-flight API request tracking (used by headless snapshot readiness gate)
// ============================================================================

let inFlightApiRequests = 0
const apiActivityListeners = new Set<() => void>()

function notifyApiActivityListeners() {
  for (const listener of apiActivityListeners) {
    try {
      listener()
    } catch (error) {
      console.error('Error in API activity listener:', error)
    }
  }
}

export function getInFlightApiRequestCount(): number {
  return inFlightApiRequests
}

/**
 * Resolves once there are no in-flight `fetchAPI` requests continuously for
 * `quietMs`, or after `timeoutMs` elapses (whichever comes first).
 */
export function waitForApiIdle(options: { quietMs?: number; timeoutMs?: number } = {}): Promise<void> {
  const quietMs = Math.max(0, options.quietMs ?? 200)
  const timeoutMs = Math.max(0, options.timeoutMs ?? 5000)

  return new Promise((resolve) => {
    let settled = false
    let quietTimer: ReturnType<typeof setTimeout> | null = null
    let maxTimer: ReturnType<typeof setTimeout> | null = null

    const finish = () => {
      if (settled) return
      settled = true
      if (quietTimer !== null) clearTimeout(quietTimer)
      if (maxTimer !== null) clearTimeout(maxTimer)
      apiActivityListeners.delete(evaluate)
      resolve()
    }

    const evaluate = () => {
      if (settled) return
      if (inFlightApiRequests > 0) {
        if (quietTimer !== null) {
          clearTimeout(quietTimer)
          quietTimer = null
        }
        return
      }
      if (quietTimer === null) {
        quietTimer = setTimeout(finish, quietMs)
      }
    }

    maxTimer = setTimeout(finish, timeoutMs)
    apiActivityListeners.add(evaluate)
    evaluate()
  })
}

async function trackInFlightRequest<T>(fn: () => Promise<T>): Promise<T> {
  inFlightApiRequests += 1
  notifyApiActivityListeners()
  try {
    return await fn()
  } finally {
    inFlightApiRequests = Math.max(0, inFlightApiRequests - 1)
    notifyApiActivityListeners()
  }
}

// ============================================================================
// Enhanced Fetch with Auth
// ============================================================================

export class ApiError extends Error {
  readonly status: number
  readonly code?: string
  readonly hint?: string

  constructor(
    message: string,
    status: number,
    options?: { code?: string; hint?: string },
  ) {
    super(message)
    this.name = 'ApiError'
    this.status = status
    this.code = options?.code
    this.hint = options?.hint
  }
}

export function isApiError(err: unknown): err is ApiError {
  return err instanceof ApiError
}

export function getApiErrorStatus(err: unknown): number | undefined {
  if (err instanceof ApiError) return err.status
  if (typeof err === 'object' && err !== null && 'status' in err) {
    const s = (err as { status?: unknown }).status
    return typeof s === 'number' ? s : undefined
  }
  return undefined
}

export function getApiErrorCode(err: unknown): string | undefined {
  if (err instanceof ApiError) return err.code
  if (typeof err === 'object' && err !== null) {
    const obj = err as { code?: unknown; error?: { code?: unknown } }
    if (typeof obj.code === 'string') return obj.code
    if (typeof obj.error?.code === 'string') return obj.error.code
  }
  return undefined
}

const DEFAULT_READ_TIMEOUT_MS = 30_000
const DEFAULT_WRITE_TIMEOUT_MS = 120_000
const MAX_RETRY_AFTER_MS = 10_000

function parseRetryAfterMs(headerValue: string | null): number | null {
  if (!headerValue) return null
  const trimmed = headerValue.trim()
  if (!trimmed) return null
  const seconds = Number(trimmed)
  if (Number.isFinite(seconds) && seconds >= 0) {
    return Math.min(Math.round(seconds * 1000), MAX_RETRY_AFTER_MS)
  }
  const targetMs = Date.parse(trimmed)
  if (!Number.isNaN(targetMs)) {
    return Math.min(Math.max(0, targetMs - Date.now()), MAX_RETRY_AFTER_MS)
  }
  return null
}

async function fetchWithTimeout(
  url: string,
  init: RequestInit,
  callerSignal: AbortSignal | undefined,
  timeoutMs: number,
): Promise<Response> {
  if (timeoutMs <= 0) {
    return fetch(url, { ...init, signal: callerSignal })
  }

  const timeoutController = new AbortController()
  const timer = setTimeout(
    () => timeoutController.abort(new DOMException('Request timeout', 'TimeoutError')),
    timeoutMs,
  )

  let signal: AbortSignal = timeoutController.signal
  let cleanupFallback: (() => void) | undefined

  if (callerSignal) {
    const abortSignalWithAny = AbortSignal as unknown as {
      any?: (signals: AbortSignal[]) => AbortSignal
    }
    if (typeof abortSignalWithAny.any === 'function') {
      signal = abortSignalWithAny.any([callerSignal, timeoutController.signal])
    } else {
      const merged = new AbortController()
      const onCallerAbort = () => merged.abort(callerSignal.reason)
      const onTimeoutAbort = () => merged.abort(timeoutController.signal.reason)
      if (callerSignal.aborted) {
        merged.abort(callerSignal.reason)
      } else {
        callerSignal.addEventListener('abort', onCallerAbort, { once: true })
        timeoutController.signal.addEventListener('abort', onTimeoutAbort, { once: true })
        cleanupFallback = () => {
          callerSignal.removeEventListener('abort', onCallerAbort)
          timeoutController.signal.removeEventListener('abort', onTimeoutAbort)
        }
      }
      signal = merged.signal
    }
  }

  try {
    return await fetch(url, { ...init, signal })
  } finally {
    clearTimeout(timer)
    cleanupFallback?.()
  }
}

export interface FetchOptions extends RequestInit {
  skipAuth?: boolean
  skipGlobalError?: boolean
  skipErrorToast?: boolean  // Skip automatic error toast notification
  /** Skip gateway-style retries (429/502/503/504). Use for app-level 503s like BindIncomplete. */
  skipRetry?: boolean
  /**
   * Allow gateway-style retries (429/502/503/504) for a write (POST/PUT/PATCH/DELETE).
   * Off by default: a gateway timeout can arrive after the server already ran
   * the request, and sending it again would create a second object or dispatch
   * a device command twice. Enable only for endpoints the server makes idempotent.
   */
  retryWrite?: boolean
  /** Override request timeout in ms (defaults: 30s read, 120s write; pass 0 to disable). */
  timeoutMs?: number
  successMessage?: string   // Auto-show success toast with this message
  signal?: AbortSignal      // For timeout/cancellation support
}

export function fetchAPI<T>(
  path: string,
  options: FetchOptions = {}
): Promise<T> {
  return trackInFlightRequest(() => executeFetchAPI<T>(path, options))
}

async function executeFetchAPI<T>(
  path: string,
  options: FetchOptions = {}
): Promise<T> {
  const {
    skipAuth = false,
    skipGlobalError = false,
    skipErrorToast = false,
    skipRetry = false,
    retryWrite = false,
    timeoutMs,
    successMessage,
    signal,
    ...fetchOptions
  } = options

  // FormData bodies must NOT get a JSON content-type — the browser needs to
  // set multipart/form-data with its own boundary (GGUF upload broke
  // otherwise).
  const isFormData =
    typeof FormData !== 'undefined' && fetchOptions.body instanceof FormData
  const headers: Record<string, string> = {
    ...(isFormData ? {} : { 'Content-Type': 'application/json' }),
    ...(fetchOptions.headers as Record<string, string> || {}),
  }

  // Add JWT token authentication
  if (!skipAuth) {
    const token = tokenManager.getToken()
    if (token) {
      headers['Authorization'] = `Bearer ${token}`
    }
    // Also add API key if set (for remote instance auth)
    const apiKey = getApiKey()
    if (apiKey) {
      headers['X-API-Key'] = apiKey
    }
  }

  // Ensure headers is not undefined for headers as Record<string, string>
  const finalHeaders = headers as Record<string, string>

  // Auto-retry gateway errors (502/503/504) and rate limiting (429) — for reads
  // only. A write may already have run by the time a gateway times out, so
  // sending it again would create a second object or dispatch a device command
  // twice. Writes opt in per endpoint with `retryWrite`.
  const MAX_RETRIES = 3
  const RETRY_DELAYS = [500, 1500, 3000] // Progressive backoff
  const RETRYABLE_STATUS = [429, 502, 503, 504]
  const method = (fetchOptions.method ?? 'GET').toUpperCase()
  const isRead = method === 'GET' || method === 'HEAD'
  const mayRetry = !skipRetry && (isRead || retryWrite)
  const resolvedTimeoutMs = timeoutMs ?? (isRead ? DEFAULT_READ_TIMEOUT_MS : DEFAULT_WRITE_TIMEOUT_MS)
  const requestUrl = `${getApiBase()}${path}`
  const requestInit: RequestInit = {
    ...fetchOptions,
    headers: finalHeaders,
  }

  let response = await fetchWithTimeout(requestUrl, requestInit, signal, resolvedTimeoutMs)

  if (mayRetry && RETRYABLE_STATUS.includes(response.status) && !signal?.aborted) {
    for (let i = 0; i < MAX_RETRIES; i++) {
      if (signal?.aborted) break
      const retryAfter = response.status === 429
        ? parseRetryAfterMs(response.headers?.get?.('Retry-After') ?? null)
        : null
      const delay = retryAfter ?? (response.status === 429 ? RETRY_DELAYS[i] * 2 : RETRY_DELAYS[i])
      await new Promise(r => setTimeout(r, delay))
      if (signal?.aborted) break
      response = await fetchWithTimeout(requestUrl, requestInit, signal, resolvedTimeoutMs)
      if (response.ok || !RETRYABLE_STATUS.includes(response.status)) break
    }
  }

  // Parse error response to extract meaningful message + structured metadata
  const parseErrorDetails = async (
    resp: Response,
  ): Promise<{ message: string; code?: string; hint?: string }> => {
    try {
      const text = await resp.text()
      if (!text) return { message: `API Error: ${resp.status}` }

      const json = JSON.parse(text) as Record<string, unknown>

      // Format: { code: "...", message: "...", hint?: "..." } - Unified ErrorResponse
      if (typeof json.message === 'string' && json.message) {
        const code = typeof json.code === 'string' ? json.code : undefined
        const hint = typeof json.hint === 'string' && json.hint ? json.hint : undefined
        const hintSuffix = hint ? `\n${hint}` : ''
        // If there's a code, include it for context but show the message
        const message = code && code !== 'INTERNAL_ERROR'
          ? `${code}: ${json.message}${hintSuffix}`
          : `${json.message}${hintSuffix}`
        return { message, code, hint }
      }

      // Handle different error response formats (legacy)
      if (json.error) {
        // Format: { error: { code: "...", message: "..." } }
        if (typeof json.error === 'object' && json.error !== null) {
          const errObj = json.error as Record<string, unknown>
          if (typeof errObj.message === 'string' && errObj.message) {
            return {
              message: errObj.message,
              code: typeof errObj.code === 'string' ? errObj.code : undefined,
              hint: typeof errObj.hint === 'string' ? errObj.hint : undefined,
            }
          }
        }
        // Format: { error: "Error message" }
        if (typeof json.error === 'string') {
          return { message: json.error }
        }
      }

      // Format: { detail: "..." }
      if (typeof json.detail === 'string') {
        return { message: json.detail }
      }

      return { message: text }
    } catch {
      return { message: `API Error: ${resp.status}` }
    }
  }

  // Handle 401 Unauthorized - trigger callbacks and throw ApiError
  if (response.status === 401) {
    if (!skipGlobalError) {
      triggerUnauthorizedCallbacks()
    }
    const { message, code, hint } = await parseErrorDetails(response)
    if (!skipErrorToast && shouldShowUnauthorizedToast()) {
      notifyFromError(message, 'Unauthorized')
    }
    throw new ApiError(message, 401, { code, hint })
  }

  // Handle other errors
  if (!response.ok) {
    // A write that got a gateway error was not retried, and the gateway has no
    // usable answer: the server may have run the request before timing out.
    // Say the outcome is unknown instead of "failed", so nobody sends it again
    // assuming nothing happened.
    // 503 is a common gateway blip (upstream overloaded / restarting) — same
    // "may already have run" ambiguity as 502/504 for writes.
    const outcomeUnknown =
      !isRead && (response.status === 502 || response.status === 503 || response.status === 504)
    const details = outcomeUnknown
      ? { message: i18n.t('common:outcomeUnknown') }
      : await parseErrorDetails(response)
    if (!skipErrorToast) {
      notifyFromError(details.message)
    }
    throw new ApiError(details.message, response.status, {
      code: details.code,
      hint: details.hint,
    })
  }

  // Parse JSON response
  const json = await response.json()

  // Auto-unwrap ApiResponse structure if present
  // Backend returns: { success: boolean, data: T, error: null, meta: {...} }
  if (json && typeof json === 'object' && 'success' in json && 'data' in json) {
    if (json.success === true && json.data !== null) {
      // Show success toast if message provided
      if (successMessage) {
        notifySuccess(successMessage)
      }
      return json.data as T
    }
    if (json.success === false && json.error) {
      const errObj = typeof json.error === 'object' && json.error !== null
        ? (json.error as Record<string, unknown>)
        : null
      const errorMsg = errObj
        ? String(errObj.message || errObj.code || 'API Error')
        : String(json.error)
      if (!skipErrorToast) {
        notifyFromError(errorMsg)
      }
      throw new ApiError(errorMsg, response.status, {
        code: errObj && typeof errObj.code === 'string' ? errObj.code : undefined,
        hint: errObj && typeof errObj.hint === 'string' ? errObj.hint : undefined,
      })
    }
  }

  // Show success toast for non-wrapped responses if message provided
  if (successMessage && (fetchOptions.method === 'POST' || fetchOptions.method === 'PUT' || fetchOptions.method === 'DELETE')) {
    notifySuccess(successMessage)
  }

  // Return as-is if not an ApiResponse wrapper
  return json as T
}

