import { useTranslation } from "react-i18next"
import { Button } from "@/components/ui/button"
import { ErrorBoundary } from "@/components/shared/ErrorBoundary"
import { EntityInspectorPane } from "@/components/chat/attachments"
import type { ChatAttachment, ChatReference } from "@/types"

interface ChatInspectorHostProps {
  attachment: ChatAttachment
  onClose: () => void
  onAttachReference: (ref: ChatReference) => void
}

export function ChatInspectorHost({
  attachment,
  onClose,
  onAttachReference,
}: ChatInspectorHostProps) {
  const { t, i18n } = useTranslation(["common", "chat"])

  return (
    <ErrorBoundary
      resetKey={attachment.id}
      fallback={
        <aside className="fixed inset-y-0 right-0 z-[15] flex w-[360px] flex-col items-center justify-center gap-3 border-l border-border bg-background p-6 text-center">
          <p className="text-sm text-muted-foreground">
            {i18n.language?.toLowerCase().startsWith("zh")
              ? "详情面板渲染失败"
              : "Failed to render inspector"}
          </p>
          <Button type="button" variant="outline" size="sm" onClick={onClose}>
            {t("common:close", "Close")}
          </Button>
        </aside>
      }
    >
      <EntityInspectorPane
        attachment={attachment}
        onClose={onClose}
        onAttachReference={onAttachReference}
      />
    </ErrorBoundary>
  )
}
