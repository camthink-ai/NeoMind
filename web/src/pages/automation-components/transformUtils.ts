/**
 * Pure formatting and origin-resolution helpers for TransformsList & automation page.
 * Kept separate from `.tsx` components to satisfy react-refresh/only-export-components.
 */

import { Globe, Cpu, HardDrive } from "lucide-react"
import type { TransformAutomation, TransformScope } from "@/types"

export type TransformOriginKind = "extension" | "agent" | "cli" | "user"

export type TransformScopeInput =
  | TransformScope
  | { device_type?: string; type?: string; device?: string }
  | string
  | null
  | undefined

export const TRANSFORM_SCOPE_CONFIG: Record<string, { label: string; icon: typeof Globe }> = {
  global: { label: "automation:transformBuilder.scopes.global", icon: Globe },
  device_type: { label: "automation:transformBuilder.scopes.deviceType", icon: Cpu },
  device: { label: "automation:transformBuilder.scopes.device", icon: HardDrive },
}

export function getTransformScopeInfo(scope: TransformScopeInput): {
  label: string
  icon: typeof Globe
} {
  if (!scope || scope === "global") return TRANSFORM_SCOPE_CONFIG.global
  if (typeof scope === "object") {
    if ("device_type" in scope && scope.device_type) return TRANSFORM_SCOPE_CONFIG.device_type
    if ("device" in scope && scope.device) return TRANSFORM_SCOPE_CONFIG.device
  }
  return TRANSFORM_SCOPE_CONFIG.global
}

export function getTransformScopeLabel(
  scope: TransformScopeInput,
  t: (key: string) => string,
): string {
  if (!scope || scope === "global") {
    return t("automation:transformBuilder.scopes.global")
  }
  if (typeof scope === "object") {
    if ("device_type" in scope && scope.device_type) {
      return `${t("automation:transformBuilder.scopes.deviceType")}: ${scope.device_type}`
    }
    if ("type" in scope && scope.type) {
      return `${t("automation:transformBuilder.scopes.deviceType")}: ${scope.type}`
    }
    if ("device" in scope && scope.device) {
      return `${t("automation:transformBuilder.scopes.device")}: ${scope.device}`
    }
  }
  return t("automation:transformBuilder.scopes.global")
}

export function formatExtensionOriginLabel(extId: string): string {
  if (extId === "vision-hub") return "Vision Hub"
  return extId
}

export function resolveTransformOrigin(
  transform: Pick<TransformAutomation, "origin" | "description">,
): { kind: TransformOriginKind; label: string; extId?: string } {
  const raw = transform.origin?.trim()
  if (raw) {
    const lower = raw.toLowerCase()
    if (lower.startsWith("extension:")) {
      const extId = raw.slice("extension:".length).trim()
      return {
        kind: "extension",
        label: extId ? formatExtensionOriginLabel(extId) : "Extension",
        extId,
      }
    }
    if (lower === "agent") return { kind: "agent", label: "agent" }
    if (lower === "cli") return { kind: "cli", label: "CLI" }
    if (lower === "user") return { kind: "user", label: "user" }
  }
  if ((transform.description || "").includes("[vision-hub]")) {
    return { kind: "extension", label: "Vision Hub", extId: "vision-hub" }
  }
  return { kind: "user", label: "user" }
}

function listSubtitle(value?: string | null): string | null {
  const text = value?.trim()
  if (!text || text === "-") return null
  return text
}

export function formatTransformSubtitle(
  transform: Pick<TransformAutomation, "description" | "intent">,
): string | null {
  const base = listSubtitle(transform.description) || listSubtitle(transform.intent)
  if (!base) return null
  if (/^\[vision-hub\]/i.test(base)) {
    const cleaned = base
      .replace(/^\[vision-hub\]\s*/i, "")
      .replace(/\s*->\s*(?:device_type|device):[^\s[]+(?:\s*\[[^\]]+\])?\s*$/i, "")
      .trim()
    return cleaned || null
  }
  return base
}

export function getCodeSummary(
  jsCode?: string,
  originKind?: TransformOriginKind,
): string | null {
  if (!jsCode?.trim()) return null
  if (originKind === "extension" || jsCode.includes("extensions.invoke(")) {
    return null
  }

  const TRUNCATE_LEN = 45
  const returnIdx = jsCode.indexOf("return ")
  if (returnIdx !== -1) {
    const afterReturn = jsCode.slice(returnIdx + 7).trimStart()
    const firstChar = afterReturn[0]

    if (firstChar === "{" || firstChar === "[") {
      const open = firstChar
      const close = firstChar === "{" ? "}" : "]"
      let depth = 0
      let inString: string | null = null
      let escaped = false
      let endIdx = -1

      for (let i = 0; i < afterReturn.length; i++) {
        const ch = afterReturn[i]
        if (escaped) {
          escaped = false
          continue
        }
        if (ch === "\\") {
          escaped = true
          continue
        }
        if (inString) {
          if (ch === inString) inString = null
          continue
        }
        if (ch === '"' || ch === "'" || ch === "`") {
          inString = ch
          continue
        }
        if (ch === open) depth++
        else if (ch === close) {
          depth--
          if (depth === 0) {
            endIdx = i
            break
          }
        }
      }

      if (endIdx !== -1) {
        const expr = afterReturn.slice(0, endIdx + 1).replace(/\s+/g, " ").trim()
        return expr.length > TRUNCATE_LEN
          ? `${expr.substring(0, TRUNCATE_LEN - 3)}...`
          : expr
      }
    } else {
      const match = afterReturn.match(/^[^;{}\n]+/)
      if (match) {
        const expr = match[0].trim()
        if (expr) {
          return expr.length > TRUNCATE_LEN
            ? `${expr.substring(0, TRUNCATE_LEN - 3)}...`
            : expr
        }
      }
    }
  }

  const lines = jsCode
    .split("\n")
    .filter((l) => l.trim() && !l.trim().startsWith("//"))
  if (lines.length > 0) {
    const firstLine = lines[0].trim()
    return firstLine.length > TRUNCATE_LEN
      ? `${firstLine.substring(0, TRUNCATE_LEN - 3)}...`
      : firstLine
  }

  return `${jsCode.substring(0, TRUNCATE_LEN)}${jsCode.length > TRUNCATE_LEN ? "..." : ""}`
}
