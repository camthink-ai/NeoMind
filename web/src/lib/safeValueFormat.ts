/**
 * Safe scalar unwrapping & formatting helpers for dashboard widgets.
 *
 * Ensures non-numeric strings (OCR waybills, carrier names, leading-zero codes,
 * 16+ digit tracking IDs, dates like "2026-12-01", "5G"), booleans, and JSON
 * objects without `.value` never suffer precision loss, `parseFloat` leading-digit
 * truncation, or `[object Object]` coercion.
 */

const STRICT_NUMBER_RE = /^-?(?:0|[1-9]\d{0,14})(?:\.\d+)?$/

const VALUE_KEYS = ['value', 'v', 'avg', 'min', 'max', 'result', 'val', 'state'] as const

/**
 * Parse a value strictly as a finite decimal number.
 * Rejects booleans, leading-zero codes ("001234"), 16+ digit IDs, dates ("2026-12-01"),
 * alphanumeric tokens ("5G"), hex ("0x10"), empty strings, objects, and arrays.
 */
export function parseStrictNumber(raw: unknown): number | null {
  if (typeof raw === 'number') {
    return Number.isFinite(raw) ? raw : null
  }
  if (typeof raw === 'string') {
    const trimmed = raw.trim()
    if (!STRICT_NUMBER_RE.test(trimmed)) return null
    const parsed = Number(trimmed)
    return Number.isFinite(parsed) ? parsed : null
  }
  return null
}

/**
 * Unwrap arrays (taking the newest/last element) and nested `{ value / v / ... }`
 * envelopes up to 3 levels deep.
 */
export function unwrapTelemetryValue(raw: unknown, depth = 0): unknown {
  if (raw === null || raw === undefined || depth >= 3) return raw
  if (Array.isArray(raw)) {
    if (raw.length === 0) return undefined
    return unwrapTelemetryValue(raw[raw.length - 1], depth + 1)
  }
  if (typeof raw === 'object') {
    const obj = raw as Record<string, unknown>
    for (const key of VALUE_KEYS) {
      if (key in obj && obj[key] !== undefined) {
        return unwrapTelemetryValue(obj[key], depth + 1)
      }
    }
  }
  return raw
}

export interface DisplayScalarResult {
  text: string
  isNumeric: boolean
  isBoolean: boolean
  isLongText: boolean
}

/**
 * Format any unwrapped scalar or leftover JSON object/array into safe display text.
 */
export function formatDisplayScalar(raw: unknown): DisplayScalarResult {
  if (raw === null || raw === undefined || raw === '-') {
    return { text: '-', isNumeric: false, isBoolean: false, isLongText: false }
  }
  if (typeof raw === 'boolean') {
    return {
      text: raw ? 'True' : 'False',
      isNumeric: false,
      isBoolean: true,
      isLongText: false,
    }
  }
  if (typeof raw === 'number') {
    if (!Number.isFinite(raw)) {
      return { text: '-', isNumeric: false, isBoolean: false, isLongText: false }
    }
    return {
      text: String(raw),
      isNumeric: true,
      isBoolean: false,
      isLongText: false,
    }
  }
  if (typeof raw === 'string') {
    const trimmed = raw.trim()
    if (!trimmed) {
      return { text: '-', isNumeric: false, isBoolean: false, isLongText: false }
    }
    const strictNum = parseStrictNumber(trimmed)
    if (strictNum !== null) {
      return {
        text: trimmed,
        isNumeric: true,
        isBoolean: false,
        isLongText: false,
      }
    }
    return {
      text: trimmed,
      isNumeric: false,
      isBoolean: false,
      isLongText: trimmed.length > 10,
    }
  }
  // Plain object without recognized `.value` envelope or nested array: never `[object Object]`
  try {
    const json = JSON.stringify(raw)
    if (!json) return { text: '-', isNumeric: false, isBoolean: false, isLongText: false }
    const text = json.length > 48 ? `${json.slice(0, 47)}…` : json
    return {
      text,
      isNumeric: false,
      isBoolean: false,
      isLongText: text.length > 10,
    }
  } catch {
    return { text: '-', isNumeric: false, isBoolean: false, isLongText: false }
  }
}
