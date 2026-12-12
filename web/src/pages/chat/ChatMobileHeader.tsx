import { useTranslation } from "react-i18next"
import { Menu, Plus } from "lucide-react"
import { Button } from "@/components/ui/button"
import { MobilePageHeader } from "@/components/layout/MobilePageHeader"

interface ChatMobileHeaderProps {
  sidebarOpen: boolean
  onOpenSidebar: () => void
  title: string
  showNewChatAction: boolean
  onNewChat: () => Promise<void>
}

export function ChatMobileHeader({
  sidebarOpen,
  onOpenSidebar,
  title,
  showNewChatAction,
  onNewChat,
}: ChatMobileHeaderProps) {
  const { t } = useTranslation(["common", "chat"])

  return (
    <div className="pointer-events-none absolute inset-x-0 top-0 z-30">
      <div className="pointer-events-auto">
        <MobilePageHeader
          titleAlign="center"
          scrim
          leftExtra={
            <Button
              variant="ghost"
              size="icon"
              className="h-10 w-10 shrink-0 rounded-full border border-glass-border bg-surface-glass shadow-sm backdrop-blur-xl hover:border-glass-border-hover hover:bg-muted sm:h-10 sm:w-10"
              onClick={onOpenSidebar}
              aria-label={t("common:session.openDrawer")}
              aria-expanded={sidebarOpen}
              aria-controls="session-workspace-drawer"
              data-testid="chat-drawer-button"
            >
              <Menu className="h-5 w-5" />
            </Button>
          }
          title={
            <span
              data-testid="chat-session-title"
              className="mx-auto block min-w-0 max-w-full truncate text-center"
            >
              {title}
            </span>
          }
          actions={
            showNewChatAction ? (
              <Button
                variant="ghost"
                size="icon"
                className="h-10 w-10 sm:h-10 sm:w-10"
                onClick={() => {
                  void onNewChat()
                }}
                aria-label={t("chat:input.newChat")}
                data-testid="chat-new-session"
              >
                <Plus className="h-5 w-5" strokeWidth={2} />
              </Button>
            ) : undefined
          }
        />
      </div>
    </div>
  )
}
