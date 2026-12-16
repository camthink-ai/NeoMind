import type { ComponentProps } from "react"
import { useTranslation } from "react-i18next"
import { ChatComposer } from "../ChatComposer"
import { ContextActionStatus, type ContextActionState } from "../ContextActionStatus"
import { AuthorizeConfirmBar } from "../AuthorizeConfirmBar"
import { BulkDeleteConfirmCard, type PendingBulkDeleteConfirm } from "../BulkDeleteConfirmCard"
import { ActiveBackgroundTasksBar } from "../ActiveBackgroundTasksBar"
import type { PanelSendPhase } from "./panelTypes"

type ComposerPassThroughProps = Omit<
  ComponentProps<typeof ChatComposer>,
  "onSend" | "onKeyDown" | "placeholder" | "disabled" | "maxHeight"
>

export interface PanelComposerFooterProps extends ComposerPassThroughProps {
  contextAction: ContextActionState | null
  pendingAuthorizeConfirms: ComponentProps<typeof AuthorizeConfirmBar>["pending"]
  onConfirmAuthorize: ComponentProps<typeof AuthorizeConfirmBar>["onConfirm"]
  pendingBulkDeleteConfirm: PendingBulkDeleteConfirm | null
  onConfirmBulkDelete: ComponentProps<typeof BulkDeleteConfirmCard>["onConfirm"]
  onCancelBulkDelete: ComponentProps<typeof BulkDeleteConfirmCard>["onCancel"]
  activeBackgroundTasks: ComponentProps<typeof ActiveBackgroundTasksBar>["tasks"]
  onStopBackgroundTask: ComponentProps<typeof ActiveBackgroundTasksBar>["onStop"]
  deferredBackgroundTaskIds: string[]
  clearDeferredBackgroundTasks: () => void
  isHistoryLoading: boolean
  isCompacting: boolean
  sendPhase: PanelSendPhase
  onSendMessage: (override?: { message: string }) => Promise<boolean>
  onClose: () => void
}

export function PanelComposerFooter({
  contextAction,
  pendingAuthorizeConfirms,
  onConfirmAuthorize,
  pendingBulkDeleteConfirm,
  onConfirmBulkDelete,
  onCancelBulkDelete,
  activeBackgroundTasks,
  onStopBackgroundTask,
  deferredBackgroundTaskIds,
  clearDeferredBackgroundTasks,
  isHistoryLoading,
  isCompacting,
  sendPhase,
  onSendMessage,
  onClose,
  ...composerProps
}: PanelComposerFooterProps) {
  const { t } = useTranslation(["chat", "common"])
  const busy = composerProps.isStreaming || isHistoryLoading || sendPhase !== "idle"

  return (
    <div className="px-3 pt-3 pb-4 flex-shrink-0">
      <ContextActionStatus action={contextAction} />
      <AuthorizeConfirmBar
        pending={pendingAuthorizeConfirms}
        disabled={busy}
        onConfirm={onConfirmAuthorize}
      />
      {pendingBulkDeleteConfirm && !busy && (
        <BulkDeleteConfirmCard
          pending={pendingBulkDeleteConfirm}
          onConfirm={onConfirmBulkDelete}
          onCancel={onCancelBulkDelete}
        />
      )}
      <ActiveBackgroundTasksBar
        tasks={activeBackgroundTasks}
        onStop={onStopBackgroundTask}
        deferredTaskIds={deferredBackgroundTaskIds}
        continueDisabled={busy || isCompacting}
        onContinueDeferred={() => {
          void onSendMessage({
            message: t("backgroundTask.continuePrompt"),
          }).then((ok) => {
            if (ok) clearDeferredBackgroundTasks()
          })
        }}
      />
      <ChatComposer
        {...composerProps}
        placeholder={t("input.placeholder")}
        disabled={isHistoryLoading || sendPhase !== "idle"}
        maxHeight={128}
        onSend={() => {
          void onSendMessage()
        }}
        onKeyDown={(e) => {
          if (e.key === "Enter" && !e.shiftKey) {
            e.preventDefault()
            void onSendMessage()
          }
          if (e.key === "Escape") onClose()
        }}
      />
    </div>
  )
}
