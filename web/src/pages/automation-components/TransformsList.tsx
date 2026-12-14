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
  Globe,
  Cpu,
  HardDrive,
  Download,
  MoreVertical,
  ArrowRight,
  Puzzle,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import { cn } from "@/lib/utils"
import { textMini } from "@/design-system/tokens/typography"
import { formatTimestamp } from "@/lib/utils/format"
import type { TransformAutomation, TransformScope } from "@/types"
import { useIsMobile } from "@/hooks/useMobile"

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
}

const SCOPE_CONFIG: Record<string, { label: string; icon: typeof Globe }> = {
  global: { label: "automation:transformBuilder.scopes.global", icon: Globe },
  device_type: { label: "automation:transformBuilder.scopes.deviceType", icon: Cpu },
  device: { label: "automation:transformBuilder.scopes.device", icon: HardDrive },
}

function listSubtitle(value?: string | null): string | null {
  const text = value?.trim()
  if (!text || text === "-") return null
  return text
}

export const ITEMS_PER_PAGE = 10

function getCodeSummary(jsCode?: string): string | null {
  if (!jsCode?.trim()) return null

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

  type ScopeInput =
    | TransformScope
    | { device_type?: string; type?: string; device?: string }
    | string
    | null
    | undefined

  function getScopeInfo(scope: ScopeInput): { label: string; icon: typeof Globe } {
    if (!scope || scope === "global") return SCOPE_CONFIG.global
    if (typeof scope === "object") {
      if ("device_type" in scope && scope.device_type) return SCOPE_CONFIG.device_type
      if ("device" in scope && scope.device) return SCOPE_CONFIG.device
    }
    return SCOPE_CONFIG.global
  }

  function getScopeLabel(scope: ScopeInput): string {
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
                  <div className="truncate text-heading font-medium">{transform.name}</div>
                  <p className="mt-1 truncate text-xs text-muted-foreground">
                    {getScopeLabel(transform.scope)}
                    {outputTag ? ` → ${outputTag}.*` : ""}
                  </p>
                </div>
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
        const subtitle =
          listSubtitle(transform.description) || listSubtitle(transform.intent)
        const scopeInfo = getScopeInfo(transform.scope)
        const ScopeIcon = scopeInfo.icon
        const codeSummary = getCodeSummary(transform.js_code)
        const extOp = transform.extension_operation
        const outputPrefix = transform.output_prefix?.trim()
        const hasExecuted = Boolean(transform.last_executed && transform.last_executed !== 0)
        const execCount = transform.execution_count || 0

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
                  <span className="truncate">{getScopeLabel(transform.scope)}</span>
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

            {/* Quick actions + Switch + overflow menu */}
            <div
              className="flex shrink-0 items-center gap-1.5"
              onClick={(e) => e.stopPropagation()}
            >
              <div className="hidden items-center gap-0.5 opacity-0 transition-opacity group-hover/row:opacity-100 focus-within:opacity-100 md:flex">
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
