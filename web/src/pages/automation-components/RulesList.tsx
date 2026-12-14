/**
 * Rules List - Clean monochrome two-line rows with aligned metadata & quick actions
 */

import { useState } from "react"
import { Switch } from "@/components/ui/switch"
import { Badge } from "@/components/ui/badge"
import { Card } from "@/components/ui/card"
import { IconButton } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { EmptyState, EmptyStateCard } from "@/components/shared"
import {
  Edit,
  Play,
  Trash2,
  Bell,
  Sparkles,
  Zap,
  Timer,
  History,
  Download,
  MoreVertical,
  ArrowRight,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import type { Rule } from "@/types"
import { cn } from "@/lib/utils"
import { textMini } from "@/design-system/tokens/typography"
import { formatTimestamp } from "@/lib/utils/format"
import { useIsMobile } from "@/hooks/useMobile"
import { useToast } from "@/hooks/use-toast"
import { RuleHistoryDialog } from "./RuleHistoryDialog"
import {
  listSubtitle,
  formatConditionDisplay,
  parseForClause,
  parseActionsFromDSL,
} from "./ruleListHelpers"

interface RulesListProps {
  rules: Rule[]
  loading: boolean
  paginatedRules?: Rule[]
  page?: number
  onPageChange?: (page: number) => void
  onView: (rule: Rule) => void
  onEdit: (rule: Rule) => void
  onDelete: (rule: Rule) => void
  onToggleStatus: (rule: Rule) => void
  onExecute: (rule: Rule) => void
}

const ACTION_CONFIG: Record<string, { icon: typeof Zap; label: string }> = {
  execute: { icon: Zap, label: "automation:ruleBuilder.actionType.execute" },
  notify: { icon: Bell, label: "automation:ruleBuilder.actionType.notify" },
  trigger_agent: { icon: Sparkles, label: "automation:ruleBuilder.actionType.triggerAgent" },
  run_operator: { icon: Sparkles, label: "automation:ruleBuilder.actionType.runOperator" },
}

export const ITEMS_PER_PAGE = 10

export function RulesList({
  rules,
  loading,
  paginatedRules: propsPaginatedRules,
  page: propsPage,
  onPageChange,
  onView,
  onEdit,
  onDelete,
  onToggleStatus,
  onExecute,
}: RulesListProps) {
  const { t } = useTranslation(["common", "automation"])
  const isMobile = useIsMobile()
  const { toast } = useToast()
  const [internalPage, setInternalPage] = useState(1)
  const [historyRule, setHistoryRule] = useState<Rule | null>(null)
  const [showHistory, setShowHistory] = useState(false)

  const handleExportRule = async (rule: Rule) => {
    try {
      const { _source, ...rest } = rule as Rule & { _source?: unknown }
      void _source
      const data = JSON.stringify(rest, null, 2)
      const blob = new Blob([data], { type: "application/json" })
      const url = URL.createObjectURL(blob)
      const link = document.createElement("a")
      link.href = url
      const safeName =
        (rule.name || rule.id)
          .replace(/[^a-zA-Z0-9-_]+/g, "-")
          .replace(/-+/g, "-")
          .replace(/^-|-$/g, "")
          .slice(0, 64) || rule.id
      link.download = `rule-${safeName}.json`
      document.body.appendChild(link)
      link.click()
      document.body.removeChild(link)
      URL.revokeObjectURL(url)
      toast({ title: t("common:success"), description: `Exported ${rule.name}` })
    } catch {
      toast({
        title: t("common:failed"),
        description: "Failed to export rule",
        variant: "destructive",
      })
    }
  }

  const page = propsPage ?? internalPage
  const _setPage = onPageChange ?? setInternalPage

  const startIndex = (page - 1) * ITEMS_PER_PAGE
  const endIndex = startIndex + ITEMS_PER_PAGE
  const paginatedRules =
    propsPaginatedRules ??
    (isMobile
      ? rules.slice(0, page * ITEMS_PER_PAGE)
      : rules.slice(startIndex, endIndex))

  const emptyState = (
    <EmptyStateCard>
      <EmptyState
        title={t("automation:emptyRules.title", "No rules")}
        description={t(
          "automation:emptyRules.description",
          "Create your first rule to automate actions based on conditions",
        )}
      />
    </EmptyStateCard>
  )

  const content = isMobile ? (
    <div className="space-y-2">
      {loading &&
        paginatedRules.length === 0 &&
        [0, 1, 2].map((i) => (
          <div
            key={i}
            className="space-y-2 rounded-2xl border border-border bg-card px-4 py-3.5"
          >
            <div className="flex items-center justify-between gap-3">
              <Skeleton className="h-4 w-36" />
              <Skeleton className="h-5 w-9 rounded-full" />
            </div>
            <Skeleton className="h-3 w-52" />
          </div>
        ))}
      {paginatedRules.length === 0 && !loading ? emptyState : null}
      {paginatedRules.map((rule) => {
        const condition = formatConditionDisplay(rule)
        const actions =
          rule.actions && rule.actions.length > 0
            ? rule.actions
            : parseActionsFromDSL(rule.dsl_preview)
        const subtitle = condition.text !== "-" ? condition.full : listSubtitle(rule.description)

        return (
          <Card
            key={rule.id}
            className={cn(
              "cursor-pointer overflow-hidden rounded-2xl border border-border bg-card shadow-none transition-colors active:bg-muted",
              !rule.enabled && "opacity-75",
            )}
            onClick={() => onView(rule)}
          >
            <div className="px-4 py-3.5">
              <div className="flex items-center gap-2.5">
                <span
                  className={cn(
                    "h-2 w-2 shrink-0 rounded-full",
                    rule.enabled ? "bg-emerald-500" : "bg-muted-foreground/40",
                  )}
                />
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-2">
                    <span className="truncate text-heading font-medium">{rule.name}</span>
                    {actions.length > 0 && (
                      <Badge variant="outline" className={cn(textMini, "h-5 px-1.5 font-normal shrink-0")}>
                        {actions.length}
                      </Badge>
                    )}
                  </div>
                  {subtitle && (
                    <p
                      className="mt-1 truncate text-xs text-muted-foreground"
                      title={subtitle}
                    >
                      {subtitle}
                    </p>
                  )}
                </div>
                <Switch
                  checked={rule.enabled}
                  onCheckedChange={() => onToggleStatus(rule)}
                  onClick={(e) => e.stopPropagation()}
                />
              </div>
            </div>
          </Card>
        )
      })}
    </div>
  ) : loading && paginatedRules.length === 0 ? (
    <div className="divide-y divide-glass-border overflow-hidden rounded-xl border border-border bg-card">
      {Array.from({ length: 6 }).map((_, i) => (
        <div key={i} className="flex items-center gap-4 px-5 py-3.5">
          <Skeleton className="h-9 w-9 shrink-0 rounded-lg" />
          <div className="flex-1 space-y-2">
            <Skeleton className="h-4 w-48" />
            <div className="flex items-center gap-2">
              <Skeleton className="h-5 w-44 rounded-md" />
              <Skeleton className="h-5 w-20 rounded-md" />
            </div>
          </div>
          <Skeleton className="hidden h-4 w-36 lg:block" />
          <Skeleton className="h-5 w-9 rounded-full" />
        </div>
      ))}
    </div>
  ) : paginatedRules.length === 0 ? (
    emptyState
  ) : (
    <div className="divide-y divide-glass-border overflow-hidden rounded-xl border border-border bg-card">
      {paginatedRules.map((rule) => {
        const subtitle = listSubtitle(rule.description)
        const condition = formatConditionDisplay(rule)
        const forClause = parseForClause(rule)
        const actions =
          rule.actions && rule.actions.length > 0
            ? rule.actions
            : parseActionsFromDSL(rule.dsl_preview)
        const actionsCount = actions.length
        const firstActions = actions.slice(0, 2)
        const hasTriggered = rule.last_triggered && rule.last_triggered !== "-"
        const triggerCount = rule.trigger_count || 0
        const showCondition = condition.text !== "-" || actionsCount === 0

        return (
          <div
            key={rule.id}
            role="button"
            tabIndex={0}
            onClick={() => onView(rule)}
            onKeyDown={(e) => {
              if (e.target !== e.currentTarget) return
              if (e.key === "Enter" || e.key === " ") {
                e.preventDefault()
                onView(rule)
              }
            }}
            className={cn(
              "no-press-scale group/row flex cursor-pointer items-center gap-4 px-5 py-3.5 transition-colors duration-fast hover:bg-muted-20 active:bg-muted-30",
              !rule.enabled && "opacity-75",
            )}
          >
            {/* Icon */}
            <div
              className={cn(
                "flex h-9 w-9 shrink-0 items-center justify-center rounded-lg border border-border",
                rule.enabled
                  ? "bg-muted-30 text-foreground"
                  : "bg-muted/30 text-muted-foreground",
              )}
            >
              <Zap className="h-4 w-4" strokeWidth={1.75} />
            </div>

            {/* Main 2-line content */}
            <div className="min-w-0 flex-1 space-y-1.5">
              <div className="flex min-w-0 items-center gap-2">
                <span
                  className={cn(
                    "h-2 w-2 shrink-0 rounded-full",
                    rule.enabled ? "bg-emerald-500" : "bg-muted-foreground/40",
                  )}
                />
                <span className="truncate text-sm font-medium text-foreground">
                  {rule.name}
                </span>
                {subtitle && (
                  <span className="truncate text-xs text-muted-foreground">{subtitle}</span>
                )}
              </div>
              <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                {showCondition && (
                  <code
                    className="max-w-[340px] truncate rounded-md border border-glass-border bg-muted-30 px-2 py-0.5 font-mono text-xs text-foreground"
                    title={condition.full}
                  >
                    {condition.text === "-" ? (
                      <span className="text-muted-foreground">-</span>
                    ) : (
                      condition.text
                    )}
                  </code>
                )}
                {forClause && (
                  <Badge
                    variant="outline"
                    className="shrink-0 gap-1 border-glass-border bg-muted-20 text-xs font-normal text-muted-foreground"
                  >
                    <Timer className="h-3 w-3" />
                    {forClause.duration}
                    {forClause.unit}
                  </Badge>
                )}
                {actionsCount > 0 && (
                  <>
                    {showCondition && (
                      <ArrowRight
                        className="h-3 w-3 shrink-0 text-muted-foreground"
                        aria-hidden="true"
                      />
                    )}
                    {firstActions.map((action, i) => {
                      const config = ACTION_CONFIG[action.type] || ACTION_CONFIG.execute
                      const Icon = config.icon
                      return (
                        <Badge
                          key={i}
                          variant="outline"
                          className="gap-1 border-glass-border bg-muted-20 text-xs font-normal text-muted-foreground"
                        >
                          <Icon className="h-3 w-3" />
                          {t(config.label)}
                        </Badge>
                      )
                    })}
                    {actionsCount > 2 && (
                      <Badge
                        variant="outline"
                        className="border-glass-border bg-muted-20 text-xs font-normal text-muted-foreground"
                      >
                        +{actionsCount - 2}
                      </Badge>
                    )}
                  </>
                )}
              </div>
            </div>

            {/* Aligned right meta column */}
            <div className="hidden w-44 shrink-0 flex-col items-end gap-0.5 text-xs tabular-nums text-muted-foreground lg:flex">
              <span className="truncate">
                {hasTriggered
                  ? formatTimestamp(rule.last_triggered)
                  : formatTimestamp(rule.created_at)}
              </span>
              <span className={cn(textMini, "truncate text-muted-foreground/80")}>
                {hasTriggered
                  ? `${t("automation:lastTriggered")} · ${triggerCount}×`
                  : t("common:createdAt")}
              </span>
            </div>

            {/* Quick actions + Switch + overflow menu */}
            <div
              className="flex shrink-0 items-center gap-1.5"
              onClick={(e) => e.stopPropagation()}
            >
              <div className="hidden items-center gap-0.5 opacity-0 transition-opacity group-hover/row:opacity-100 focus-within:opacity-100 md:flex">
                <IconButton
                  size="sm"
                  title={t("automation:execute")}
                  aria-label={t("automation:execute")}
                  onClick={() => onExecute(rule)}
                >
                  <Play className="h-3.5 w-3.5" />
                </IconButton>
                <IconButton
                  size="sm"
                  title={t("automation:executionHistory", "History")}
                  aria-label={t("automation:executionHistory", "History")}
                  onClick={() => {
                    setHistoryRule(rule)
                    setShowHistory(true)
                  }}
                >
                  <History className="h-3.5 w-3.5" />
                </IconButton>
              </div>
              <Switch
                checked={rule.enabled}
                onCheckedChange={() => onToggleStatus(rule)}
              />
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <IconButton
                    size="sm"
                    aria-label={t("common:actions", { defaultValue: "Actions" })}
                    className="opacity-50 transition-opacity group-hover/row:opacity-100 focus-visible:opacity-100 data-[state=open]:opacity-100"
                  >
                    <MoreVertical className="h-4 w-4" />
                  </IconButton>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end" className="w-[160px]">
                  <DropdownMenuItem onClick={() => onEdit(rule)} className="gap-2">
                    <Edit className="h-4 w-4 shrink-0" />
                    <span>{t("common:edit")}</span>
                  </DropdownMenuItem>
                  <DropdownMenuItem onClick={() => onExecute(rule)} className="gap-2">
                    <Play className="h-4 w-4 shrink-0" />
                    <span>{t("automation:execute")}</span>
                  </DropdownMenuItem>
                  <DropdownMenuItem onClick={() => handleExportRule(rule)} className="gap-2">
                    <Download className="h-4 w-4 shrink-0" />
                    <span>{t("common:export")}</span>
                  </DropdownMenuItem>
                  <DropdownMenuItem
                    onClick={() => {
                      setHistoryRule(rule)
                      setShowHistory(true)
                    }}
                    className="gap-2"
                  >
                    <History className="h-4 w-4 shrink-0" />
                    <span>{t("automation:executionHistory", "History")}</span>
                  </DropdownMenuItem>
                  <DropdownMenuItem
                    onClick={() => onDelete(rule)}
                    className="gap-2 text-error focus:text-error"
                  >
                    <Trash2 className="h-4 w-4 shrink-0" />
                    <span>{t("common:delete")}</span>
                  </DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            </div>
          </div>
        )
      })}
    </div>
  )

  return (
    <>
      {content}
      <RuleHistoryDialog
        rule={historyRule}
        open={showHistory}
        onOpenChange={setShowHistory}
      />
    </>
  )
}
