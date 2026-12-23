import { useMemo, useState } from "react"
import { BookOpen, Check, Copy } from "lucide-react"
import type { SkillDetail } from "@/types/skill"
import { cn } from "@/lib/utils"
import { copyToClipboard } from "@/lib/clipboard"
import { textMini, textNano } from "@/design-system/tokens/typography"
import { Badge } from "@/components/ui/badge"
import { MarkdownMessage } from "../../MarkdownMessage"
import { CopyIdPill, InfoCell, SegmentedTabs } from "./shared"

interface SkillInspectorViewProps {
  skill: SkillDetail
  entityId?: string
  isZh: boolean
}

const CATEGORY_LABELS: Record<string, { zh: string; en: string }> = {
  device: { zh: "设备", en: "Device" },
  rule: { zh: "规则", en: "Rule" },
  agent: { zh: "代理", en: "Agent" },
  message: { zh: "消息", en: "Message" },
  extension: { zh: "扩展", en: "Extension" },
  general: { zh: "通用", en: "General" },
}

function getCategoryLabel(category: string, isZh: boolean): string {
  const entry = CATEGORY_LABELS[category.toLowerCase()]
  if (entry) return isZh ? entry.zh : entry.en
  return category || (isZh ? "通用" : "General")
}

function yamlScalar(s: string): string {
  if (/[\n\r,:{}[\]&*?|>!%@"`#]/.test(s) || s.trim() !== s || s === "") {
    return `"${s.replace(/\\/g, "\\\\").replace(/"/g, '\\"').replace(/\n/g, "\\n")}"`
  }
  return s
}

function yamlList(arr: string[]): string {
  return arr.length === 0 ? "[]" : `[${arr.map(yamlScalar).join(", ")}]`
}

function reconstructSkillSource(skill: SkillDetail): string {
  const lines: string[] = [
    "---",
    `id: ${yamlScalar(skill.id)}`,
    `name: ${yamlScalar(skill.name)}`,
  ]
  if (skill.summary?.trim()) {
    lines.push(`summary: ${yamlScalar(skill.summary.trim())}`)
  }
  if (skill.description?.trim()) {
    lines.push(`description: ${yamlScalar(skill.description.trim())}`)
  }
  lines.push(`category: ${skill.category}`)
  lines.push(`priority: ${skill.priority}`)
  lines.push(`token_budget: ${skill.token_budget}`)
  if (skill.aliases && skill.aliases.length > 0) {
    lines.push(`aliases: ${yamlList(skill.aliases)}`)
  }
  if (skill.not_for && skill.not_for.length > 0) {
    lines.push("not_for:")
    for (const item of skill.not_for) {
      lines.push(`  - ${yamlScalar(item)}`)
    }
  }
  lines.push("triggers:")
  lines.push(`  keywords: ${yamlList(skill.keywords ?? [])}`)
  if (skill.tool_targets && skill.tool_targets.length > 0) {
    lines.push("  tool_target:")
    for (const t of skill.tool_targets) {
      lines.push(`    - tool: ${yamlScalar(t.tool)}`)
      lines.push(`      actions: ${yamlList(t.actions ?? [])}`)
    }
  }
  lines.push("anti_triggers:")
  lines.push(`  keywords: ${yamlList(skill.anti_trigger_keywords ?? [])}`)
  lines.push("---")

  const body = skill.body ?? ""
  return body ? `${lines.join("\n")}\n\n${body}` : lines.join("\n")
}

export function SkillInspectorView({
  skill,
  entityId,
  isZh,
}: SkillInspectorViewProps) {
  const [tab, setTab] = useState<"preview" | "metadata">("preview")
  const [copiedBody, setCopiedBody] = useState(false)
  const [copiedSource, setCopiedSource] = useState(false)

  const displayId = skill.id || entityId || ""
  const isBuiltin = skill.origin === "builtin"
  const isExtension = skill.origin === "extension"
  const categoryLabel = getCategoryLabel(skill.category, isZh)
  const blurb = skill.summary?.trim() || skill.description?.trim() || ""
  const bodyText = skill.body ?? ""
  const bodyChars = bodyText.length

  const aliases = skill.aliases ?? []
  const keywords = skill.keywords ?? []
  const toolTargets = skill.tool_targets ?? []
  const antiTriggers = skill.anti_trigger_keywords ?? []
  const notFor = skill.not_for ?? []

  const hasAnyTriggerOrBoundary =
    keywords.length > 0 ||
    aliases.length > 0 ||
    toolTargets.length > 0 ||
    antiTriggers.length > 0 ||
    notFor.length > 0

  const rawSource = useMemo(() => reconstructSkillSource(skill), [skill])

  const handleCopyBody = () => {
    void copyToClipboard(bodyText).catch(() => {})
    setCopiedBody(true)
    window.setTimeout(() => setCopiedBody(false), 1400)
  }

  const handleCopySource = () => {
    void copyToClipboard(rawSource).catch(() => {})
    setCopiedSource(true)
    window.setTimeout(() => setCopiedSource(false), 1400)
  }

  return (
    <div className="space-y-4">
      {/* Hero Summary Card */}
      <div className="space-y-3 rounded-xl border border-border bg-card p-3.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-1.5">
            <Badge
              variant="outline"
              className="gap-1.5 font-normal"
            >
              <span
                className={cn(
                  "h-1.5 w-1.5 rounded-full",
                  isBuiltin
                    ? "bg-muted-foreground"
                    : isExtension
                      ? "bg-info"
                      : "bg-success"
                )}
                aria-hidden="true"
              />
              {isBuiltin
                ? isZh
                  ? "内置"
                  : "Builtin"
                : isExtension
                  ? isZh
                    ? "扩展"
                    : "Extension"
                  : isZh
                    ? "自定义"
                    : "Custom"}
            </Badge>
            <Badge variant="secondary" className="font-normal">
              {categoryLabel}
            </Badge>
          </div>
          <CopyIdPill id={displayId} isZh={isZh} />
        </div>

        {blurb && (
          <p className="text-xs leading-relaxed text-muted-foreground">
            {blurb}
          </p>
        )}

        <div className="grid grid-cols-3 gap-2.5 border-t border-border pt-2.5">
          <InfoCell
            label={isZh ? "分类" : "Category"}
            value={categoryLabel}
          />
          <InfoCell
            label={isZh ? "优先级" : "Priority"}
            value={String(skill.priority)}
          />
          <InfoCell
            label={isZh ? "Token 预算" : "Token Budget"}
            value={String(skill.token_budget)}
          />
        </div>
      </div>

      {/* Segmented Tabs */}
      <SegmentedTabs
        value={tab}
        onChange={setTab}
        items={[
          {
            id: "preview",
            label: isZh ? "文档预览" : "Preview",
          },
          {
            id: "metadata",
            label: isZh ? "元数据与触发" : "Metadata",
          },
        ]}
      />

      {tab === "preview" ? (
        <div className="rounded-xl border border-border bg-card">
          <div className="flex items-center justify-between border-b border-border px-3.5 py-2">
            <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
              <BookOpen className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              <span>
                {isZh
                  ? `${bodyChars} 字符`
                  : `${bodyChars} chars`}
              </span>
            </div>
            {bodyText.trim().length > 0 && (
              <button
                type="button"
                onClick={handleCopyBody}
                className="inline-flex h-6 min-h-0 min-w-0 items-center gap-1 rounded-md border border-border bg-muted-20 px-2 text-xs text-muted-foreground transition-colors hover:bg-muted-30 hover:text-foreground"
              >
                {copiedBody ? (
                  <Check className="h-3 w-3 text-success" aria-hidden="true" />
                ) : (
                  <Copy className="h-3 w-3 opacity-75" aria-hidden="true" />
                )}
                <span>
                  {copiedBody
                    ? isZh
                      ? "已复制"
                      : "Copied"
                    : isZh
                      ? "复制正文"
                      : "Copy"}
                </span>
              </button>
            )}
          </div>
          <div className="px-3.5 py-3">
            {bodyText.trim().length > 0 ? (
              <MarkdownMessage content={bodyText} variant="assistant" />
            ) : (
              <p className="py-4 text-center text-xs text-muted-foreground">
                {isZh ? "暂无 Markdown 正文内容" : "No Markdown body content"}
              </p>
            )}
          </div>
        </div>
      ) : (
        <div className="space-y-3">
          {!hasAnyTriggerOrBoundary && (
            <div className="rounded-xl border border-dashed border-border bg-muted-20 px-3.5 py-3 text-xs text-muted-foreground">
              {isZh
                ? "未配置额外触发条件或限制，按技能描述与语义检索匹配。"
                : "No extra triggers or boundaries configured; matched via summary and content search."}
            </div>
          )}

          {keywords.length > 0 && (
            <div className="space-y-2 rounded-xl border border-border bg-card p-3.5">
              <div className={cn(textMini, "text-muted-foreground")}>
                {isZh ? "触发关键词" : "Trigger Keywords"}
              </div>
              <div className="flex flex-wrap gap-1.5">
                {keywords.map((kw) => (
                  <span
                    key={kw}
                    className="inline-flex items-center rounded-md border border-border bg-muted-20 px-2 py-0.5 text-xs text-foreground"
                  >
                    {kw}
                  </span>
                ))}
              </div>
            </div>
          )}

          {aliases.length > 0 && (
            <div className="space-y-2 rounded-xl border border-border bg-card p-3.5">
              <div className={cn(textMini, "text-muted-foreground")}>
                {isZh ? "别名 (Aliases)" : "Aliases"}
              </div>
              <div className="flex flex-wrap gap-1.5">
                {aliases.map((alias) => (
                  <span
                    key={alias}
                    className="inline-flex items-center rounded-md border border-border bg-muted-20 px-2 py-0.5 font-mono text-xs text-foreground"
                  >
                    {alias}
                  </span>
                ))}
              </div>
            </div>
          )}

          {toolTargets.length > 0 && (
            <div className="space-y-2 rounded-xl border border-border bg-card p-3.5">
              <div className={cn(textMini, "text-muted-foreground")}>
                {isZh ? "工具匹配提示" : "Tool Target Hints"}
              </div>
              <div className="space-y-2">
                {toolTargets.map((target) => (
                  <div
                    key={target.tool}
                    className="flex flex-wrap items-center gap-1.5 rounded-lg border border-border bg-muted-20 px-2.5 py-2"
                  >
                    <span className="font-mono text-xs font-medium text-foreground">
                      {target.tool}
                    </span>
                    {target.actions?.map((act) => (
                      <span
                        key={act}
                        className={cn(
                          textNano,
                          "rounded bg-muted-30 px-1.5 py-0.5 font-mono text-muted-foreground"
                        )}
                      >
                        {act}
                      </span>
                    ))}
                  </div>
                ))}
              </div>
            </div>
          )}

          {antiTriggers.length > 0 && (
            <div className="space-y-2 rounded-xl border border-border bg-card p-3.5">
              <div className={cn(textMini, "text-muted-foreground")}>
                {isZh ? "排除关键词" : "Anti-Trigger Keywords"}
              </div>
              <div className="flex flex-wrap gap-1.5">
                {antiTriggers.map((kw) => (
                  <span
                    key={kw}
                    className="inline-flex items-center rounded-md border border-border bg-muted-20 px-2 py-0.5 text-xs text-muted-foreground"
                  >
                    {kw}
                  </span>
                ))}
              </div>
            </div>
          )}

          {notFor.length > 0 && (
            <div className="space-y-2 rounded-xl border border-border bg-card p-3.5">
              <div className={cn(textMini, "text-muted-foreground")}>
                {isZh ? "适用边界 (Not For)" : "Boundaries (Not For)"}
              </div>
              <ul className="space-y-1 text-xs leading-relaxed text-muted-foreground">
                {notFor.map((item) => (
                  <li key={item} className="flex items-start gap-1.5">
                    <span aria-hidden="true" className="mt-0.5 opacity-60">•</span>
                    <span>{item}</span>
                  </li>
                ))}
              </ul>
            </div>
          )}

          {/* Raw Frontmatter + Markdown Source */}
          <div className="rounded-xl border border-border bg-card">
            <div className="flex items-center justify-between border-b border-border px-3.5 py-2">
              <span className={cn(textMini, "text-muted-foreground")}>
                {isZh ? "完整源文件 (YAML + Markdown)" : "Raw Source (YAML + Markdown)"}
              </span>
              <button
                type="button"
                onClick={handleCopySource}
                className="inline-flex h-6 min-h-0 min-w-0 items-center gap-1 rounded-md border border-border bg-muted-20 px-2 text-xs text-muted-foreground transition-colors hover:bg-muted-30 hover:text-foreground"
              >
                {copiedSource ? (
                  <Check className="h-3 w-3 text-success" aria-hidden="true" />
                ) : (
                  <Copy className="h-3 w-3 opacity-75" aria-hidden="true" />
                )}
                <span>
                  {copiedSource
                    ? isZh
                      ? "已复制"
                      : "Copied"
                    : isZh
                      ? "复制全文"
                      : "Copy All"}
                </span>
              </button>
            </div>
            <pre className="max-h-72 overflow-x-auto overflow-y-auto p-3.5 font-mono text-xs leading-relaxed text-foreground">
              {rawSource}
            </pre>
          </div>
        </div>
      )}
    </div>
  )
}
