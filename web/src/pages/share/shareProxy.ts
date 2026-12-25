/**
 * Rewrite relative `/api/...` URLs and same-origin / `getServerOrigin()`
 * absolute `/api/...` URLs to `/api/share/:token/proxy/...`.
 * Returns `null` when the URL should NOT be intercepted (share endpoints,
 * non-`/api/` paths, or third-party origins).
 */
export function rewriteShareProxyUrl(
  url: string,
  token: string,
  pageOrigin: string,
  serverOrigin?: string,
): string | null {
  const proxyPrefix = `/api/share/${token}/proxy/`

  // Relative `/api/...`
  if (url.startsWith('/api/')) {
    const afterApi = url.slice(5)
    if (afterApi.startsWith('share/')) return null
    return proxyPrefix + afterApi
  }

  // Absolute HTTP(S) URLs targeting this page's origin or the configured NeoMind server origin
  if (!url.startsWith('http://') && !url.startsWith('https://')) {
    return null
  }
  let parsed: URL
  try {
    parsed = new URL(url)
  } catch {
    return null
  }
  const allowedOrigins = new Set<string>()
  for (const candidate of [pageOrigin, serverOrigin]) {
    if (!candidate) continue
    try {
      allowedOrigins.add(new URL(candidate).origin)
    } catch {
      // ignore invalid origin string
    }
  }
  if (!allowedOrigins.has(parsed.origin)) return null
  if (!parsed.pathname.startsWith('/api/') || parsed.pathname.startsWith('/api/share/')) {
    return null
  }
  const afterApi = parsed.pathname.slice(5)
  const targetPrefix = parsed.origin === pageOrigin ? proxyPrefix : `${parsed.origin}${proxyPrefix}`
  return `${targetPrefix}${afterApi}${parsed.search}`
}
