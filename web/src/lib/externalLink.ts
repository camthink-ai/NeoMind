import { isTauriEnv } from './api'

const DEDUPE_MS = 400
let lastOpenedUrl = ''
let lastOpenedAt = 0
let activeClickListener: ((e: MouseEvent) => void) | null = null

export function __resetExternalLinkStateForTests(): void {
  lastOpenedUrl = ''
  lastOpenedAt = 0
  if (typeof document !== 'undefined' && activeClickListener) {
    document.removeEventListener('click', activeClickListener)
  }
  activeClickListener = null
}

function isHttpUrl(url: string): boolean {
  return /^https?:\/\//i.test(url.trim())
}

/**
 * Open an external http(s) URL in the user's system browser.
 * In Tauri desktop WebViews `<a target="_blank">` and `window.open` can be
 * blocked or swallowed, so invoke the native shell command first.
 */
export async function openExternalUrl(url: string): Promise<void> {
  const trimmed = url.trim()
  if (!isHttpUrl(trimmed)) return

  const now = Date.now()
  if (trimmed === lastOpenedUrl && now - lastOpenedAt < DEDUPE_MS) {
    return
  }
  lastOpenedUrl = trimmed
  lastOpenedAt = now

  if (isTauriEnv()) {
    try {
      const { invoke } = await import('@tauri-apps/api/core')
      try {
        await invoke('open_external_url', { url: trimmed })
        return
      } catch {
        await invoke('plugin:shell|open', { path: trimmed })
        return
      }
    } catch {
      // Fall back to browser window.open below if IPC fails
    }
  }

  window.open(trimmed, '_blank', 'noopener,noreferrer')
}

/**
 * Intercept external http(s) `<a href>` clicks inside Tauri desktop so every
 * `target="_blank"` or cross-origin doc link opens cleanly in the OS browser.
 */
export function installTauriExternalLinkHandler(): () => void {
  if (typeof document === 'undefined' || !isTauriEnv()) {
    return () => {}
  }

  if (activeClickListener) {
    document.removeEventListener('click', activeClickListener)
    activeClickListener = null
  }

  const handleClick = (e: MouseEvent) => {
    if (e.defaultPrevented || e.button !== 0) return
    if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return

    const target = e.target
    if (!(target instanceof Element)) return
    const anchor = target.closest('a[href]')
    if (!(anchor instanceof HTMLAnchorElement)) return

    const rawHref = anchor.getAttribute('href') || ''
    if (!isHttpUrl(rawHref)) return
    if (anchor.hasAttribute('download')) return

    let isCrossOrigin = false
    try {
      const resolved = new URL(anchor.href)
      isCrossOrigin =
        typeof window !== 'undefined' &&
        window.location?.origin !== 'null' &&
        resolved.origin !== window.location.origin
    } catch {
      return
    }

    if (anchor.target === '_blank' || isCrossOrigin) {
      e.preventDefault()
      e.stopPropagation()
      void openExternalUrl(anchor.href)
    }
  }

  activeClickListener = handleClick
  document.addEventListener('click', handleClick)
  return () => {
    if (activeClickListener === handleClick) {
      document.removeEventListener('click', handleClick)
      activeClickListener = null
    }
  }
}
