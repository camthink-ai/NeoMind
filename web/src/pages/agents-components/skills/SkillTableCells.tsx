import type { TFunction } from "i18next"
import { Hash } from "lucide-react"
import { Badge } from "@/components/ui/badge"
import { cn } from "@/lib/utils"
import { categoryConfig, type SkillRow } from "./skillImportExport"

export function getSkillTableColumns(t: TFunction<"agents">) {
  return [
    { key: "name", label: t("agents:skills.columnSkill") },
    { key: "category", label: t("agents:skills.columnCategory"), width: "w-28" },
    {
      key: "priority",
      label: (
        <div className="flex items-center gap-1">
          <Hash className="h-4 w-4" />
          {t("agents:skills.columnPriority")}
        </div>
      ),
      align: "center" as const,
      width: "w-20",
    },
    { key: "keywords", label: t("agents:skills.columnKeywords") },
    {
      key: "usage",
      label: t("agents:skills.columnUsage"),
      align: "right" as const,
      width: "w-24",
    },
    {
      key: "body_length",
      label: t("agents:skills.columnSize"),
      align: "right" as const,
      width: "w-24",
    },
  ]
}

export function renderSkillMobileBody(row: SkillRow, t: TFunction<"agents">) {
  const catConf = categoryConfig[row.category] || categoryConfig.general
  return (
    <div className="flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground">
      <span className="truncate">{catConf.label}</span>
      <span aria-hidden="true">·</span>
      <span className="shrink-0">
        {t("agents:skills.columnPriority")} {row.priority}
      </span>
      <span aria-hidden="true">·</span>
      <span className="shrink-0 tabular-nums">
        {t("agents:skills.hitsCount", { count: row.hit_count ?? 0 })}
      </span>
      <span className="ml-auto shrink-0 font-mono">
        {row.body_length > 1024
          ? `${(row.body_length / 1024).toFixed(1)} KB`
          : `${row.body_length} B`}
      </span>
    </div>
  )
}

export function renderSkillTableCell(
  columnKey: string,
  row: SkillRow,
  t: TFunction<"agents">,
) {
  const catConf = categoryConfig[row.category] || categoryConfig.general
  const Icon = catConf.icon

  switch (columnKey) {
    case "name":
      return (
        <div className="flex items-center gap-2.5">
          <div
            className={cn(
              "hidden w-8 h-8 rounded-lg items-center justify-center shrink-0 md:flex",
              catConf.color,
            )}
          >
            <Icon className="h-4 w-4" />
          </div>
          <div className="font-medium text-sm truncate min-w-0">{row.name}</div>
        </div>
      )
    case "category":
      return (
        <Badge variant="outline" className={cn("h-6 gap-1", catConf.color)}>
          <Icon className="h-3 w-3" />
          {catConf.label}
        </Badge>
      )
    case "priority":
      return (
        <Badge variant="secondary" className="font-mono">
          {row.priority}
        </Badge>
      )
    case "keywords":
      if (row.keywords.length === 0) {
        return <span className="text-xs text-muted-foreground">—</span>
      }
      return (
        <div className="flex flex-wrap gap-1">
          {row.keywords.slice(0, 3).map((kw, i) => (
            <span key={i} className="text-xs bg-muted px-1.5 py-0.5 rounded">
              {kw}
            </span>
          ))}
          {row.keywords.length > 3 && (
            <span className="text-xs text-muted-foreground self-center">
              +{row.keywords.length - 3}
            </span>
          )}
        </div>
      )
    case "usage": {
      const hits = row.hit_count ?? 0
      const lastUsed =
        row.last_used_at && row.last_used_at > 0
          ? new Date(row.last_used_at * 1000).toLocaleString()
          : undefined
      if (hits <= 0) {
        return <span className="text-xs text-muted-foreground">—</span>
      }
      return (
        <span
          className="text-xs text-muted-foreground font-mono tabular-nums"
          title={lastUsed}
        >
          {t("agents:skills.hitsCount", { count: hits })}
        </span>
      )
    }
    case "body_length":
      return (
        <span className="text-xs text-muted-foreground font-mono">
          {row.body_length > 1024
            ? `${(row.body_length / 1024).toFixed(1)} KB`
            : `${row.body_length} B`}
        </span>
      )
    default:
      return null
  }
}
