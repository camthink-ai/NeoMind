import type { ReactNode } from "react"
import {
  Brain,
  Cpu,
  Database,
  Globe,
  Info,
  Plug,
  Puzzle,
  Send,
  Server,
  Settings,
  SlidersHorizontal,
} from "lucide-react"
import type { useTranslation } from "react-i18next"
import type { CanonicalSettingsSection } from "@/store/slices/settingsSlice"

export type { CanonicalSettingsSection }

export interface SettingsSectionConfig {
  value: CanonicalSettingsSection
  label: string
  subtitle?: string
  autoSave?: boolean
  adminOnly?: boolean
  icon: ReactNode
}

export interface SettingsNavGroup {
  id: string
  label: string
  items: SettingsSectionConfig[]
}

export function getSettingsNavGroups(
  t: ReturnType<typeof useTranslation>["t"],
  options?: { isAdmin?: boolean },
): SettingsNavGroup[] {
  const isAdmin = options?.isAdmin ?? true
  const groups: SettingsNavGroup[] = [
    {
      id: "general",
      label: t("settings:navGroupGeneral"),
      items: [
        {
          value: "general",
          label: t("settings:navGeneral"),
          subtitle: t("settings:navGeneralDesc"),
          autoSave: true,
          icon: <Settings className="h-4 w-4" />,
        },
        {
          value: "instances",
          label: t("instances:title"),
          subtitle: t("settings:navInstancesDesc"),
          icon: <Server className="h-4 w-4" />,
        },
      ],
    },
    {
      id: "ai",
      label: t("settings:navGroupAi"),
      items: [
        {
          value: "llm",
          label: t("settings:llmBackends"),
          subtitle: t("settings:llmDesc"),
          icon: <Cpu className="h-4 w-4" />,
        },
        {
          value: "ai-memory",
          label: t("settings:navAiMemory"),
          subtitle: t("settings:navAiMemoryDesc"),
          autoSave: true,
          icon: <Brain className="h-4 w-4" />,
        },
        ...(isAdmin
          ? [
              {
                value: "web-search" as const,
                label: t("settings:webSearchTitle"),
                subtitle: t("settings:navWebSearchDesc"),
                adminOnly: true,
                icon: <Globe className="h-4 w-4" />,
              },
            ]
          : []),
        {
          value: "extensions",
          label: t("common:nav.extensions"),
          subtitle: t("settings:navExtensionsDesc"),
          icon: <Puzzle className="h-4 w-4" />,
        },
      ],
    },
    {
      id: "devices",
      label: t("settings:navGroupDevices"),
      items: [
        {
          value: "connections",
          label: t("settings:deviceConnections"),
          subtitle: t("settings:connectionsDesc"),
          icon: <Plug className="h-4 w-4" />,
        },
        {
          value: "device-policy",
          label: t("settings:navDevicePolicy"),
          subtitle: t("settings:navDevicePolicyDesc"),
          autoSave: true,
          icon: <SlidersHorizontal className="h-4 w-4" />,
        },
        {
          value: "im",
          label: t("settings:imChannels"),
          subtitle: t("settings:navImDesc"),
          icon: <Send className="h-4 w-4" />,
        },
      ],
    },
    {
      id: "system",
      label: t("settings:navGroupSystem"),
      items: [
        {
          value: "data-ops",
          label: t("settings:navDataOps"),
          subtitle: t("settings:navDataOpsDesc"),
          autoSave: true,
          icon: <Database className="h-4 w-4" />,
        },
        {
          value: "about",
          label: t("settings:about"),
          icon: <Info className="h-4 w-4" />,
        },
      ],
    },
  ]
  return groups
}

export function getSettingsSections(
  t: ReturnType<typeof useTranslation>["t"],
  options?: { isAdmin?: boolean },
): SettingsSectionConfig[] {
  return getSettingsNavGroups(t, options).flatMap((g) => g.items)
}
