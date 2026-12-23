/**
 * Shared UMD bundle loader for extension-contributed pages, settings tabs,
 * and persistent global overlays.
 *
 * - Deduplicates concurrent script loads per `globalName`.
 * - Invalidates cached globals on `'extensions-changed'` and appends a
 *   cache-busting `?v=<epoch>` query so re-uploading a `.nep` hot-reloads
 *   immediately without requiring a manual page refresh.
 * - Supports remote LAN AI Box origins in Tauri by fetching script text
 *   (allowed by `connect-src`) and executing via a temporary `blob:` script
 *   (allowed by `script-src 'self' blob:`) without opening `script-src` to
 *   arbitrary HTTP/HTTPS hosts.
 */

import { getServerOrigin } from '@/lib/api'

const loadedGlobals = new Set<string>()
const loadedBundleUrlByGlobal = new Map<string, string>()
const inflightByGlobal = new Map<string, Promise<Record<string, unknown>>>()
let bundleEpoch = 0
let listenerInstalled = false

class ScriptNetworkError extends Error {
  constructor(message: string) {
    super(message)
    this.name = 'ScriptNetworkError'
  }
}

function isAllowedExtensionBundleUrl(bundleUrl: string): boolean {
  return bundleUrl.startsWith('/api/extensions/')
}

function urlBelongsToExtension(url: string, extensionId: string): boolean {
  return (
    url.startsWith(`/api/extensions/${extensionId}/`) ||
    url.startsWith(`/api/extensions/${encodeURIComponent(extensionId)}/`)
  )
}

function ensureInvalidationListener(): void {
  if (listenerInstalled || typeof window === 'undefined') return
  listenerInstalled = true
  window.addEventListener('extensions-changed', (event: Event) => {
    const extId = (event as CustomEvent<{ extensionId?: string }>).detail?.extensionId
    invalidateExtensionUmdCache(
      typeof extId === 'string' && extId.trim().length > 0 ? extId.trim() : undefined,
    )
  })
}

ensureInvalidationListener()

function removeExtensionStyleElements(targetExtensionId?: string): void {
  if (typeof document === 'undefined') return
  const selector = targetExtensionId
    ? `style[data-neomind-ext="${targetExtensionId.replace(/["\\]/g, '\\$&')}"]`
    : 'style[data-neomind-ext]'
  document.querySelectorAll(selector).forEach((el) => el.remove())
}

export function invalidateExtensionUmdCache(targetExtensionId?: string): void {
  bundleEpoch += 1
  const w = typeof window !== 'undefined' ? (window as unknown as Record<string, unknown>) : null
  if (targetExtensionId) {
    for (const [globalName, url] of Array.from(loadedBundleUrlByGlobal.entries())) {
      if (!urlBelongsToExtension(url, targetExtensionId)) continue
      if (w) {
        try {
          delete w[globalName]
        } catch {
          w[globalName] = undefined
        }
      }
      loadedGlobals.delete(globalName)
      loadedBundleUrlByGlobal.delete(globalName)
      inflightByGlobal.delete(globalName)
    }
    removeExtensionStyleElements(targetExtensionId)
    return
  }

  if (w) {
    for (const globalName of loadedGlobals) {
      try {
        delete w[globalName]
      } catch {
        w[globalName] = undefined
      }
    }
  }
  loadedGlobals.clear()
  loadedBundleUrlByGlobal.clear()
  inflightByGlobal.clear()
  removeExtensionStyleElements()
}

function resolveVersionedUrl(bundleUrl: string): string {
  const base = bundleUrl.startsWith('/') ? `${getServerOrigin()}${bundleUrl}` : bundleUrl
  if (bundleEpoch === 0) return base
  const sep = base.includes('?') ? '&' : '?'
  return `${base}${sep}v=${bundleEpoch}`
}

function isRemoteCrossOrigin(resolvedUrl: string): boolean {
  if (typeof window === 'undefined') return false
  try {
    const parsed = new URL(resolvedUrl, window.location.href)
    if (parsed.origin === window.location.origin) return false
    const host = parsed.hostname
    const isLocalhost = host === 'localhost' || host === '127.0.0.1' || host === '[::1]'
    return !isLocalhost
  } catch {
    return false
  }
}

