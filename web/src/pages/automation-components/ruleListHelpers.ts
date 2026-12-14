import type { Rule, RuleAction } from "@/types"

export function listSubtitle(value?: string | null): string | null {
  const text = value?.trim()
  if (!text || text === "-") return null
  return text
}

/** Extract concise WHEN condition text for rule rows. */
export function formatConditionDisplay(rule: Rule): { text: string; full: string } {
  if (!rule.dsl_preview) return { text: "-", full: "-" }

  const whenMatch = rule.dsl_preview.match(/WHEN\s+(.+?)(?:\nFOR|\nDO|$)/s)
  if (whenMatch) {
    let condition = whenMatch[1].trim()
    condition = condition
      .replace(/\s+/g, " ")
      .replace(/ > /g, ">")
      .replace(/ < /g, "<")
      .replace(/ >= /g, ">=")
      .replace(/ <= /g, "<=")
      .replace(/ == /g, "=")
      .replace(/ != /g, "≠")

    const full = condition
    const text =
      condition.length > 48 ? `${condition.substring(0, 45)}...` : condition
    return { text, full }
  }
  return { text: "-", full: "-" }
}

/** Parse optional `FOR <n><unit>` sustain duration from rule DSL. */
export function parseForClause(rule: Rule): { duration: number; unit: string } | null {
  if (!rule.dsl_preview) return null
  const forMatch = rule.dsl_preview.match(/FOR\s+(\d+)(ms|min|s|m|h)\b/)
  if (forMatch) {
    return {
      duration: parseInt(forMatch[1], 10),
      unit: forMatch[2],
    }
  }
  return null
}

/** Parse actions from DSL preview (mirrors `preview.rs` `render_action`). */
export function parseActionsFromDSL(dslPreview?: string): RuleAction[] {
  if (!dslPreview) return []
  const actions: RuleAction[] = []
  const doMatch = dslPreview.match(/\nDO\n(.*?)\nEND/s)
  if (!doMatch) return actions

  const actionLines = doMatch[1]
    .trim()
    .split("\n")
    .map((l) => l.trim().replace(/^ {4}/, ""))

  for (const line of actionLines) {
    if (!line) continue

    const notifyMatch = line.match(/^NOTIFY\s+\[(\w+)\]\s+"(.+)"$/)
    if (notifyMatch) {
      const sevMap: Record<string, "info" | "warning" | "critical" | "emergency"> = {
        INFO: "info",
        WARNING: "warning",
        CRITICAL: "critical",
        EMERGENCY: "emergency",
      }
      actions.push({
        type: "notify",
        message: notifyMatch[2],
        severity: sevMap[notifyMatch[1]] || "info",
      })
      continue
    }

    const execMatch = line.match(
      /^EXECUTE\s+(?:device|extension)\.(\S+)\s+(\w+)(?:\((.+)\))?$/,
    )
    if (execMatch) {
      const [, targetId, command, paramsStr] = execMatch
      const params: Record<string, string> = {}
      if (paramsStr) {
        paramsStr.split(", ").forEach((p) => {
          const [k, v] = p.split("=")
          if (k && v) params[k] = v
        })
      }
      actions.push({
        type: "execute",
        target: targetId,
        target_type: "device",
        command,
        params,
      })
      continue
    }

    const agentMatch = line.match(/^TRIGGER AGENT\s+(\S+)(?:\s+INPUT\s+"([^"]*)")?/)
    if (agentMatch) {
      actions.push({
        type: "trigger_agent",
        agent_id: agentMatch[1],
        input: agentMatch[2],
      })
    }
  }

  return actions
}
