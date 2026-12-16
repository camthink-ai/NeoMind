import type { ReactNode, RefObject } from "react"
import { Loader2 } from "lucide-react"
import { useTranslation } from "react-i18next"
import type { ConnectionState } from "@/lib/websocket"
import type { AuthorizeNewOperationConfirm } from "@/lib/chat/authorizeNewOperation"
import { ConnectionStatus } from "@/components/chat/ConnectionStatus"
import { ContextActionStatus, type ContextActionState } from "@/components/chat/ContextActionStatus"
import { AuthorizeConfirmBar } from "@/components/chat/AuthorizeConfirmBar"
import {
  BulkDeleteConfirmCard,
  type PendingBulkDeleteConfirm,
} from "@/components/chat/BulkDeleteConfirmCard"
import { ActiveBackgroundTasksBar } from "@/components/chat/ActiveBackgroundTasksBar"

interface ChatComposerDockProps {
  dockRef: RefObject<HTMLDivElement>
  connectionState: ConnectionState
  onManualReconnect: () => void
  isStreaming: boolean
  isLoadingSession: boolean
  isCompacting: boolean
  activeToolRound: number | null
  contextAction: ContextActionState | null
  pendingBulkDeleteConfirm: PendingBulkDeleteConfirm | null
  onConfirmBulkDelete: (pending: PendingBulkDeleteConfirm) => void
  onCancelBulkDelete: (pending: PendingBulkDeleteConfirm) => void
  pendingAuthorizeConfirms: AuthorizeNewOperationConfirm[]
  onConfirmAuthorize: (confirm: AuthorizeNewOperationConfirm) => void
  deferredBackgroundTaskIds: string[]
  onContinueDeferred: () => void
  composerEl: ReactNode
}

export function ChatComposerDock({
  dockRef,
  connectionState,
  onManualReconnect,
  isStreaming,
  isLoadingSession,
  isCompacting,
  activeToolRound,
  contextAction,
  pendingBulkDeleteConfirm,
  onConfirmBulkDelete,
  onCancelBulkDelete,
  pendingAuthorizeConfirms,
  onConfirmAuthorize,
  deferredBackgroundTaskIds,
  onContinueDeferred,
  composerEl,
}: ChatComposerDockProps) {
  const { t } = useTranslation("chat")

  return (
    <div
      ref={dockRef}
      className="chat-composer-dock pointer-events-none absolute inset-x-0 bottom-0 z-20 overflow-visible border-0 px-4 pt-6 sm:pb-[calc(1.5rem+env(safe-area-inset-bottom,0px))] sm:pt-7"
    >
      <div className="max-w-3xl mx-auto pointer-events-auto">
        {(connectionState.status === "error" || connectionState.status === "disconnected") && (
          <div className="flex justify-center mb-2">
            <ConnectionStatus state={connectionState} onManualReconnect={onManualReconnect} />
          </div>
        )}

        {isStreaming && activeToolRound !== null && (
          <div className="flex justify-center mb-2">
            <span className="inline-flex items-center gap-1.5 rounded-full border border-border/60 bg-background/85 px-2.5 py-0.5 text-xs text-muted-foreground shadow-xs backdrop-blur-sm">
              <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
              {t("chat:toolLoopProgress", { round: activeToolRound })}
            </span>
          </div>
        )}

        <ContextActionStatus action={contextAction} />

        {!isStreaming && !isLoadingSession && (
          <BulkDeleteConfirmCard
            pending={pendingBulkDeleteConfirm}
            onConfirm={onConfirmBulkDelete}
            onCancel={onCancelBulkDelete}
          />
        )}

        <AuthorizeConfirmBar
          pending={pendingAuthorizeConfirms}
          disabled={isStreaming || isLoadingSession}
          onConfirm={onConfirmAuthorize}
        />

        <ActiveBackgroundTasksBar
          tasks={[]}
          deferredTaskIds={deferredBackgroundTaskIds}
          continueDisabled={isStreaming || isLoadingSession || isCompacting}
          onContinueDeferred={onContinueDeferred}
        />

        {composerEl}
      </div>
    </div>
  )
}