function lookupGlobal(globalName: string): Record<string, unknown> | null {
  const g = (window as unknown as Record<string, unknown>)[globalName]
  return g ? (g as Record<string, unknown>) : null
}

function loadViaScriptTag(
  url: string,
  globalName: string,
  bundleUrl: string,
  epochAtStart: number,
): Promise<Record<string, unknown>> {
  return new Promise((resolve, reject) => {
    if (epochAtStart !== bundleEpoch) {
      reject(new Error(`Bundle load superseded for "${globalName}"`))
      return
    }
    const script = document.createElement('script')
    script.src = url
    script.async = true
    script.dataset.extBundle = globalName
    script.onload = () => {
      script.remove()
      if (epochAtStart !== bundleEpoch) {
        reject(new Error(`Bundle load superseded for "${globalName}"`))
        return
      }
      const g = lookupGlobal(globalName)
      if (g) {
        loadedGlobals.add(globalName)
        loadedBundleUrlByGlobal.set(globalName, bundleUrl)
        resolve(g)
      } else {
        reject(new Error(`Bundle loaded but global "${globalName}" is missing`))
      }
    }
    script.onerror = () => {
      script.remove()
      reject(new ScriptNetworkError(`Failed to load bundle: ${url}`))
    }
    document.head.appendChild(script)
  })
}

async function loadViaFetchBlob(
  url: string,
  globalName: string,
  bundleUrl: string,
  epochAtStart: number,
): Promise<Record<string, unknown>> {
  const res = await fetch(url, { cache: 'no-store' })
  if (epochAtStart !== bundleEpoch) {
    throw new Error(`Bundle load superseded for "${globalName}"`)
  }
  if (!res.ok) {
    throw new Error(`Failed to fetch bundle (${res.status}): ${url}`)
  }
  const source = await res.text()
  if (epochAtStart !== bundleEpoch) {
    throw new Error(`Bundle load superseded for "${globalName}"`)
  }
  const blobUrl = URL.createObjectURL(new Blob([source], { type: 'application/javascript' }))
  try {
    return await loadViaScriptTag(blobUrl, globalName, bundleUrl, epochAtStart)
  } finally {
    URL.revokeObjectURL(blobUrl)
  }
}

export function loadExtensionUmd(
  bundleUrl: string,
  globalName: string,
): Promise<Record<string, unknown>> {
  ensureInvalidationListener()
  if (!isAllowedExtensionBundleUrl(bundleUrl)) {
    return Promise.reject(
      new Error(`Refusing to load extension bundle from disallowed URL: ${bundleUrl}`),
    )
  }

  const cachedUrl = loadedBundleUrlByGlobal.get(globalName)
  const existing = lookupGlobal(globalName)
  if (existing && loadedGlobals.has(globalName) && cachedUrl === bundleUrl) {
    return Promise.resolve(existing)
  }

  const previous = inflightByGlobal.get(globalName)
  const epochAtStart = bundleEpoch
  const versionedUrl = resolveVersionedUrl(bundleUrl)

  const run = async (): Promise<Record<string, unknown>> => {
    if (previous) {
      await previous.catch(() => {})
      if (epochAtStart !== bundleEpoch) {
        throw new Error(`Bundle load superseded for "${globalName}"`)
      }
      const afterWait = lookupGlobal(globalName)
      if (
        afterWait &&
        loadedGlobals.has(globalName) &&
        loadedBundleUrlByGlobal.get(globalName) === bundleUrl
      ) {
        return afterWait
      }
    }
    if (isRemoteCrossOrigin(versionedUrl)) {
      return loadViaFetchBlob(versionedUrl, globalName, bundleUrl, epochAtStart)
    }
    try {
      return await loadViaScriptTag(versionedUrl, globalName, bundleUrl, epochAtStart)
    } catch (err) {
      if (err instanceof ScriptNetworkError) {
        return loadViaFetchBlob(versionedUrl, globalName, bundleUrl, epochAtStart)
      }
      throw err
    }
  }

  const task = run()
  inflightByGlobal.set(globalName, task)
  task.finally(() => {
    if (inflightByGlobal.get(globalName) === task) {
      inflightByGlobal.delete(globalName)
    }
  })
  return task
}
