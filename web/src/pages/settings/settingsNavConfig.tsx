import type { ReactNode } from "react"
import {
  AudioLines,
  Brain,
  Camera,
  Cpu,
  Database,
  Globe,
  Info,
  Mic,
  Network,
  Plug,
  Puzzle,
  Radio,
  Send,
  Server,
  Settings,
  SlidersHorizontal,
  Wifi,
} from "lucide-react"
import type { useTranslation } from "react-i18next"
import {
  getExtensionPageDescription,
  getExtensionPageLabel,
  type ExtensionPage,
} from "@/hooks/useExtensionPages"
import type { CanonicalSettingsSection } from "@/store/slices/settingsSlice"

export type { CanonicalSettingsSection }

export interface SettingsSectionConfig {
  value: CanonicalSettingsSection
  label: string
  subtitle?: string
  autoSave?: boolean
  adminOnly?: boolean
  icon: ReactNode
  extensionPage?: ExtensionPage
}

export interface SettingsNavGroup {
  id: string
  label: string
  items: SettingsSectionConfig[]
}

export function isExtensionSettingsNavSection(navSection: string | null | undefined): boolean {
  return Boolean(navSection && (navSection === "settings" || navSection.startsWith("settings:")))
}

function extensionSettingsIcon(name: string | null): ReactNode {
  switch (name?.toLowerCase()) {
    case "audio-lines":
    case "voice":
      return <AudioLines className="h-4 w-4" />
    case "mic":
      return <Mic className="h-4 w-4" />
    case "wifi":
      return <Wifi className="h-4 w-4" />
    case "camera":
      return <Camera className="h-4 w-4" />
    case "radio":
      return <Radio className="h-4 w-4" />
    case "network":
      return <Network className="h-4 w-4" />
    case "plug":
      return <Plug className="h-4 w-4" />
    case "cpu":
      return <Cpu className="h-4 w-4" />
    default:
      return <Puzzle className="h-4 w-4" />
  }
}

export function getSettingsNavGroups(
  t: ReturnType<typeof useTranslation>["t"],
  options?: { isAdmin?: boolean; extensionPages?: ExtensionPage[]; language?: string },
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

  const extSettingsPages = options?.isAdmin
    ? (options?.extensionPages ?? []).filter((p) => isExtensionSettingsNavSection(p.nav_section))
    : []
  const usedIds = new Set<string>()
  for (const page of extSettingsPages) {
    const primaryId = `ext:${page.extension_id}`
    const sectionValue = (
      usedIds.has(primaryId) ? `ext:${page.extension_id}:${page.type}` : primaryId
    ) as CanonicalSettingsSection
    usedIds.add(primaryId)
    usedIds.add(sectionValue)

    const suffix = page.nav_section?.startsWith("settings:")
      ? page.nav_section.slice("settings:".length).trim().toLowerCase()
      : "ai"
    const targetGroup =
      groups.find((g) => g.id === suffix) ?? groups.find((g) => g.id === "ai") ?? groups[0]
    targetGroup.items.push({
      value: sectionValue,
      label: getExtensionPageLabel(page, options?.language),
      subtitle: getExtensionPageDescription(page, options?.language) || undefined,
      icon: extensionSettingsIcon(page.icon),
      extensionPage: page,
    })
  }

  return groups
}

export function getSettingsSections(
  t: ReturnType<typeof useTranslation>["t"],
  options?: { isAdmin?: boolean; extensionPages?: ExtensionPage[]; language?: string },
): SettingsSectionConfig[] {
  return getSettingsNavGroups(t, options).flatMap((g) => g.items)
}
