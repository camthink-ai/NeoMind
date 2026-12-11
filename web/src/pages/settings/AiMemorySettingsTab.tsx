import { useEffect, useState } from "react"
import { useTranslation } from "react-i18next"
import { ChevronDown, ChevronRight } from "lucide-react"
import { Input } from "@/components/ui/input"
import { Switch } from "@/components/ui/switch"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { useToast } from "@/hooks/use-toast"
import { api } from "@/lib/api"
import { useStore } from "@/store"
import { cn } from "@/lib/utils"
import type { LlmBackendInstance, MemorySystemConfig } from "@/types"
import { SettingsRow, settingsGroup, settingsSectionTitle } from "./SettingsRow"

interface AgentDefaultsConfig {
  max_rounds: number
  execution_timeout_secs: number
  tool_concurrency: number
  default_temperature: number
  default_top_p: number
  default_thinking_enabled: boolean | null
  chat_history_depth: number
  chat_turn_timeout_secs: number
  summary_instance_id: string | null
}

const DEFAULT_AGENT_CONFIG: AgentDefaultsConfig = {
  max_rounds: 30,
  execution_timeout_secs: 300,
  tool_concurrency: 4,
  default_temperature: 0.7,
  default_top_p: 0.9,
  default_thinking_enabled: null,
  chat_history_depth: 50,
  chat_turn_timeout_secs: 1800,
  summary_instance_id: null,
}

const DEFAULT_MEMORY_CONFIG: MemorySystemConfig = {
  enabled: true,
  storage_path: "data/memory",
  user_char_limit: 2000,
  knowledge_char_limit: 3000,
  procedures_char_limit: 3000,
  agent_char_limit: 1000,
  temp_file_ttl_days: 7,
  system_context_interval_secs: 600,
  summary_interval_secs: 7200,
  summary_backend_id: null,
}

function formatCompactChars(n: number): string {
  return n >= 1000 ? `${Math.round(n / 1000)}K` : String(n)
}

