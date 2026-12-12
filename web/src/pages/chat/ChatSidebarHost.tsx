import { createPortal } from "react-dom"
import { PageSidebarColumn } from "@/components/layout/PageSidebarSlot"
import { SessionSidebar } from "@/components/session/SessionSidebar"

interface ChatSidebarHostProps {
  isDesktop: boolean
  hasSessionsOrActive: boolean
  sessionsLoaded: boolean
  sidebarOpen: boolean
  onCloseMobileSidebar: () => void
  pageSidebarSlot: HTMLElement | null
}

export function ChatSidebarHost({
  isDesktop,
  hasSessionsOrActive,
  sessionsLoaded,
  sidebarOpen,
  onCloseMobileSidebar,
  pageSidebarSlot,
}: ChatSidebarHostProps) {
  const skeletonContent = (
    <>
      <div className="h-8 w-full bg-muted rounded-lg animate-pulse" />
      <div className="h-8 w-full bg-muted rounded-lg animate-pulse" />
      <div className="h-8 w-2/3 bg-muted rounded-lg animate-pulse" />
    </>
  )

  return (
    <>
      {isDesktop && hasSessionsOrActive && (
        pageSidebarSlot ? (
          createPortal(
            <PageSidebarColumn>
              <SessionSidebar open={true} onClose={() => {}} isDesktop={true} />
            </PageSidebarColumn>,
            pageSidebarSlot,
          )
        ) : (
          <div className="shrink-0 self-stretch">
            <SessionSidebar open={true} onClose={() => {}} isDesktop={true} />
          </div>
        )
      )}

      {isDesktop && !sessionsLoaded && !hasSessionsOrActive && (
        pageSidebarSlot ? (
          createPortal(
            <PageSidebarColumn>
              <div className="w-64 h-full border-r flex flex-col p-3 space-y-2">
                {skeletonContent}
              </div>
            </PageSidebarColumn>,
            pageSidebarSlot,
          )
        ) : (
          <div className="shrink-0 self-stretch w-64 border-r flex flex-col p-3 space-y-2">
            {skeletonContent}
          </div>
        )
      )}

      {!isDesktop && (
        <SessionSidebar
          open={sidebarOpen}
          onClose={onCloseMobileSidebar}
          isDesktop={false}
        />
      )}
    </>
  )
}
