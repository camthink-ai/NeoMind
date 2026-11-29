/**
 * High-risk bulk deletion confirmation card.
 *
 * Rendered above the chat composer when the backend's behavior-based
 * guardrail emits a `BulkDeleteConfirmRequest` WS event. Displays the exact
 * affected resource IDs, a permanent-deletion warning, and explicit
 * Confirm / Cancel actions. Clicking Confirm sends a follow-up confirmation
 * turn that unlocks the 1-turn-TTL `PendingBulkDelete` state slot on the
 * server; clicking Cancel dismisses the card and notifies the assistant so
 * follow-up tasks continue seamlessly.
 */

import { useTranslation } from "react-i18next"
import { AlertTriangle, Trash2, X } from "lucide-react"
import { Button } from "@/components/ui/button"

export interface PendingBulkDeleteConfirm {
  actionId: string
  domain: string
  targets: string[]
  message: string
}

interface BulkDeleteConfirmCardProps {
  pending: PendingBulkDeleteConfirm | null
  disabled?: boolean
  onConfirm: (pending: PendingBulkDeleteConfirm) => void
  onCancel: (pending: PendingBulkDeleteConfirm) => void
}

export function BulkDeleteConfirmCard({
  pending,
  disabled,
  onConfirm,
  onCancel,
}: BulkDeleteConfirmCardProps) {
  const { t } = useTranslation("chat")
  if (!pending) return null

  const count = pending.targets.length
  const domainLabel = t(`chat:bulkDeleteConfirm.domains.${pending.domain}`, {
    defaultValue: t(`chat:mention.${pending.domain}`, { defaultValue: pending.domain }),
  })

  return (
    <div
      className="mb-2.5 rounded-xl border border-error bg-card px-3.5 py-3 shadow-sm"
      role="alertdialog"
      aria-label={t("chat:bulkDeleteConfirm.title")}
    >
      <div className="flex items-start gap-2.5">
        <div className="mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-error-light text-error">
          <AlertTriangle className="h-4 w-4" aria-hidden="true" />
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-xs font-semibold text-error">
              {t("chat:bulkDeleteConfirm.title")}
            </span>
            <span className="rounded-md bg-error-light px-1.5 py-0.5 text-[11px] font-medium text-error">
              {domainLabel}
              {count > 0 ? ` · ${count}` : ""}
            </span>
          </div>
          <p className="mt-1 text-xs text-muted-foreground leading-relaxed">
            {pending.message || t("chat:bulkDeleteConfirm.warning")}
          </p>
          {count > 0 && (
            <div className="mt-2 flex max-h-28 flex-wrap gap-1.5 overflow-y-auto pr-0.5">
              {pending.targets.map((id) => (
                <code
                  key={id}
                  className="rounded-md border border-border bg-muted-20 px-2 py-0.5 text-[11px] font-mono text-foreground"
                >
                  {id}
                </code>
              ))}
            </div>
          )}
          <div className="mt-2.5 flex flex-wrap items-center gap-2">
            <Button
              type="button"
              size="sm"
              variant="destructive"
              disabled={disabled}
              className="h-7 gap-1.5 px-3 text-xs"
              onClick={() => onConfirm(pending)}
            >
              <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
              {count > 0
                ? t("chat:bulkDeleteConfirm.confirmWithCount", { count })
                : t("chat:bulkDeleteConfirm.confirm")}
            </Button>
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={disabled}
              className="h-7 gap-1 px-2.5 text-xs"
              onClick={() => onCancel(pending)}
            >
              <X className="h-3.5 w-3.5" aria-hidden="true" />
              {t("chat:bulkDeleteConfirm.cancel")}
            </Button>
          </div>
        </div>
      </div>
    </div>
  )
}
