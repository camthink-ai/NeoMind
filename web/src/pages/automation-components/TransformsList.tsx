/**
 * Transforms List - Monochrome two-line rows with scope, output, code summary & quick actions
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
  Trash2,
  Workflow,
  Download,
  MoreVertical,
  ArrowRight,
  Puzzle,
  History,
  Sparkles,
  Terminal,
  User,
  AlertTriangle,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import { cn } from "@/lib/utils"
import { textMini } from "@/design-system/tokens/typography"
import { formatTimestamp } from "@/lib/utils/format"
import type { TransformAutomation } from "@/types"
import { useIsMobile } from "@/hooks/useMobile"
import {
  formatTransformSubtitle,
  getCodeSummary,
  getTransformScopeInfo,
  getTransformScopeLabel,
  resolveTransformOrigin,
} from "./transformUtils"

interface TransformsListProps {
  transforms: TransformAutomation[]
  loading: boolean
  paginatedTransforms?: TransformAutomation[]
  page?: number
  onPageChange?: (page: number) => void
  onEdit: (transform: TransformAutomation) => void
  onDelete: (transform: TransformAutomation) => void
  onToggleStatus: (transform: TransformAutomation) => void
  onExport?: (transform: TransformAutomation) => void
  onViewHistory?: (transform: TransformAutomation) => void
}

export const ITEMS_PER_PAGE = 10

export function TransformsList({
  transforms,
  loading,
  paginatedTransforms: propsPaginatedTransforms,
  page: propsPage,
  onPageChange,
  onEdit,
  onDelete,
  onToggleStatus,
  onExport,
  onViewHistory,
}: TransformsListProps) {
  const { t } = useTranslation(["common", "automation"])
  const isMobile = useIsMobile()
  const [internalPage, setInternalPage] = useState(1)

  const page = propsPage ?? internalPage
  const _setPage = onPageChange ?? setInternalPage

  const startIndex = (page - 1) * ITEMS_PER_PAGE
  const endIndex = startIndex + ITEMS_PER_PAGE
  const paginatedTransforms =
    propsPaginatedTransforms ??
    (isMobile
      ? transforms.slice(0, page * ITEMS_PER_PAGE)
      : transforms.slice(startIndex, endIndex))

  const emptyState = (
    <EmptyStateCard>
      <EmptyState
        title={t("automation:emptyTransforms.title", "No transforms")}
        description={t(
          "automation:emptyTransforms.description",
          "Create your first transform to process device data",
        )}
      />
    </EmptyStateCard>
  )

  return isMobile ? (
    <div className="space-y-2">
      {loading &&
        paginatedTransforms.length === 0 &&
        [0, 1, 2].map((i) => (
          <div
            key={i}
            className="space-y-2 rounded-2xl border border-border bg-card px-4 py-3.5"
          >
            <div className="flex items-center justify-between gap-3">
              <Skeleton className="h-4 w-36" />
              <Skeleton className="h-5 w-9 rounded-full" />
            </div>
            <Skeleton className="h-3 w-48" />
          </div>
        ))}
      {paginatedTransforms.length === 0 && !loading ? emptyState : null}
      {paginatedTransforms.map((transform) => {
        const outputTag = transform.output_prefix?.trim()
        const execCount = transform.execution_count || 0
        const isMissingCode =
          !transform.js_code?.trim() &&
          !transform.extension_operation &&
          (!Array.isArray(transform.operations) || transform.operations.length === 0)
        const originInfo = resolveTransformOrigin(transform)
        const originLabel =
          originInfo.kind === "agent"
            ? t("automation:transformOrigin.agent", "AI Assistant")
            : originInfo.kind === "user"
              ? t("automation:transformOrigin.user", "User")
              : originInfo.label
        return (
          <Card
            key={transform.id}
            className={cn(
              "cursor-pointer overflow-hidden rounded-2xl border border-border bg-card shadow-none transition-colors active:bg-muted",
              !transform.enabled && "opacity-75",
            )}
            onClick={() => onEdit(transform)}
          >
            <div className="px-4 py-3.5">
              <div className="flex items-center gap-2.5">
                <span
                  className={cn(
                    "h-2 w-2 shrink-0 rounded-full",
                    transform.enabled ? "bg-emerald-500" : "bg-muted-foreground/40",
                  )}
                />
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-1.5 min-w-0">
                    <span className="truncate text-heading font-medium">{transform.name}</span>
                    <Badge variant="outline" className={cn(textMini, "shrink-0 font-normal text-muted-foreground")}>
                      {originLabel}
                    </Badge>
                  </div>
                  <div className="mt-1 flex flex-wrap items-center gap-1.5">
                    <p className="truncate text-xs text-muted-foreground">
                      {getTransformScopeLabel(transform.scope, t)}
                      {outputTag ? ` → ${outputTag}.*` : ""}
                      {execCount > 0 ? ` · ${execCount}×` : ""}
                    </p>
                    {isMissingCode && (
                      <Badge
                        variant="outline"
                        className={cn(textMini, "gap-1 border-error bg-error-light font-normal text-error")}
                      >
                        <AlertTriangle className="h-3 w-3 shrink-0" />
                        <span>{t("automation:transformList.emptyCode", "Empty code")}</span>
                      </Badge>
                    )}
                  </div>
                </div>
                {onViewHistory && (
                  <IconButton
                    size="sm"
                    title={t("automation:executionHistory")}
                    aria-label={t("automation:executionHistory")}
                    onClick={(e) => {
                      e.stopPropagation()
                      onViewHistory(transform)
                    }}
                  >
                    <History className="h-3.5 w-3.5" />
                  </IconButton>
                )}
                <Switch
                  checked={transform.enabled}
                  onCheckedChange={() => onToggleStatus(transform)}
                  onClick={(e) => e.stopPropagation()}
                />
              </div>
            </div>
          </Card>
        )
      })}
    </div>
  ) : loading && paginatedTransforms.length === 0 ? (
    <div className="divide-y divide-glass-border overflow-hidden rounded-xl border border-border bg-card">
      {Array.from({ length: 6 }).map((_, i) => (
        <div key={i} className="flex items-center gap-4 px-5 py-3.5">
          <Skeleton className="h-9 w-9 shrink-0 rounded-lg" />
          <div className="flex-1 space-y-2">
            <Skeleton className="h-4 w-44" />
            <Skeleton className="h-5 w-52 rounded-md" />
          </div>
          <Skeleton className="hidden h-4 w-36 lg:block" />
          <Skeleton className="h-5 w-9 rounded-full" />
        </div>
      ))}
    </div>
  ) : paginatedTransforms.length === 0 ? (
    emptyState
  ) : (
    <div className="divide-y divide-glass-border overflow-hidden rounded-xl border border-border bg-card">
      {paginatedTransforms.map((transform) => {
        const subtitle = formatTransformSubtitle(transform)
        const scopeInfo = getTransformScopeInfo(transform.scope)
        const ScopeIcon = scopeInfo.icon
        const extOp = transform.extension_operation
        const outputPrefix = transform.output_prefix?.trim()
        const hasExecuted = Boolean(transform.last_executed && transform.last_executed !== 0)
        const execCount = transform.execution_count || 0
        const originInfo = resolveTransformOrigin(transform)
        const codeSummary = getCodeSummary(transform.js_code, originInfo.kind)
        const isMissingCode =
          !transform.js_code?.trim() &&
          !extOp &&
          (!Array.isArray(transform.operations) || transform.operations.length === 0)
        const originLabel =
          originInfo.kind === "agent"
            ? t("automation:transformOrigin.agent", "AI Assistant")
            : originInfo.kind === "user"
              ? t("automation:transformOrigin.user", "User")
              : originInfo.label
        const OriginIcon =
          originInfo.kind === "extension"
            ? Puzzle
            : originInfo.kind === "agent"
              ? Sparkles
              : originInfo.kind === "cli"
                ? Terminal
                : User

        return (
          <div
            key={transform.id}
            role="button"
            tabIndex={0}
            onClick={() => onEdit(transform)}
            onKeyDown={(e) => {
              if (e.target !== e.currentTarget) return
              if (e.key === "Enter" || e.key === " ") {
                e.preventDefault()
                onEdit(transform)
              }
            }}
            className={cn(
              "no-press-scale group/row flex cursor-pointer items-center gap-4 px-5 py-3.5 transition-colors duration-fast hover:bg-muted-20 active:bg-muted-30",
              !transform.enabled && "opacity-75",
            )}
          >
            {/* Icon */}
            <div
              className={cn(
                "flex h-9 w-9 shrink-0 items-center justify-center rounded-lg border border-border",
                transform.enabled
                  ? "bg-muted-30 text-foreground"
                  : "bg-muted/30 text-muted-foreground",
              )}
            >
              <Workflow className="h-4 w-4" strokeWidth={1.75} />
            </div>

            {/* Main 2-line content: Name + Scope -> Output / Code */}
            <div className="min-w-0 flex-1 space-y-1.5">
              <div className="flex min-w-0 items-center gap-2">
                <span
                  className={cn(
                    "h-2 w-2 shrink-0 rounded-full",
                    transform.enabled ? "bg-emerald-500" : "bg-muted-foreground/40",
                  )}
                />
                <span className="truncate text-sm font-medium text-foreground">
                  {transform.name}
                </span>
                <Badge
                  variant="outline"
                  className={cn(
                    textMini,
                    "shrink-0 gap-1 border-glass-border bg-muted-20 font-normal text-muted-foreground",
                  )}
                  title={`${t("automation:transformOrigin.label", "Origin")}: ${originLabel}`}
                >
                  <OriginIcon className="h-3 w-3 shrink-0" />
                  <span>{originLabel}</span>
                </Badge>
                {subtitle && (
                  <span className="truncate text-xs text-muted-foreground">{subtitle}</span>
                )}
              </div>

              <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                <Badge
                  variant="outline"
                  className="max-w-full gap-1 border-glass-border bg-muted-20 text-xs font-normal text-muted-foreground"
                >
                  <ScopeIcon className="h-3 w-3 shrink-0" />
                  <span className="truncate">{getTransformScopeLabel(transform.scope, t)}</span>
                </Badge>

                {(outputPrefix || codeSummary || extOp) && (
                  <ArrowRight
                    className="h-3 w-3 shrink-0 text-muted-foreground"
                    aria-hidden="true"
                  />
                )}

                {outputPrefix && (
                  <code className="shrink-0 rounded-md border border-glass-border bg-muted-30 px-2 py-0.5 font-mono text-xs text-foreground">
                    {outputPrefix}.*
                  </code>
                )}

                {extOp && (
                  <Badge
                    variant="outline"
                    className="max-w-[240px] gap-1 border-glass-border bg-muted-20 font-mono text-xs font-normal text-muted-foreground"
                  >
                    <Puzzle className="h-3 w-3 shrink-0" />
                    <span className="truncate">
                      {extOp.extension_id}:{extOp.command}
                    </span>
                  </Badge>
                )}

                {isMissingCode && (
                  <Badge
                    variant="outline"
                    className="gap-1 border-error bg-error-light text-xs font-normal text-error"
                  >
                    <AlertTriangle className="h-3 w-3 shrink-0" />
                    <span>{t("automation:transformList.emptyCode", "Empty code")}</span>
                  </Badge>
                )}

                {codeSummary && (
                  <code
                    className="max-w-[300px] truncate rounded-md border border-glass-border bg-muted-30 px-2 py-0.5 font-mono text-xs text-muted-foreground"
                    title={transform.js_code}
                  >
                    {codeSummary}
                  </code>
                )}
              </div>
            </div>

            {/* Aligned right meta column */}
            {onViewHistory ? (
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation()
                  onViewHistory(transform)
                }}
                title={t("automation:executionHistory")}
                className="hidden w-44 shrink-0 flex-col items-end gap-0.5 rounded-md border border-transparent px-2 py-1 text-right text-xs tabular-nums text-muted-foreground transition-colors hover:border-border hover:bg-muted-50 hover:text-foreground lg:flex"
              >
                <span className="truncate">
                  {hasExecuted
                    ? formatTimestamp(transform.last_executed ?? undefined)
                    : formatTimestamp(transform.created_at)}
                </span>
                <span className={cn(textMini, "inline-flex items-center gap-1 truncate text-muted-foreground/80")}>
                  <History className="h-3 w-3 shrink-0 opacity-70" />
                  <span>
                    {hasExecuted
                      ? `${t("automation:lastExecution")} · ${execCount}×`
                      : t("automation:executionHistory")}
                  </span>
                </span>
              </button>
            ) : (
              <div className="hidden w-44 shrink-0 flex-col items-end gap-0.5 text-xs tabular-nums text-muted-foreground lg:flex">
                <span className="truncate">
                  {hasExecuted
                    ? formatTimestamp(transform.last_executed ?? undefined)
                    : formatTimestamp(transform.created_at)}
                </span>
                <span className={cn(textMini, "truncate text-muted-foreground/80")}>
                  {hasExecuted
                    ? `${t("automation:lastExecution")} · ${execCount}×`
                    : t("common:createdAt")}
                </span>
              </div>
            )}

            {/* Quick actions + Switch + overflow menu */}
            <div
              className="flex shrink-0 items-center gap-1.5"
              onClick={(e) => e.stopPropagation()}
            >
              <div className="hidden items-center gap-0.5 opacity-0 transition-opacity group-hover/row:opacity-100 focus-within:opacity-100 md:flex">
                {onViewHistory && (
                  <IconButton
                    size="sm"
                    title={t("automation:executionHistory")}
                    aria-label={t("automation:executionHistory")}
                    onClick={() => onViewHistory(transform)}
                  >
                    <History className="h-3.5 w-3.5" />
                  </IconButton>
                )}
                <IconButton
                  size="sm"
                  title={t("common:edit")}
                  aria-label={t("common:edit")}
                  onClick={() => onEdit(transform)}
                >
                  <Edit className="h-3.5 w-3.5" />
                </IconButton>
                {onExport && (
                  <IconButton
                    size="sm"
                    title={t("common:export")}
                    aria-label={t("common:export")}
                    onClick={() => onExport(transform)}
                  >
                    <Download className="h-3.5 w-3.5" />
                  </IconButton>
                )}
              </div>
              <Switch
                checked={transform.enabled}
                onCheckedChange={() => onToggleStatus(transform)}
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
                  {onViewHistory && (
                    <DropdownMenuItem onClick={() => onViewHistory(transform)} className="gap-2">
                      <History className="h-4 w-4 shrink-0" />
                      <span>{t("automation:executionHistory")}</span>
                    </DropdownMenuItem>
                  )}
                  <DropdownMenuItem onClick={() => onEdit(transform)} className="gap-2">
                    <Edit className="h-4 w-4 shrink-0" />
                    <span>{t("common:edit")}</span>
                  </DropdownMenuItem>
                  {onExport && (
                    <DropdownMenuItem onClick={() => onExport(transform)} className="gap-2">
                      <Download className="h-4 w-4 shrink-0" />
                      <span>{t("common:export")}</span>
                    </DropdownMenuItem>
                  )}
                  <DropdownMenuItem
                    onClick={() => onDelete(transform)}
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
}
