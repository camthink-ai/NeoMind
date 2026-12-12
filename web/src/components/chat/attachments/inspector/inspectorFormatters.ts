import { formatTimestamp } from "@/lib/utils/format"
import { resolveImageSrc } from "@/lib/imageUtils"

export function extractImageValue(v: unknown): string | null {
  if (typeof v !== "string") return null
  const s = v.trim()
  if (s.startsWith("/api/images/") || s.startsWith("data:image/")) {
    return resolveImageSrc(s)
  }
  return null
}

export function formatMetricValue(v: unknown): string {
  if (v === null || v === undefined || v === "") return "—"
  if (typeof v === "string") {
    if (v.startsWith("data:image/") || v.startsWith("/api/images/")) return "[Image]"
    return v.length > 48 ? `${v.slice(0, 45)}…` : v
  }
  if (typeof v === "number") {
    return Number.isInteger(v) ? String(v) : Number(v.toFixed(2)).toString()
  }
  if (typeof v === "boolean") return String(v)
  try {
    const s = JSON.stringify(v)
    return s.length > 48 ? `${s.slice(0, 45)}…` : s
  } catch {
    return String(v)
  }
}

export function formatLastSeen(raw: unknown): string | null {
  if (raw === null || raw === undefined || raw === "" || raw === 0 || raw === "0") {
    return null
  }
  if (typeof raw === "number") {
    if (raw <= 0) return null
    return formatTimestamp(raw, false)
  }
  if (typeof raw === "string") {
    const num = Number(raw)
    if (Number.isFinite(num) && num > 0) return formatTimestamp(num, false)
    const parsed = Date.parse(raw)
    if (Number.isFinite(parsed) && parsed > 0) return formatTimestamp(parsed, false)
  }
  return null
}

export function formatDurationMs(ms: number | undefined | null): string {
  if (ms === undefined || ms === null || !Number.isFinite(ms)) return "—"
  if (ms < 1000) return `${Math.round(ms)}ms`
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)}s`
  return `${Math.round(ms / 1000)}s`
}
