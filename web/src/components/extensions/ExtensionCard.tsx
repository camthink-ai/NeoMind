import { Card, CardContent } from "@/components/ui/card"
import { Button } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import {
  MoreHorizontal,
  Trash,
  Terminal,
  Database,
  RefreshCw,
  EyeOff,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import { cn } from "@/lib/utils"
import { textNano, textMini } from "@/design-system/tokens/typography"
import type { Extension } from "@/types"
import { categoryIcon } from "./categoryIcon"

interface ExtensionCardProps {
  extension: Extension
  onUninstall?: () => void
  onDetails?: () => void
  onReload?: () => void
}

export function ExtensionCard({
  extension,
  onUninstall,
  onDetails,
  onReload,
}: ExtensionCardProps) {
  const { t } = useTranslation(["extensions", "common"])

  // Extension type has no category/icon field, so derive a scannable icon
  // from the id/name keywords (keeps a 20-extension grid distinguishable at
  // a glance instead of every card showing the same Code2 glyph).
  const CategoryIcon = categoryIcon(extension.id, extension.name)

  // toolsEnabled = master toggle for exposing commands to the agent.
  // The card only shows state; toggling lives in the details dialog to keep
  // the card height stable across on/off (no extra line, no alignment drift).
  const toolsEnabled = extension.ai_enabled !== false

  const hasError = extension.state === "Error"
  // Crashed = stopped by crash-loop, not on purpose — error-tinted, with the
  // crash reason on hover (backend: consecutive_crashes/last_crash_reason).
  // Only when the backend says Crashed (stopped by crash-loop). A RUNNING
  // extension with crash history must not show as Crashed — the old OR on
  // consecutive_crashes tinted healthy restarted extensions red.
  const hasCrashed = extension.state === "Crashed"
  const hasWarning = extension.state === "Warning"
  const isFailed = extension.state === "Failed" || extension.state === "Stopped"

  const displayState = hasError
    ? t('error', { defaultValue: 'Error' })
    : hasCrashed
      ? t('crashed', { defaultValue: 'Crashed' })
      : hasWarning
        ? t('warning', { defaultValue: 'Warning' })
        : isFailed
          ? extension.state
          : t('active', { defaultValue: 'Active' })

  const crashTitle = hasCrashed
    ? extension.last_crash_reason
      ? `${t('crashed', { defaultValue: 'Crashed' })} ×${extension.consecutive_crashes}: ${extension.last_crash_reason}`
      : t('crashedTooltip', { defaultValue: 'Stopped after repeated crashes' })
    : undefined

  const dotColor =
    hasError || hasCrashed
      ? "bg-error"
      : hasWarning
        ? "bg-warning"
        : isFailed
          ? "bg-muted-foreground"
          : "bg-success"

  return (
    <Card
      role="button"
      tabIndex={0}
      onClick={() => onDetails?.()}
      onKeyDown={(e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); onDetails?.() } }}
      className={cn(
        "group flex h-full cursor-pointer flex-col overflow-hidden rounded-xl border border-border bg-card shadow-none transition-colors hover:bg-muted-30",
        "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2",
      )}
    >
      <CardContent className="flex flex-1 flex-col p-4">
        <div className="flex min-w-0 items-start justify-between gap-2">
          <div className="flex min-w-0 flex-1 items-center gap-3">
            <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg border border-border bg-muted text-muted-foreground">
              <CategoryIcon className="h-4 w-4" strokeWidth={1.75} />
            </div>
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-2">
                <h3 className="truncate text-sm font-medium text-foreground" title={extension.name}>
                  {extension.name}
                </h3>
                <span
                  className="inline-flex shrink-0 items-center gap-1.5 rounded-full border border-border bg-muted px-2 py-0.5 text-[11px] font-medium text-muted-foreground"
                  title={crashTitle}
                >
                  <span className={cn("h-1.5 w-1.5 rounded-full", dotColor)} />
                  {displayState}
                </span>
              </div>
              <div className="mt-0.5 flex items-center gap-2">
                <span className={cn(textMini, "max-w-[180px] truncate font-mono text-muted-foreground")} title={extension.id}>
                  {extension.id}
                </span>
                {extension.version && (
                  <span className={cn(textNano, "shrink-0 text-muted-foreground")}>v{extension.version}</span>
                )}
              </div>
            </div>
          </div>
          <DropdownMenu>
            <DropdownMenuTrigger asChild onClick={(e) => e.stopPropagation()}>
              <Button
                variant="ghost"
                size="icon-sm"
                className="h-7 w-7 shrink-0 text-muted-foreground hover:text-foreground"
                aria-label={t('card.moreActions', { defaultValue: 'More actions' })}
              >
                <MoreHorizontal className="h-4 w-4" />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="w-40" onClick={(e) => e.stopPropagation()}>
              <DropdownMenuItem onClick={() => onReload?.()}>
                <RefreshCw className="mr-2 h-4 w-4" />
                {t('card.reload', { defaultValue: 'Reload' })}
              </DropdownMenuItem>
              <DropdownMenuItem onClick={() => onUninstall?.()} className="text-error">
                <Trash className="mr-2 h-4 w-4" />
                {t('card.uninstall', { defaultValue: "Uninstall" })}
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        </div>

        {/* Description / Error summary — two-line slot keeps grid card heights consistent. */}
        <div className="mt-3 min-h-[2.25rem]">
          {hasError && extension.last_error ? (
            <p className="line-clamp-2 break-words text-xs leading-relaxed text-error">
              {extension.last_error}
            </p>
          ) : extension.description ? (
            <p className="line-clamp-2 text-xs leading-relaxed text-muted-foreground">
              {extension.description}
            </p>
          ) : null}
        </div>
      </CardContent>

      {/* Footer: capabilities + (optional) AI-tools-off badge + author */}
      <div className="flex h-11 shrink-0 items-center gap-2.5 border-t border-border px-4">
        {extension.commands?.length > 0 && (
          <span className={cn(textMini, "flex shrink-0 items-center gap-1 text-muted-foreground")}>
            <Terminal className="h-3 w-3" />
            {extension.commands.length} {t('commandsLabel', { defaultValue: 'commands' })}
          </span>
        )}
        {extension.metrics?.length > 0 && (
          <span className={cn(textMini, "flex shrink-0 items-center gap-1 text-muted-foreground")}>
            <Database className="h-3 w-3" />
            {extension.metrics.length} {t('metricsLabel', { defaultValue: 'metrics' })}
          </span>
        )}
        {!toolsEnabled && (
          <span
            className="inline-flex shrink-0 items-center gap-1 rounded-md border border-border bg-muted px-1.5 py-0.5 text-[11px] text-muted-foreground"
            title={t('card.aiToolsOff', { defaultValue: 'Hidden from agent' })}
          >
            <EyeOff className="h-3 w-3" />
            {t('card.aiToolsOffShort', { defaultValue: 'AI off' })}
          </span>
        )}
        {extension.author && (
          <span className="ml-auto truncate text-[11px] text-muted-foreground" title={extension.author}>
            {t('card.byAuthor', { author: extension.author })}
          </span>
        )}
      </div>
    </Card>
  )
}
