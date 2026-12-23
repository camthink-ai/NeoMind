/**
 * Hook for loading extension-contributed pages (contribution points).
 *
 * Extensions may declare standalone pages (or global overlays with
 * `nav_section === "overlay"`) in their manifest (`frontend.pages`).
 */

import { useEffect, useState, useCallback } from 'react'
import { getApiBase } from '@/lib/api'

export interface ExtensionPage {
  extension_id: string
  type: string
  title: string
  title_i18n?: Record<string, string> | null
  description: string
  description_i18n?: Record<string, string> | null
  /** Route path inside the main app, e.g. "/devices/wifi-onboarding" */
  route: string
  /** Nav placement: "main" appends at the end, a section id (e.g. "devices")
   *  inserts after that item, "overlay" mounts globally via ExtensionOverlayHost;
   *  null = route only, no nav entry */
  nav_section: string | null
  nav_label: string | null
  nav_label_i18n?: Record<string, string> | null
  /** Lucide icon name (e.g. "wifi", "mic", "audio-lines"); unknown maps to Puzzle */
  icon: string | null
  bundle_url: string
  export_name: string
  global_name: string | null
}

/**
 * Resolve a localized string from an optional language map (`{ en, zh, ... }`).
 * Matches exact case-insensitive tag first (e.g. "zh-cn"), then primary subtag ("zh").
 */
export function resolveLocalizedText(
  fallback: string,
  i18nMap: Record<string, string> | null | undefined,
  lang?: string,
): string {
  if (!i18nMap || !lang) return fallback
  const normalized = lang.trim().toLowerCase()
  if (!normalized) return fallback
  const primary = normalized.split(/[-_]/)[0]
  let primaryMatch: string | undefined
  for (const [key, value] of Object.entries(i18nMap)) {
    if (typeof value !== 'string' || !value.trim()) continue
    const k = key.trim().toLowerCase()
    if (k === normalized) return value
    if (!primaryMatch && (k === primary || k.split(/[-_]/)[0] === primary)) {
      primaryMatch = value
    }
  }
  return primaryMatch ?? fallback
}

export function getExtensionPageLabel(page: ExtensionPage, lang?: string): string {
  const fromNavI18n = resolveLocalizedText('', page.nav_label_i18n, lang)
  if (fromNavI18n) return fromNavI18n
  if (page.nav_label) return page.nav_label
  const fromTitleI18n = resolveLocalizedText('', page.title_i18n, lang)
  if (fromTitleI18n) return fromTitleI18n
  return page.title
}

export function getExtensionPageTitle(page: ExtensionPage, lang?: string): string {
  return resolveLocalizedText(page.title, page.title_i18n, lang)
}

export function getExtensionPageDescription(page: ExtensionPage, lang?: string): string {
  return resolveLocalizedText(page.description, page.description_i18n, lang)
}

export interface ExtensionPagesResult {
  loading: boolean
  pages: ExtensionPage[]
  refresh: () => Promise<void>
}

const CACHE_TTL_MS = 5000

let cachedApiBase: string | null = null
let cachedPages: ExtensionPage[] | null = null
let cachedAt = 0
let fetchEpoch = 0
let inflight: Promise<ExtensionPage[]> | null = null
let inflightApiBase: string | null = null
let inflightEpoch = 0
const listeners = new Set<(pages: ExtensionPage[]) => void>()

// Module-level shared auto-sync manager so multiple mounted consumers share
// one polling timer and one pair of visibility/extensions-changed listeners.
const autoSyncRegistrations = new Map<symbol, number>()
let sharedTimer: ReturnType<typeof setInterval> | null = null
let sharedTimerInterval: number | null = null
let sharedListenersInstalled = false

function notifyListeners(pages: ExtensionPage[]) {
  listeners.forEach((fn) => fn(pages))
}

function getFreshCachedPages(apiBase: string): ExtensionPage[] | null {
  if (cachedApiBase !== apiBase || cachedPages === null) return null
  return cachedPages
}

