// Chat tool-call helpers — split from ToolCallVisualization.tsx
// (react-refresh: component files export only components).

import type { ToolCall } from "@/types"
import type { SendCommandDeliveryResult } from "@/lib/commandDeliveryLadder"

/** Parse a tool result into an object regardless of transport shape (live
 * events deliver objects; some persisted/eval records store JSON strings). */
function asResultObject(result: unknown): Record<string, unknown> | null {
  if (!result) return null
  if (typeof result === "string") {
    const s = result.trim()
    if (!s.startsWith("{") && !s.startsWith("[")) return null
    try {
      const parsed: unknown = JSON.parse(s)
      return parsed && typeof parsed === "object" && !Array.isArray(parsed)
        ? (parsed as Record<string, unknown>)
        : null
    } catch {
      return null
    }
  }
  return typeof result === "object" && !Array.isArray(result)
    ? (result as Record<string, unknown>)
    : null
}

const POSIX_SHELL_BINS = new Set(["sh", "dash", "ash", "ksh", "busybox"])

function isShellCommandNotFoundLine(line: string): boolean {
  const low = line.trim().toLowerCase()
  if (
    low.includes(": command not found") ||
    low.includes("command not found:") ||
    low.endsWith("command not found")
  ) {
    return true
  }
  if (low.endsWith(": not found")) {
    const colonIdx = low.indexOf(":")
    if (colonIdx !== -1) {
      const prefix = low.slice(0, colonIdx).trim()
      const slashIdx = prefix.lastIndexOf("/")
      const bin = slashIdx === -1 ? prefix : prefix.slice(slashIdx + 1)
      return POSIX_SHELL_BINS.has(bin)
    }
  }
  return false
}

