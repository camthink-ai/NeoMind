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
const inflightLoads = new Map<string, Promise<Record<string, unknown>>>()
let bundleEpoch = 0
let listenerInstalled = false

function ensureInvalidationListener(): void {
  if (listenerInstalled || typeof window === 'undefined') return
  listenerInstalled = true
  window.addEventListener('extensions-changed', () => {
    invalidateExtensionUmdCache()
  })
}

ensureInvalidationListener()

export function invalidateExtensionUmdCache(): void {
  bundleEpoch += 1
  if (typeof window !== 'undefined') {
    const w = window as unknown as Record<string, unknown>
    for (const globalName of loadedGlobals) {
      try {
        delete w[globalName]
      } catch {
        w[globalName] = undefined
      }
    }
  }
  loadedGlobals.clear()
  inflightLoads.clear()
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

function loadViaScriptTag(url: string, globalName: string): Promise<Record<string, unknown>> {
  return new Promise((resolve, reject) => {
    const script = document.createElement('script')
    script.src = url
    script.async = true
    script.dataset.extBundle = globalName
    script.onload = () => {
      script.remove()
      const g = lookupGlobal(globalName)
      if (g) {
        loadedGlobals.add(globalName)
        resolve(g)
      } else {
        reject(new Error(`Bundle loaded but global "${globalName}" is missing`))
      }
    }
    script.onerror = () => {
      script.remove()
      reject(new Error(`Failed to load bundle: ${url}`))
    }
    document.head.appendChild(script)
  })
}

async function loadViaFetchBlob(url: string, globalName: string): Promise<Record<string, unknown>> {
  const res = await fetch(url, { cache: 'no-store' })
  if (!res.ok) {
    throw new Error(`Failed to fetch bundle (${res.status}): ${url}`)
  }
  const source = await res.text()
  const blobUrl = URL.createObjectURL(new Blob([source], { type: 'application/javascript' }))
  try {
    return await loadViaScriptTag(blobUrl, globalName)
  } finally {
    URL.revokeObjectURL(blobUrl)
  }
}

export function loadExtensionUmd(
  bundleUrl: string,
  globalName: string,
): Promise<Record<string, unknown>> {
  ensureInvalidationListener()
  const existing = lookupGlobal(globalName)
  if (existing && loadedGlobals.has(globalName)) {
    return Promise.resolve(existing)
  }
  const epochAtStart = bundleEpoch
  const cacheKey = `${epochAtStart}:${globalName}:${bundleUrl}`
  const pending = inflightLoads.get(cacheKey)
  if (pending) return pending

  const versionedUrl = resolveVersionedUrl(bundleUrl)
  const task = (async () => {
    if (isRemoteCrossOrigin(versionedUrl)) {
      return loadViaFetchBlob(versionedUrl, globalName)
    }
    try {
      return await loadViaScriptTag(versionedUrl, globalName)
    } catch {
      return await loadViaFetchBlob(versionedUrl, globalName)
    }
  })()

  inflightLoads.set(cacheKey, task)
  task.finally(() => {
    if (inflightLoads.get(cacheKey) === task) {
      inflightLoads.delete(cacheKey)
    }
  })
  return task
}
