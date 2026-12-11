/**
 * InstanceManagerDialog — full-screen modal wrapper around InstancesSettingsTab
 * retained for standalone callers.
 */
import { useTranslation } from "react-i18next"
import { Server } from "lucide-react"
import {
  FullScreenDialog,
  FullScreenDialogContent,
  FullScreenDialogHeader,
  FullScreenDialogMain,
} from "@/components/automation/dialog/FullScreenDialog"
import { InstancesSettingsTab } from "@/pages/settings/InstancesSettingsTab"

interface InstanceManagerDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
}

export function InstanceManagerDialog({
  open,
  onOpenChange,
}: InstanceManagerDialogProps) {
  const { t } = useTranslation("instances")

  return (
    <FullScreenDialog open={open} onOpenChange={onOpenChange}>
      <FullScreenDialogHeader
        icon={<Server className="h-5 w-5" />}
        title={t("title")}
        onClose={() => onOpenChange(false)}
      />
      <FullScreenDialogContent>
        <FullScreenDialogMain className="mx-auto max-w-2xl p-6">
          <InstancesSettingsTab />
        </FullScreenDialogMain>
      </FullScreenDialogContent>
    </FullScreenDialog>
  )
}