async function fetchExtensionPages(force = false): Promise<ExtensionPage[]> {
  const apiBase = getApiBase()
  if (cachedApiBase !== null && cachedApiBase !== apiBase) {
    cachedPages = null
    cachedAt = 0
    cachedApiBase = apiBase
    fetchEpoch += 1
  }
  const reqEpoch = fetchEpoch
  if (!force && cachedPages !== null && cachedApiBase === apiBase && Date.now() - cachedAt < CACHE_TTL_MS) {
    return cachedPages
  }
  if (inflight && inflightApiBase === apiBase && inflightEpoch === reqEpoch) {
    return inflight
  }
  let req: Promise<ExtensionPage[]> | null = null
  req = (async () => {
    try {
      const res = await fetch(`${apiBase}/extensions/pages`)
      if (!res.ok) throw new Error(`HTTP ${res.status}`)
      const body = await res.json()
      const list: ExtensionPage[] = Array.isArray(body?.data)
        ? body.data
        : Array.isArray(body)
          ? body
          : []
      if (getApiBase() === apiBase && reqEpoch === fetchEpoch) {
        cachedApiBase = apiBase
        cachedPages = list
        cachedAt = Date.now()
        notifyListeners(list)
      }
      return list
    } catch {
      // Keep the previous list for the same server on transient errors — clearing
      // nav on a momentary API failure is worse than showing stale entries.
      return getFreshCachedPages(apiBase) ?? []
    } finally {
      if (inflight === req) {
        inflight = null
        inflightApiBase = null
      }
    }
  })()
  inflight = req
  inflightApiBase = apiBase
  inflightEpoch = reqEpoch
  return req
}

const onSharedVisible = () => {
  if (document.visibilityState === 'visible') {
    void fetchExtensionPages(true)
  }
}

const onSharedExtensionsChanged = () => {
  fetchEpoch += 1
  cachedAt = 0
  void fetchExtensionPages(true)
}

function reconcileSharedAutoSync() {
  if (typeof window === 'undefined' || typeof document === 'undefined') return
  if (autoSyncRegistrations.size === 0) {
    if (sharedTimer !== null) {
      clearInterval(sharedTimer)
      sharedTimer = null
      sharedTimerInterval = null
    }
    if (sharedListenersInstalled) {
      document.removeEventListener('visibilitychange', onSharedVisible)
      window.removeEventListener('extensions-changed', onSharedExtensionsChanged)
      sharedListenersInstalled = false
    }
    return
  }
  if (!sharedListenersInstalled) {
    document.addEventListener('visibilitychange', onSharedVisible)
    window.addEventListener('extensions-changed', onSharedExtensionsChanged)
    sharedListenersInstalled = true
  }
  let minInterval = Infinity
  for (const ms of autoSyncRegistrations.values()) {
    if (ms > 0 && ms < minInterval) minInterval = ms
  }
  if (!Number.isFinite(minInterval)) {
    if (sharedTimer !== null) {
      clearInterval(sharedTimer)
      sharedTimer = null
      sharedTimerInterval = null
    }
  } else if (minInterval !== sharedTimerInterval) {
    if (sharedTimer !== null) clearInterval(sharedTimer)
    sharedTimerInterval = minInterval
    sharedTimer = setInterval(() => void fetchExtensionPages(true), minInterval)
  }
}

export function useExtensionPages(options?: {
  autoSync?: boolean
  syncInterval?: number
}): ExtensionPagesResult {
  const { autoSync = true, syncInterval = 30000 } = options ?? {}
  const currentApiBase = getApiBase()
  const [pages, setPages] = useState<ExtensionPage[]>(
    () => getFreshCachedPages(currentApiBase) ?? [],
  )
  const [loading, setLoading] = useState(
    () => getFreshCachedPages(currentApiBase) === null,
  )

  const refresh = useCallback(async () => {
    const list = await fetchExtensionPages(true)
    setPages(list)
    setLoading(false)
  }, [])

  useEffect(() => {
    let active = true
    const onUpdate = (next: ExtensionPage[]) => {
      if (active) {
        setPages(next)
        setLoading(false)
      }
    }
    listeners.add(onUpdate)
    void fetchExtensionPages(false).then((list) => {
      if (active) {
        setPages(list)
        setLoading(false)
      }
    })
    return () => {
      active = false
      listeners.delete(onUpdate)
    }
  }, [])

  // Register with the shared module-level sync timer and event listeners.
  useEffect(() => {
    if (!autoSync) return
    const token = Symbol('extension-pages-sync')
    autoSyncRegistrations.set(token, syncInterval)
    reconcileSharedAutoSync()
    return () => {
      autoSyncRegistrations.delete(token)
      reconcileSharedAutoSync()
    }
  }, [autoSync, syncInterval])

  return { loading, pages, refresh }
}
