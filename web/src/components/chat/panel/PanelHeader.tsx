import { useTranslation } from "react-i18next"
import { X, Minimize2, Bot, Plus } from "lucide-react"
import { Button } from "@/components/ui/button"
import type { PanelSendPhase } from "./panelTypes"

interface PanelHeaderProps {
  contextLabel?: string
  sendPhase: PanelSendPhase
  isStreaming: boolean
  hasReceivedEvent: boolean
  sendElapsedSeconds: number
  showMinimize?: boolean
  onNewConversation: () => void
  onClose: () => void
}

export function PanelHeader({
  contextLabel,
  sendPhase,
  isStreaming,
  hasReceivedEvent,
  sendElapsedSeconds,
  showMinimize,
  onNewConversation,
  onClose,
}: PanelHeaderProps) {
  const { t } = useTranslation(["chat", "common"])

  return (
    <div className="flex items-center justify-between px-5 py-3.5 border-b border-glass-border flex-shrink-0">
      <div className="flex items-center gap-2.5">
        <div className="w-8 h-8 rounded-lg bg-info-light flex items-center justify-center">
          <Bot className="h-4 w-4 text-info" />
        </div>
        <div className="flex min-w-0 flex-col gap-0.5">
          <span className="text-sm font-semibold leading-tight">{t("panelTitle")}</span>
          {sendPhase === "idle" && !isStreaming && contextLabel ? (
            <span className="truncate text-xs text-muted-foreground" title={contextLabel}>
              {contextLabel}
            </span>
          ) : null}
          {(sendPhase !== "idle" || isStreaming) && (
            <span className="inline-flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground" role="status" aria-live="polite">
              <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-info animate-pulse" />
              {(sendPhase === "preparing" || hasReceivedEvent) && (
                <span className="truncate">
                  {sendPhase === "preparing"
                    ? t("panelStatus.preparing")
                    : t("panelStatus.responding")}
                </span>
              )}
              {sendPhase !== "idle" && !hasReceivedEvent && (
                <span className="shrink-0" aria-hidden="true">· {sendElapsedSeconds}s</span>
              )}
            </span>
          )}
        </div>
      </div>
      <div className="flex items-center gap-1">
        <Button
          variant="ghost"
          size="icon"
          onClick={onNewConversation}
          disabled={isStreaming || sendPhase !== "idle"}
          className="h-8 w-8 rounded-lg text-muted-foreground hover:text-foreground sm:h-8 sm:w-8"
          aria-label={t("newChat", "New conversation")}
        >
          <Plus className="h-4 w-4" />
        </Button>
        <Button
          variant="ghost"
          size="icon"
          onClick={onClose}
          className="h-8 w-8 rounded-lg text-muted-foreground hover:text-foreground sm:h-8 sm:w-8"
          aria-label={t("closePanel")}
        >
          {showMinimize ? <Minimize2 className="h-4 w-4" /> : <X className="h-4 w-4" />}
        </Button>
      </div>
    </div>
  )
}
