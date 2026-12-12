/**
 * Strictly validate that a URL uses http: or https: protocol.
 * Rejects javascript:, data:, vbscript:, file:, and malformed/relative URLs.
 */
export function sanitizeHttpUrl(raw: string | undefined): string | null {
  if (!raw) return null
  const trimmed = raw.trim()
  if (!trimmed) return null
  try {
    const parsed = new URL(trimmed)
    if (parsed.protocol === 'http:' || parsed.protocol === 'https:') {
      return parsed.href
    }
    return null
  } catch {
    return null
  }
}
