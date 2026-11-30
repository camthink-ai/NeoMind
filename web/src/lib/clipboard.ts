/**
 * Clipboard write helpers that work in insecure contexts and after async work.
 *
 * 1. In WKWebView / Safari, `navigator.clipboard.writeText` throws `NotAllowedError`
 *    if called after an `await` (loss of transient user activation) or over HTTP.
 * 2. `copyPromiseToClipboard` initiates `navigator.clipboard.write` synchronously
 *    inside the click handler using a Promise-backed `ClipboardItem`.
 * 3. If the Clipboard API still rejects, `execCommand('copy')` runs as a fallback.
 */

function execCommandCopy(text: string): boolean {
  if (typeof document === 'undefined' || !document.body) {
    return false
  }
  const ta = document.createElement('textarea')
  ta.value = text
  ta.setAttribute('readonly', '')
  ta.style.position = 'fixed'
  ta.style.left = '-9999px'
  ta.style.top = '0'
  ta.style.opacity = '0'
  document.body.appendChild(ta)
  try {
    ta.focus({ preventScroll: true })
  } catch {
    ta.focus()
  }
  ta.select()
  ta.setSelectionRange(0, text.length)
  let ok = false
  try {
    ok = document.execCommand('copy')
  } finally {
    document.body.removeChild(ta)
  }
  return ok
}

export async function copyToClipboard(text: string): Promise<void> {
  if (typeof navigator !== 'undefined' && navigator.clipboard && window.isSecureContext) {
    try {
      await navigator.clipboard.writeText(text)
      return
    } catch {
      // Fall back to execCommand when permissions/user-activation block Clipboard API.
    }
  }
  if (!execCommandCopy(text)) {
    throw new Error('Copy to clipboard was blocked by browser permissions')
  }
}

export async function copyPromiseToClipboard(textPromise: Promise<string>): Promise<void> {
  if (
    typeof navigator !== 'undefined' &&
    navigator.clipboard &&
    typeof navigator.clipboard.write === 'function' &&
    typeof ClipboardItem !== 'undefined' &&
    window.isSecureContext
  ) {
    const blobPromise = textPromise.then((text) => new Blob([text], { type: 'text/plain' }))
    const writePromise = navigator.clipboard.write([
      new ClipboardItem({ 'text/plain': blobPromise }),
    ])
    try {
      await writePromise
      return
    } catch {
      // Fall back below after resolving textPromise (which also surfaces API errors).
    }
  }
  const text = await textPromise
  await copyToClipboard(text)
}
