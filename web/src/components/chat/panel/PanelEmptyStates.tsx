import { useTranslation } from "react-i18next"
import { Bot, Cpu, Download, Settings } from "lucide-react"
import { Button } from "@/components/ui/button"
import { BuiltinModelWizard } from "@/components/llm/BuiltinModelWizard"
import type { ResolvedPageAssistant } from "../pageAssistant"

interface PanelNotConfiguredStateProps {
  wizardOpen: boolean
  onWizardOpenChange: (open: boolean) => void
  onClose: () => void
  onNavigateToSettings?: () => void
  onActivated: () => void
}

export function PanelNotConfiguredState({
  wizardOpen,
  onWizardOpenChange,
  onClose,
  onNavigateToSettings,
  onActivated,
}: PanelNotConfiguredStateProps) {
  const { t } = useTranslation(["chat", "common"])

  return (
    <div className="flex flex-col items-center justify-center h-full gap-3 px-4">
      <div className="w-14 h-14 rounded-xl bg-primary-light text-primary flex items-center justify-center">
        <Cpu className="h-7 w-7" />
      </div>
      <h3 className="text-sm font-semibold mt-1">{t("notConfigured.title")}</h3>
      <p className="text-xs text-muted-foreground text-center leading-relaxed">
        {t("notConfigured.description")}
      </p>
      <div className="w-full max-w-xs space-y-2">
        <Button
          size="sm"
          className="w-full gap-1.5"
          onClick={() => onWizardOpenChange(true)}
        >
          <Download className="h-3.5 w-3.5" />
          {t("common:llmGuide.builtinShort")}
        </Button>
        <Button
          variant="outline"
          size="sm"
          className="w-full gap-1.5"
          onClick={() => {
            onClose()
            onNavigateToSettings?.()
          }}
        >
          <Settings className="h-3.5 w-3.5" />
          {t("common:llmGuide.ownShort")}
        </Button>
      </div>
      <BuiltinModelWizard
        open={wizardOpen}
        onOpenChange={onWizardOpenChange}
        onActivated={onActivated}
      />
    </div>
  )
}

export function PanelHistoryLoadingSkeleton() {
  return (
    <div className="flex flex-col justify-end h-full">
      <div className="space-y-4">
        <div className="flex gap-3 justify-start animate-pulse">
          <div className="flex-shrink-0 w-8 h-8 rounded-lg bg-muted" />
          <div className="max-w-[80%]">
            <div className="rounded-lg px-4 py-3 bg-muted">
              <div className="space-y-2">
                <div className="h-3.5 w-full bg-muted-foreground rounded" />
                <div className="h-3.5 w-3/4 bg-muted-foreground rounded" />
              </div>
            </div>
          </div>
        </div>
        <div className="flex gap-3 justify-end animate-pulse">
          <div className="max-w-[70%]">
            <div className="rounded-lg px-4 py-2.5 bg-muted">
              <div className="h-3.5 w-32 bg-muted-foreground rounded" />
            </div>
          </div>
        </div>
        <div className="flex gap-3 justify-start animate-pulse">
          <div className="flex-shrink-0 w-8 h-8 rounded-lg bg-muted" />
          <div className="max-w-[80%]">
            <div className="rounded-lg px-4 py-3 bg-muted">
              <div className="space-y-2">
                <div className="h-3.5 w-full bg-muted-foreground rounded" />
                <div className="h-3.5 w-2/3 bg-muted-foreground rounded" />
                <div className="h-3.5 w-1/2 bg-muted-foreground rounded" />
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  )
}

interface PanelWelcomeEmptyStateProps {
  assistant: ResolvedPageAssistant | null
  onQuickAction: (prompt: string) => void
}

export function PanelWelcomeEmptyState({
  assistant,
  onQuickAction,
}: PanelWelcomeEmptyStateProps) {
  const { t } = useTranslation(["chat", "common"])

  return (
    <div className="flex flex-col items-center justify-center h-full gap-3 px-2">
      <div className="w-12 h-12 rounded-xl bg-muted flex items-center justify-center">
        <Bot className="h-6 w-6 text-foreground" />
      </div>
      <p className="text-sm text-muted-foreground text-center">
        {assistant?.greeting || t("input.startNewConversation")}
      </p>
      {assistant && assistant.quickActions.length > 0 && (
        <div className="flex flex-col items-stretch gap-1.5 w-full max-w-[260px]">
          {assistant.quickActions.map((qa) => (
            <button
              key={qa.label}
              type="button"
              onClick={() => onQuickAction(qa.prompt)}
              className="text-left text-xs rounded-lg border border-border bg-card px-3 py-2 text-muted-foreground transition-colors hover:text-foreground hover:bg-muted-50"
            >
              {qa.label}
            </button>
          ))}
        </div>
      )}
    </div>
  )
}
