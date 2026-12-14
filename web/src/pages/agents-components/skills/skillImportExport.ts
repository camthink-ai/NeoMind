import type { ElementType } from "react"
import { BookOpen, Target, Wrench, Zap } from "lucide-react"
import type { SkillDetail } from "@/types/skill"

export interface SkillRow {
  id: string
  name: string
  origin: string
  category: string
  priority: number
  keywords: string[]
  body_length: number
  hit_count?: number
  last_used_at?: number | null
}

export const categoryConfig: Record<
  string,
  {
    label: string
    icon: ElementType
    color: string
  }
> = {
  device: { label: "Device", icon: Zap, color: "bg-info-light text-info border-info" },
  rule: { label: "Rule", icon: Target, color: "bg-accent-purple-light text-accent-purple border-accent-purple-light" },
  agent: { label: "Agent", icon: Wrench, color: "bg-success-light text-success border-success-light" },
  message: { label: "Message", icon: BookOpen, color: "bg-accent-orange-light text-accent-orange border-accent-orange-light" },
  extension: { label: "Extension", icon: Wrench, color: "bg-accent-cyan-light text-accent-cyan border-accent-cyan-light" },
  general: { label: "General", icon: BookOpen, color: "bg-muted text-muted-foreground border-border" },
}

export const defaultSkillTemplate = `---
id: my-skill
name: My Skill
category: general
priority: 50
token_budget: 500
triggers:
  keywords: [example keyword]
  tool_target:
    tool: example
    actions: [action1]
anti_triggers:
  keywords: []
---

# My Skill

Step-by-step guide here.
`

const yamlSafeStr = (value: string): string =>
  /[,:{}[\]&*?|>!%@"`]/.test(value) ? `"${value.replace(/"/g, '\\"')}"` : value

const yamlSafeArr = (items: string[]): string =>
  items.length === 0 ? "[]" : `[${items.map((item) => yamlSafeStr(item)).join(", ")}]`

export function reconstructSkillContent(detail: SkillDetail): string {
  const toolTargetsBlock = detail.tool_targets
    .map((target) => `    - tool: ${target.tool}\n      actions: ${yamlSafeArr(target.actions)}`)
    .join("\n")

  const frontmatter: string[] = [
    "---",
    `id: ${detail.id}`,
    `name: ${yamlSafeStr(detail.name)}`,
  ]
  if (detail.description?.trim()) {
    frontmatter.push(`description: ${yamlSafeStr(detail.description.trim())}`)
  }
  if (detail.summary?.trim()) {
    frontmatter.push(`summary: ${yamlSafeStr(detail.summary.trim())}`)
  }
  if (detail.aliases && detail.aliases.length > 0) {
    frontmatter.push(`aliases: ${yamlSafeArr(detail.aliases)}`)
  }
  frontmatter.push(
    `category: ${detail.category}`,
    `priority: ${detail.priority}`,
    `token_budget: ${detail.token_budget}`,
    "triggers:",
    `  keywords: ${yamlSafeArr(detail.keywords)}`,
  )
  if (detail.tool_targets.length > 0) {
    frontmatter.push("  tool_target:", toolTargetsBlock)
  }
  if (detail.not_for && detail.not_for.length > 0) {
    frontmatter.push(`not_for: ${yamlSafeArr(detail.not_for)}`)
  }
  frontmatter.push(
    "anti_triggers:",
    `  keywords: ${yamlSafeArr(detail.anti_trigger_keywords)}`,
    "---",
  )

  return `${frontmatter.join("\n")}\n\n${detail.body}`
}

export function triggerBlobDownload(filename: string, blob: Blob): void {
  const url = URL.createObjectURL(blob)
  const anchor = document.createElement("a")
  anchor.href = url
  anchor.download = filename
  document.body.appendChild(anchor)
  anchor.click()
  document.body.removeChild(anchor)
  URL.revokeObjectURL(url)
}

export function downloadMarkdownFile(filename: string, content: string): void {
  const normalizedName = filename.endsWith(".md") ? filename : `${filename}.md`
  const blob = new Blob([content], { type: "text/markdown;charset=utf-8" })
  triggerBlobDownload(normalizedName, blob)
}

export async function exportSkillsAsZip(skills: SkillDetail[]): Promise<void> {
  const { default: JSZip } = await import("jszip")
  const zip = new JSZip()
  for (const detail of skills) {
    const safeId = detail.id.replace(/[^a-zA-Z0-9._-]+/g, "_") || "skill"
    zip.file(`${safeId}.md`, reconstructSkillContent(detail))
  }
  const blob = await zip.generateAsync({ type: "blob" })
  const dateStamp = new Date().toISOString().slice(0, 10)
  triggerBlobDownload(`neomind-skills-${dateStamp}.zip`, blob)
}

export async function readImportedMarkdownFiles(
  files: FileList | File[],
): Promise<Array<{ filename: string; content: string }>> {
  const list = Array.from(files)
  const results: Array<{ filename: string; content: string }> = []

  for (const file of list) {
    const lower = file.name.toLowerCase()
    if (lower.endsWith(".md")) {
      results.push({ filename: file.name, content: await file.text() })
      continue
    }
    if (lower.endsWith(".zip")) {
      const { default: JSZip } = await import("jszip")
      const zip = await JSZip.loadAsync(await file.arrayBuffer())
      const entries = Object.values(zip.files).filter(
        (entry) => !entry.dir && entry.name.toLowerCase().endsWith(".md"),
      )
      for (const entry of entries) {
        const baseName = entry.name.split("/").pop() || entry.name
        results.push({
          filename: baseName,
          content: await entry.async("string"),
        })
      }
    }
  }

  return results
}