function isShellBannerLine(line: string): boolean {
  const trimmed = line.trim()
  if (!trimmed) return true
  if (trimmed.startsWith("==") && trimmed.endsWith("==")) return true
  if (trimmed.startsWith("--") && trimmed.endsWith("--")) return true
  return /^[=\-*#_:\s]+$/.test(trimmed)
}

function isMaskedCommandNotFound(stdout: string, stderr: string): boolean {
  let hasNotFound = false
  let hasSubstantive = false
  const lines = `${stdout}\n${stderr}`.split("\n")
  for (const raw of lines) {
    const trimmed = raw.trim()
    if (!trimmed) continue
    if (isShellCommandNotFoundLine(trimmed)) {
      hasNotFound = true
    } else if (!isShellBannerLine(trimmed)) {
      hasSubstantive = true
    }
  }
  return hasNotFound && !hasSubstantive
}

function isShellEnvelopeError(r: Record<string, unknown>): boolean {
  if (r.timed_out === true) return true
  if ("exit_code" in r && r.exit_code === null) return true
  if (typeof r.exit_code === "number" && r.exit_code !== 0) return true
  if (
    isMaskedCommandNotFound(
      typeof r.stdout === "string" ? r.stdout : "",
      typeof r.stderr === "string" ? r.stderr : "",
    )
  ) {
    return true
  }
  return false
}

/** A failed tool is flagged by the live event, carries a shell/CLI failure
 * envelope, or carries a non-empty domain error envelope. The shell branch
 * mirrors the backend's `effective_success` (stream_core judges retries and
 * progress with it — the UI must not disagree): exit_code != 0, signal-killed
 * (`exit_code: null`), timed_out, operation-gate failures, or pipeline-masked
 * "command not found" (with no substantive output) are failures even when the
 * transport-level `success` flag is true. Persisted history has no top-level
 * `ToolCall.success` flag at all, so envelope checks are the only signal
 * after reload. */
export function isToolError(toolCall: ToolCall): boolean {
  if (toolCall.success === false) return true
  const r = asResultObject(toolCall.result)
  if (!r) return false
  if (r._operation_in_progress === true) return true
  if (r._operation_resume === true) {
    if (r.success === false) return true
    const inner = asResultObject(r.data)
    if (
      inner &&
      (toolCall.name === "shell" || "exit_code" in inner || "timed_out" in inner) &&
      isShellEnvelopeError(inner)
    ) {
      return true
    }
  }
  if (r.success === false) return true
  const isShell = toolCall.name === "shell" || "exit_code" in r || "timed_out" in r
  if (isShell && isShellEnvelopeError(r)) {
    return true
  }
  // Domain tools (and shell fall-through): a non-empty error envelope is a
  // failure; payloads that merely CONTAIN an `error` field (e.g. {"error":
  // null} business data) are not.
  const err: unknown = r.error
  return err != null && err !== ""
}

/** Prefer the LLM's brief audit `description` when present; otherwise derive
 * a scannable label from the shell command / action args. */
export function getToolDisplayName(name: string, args?: unknown): string {
  if (args && typeof args === "object") {
    const a = args as Record<string, unknown>
    if (typeof a.description === "string" && a.description.trim()) {
      return a.description.trim()
    }

    // Shell tool: parse "neomind device list" → "device list"
    if (typeof a.command === "string" && a.command.trim()) {
      const cmd = a.command.trim()
      if (cmd.startsWith("neomind ")) {
        let rest = cmd.slice(8).trim()
        // Remove cosmetic flags
        rest = rest.replace(/\s*--(?:json|yes|force)\b/g, "")
        return rest || name
      }
      // Non-neomind shell commands: show as-is (truncated)
      return cmd.length > 40 ? cmd.slice(0, 37) + "..." : cmd
    }

    // Legacy aggregated tools: device(action)
    const action = typeof a.action === "string" ? a.action : ""
    if (action) {
      const extras: string[] = []
      if (typeof a.device_id === "string") extras.push(a.device_id)
      if (typeof a.metric === "string") extras.push(a.metric)
      const suffix = extras.length > 0 ? ` ${extras.join(" · ")}` : ""
      return `${name} ${action}${suffix}`
    }
  }
  return name
}

const STDOUT_FAILURE_CUE_RE =
  /error|failed|cannot|denied|refused|unreachable|not found|timed out|timeout|unknown host|could not resolve|100(?:\.0+)?% packet loss|invalid|missing/i

/** Short failure reason for the tool row (right side). Prefer envelope
 * error / stderr first line; fall back to null so the caller can show the
 * generic "failed" label. */
export function getToolFailureReason(toolCall: ToolCall): string | null {
  const pick = (raw: unknown): string | null => {
    if (typeof raw !== "string") return null
    const line = raw.trim().split("\n").find((l) => l.trim())?.trim()
    if (!line) return null
    return line.length > 48 ? `${line.slice(0, 45)}…` : line
  }

  const r = asResultObject(toolCall.result)
  if (!r) {
    // Live Err(e) tool failures pass a plain string like "Tool execution failed: ..."
    return typeof toolCall.result === "string" ? pick(toolCall.result) : null
  }

  const direct =
    pick(r.error) ||
    pick(r.stderr) ||
    pick(r.message) ||
    pick(r.summary)
  if (direct) return direct

  if (r._operation_resume === true) {
    const inner = asResultObject(r.data)
    if (inner) {
      const innerReason =
        pick(inner.error) ||
        pick(inner.stderr) ||
        (inner.timed_out === true ? "timeout" : null)
      if (innerReason) return innerReason
    }
  }

  if (r.timed_out === true) return "timeout"

  if (typeof r.stdout === "string") {
    const stdoutObj = asResultObject(r.stdout)
    if (stdoutObj) {
      const jsonErr = pick(stdoutObj.error) || pick(stdoutObj.message)
      if (jsonErr) return jsonErr
    }
    const lines = r.stdout
      .split("\n")
      .map((l) => l.trim())
      .filter((l) => l && !isShellBannerLine(l))
    if (r.exit_code === 0) {
      const nf = lines.find((l) => isShellCommandNotFoundLine(l))
      if (nf) return pick(nf)
    } else if (typeof r.exit_code === "number" && r.exit_code !== 0) {
      // With `2>&1`, real failures often land at the tail of stdout after an
      // earlier optional probe printed `command not found` — prefer the last
      // failure line rather than blaming the earlier optional command.
      for (let i = lines.length - 1; i >= 0; i--) {
        if (STDOUT_FAILURE_CUE_RE.test(lines[i])) {
          return pick(lines[i])
        }
      }
    }
  }

  return null
}

/** Walk a tool result for structured device-command delivery (`sent` +
 * `delivery`). Only returns a payload when the wire shape is present —
 * never invents a receipt from success alone. */
export function extractToolDelivery(
  toolCall: ToolCall,
): SendCommandDeliveryResult | null {
  const candidates: unknown[] = [toolCall.result]

  const root = asResultObject(toolCall.result)
  if (root) {
    if (root.data != null) candidates.push(root.data)
    if (root.stdout != null) candidates.push(root.stdout)
    const stdoutObj = asResultObject(root.stdout)
    if (stdoutObj?.data != null) candidates.push(stdoutObj.data)
    if (stdoutObj) candidates.push(stdoutObj)
  }

  for (const c of candidates) {
    const obj = asResultObject(c)
    if (!obj) continue
    if (typeof obj.sent !== "boolean") continue
    // Only surface when structured delivery evidence exists — bare
    // `{sent:true}` without delivery fields is not a receipt.
    if (!("delivery" in obj) && !("delivery_note" in obj)) continue

    return {
      sent: obj.sent,
      delivery: (obj.delivery as SendCommandDeliveryResult["delivery"]) ?? null,
      delivery_note:
        typeof obj.delivery_note === "string" ? obj.delivery_note : null,
    }
  }
  return null
}

/** Check if thinking duplicates the content (Phase 2 LLM may echo response as "thinking") */
export function isThinkingDuplicate(thinking: string | undefined, content: string | undefined): boolean {
  if (!thinking || !content) return false
  const tPreview = thinking.slice(0, 200)
  const cPreview = content.slice(0, 200)
  if (!tPreview || !cPreview) return false
  return cPreview.includes(tPreview) || tPreview.includes(cPreview)
}
