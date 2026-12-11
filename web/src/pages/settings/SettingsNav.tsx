import { type ReactNode, useEffect, useMemo, useRef, useState } from "react"
import { cn } from "@/lib/utils"
import {
  ArrowLeft,
  Brain,
  Cpu,
  Database,
  Globe,
  Info,
  Plug,
  Puzzle,
  Search,
  Send,
  Server,
  Settings,
  SlidersHorizontal,
  X,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import { handleWindowDragMouseDown } from "@/lib/windowDrag"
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

interface SearchableSettingEntry {
  section: CanonicalSettingsSection
  sectionLabel: string
  label: string
  keywords: string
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

interface SettingsNavProps {
  groups: SettingsNavGroup[]
  activeSection: CanonicalSettingsSection
  onSectionChange: (section: CanonicalSettingsSection) => void
  onBack: () => void
}

export function SettingsNav({
  groups,
  activeSection,
  onSectionChange,
  onBack,
}: SettingsNavProps) {
  const { t } = useTranslation(["common", "settings", "extensions", "devices", "agents", "instances"])
  const [query, setQuery] = useState("")
  const searchInputRef = useRef<HTMLInputElement>(null)

  const visibleSections = useMemo(
    () => new Set(groups.flatMap((g) => g.items.map((item) => item.value))),
    [groups],
  )

  const searchIndex = useMemo<SearchableSettingEntry[]>(() => {
    const entries: SearchableSettingEntry[] = [
      {
        section: "general",
        sectionLabel: t("settings:navGeneral"),
        label: t("settings:theme"),
        keywords: "theme appearance light dark system 主题 外观 深色 浅色",
      },
      {
        section: "general",
        sectionLabel: t("settings:navGeneral"),
        label: t("settings:language"),
        keywords: "language zh en locale 语言 中文 english",
      },
      {
        section: "general",
        sectionLabel: t("settings:navGeneral"),
        label: t("settings:timeFormat"),
        keywords: "time format 12h 24h clock 时间 格式",
      },
      {
        section: "general",
        sectionLabel: t("settings:navGeneral"),
        label: t("settings:systemTimezone"),
        keywords: "timezone cron schedule 时区 调度",
      },
      {
        section: "general",
        sectionLabel: t("settings:navGeneral"),
        label: t("settings:lan.title"),
        keywords: "lan network host ip desktop 局域网 网络",
      },
      {
        section: "general",
        sectionLabel: t("settings:navGeneral"),
        label: t("common:onboarding.title"),
        keywords: "onboarding setup guide welcome 引导 入门 新手",
      },
      {
        section: "instances",
        sectionLabel: t("instances:title"),
        label: t("instances:title"),
        keywords: "instance server node remote switch local 实例 节点 远程 切换",
      },
      {
        section: "llm",
        sectionLabel: t("settings:llmBackends"),
        label: t("settings:llmBackends"),
        keywords: "llm openai anthropic ollama llamacpp model 模型 后端",
      },
      {
        section: "ai-memory",
        sectionLabel: t("settings:navAiMemory"),
        label: t("settings:chatHistoryDepth"),
        keywords: "chat history depth turns context 对话 历史 深度",
      },
      {
        section: "ai-memory",
        sectionLabel: t("settings:navAiMemory"),
        label: t("settings:chatTurnTimeout"),
        keywords: "chat turn timeout budget 对话 超时",
      },
      {
        section: "ai-memory",
        sectionLabel: t("settings:navAiMemory"),
        label: t("settings:defaultThinking"),
        keywords: "thinking reasoning auto 思考 推理",
      },
      {
        section: "ai-memory",
        sectionLabel: t("settings:navAiMemory"),
        label: t("settings:summaryInstance"),
        keywords: "compaction summary instance 压缩 摘要 模型",
      },
      {
        section: "ai-memory",
        sectionLabel: t("settings:navAiMemory"),
        label: t("agents:systemMemory.config.title", "Memory Configuration"),
        keywords: "memory long-term knowledge procedures limit ttl 长期记忆 知识 限额",
      },
      {
        section: "ai-memory",
        sectionLabel: t("settings:navAiMemory"),
        label: t("settings:advancedRuntimeParams"),
        keywords: "max rounds concurrency temperature top_p 轮次 并发 温度 采样 高级",
      },
      {
        section: "web-search",
        sectionLabel: t("settings:webSearchTitle"),
        label: t("settings:webSearchTitle"),
        keywords: "web search bocha tavily brave searxng 联网搜索 引擎 密钥",
      },
      {
        section: "extensions",
        sectionLabel: t("common:nav.extensions"),
        label: t("common:nav.extensions"),
        keywords: "extensions plugins marketplace upload nep reload 扩展 插件 市场 安装",
      },
      {
        section: "connections",
        sectionLabel: t("settings:deviceConnections"),
        label: t("settings:deviceConnections"),
        keywords: "mqtt broker webhook tls connections 设备 连接",
      },
      {
        section: "device-policy",
        sectionLabel: t("settings:navDevicePolicy"),
        label: t("devices:pending.configTitle"),
        keywords: "auto onboard discovery drafts samples 自动发现 草稿 采样",
      },
      {
        section: "device-policy",
        sectionLabel: t("settings:navDevicePolicy"),
        label: t("settings:defaultOfflineTimeout"),
        keywords: "offline timeout heartbeat 离线 超时",
      },
      {
        section: "im",
        sectionLabel: t("settings:imChannels"),
        label: t("settings:imChannels"),
        keywords: "telegram feishu lark im bridge channel 飞书 通道",
      },
      {
        section: "data-ops",
        sectionLabel: t("settings:navDataOps"),
        label: t("settings:dataManagement"),
        keywords: "retention cleanup metrics telemetry 保留 清理 数据",
      },
      {
        section: "data-ops",
        sectionLabel: t("settings:navDataOps"),
        label: t("settings:backupSchedule"),
        keywords: "backup schedule restore 备份 恢复",
      },
      {
        section: "data-ops",
        sectionLabel: t("settings:navDataOps"),
        label: t("settings:marketSource"),
        keywords: "market extension mirror source 扩展 市场 镜像",
      },
      {
        section: "data-ops",
        sectionLabel: t("settings:navDataOps"),
        label: t("settings:diagnosticData"),
        keywords: "logs zip diagnostic support 诊断 日志",
      },
      {
        section: "about",
        sectionLabel: t("settings:about"),
        label: t("settings:about"),
        keywords: "about version cpu memory gpu update upgrade 关于 版本 更新 升级",
      },
    ]
    return entries.filter((entry) => visibleSections.has(entry.section))
  }, [t, visibleSections])

  const filteredMatches = useMemo(() => {
    const q = query.trim().toLowerCase()
    if (!q) return []
    return searchIndex
      .filter(
        (entry) =>
          entry.label.toLowerCase().includes(q) ||
          entry.sectionLabel.toLowerCase().includes(q) ||
          entry.keywords.toLowerCase().includes(q),
      )
      .slice(0, 8)
  }, [query, searchIndex])

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        // Don't steal focus from a nested dialog layered above Settings.
        if (document.querySelector('[role="alertdialog"], [role="dialog"]:not([data-settings-dialog]):not(.hidden)')) {
          return
        }
        e.preventDefault()
        searchInputRef.current?.focus()
      }
    }
    window.addEventListener("keydown", onKeyDown)
    return () => window.removeEventListener("keydown", onKeyDown)
  }, [])

  return (
    <nav
      className="hidden md:flex w-60 shrink-0 flex-col border-r border-border bg-[var(--sidebar-bg)] px-3.5 pb-4 select-none"
      style={{
        paddingTop:
          "calc(1rem + env(safe-area-inset-top, 0px) + var(--titlebar-inset, 0px))",
      }}
      onMouseDown={handleWindowDragMouseDown}
      role="tablist"
      aria-label={t("common:nav.settings")}
    >
      {/* Back link (closes the dialog) */}
      <button
        type="button"
        onClick={onBack}
        className="flex w-fit items-center gap-1.5 rounded-lg px-2 py-1.5 text-sm font-medium text-muted-foreground hover:bg-muted-50 hover:text-foreground transition-colors shrink-0"
      >
        <ArrowLeft className="h-4 w-4" />
        <span>{t("common:back", { defaultValue: "Back" })}</span>
      </button>

      {/* Quick settings search */}
      <div className="relative mt-3">
        <div className="flex h-9 w-full items-center gap-2 rounded-lg border border-border bg-background px-2.5 transition-colors focus-within:border-ring">
          <Search className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
          <input
            ref={searchInputRef}
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Escape" && query) {
                e.preventDefault()
                e.stopPropagation()
                e.nativeEvent.stopImmediatePropagation()
                setQuery("")
              }
            }}
            placeholder={t("settings:searchPlaceholder")}
            aria-label={t("settings:searchPlaceholder")}
            className="h-full min-w-0 flex-1 appearance-none border-0 bg-transparent p-0 text-xs text-foreground placeholder:text-muted-foreground shadow-none outline-none focus:outline-none focus:ring-0"
          />
          {query ? (
            <button
              type="button"
              onClick={() => setQuery("")}
              className="flex h-5 w-5 shrink-0 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              aria-label={t("common:clear")}
            >
              <X className="h-3 w-3" />
            </button>
          ) : (
            <kbd className="hidden sm:inline-flex h-5 shrink-0 select-none items-center rounded border border-border bg-muted px-1.5 font-mono text-[10px] leading-none text-muted-foreground">
              ⌘K
            </kbd>
          )}
        </div>

        {/* Floating search results popover */}
        {query.trim().length > 0 && (
          <div className="absolute left-0 right-0 top-full z-20 mt-1.5 max-h-64 space-y-0.5 overflow-y-auto rounded-lg border border-border bg-popover p-1 shadow-md">
            {filteredMatches.length > 0 ? (
              filteredMatches.map((item, idx) => (
                <button
                  key={`${item.section}-${idx}`}
                  type="button"
                  onClick={() => {
                    onSectionChange(item.section)
                    setQuery("")
                  }}
                  className="flex w-full items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-muted"
                >
                  <span className="truncate font-medium text-foreground">
                    {item.label}
                  </span>
                  <span className="shrink-0 text-[11px] text-muted-foreground">
                    {item.sectionLabel}
                  </span>
                </button>
              ))
            ) : (
              <div className="px-2 py-2.5 text-center text-xs text-muted-foreground">
                {t("settings:searchNoResults")}
              </div>
            )}
          </div>
        )}
      </div>

      {/* Categorized navigation */}
      <div className="mt-4 flex-1 space-y-4 overflow-y-auto scrollbar-none pr-0.5">
        {groups.map((group) => (
          <div key={group.id}>
            <div className="px-2.5 pb-1 text-[11px] font-semibold tracking-wider text-muted-foreground">
              {group.label}
            </div>
            <div className="space-y-0.5">
              {group.items.map((section) => {
                const isActive = activeSection === section.value
                return (
                  <button
                    key={section.value}
                    type="button"
                    role="tab"
                    aria-selected={isActive}
                    onClick={() => onSectionChange(section.value)}
                    className={cn(
                      "flex w-full items-center gap-2.5 rounded-lg px-2.5 py-2 text-sm transition-colors",
                      "focus-visible:outline-2 focus-visible:outline-ring focus-visible:outline-offset-2",
                      isActive
                        ? "bg-[var(--sidebar-active)] font-medium text-foreground"
                        : "text-muted-foreground hover:bg-muted-50 hover:text-foreground",
                    )}
                  >
                    <span className="shrink-0 text-current">{section.icon}</span>
                    <span className="truncate">{section.label}</span>
                  </button>
                )
              })}
            </div>
          </div>
        ))}
      </div>
    </nav>
  )
}