export function AiMemorySettingsTab() {
  const { t } = useTranslation(["common", "settings", "agents"])
  const { toast } = useToast()
  const user = useStore((s) => s.user)
  const readOnly = Boolean(user && user.role !== "admin")

  const [agentConfig, setAgentConfig] = useState<AgentDefaultsConfig | null>(null)
  const [memoryConfig, setMemoryConfig] = useState<MemorySystemConfig | null>(null)
  const [instances, setInstances] = useState<LlmBackendInstance[]>([])
  const [loading, setLoading] = useState(true)
  const [advancedOpen, setAdvancedOpen] = useState(false)

  useEffect(() => {
    let active = true
    Promise.all([
      api.get("/settings/agent").catch(() => null),
      api.getMemoryConfig().catch(() => null),
      api.listLlmBackends().catch(() => ({ backends: [] })),
    ])
      .then(([agentRes, memRes, backendsRes]) => {
        if (!active) return
        setAgentConfig({
          ...DEFAULT_AGENT_CONFIG,
          ...(agentRes && typeof agentRes === "object"
            ? (agentRes as Partial<AgentDefaultsConfig>)
            : {}),
        })
        setMemoryConfig(
          memRes ? { ...DEFAULT_MEMORY_CONFIG, ...memRes } : DEFAULT_MEMORY_CONFIG,
        )
        const list = Array.isArray(backendsRes)
          ? (backendsRes as LlmBackendInstance[])
          : ((backendsRes as { backends?: LlmBackendInstance[] })?.backends ?? [])
        setInstances(list)
      })
      .finally(() => {
        if (active) setLoading(false)
      })
    return () => {
      active = false
    }
  }, [])

  const saveAgentConfig = async (updates: Partial<AgentDefaultsConfig>) => {
    if (!agentConfig) return
    const prev = agentConfig
    const next = { ...agentConfig, ...updates }
    setAgentConfig(next)
    try {
      await api.put("/settings/agent", updates)
    } catch {
      toast({ title: t("settings:saveFailed"), variant: "destructive" })
      setAgentConfig(prev)
    }
  }

  const saveMemoryConfig = async (updates: Partial<MemorySystemConfig>) => {
    if (!memoryConfig) return
    const prev = memoryConfig
    const next = { ...memoryConfig, ...updates }
    setMemoryConfig(next)
    try {
      await api.updateMemoryConfig(next)
    } catch {
      toast({
        title: t("agents:systemMemory.config.saveFailed", "Failed to save"),
        variant: "destructive",
      })
      setMemoryConfig(prev)
    }
  }

  if (loading || !agentConfig || !memoryConfig) {
    return (
      <div className="space-y-6 pb-8">
        <div className="h-52 w-full animate-pulse rounded-xl bg-muted" />
        <div className="h-36 w-full animate-pulse rounded-xl bg-muted" />
        <div className="h-14 w-full animate-pulse rounded-xl bg-muted" />
      </div>
    )
  }

  const formatDurationLabel = (secs: number): string => {
    if (secs >= 3600 && secs % 3600 === 0) {
      return t("settings:durationHours", { count: secs / 3600 })
    }
    return t("settings:durationMinutes", { count: Math.max(1, Math.round(secs / 60)) })
  }

  const depthOpts = [10, 20, 30, 50, 100, 200]
  const baseTurnSecs = [300, 600, 1200, 1800, 3600, 7200]
  const chatTurnValue = agentConfig.chat_turn_timeout_secs || 1800
  const chatTurnOpts = baseTurnSecs.includes(chatTurnValue)
    ? baseTurnSecs
    : [...baseTurnSecs, chatTurnValue].sort((a, b) => a - b)

  const roundOpts = [10, 20, 30, 40, 50]
  const baseExecSecs = [60, 180, 300, 600, 1800]
  const execTimeoutOpts = baseExecSecs.includes(agentConfig.execution_timeout_secs)
    ? baseExecSecs
    : [...baseExecSecs, agentConfig.execution_timeout_secs].sort((a, b) => a - b)
  const concOpts = [2, 4, 6, 8, 12, 16]
  const tempOpts = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0]
  const topPOpts = [0.5, 0.6, 0.7, 0.8, 0.9, 1.0]

  const baseRefreshSecs = [300, 600, 1800, 3600, 21600]
  const refreshOpts = baseRefreshSecs.includes(memoryConfig.system_context_interval_secs)
    ? baseRefreshSecs
    : [...baseRefreshSecs, memoryConfig.system_context_interval_secs].sort((a, b) => a - b)

  const baseSummarySecs = [1800, 3600, 7200, 21600, 43200, 86400]
  const summaryIntervalOpts = baseSummarySecs.includes(memoryConfig.summary_interval_secs)
    ? baseSummarySecs
    : [...baseSummarySecs, memoryConfig.summary_interval_secs].sort((a, b) => a - b)

  const thinkingOptions: Array<{ value: "auto" | "true" | "false"; label: string }> = [
    { value: "auto", label: t("settings:thinkingAuto") },
    { value: "true", label: t("settings:thinkingOn") },
    { value: "false", label: t("settings:thinkingOff") },
  ]
  const thinkingValue =
    agentConfig.default_thinking_enabled === null
      ? "auto"
      : String(agentConfig.default_thinking_enabled)

  const summaryPill = t("settings:advancedRuntimeSummary", {
    rounds: agentConfig.max_rounds,
    concurrency: agentConfig.tool_concurrency,
    temp: agentConfig.default_temperature.toFixed(1),
    limits: `${formatCompactChars(memoryConfig.user_char_limit)}/${formatCompactChars(
      memoryConfig.knowledge_char_limit,
    )}/${formatCompactChars(memoryConfig.procedures_char_limit)}`,
  })

  return (
    <div className="space-y-6 pb-8">
      {readOnly && (
        <div className="rounded-lg border border-border bg-muted px-3.5 py-2.5 text-xs text-muted-foreground">
          {t("settings:adminOnlyEditHint")}
        </div>
      )}

      {/* Group 1: Chat & Compaction */}
      <section>
        <h3 className={settingsSectionTitle}>{t("settings:aiChatCompaction")}</h3>
        <div className={settingsGroup}>
          <SettingsRow
            label={t("settings:chatHistoryDepth")}
            description={t("settings:chatHistoryDepthDesc")}
          >
            <Select
              value={String(agentConfig.chat_history_depth)}
              onValueChange={(v) => saveAgentConfig({ chat_history_depth: +v })}
              disabled={readOnly}
            >
              <SelectTrigger className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {depthOpts.map((d) => (
                  <SelectItem key={d} value={String(d)}>
                    {t("settings:depthMessages", { count: d })}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </SettingsRow>

          <SettingsRow
            label={t("settings:chatTurnTimeout")}
            description={t("settings:chatTurnTimeoutDesc")}
          >
            <Select
              value={String(chatTurnValue)}
              onValueChange={(v) => saveAgentConfig({ chat_turn_timeout_secs: +v })}
              disabled={readOnly}
            >
              <SelectTrigger className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {chatTurnOpts.map((sec) => (
                  <SelectItem key={sec} value={String(sec)}>
                    {formatDurationLabel(sec)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </SettingsRow>

          <SettingsRow
            label={t("settings:defaultThinking")}
            description={t("settings:defaultThinkingDesc")}
          >
            <div
              role="radiogroup"
              aria-label={t("settings:defaultThinking")}
              className="inline-flex h-9 w-full items-center rounded-lg border border-border bg-muted p-0.5 sm:w-auto"
            >
              {thinkingOptions.map((opt) => {
                const active = thinkingValue === opt.value
                return (
                  <button
                    key={opt.value}
                    type="button"
                    role="radio"
                    aria-checked={active}
                    disabled={readOnly}
                    onClick={() =>
                      saveAgentConfig({
                        default_thinking_enabled:
                          opt.value === "auto" ? null : opt.value === "true",
                      })
                    }
                    className={cn(
                      "flex-1 sm:flex-initial rounded-md px-3 py-1 text-xs font-medium whitespace-nowrap transition-colors disabled:opacity-50",
                      active
                        ? "bg-background text-foreground border border-border"
                        : "text-muted-foreground hover:text-foreground",
                    )}
                  >
                    {opt.label}
                  </button>
                )
              })}
            </div>
          </SettingsRow>

          <SettingsRow
            label={
              <span className="inline-flex items-center gap-2">
                <span>{t("settings:summaryInstance")}</span>
                <span className="rounded border border-border bg-muted px-1.5 py-0.5 text-[11px] font-normal text-muted-foreground">
                  {t("settings:compactionRoleBadge")}
                </span>
              </span>
            }
            description={t("settings:summaryInstanceDesc")}
          >
            <Select
              value={agentConfig.summary_instance_id ?? "session"}
              onValueChange={(v) =>
                saveAgentConfig({ summary_instance_id: v === "session" ? null : v })
              }
              disabled={readOnly}
            >
              <SelectTrigger className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="session">
                  {t("settings:summaryInstanceSessionDefault")}
                </SelectItem>
                {instances.map((b) => (
                  <SelectItem key={b.id} value={b.id}>
                    {b.name} · {b.model}
                  </SelectItem>
                ))}
                {agentConfig.summary_instance_id &&
                  !instances.some((b) => b.id === agentConfig.summary_instance_id) && (
                    <SelectItem value={agentConfig.summary_instance_id}>
                      {agentConfig.summary_instance_id}
                    </SelectItem>
                  )}
              </SelectContent>
            </Select>
          </SettingsRow>
        </div>
      </section>

      {/* Group 2: Long-term Memory */}
      <section>
        <h3 className={settingsSectionTitle}>
          {t("agents:systemMemory.config.title", "Memory Configuration")}
        </h3>
        <div className={settingsGroup}>
          <SettingsRow
            inlineControl
            label={t("agents:systemMemory.config.enabled", "Enabled")}
            description={t(
              "agents:systemMemory.config.description",
              "Configure memory storage and scheduling",
            )}
          >
            <Switch
              checked={memoryConfig.enabled}
              onCheckedChange={(checked) => saveMemoryConfig({ enabled: checked })}
              disabled={readOnly}
            />
          </SettingsRow>

          <SettingsRow
            label={
              <span className="inline-flex items-center gap-2">
                <span>
                  {t("agents:systemMemory.config.summaryBackend", "Summary LLM Backend")}
                </span>
                <span className="rounded border border-border bg-muted px-1.5 py-0.5 text-[11px] font-normal text-muted-foreground">
                  {t("settings:memoryRoleBadge")}
                </span>
              </span>
            }
            description={t(
              "agents:systemMemory.config.summaryBackendHint",
              "Backend used for periodic summaries (active backend if unset)",
            )}
          >
            <Select
              value={memoryConfig.summary_backend_id || "__active__"}
              onValueChange={(value) =>
                saveMemoryConfig({
                  summary_backend_id: value === "__active__" ? null : value,
                })
              }
              disabled={readOnly || !memoryConfig.enabled}
            >
              <SelectTrigger className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="__active__">
                  {t("agents:systemMemory.config.activeBackend", "Active backend")}
                </SelectItem>
                {instances.map((b) => (
                  <SelectItem key={b.id} value={b.id}>
                    {b.name} · {b.model}
                  </SelectItem>
                ))}
                {memoryConfig.summary_backend_id &&
                  !instances.some((b) => b.id === memoryConfig.summary_backend_id) && (
                    <SelectItem value={memoryConfig.summary_backend_id}>
                      {memoryConfig.summary_backend_id}
                    </SelectItem>
                  )}
              </SelectContent>
            </Select>
          </SettingsRow>
        </div>
      </section>

      {/* Group 3: Collapsible Advanced Tuning */}
      <section>
        <div className="overflow-hidden rounded-xl border border-border bg-card">
          <button
            type="button"
            onClick={() => setAdvancedOpen((prev) => !prev)}
            aria-expanded={advancedOpen}
            className="flex w-full items-center justify-between gap-3 px-4 py-3.5 text-left transition-colors hover:bg-muted-50 sm:px-5"
          >
            <span className="flex items-center gap-2 text-sm font-medium text-foreground">
              {advancedOpen ? (
                <ChevronDown className="h-4 w-4 text-muted-foreground" />
              ) : (
                <ChevronRight className="h-4 w-4 text-muted-foreground" />
              )}
              <span>{t("settings:advancedRuntimeParams")}</span>
            </span>
            <span className="hidden sm:inline-flex items-center rounded-md border border-border bg-muted px-2 py-0.5 font-mono text-[11px] text-muted-foreground">
              {summaryPill}
            </span>
          </button>

          {advancedOpen && (
            <div className="border-t border-border bg-muted-30 p-4 sm:p-5 space-y-5">
              {/* Sub-group A: Execution & Sampling */}
              <div>
                <h4 className="mb-2.5 text-xs font-semibold uppercase tracking-wider text-muted-foreground">
                  {t("settings:advancedExecutionGroup")}
                </h4>
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <div className="flex items-center justify-between gap-3 rounded-lg border border-border bg-card px-3.5 py-2.5">
                    <div className="min-w-0">
                      <div className="text-xs font-medium text-foreground">
                        {t("settings:maxRounds")}
                      </div>
                      <div className="truncate text-[11px] text-muted-foreground">
                        {t("settings:maxRoundsDesc")}
                      </div>
                    </div>
                    <Select
                      value={String(agentConfig.max_rounds)}
                      onValueChange={(v) => saveAgentConfig({ max_rounds: +v })}
                      disabled={readOnly}
                    >
                      <SelectTrigger className="h-8 w-24 shrink-0 text-xs">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {roundOpts.map((r) => (
                          <SelectItem key={r} value={String(r)}>
                            {r}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>

                  <div className="flex items-center justify-between gap-3 rounded-lg border border-border bg-card px-3.5 py-2.5">
                    <div className="min-w-0">
                      <div className="text-xs font-medium text-foreground">
                        {t("settings:toolConcurrency")}
                      </div>
                      <div className="truncate text-[11px] text-muted-foreground">
                        {t("settings:toolConcurrencyDesc")}
                      </div>
                    </div>
                    <Select
                      value={String(agentConfig.tool_concurrency)}
                      onValueChange={(v) => saveAgentConfig({ tool_concurrency: +v })}
                      disabled={readOnly}
                    >
                      <SelectTrigger className="h-8 w-24 shrink-0 text-xs">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {concOpts.map((c) => (
                          <SelectItem key={c} value={String(c)}>
                            {c}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>

                  <div className="flex items-center justify-between gap-3 rounded-lg border border-border bg-card px-3.5 py-2.5">
                    <div className="min-w-0">
                      <div className="text-xs font-medium text-foreground">
                        {t("settings:executionTimeout")}
                      </div>
                      <div className="truncate text-[11px] text-muted-foreground">
                        {t("settings:executionTimeoutDesc")}
                      </div>
                    </div>
                    <Select
                      value={String(agentConfig.execution_timeout_secs)}
                      onValueChange={(v) =>
                        saveAgentConfig({ execution_timeout_secs: +v })
                      }
                      disabled={readOnly}
                    >
                      <SelectTrigger className="h-8 w-28 shrink-0 text-xs">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {execTimeoutOpts.map((sec) => (
                          <SelectItem key={sec} value={String(sec)}>
                            {formatDurationLabel(sec)}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>

                  <div className="flex items-center justify-between gap-3 rounded-lg border border-border bg-card px-3.5 py-2.5">
                    <div className="min-w-0">
                      <div className="text-xs font-medium text-foreground">
                        {t("settings:defaultSamplingTitle")}
                      </div>
                      <div className="truncate text-[11px] text-muted-foreground">
                        Temperature / Top-P
                      </div>
                    </div>
                    <div className="flex shrink-0 items-center gap-1.5">
                      <Select
                        value={agentConfig.default_temperature.toFixed(1)}
                        onValueChange={(v) =>
                          saveAgentConfig({ default_temperature: +v })
                        }
                        disabled={readOnly}
                      >
                        <SelectTrigger
                          aria-label={t("settings:defaultTemperature")}
                          className="h-8 w-[68px] text-xs font-mono"
                        >
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          {tempOpts.map((tp) => (
                            <SelectItem key={tp} value={tp.toFixed(1)}>
                              {tp.toFixed(1)}
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                      <Select
                        value={agentConfig.default_top_p.toFixed(1)}
                        onValueChange={(v) => saveAgentConfig({ default_top_p: +v })}
                        disabled={readOnly}
                      >
                        <SelectTrigger
                          aria-label={t("settings:defaultTopP")}
                          className="h-8 w-[68px] text-xs font-mono"
                        >
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          {topPOpts.map((tp) => (
                            <SelectItem key={tp} value={tp.toFixed(1)}>
                              {tp.toFixed(1)}
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                    </div>
                  </div>
                </div>
              </div>

              {/* Sub-group B: Memory Quotas & Intervals */}
              <div>
                <h4 className="mb-2.5 text-xs font-semibold uppercase tracking-wider text-muted-foreground">
                  {t("settings:advancedMemoryGroup")}
                </h4>
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  {(
                    [
                      {
                        field: "user_char_limit",
                        label: t("agents:systemMemory.config.userCharLimit", "User File Limit"),
                        desc: t(
                          "agents:systemMemory.config.userCharLimitHint",
                          "Max characters for user memory file",
                        ),
                        value: memoryConfig.user_char_limit,
                        min: 500,
                        max: 10000,
                      },
                      {
                        field: "knowledge_char_limit",
                        label: t(
                          "agents:systemMemory.config.knowledgeCharLimit",
                          "Knowledge File Limit",
                        ),
                        desc: t(
                          "agents:systemMemory.config.knowledgeCharLimitHint",
                          "Max characters for knowledge memory file",
                        ),
                        value: memoryConfig.knowledge_char_limit,
                        min: 500,
                        max: 20000,
                      },
                      {
                        field: "procedures_char_limit",
                        label: t(
                          "agents:systemMemory.config.proceduresCharLimit",
                          "Procedures File Limit",
                        ),
                        desc: t(
                          "agents:systemMemory.config.proceduresCharLimitHint",
                          "Max characters for procedures memory file (SOPs, playbooks, how-tos)",
                        ),
                        value: memoryConfig.procedures_char_limit,
                        min: 500,
                        max: 20000,
                      },
                      {
                        field: "temp_file_ttl_days",
                        label: t("agents:systemMemory.config.tempFileTtl", "Temp File TTL (Days)"),
                        desc: t(
                          "agents:systemMemory.config.tempFileTtlHint",
                          "Days before temp files are cleaned up",
                        ),
                        value: memoryConfig.temp_file_ttl_days,
                        min: 1,
                        max: 30,
                      },
                    ] as const
                  ).map((item) => (
                    <div
                      key={item.field}
                      className="flex items-center justify-between gap-3 rounded-lg border border-border bg-card px-3.5 py-2.5"
                    >
                      <div className="min-w-0">
                        <div className="truncate text-xs font-medium text-foreground">
                          {item.label}
                        </div>
                        <div className="truncate text-[11px] text-muted-foreground">
                          {item.desc}
                        </div>
                      </div>
                      <Input
                        type="number"
                        min={item.min}
                        max={item.max}
                        key={`${item.field}-${item.value}`}
                        defaultValue={item.value}
                        disabled={readOnly || !memoryConfig.enabled}
                        onBlur={(e) => {
                          const parsed = parseInt(e.target.value, 10)
                          if (Number.isNaN(parsed)) return
                          const clamped = Math.min(item.max, Math.max(item.min, parsed))
                          if (clamped !== item.value) {
                            void saveMemoryConfig({ [item.field]: clamped })
                          }
                        }}
                        className="h-8 w-24 shrink-0 text-xs font-mono tabular-nums"
                      />
                    </div>
                  ))}

                  <div className="flex items-center justify-between gap-3 rounded-lg border border-border bg-card px-3.5 py-2.5">
                    <div className="min-w-0">
                      <div className="truncate text-xs font-medium text-foreground">
                        {t("agents:systemMemory.config.refreshInterval", "Refresh Interval (s)")}
                      </div>
                      <div className="truncate text-[11px] text-muted-foreground">
                        {t(
                          "agents:systemMemory.config.refreshIntervalHint",
                          "Seconds between resource inventory refresh",
                          {
                            minutes: Math.round(
                              (memoryConfig.system_context_interval_secs || 600) / 60,
                            ),
                          },
                        )}
                      </div>
                    </div>
                    <Select
                      value={String(memoryConfig.system_context_interval_secs)}
                      onValueChange={(v) =>
                        saveMemoryConfig({ system_context_interval_secs: +v })
                      }
                      disabled={readOnly || !memoryConfig.enabled}
                    >
                      <SelectTrigger className="h-8 w-28 shrink-0 text-xs">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {refreshOpts.map((sec) => (
                          <SelectItem key={sec} value={String(sec)}>
                            {formatDurationLabel(sec)}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>

                  <div className="flex items-center justify-between gap-3 rounded-lg border border-border bg-card px-3.5 py-2.5">
                    <div className="min-w-0">
                      <div className="truncate text-xs font-medium text-foreground">
                        {t("agents:systemMemory.config.summaryInterval", "Summary Interval (s)")}
                      </div>
                      <div className="truncate text-[11px] text-muted-foreground">
                        {t(
                          "agents:systemMemory.config.summaryIntervalHint",
                          "Seconds between LLM chat/agent summaries",
                          {
                            minutes: Math.round(
                              (memoryConfig.summary_interval_secs || 7200) / 60,
                            ),
                          },
                        )}
                      </div>
                    </div>
                    <Select
                      value={String(memoryConfig.summary_interval_secs)}
                      onValueChange={(v) =>
                        saveMemoryConfig({ summary_interval_secs: +v })
                      }
                      disabled={readOnly || !memoryConfig.enabled}
                    >
                      <SelectTrigger className="h-8 w-28 shrink-0 text-xs">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {summaryIntervalOpts.map((sec) => (
                          <SelectItem key={sec} value={String(sec)}>
                            {formatDurationLabel(sec)}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                </div>
              </div>
            </div>
          )}
        </div>
      </section>
    </div>
  )
}
