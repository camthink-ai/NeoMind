import { useCallback, useEffect, useRef, useState } from "react"
import { useTranslation } from "react-i18next"
import {
  AlertCircle,
  AlertTriangle,
  CheckCircle2,
  Copy,
  Database,
  Download,
  Loader2,
  PlugZap,
} from "lucide-react"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Switch } from "@/components/ui/switch"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { useErrorHandler } from "@/hooks/useErrorHandler"
import { useToast } from "@/hooks/use-toast"
import { copyToClipboard } from "@/lib/clipboard"
import { api } from "@/lib/api"
import { ApiError } from "@/lib/api/client"
import { useStore } from "@/store"
import { cn } from "@/lib/utils"
import {
  DiskWatermarkRow,
  ImagesStorageRow,
  TelemetryStorageRow,
  type ImageStorageStats,
  type PartitionDiskInfo,
  type TelemetryStorageStats,
} from "./TelemetryStorageRow"
import { ImageStorageSection } from "./ImageStorageSection"
import {
  SettingsRow,
  settingsFooter,
  settingsGroup,
  settingsSectionTitle,
} from "./SettingsRow"

const retentionOptions: { value: string; labelKey: string }[] = [
  { value: "never", labelKey: "settings:retentionNever" },
  { value: "12", labelKey: "settings:retention12h" },
  { value: "24", labelKey: "settings:retention1d" },
  { value: "72", labelKey: "settings:retention3d" },
  { value: "168", labelKey: "settings:retention7d" },
  { value: "720", labelKey: "settings:retention30d" },
  { value: "2160", labelKey: "settings:retention90d" },
]

const systemMetricsRetentionOptions: { value: string; labelKey: string }[] = [
  { value: "168", labelKey: "settings:retention7d" },
  { value: "336", labelKey: "settings:retention14d" },
  { value: "720", labelKey: "settings:retention30d" },
  { value: "never", labelKey: "settings:retentionNever" },
  { value: "0", labelKey: "settings:retentionDisabled" },
]

function hoursToOption(hours: number | null | undefined): string {
  if (hours === null || hours === undefined) return "never"
  return String(hours)
}

function optionToHours(value: string): number | null {
  if (value === "never") return null
  return Number(value)
}

const imageQuotaOptions: { value: string; label: string }[] = [
  { value: "512", label: "512 MB" },
  { value: "1024", label: "1 GB" },
  { value: "2048", label: "2 GB" },
  { value: "5120", label: "5 GB" },
  { value: "10240", label: "10 GB" },
  { value: "20480", label: "20 GB" },
]

const telemetryQuotaOptions: { value: string; label: string }[] = [
  { value: "256", label: "256 MB" },
  { value: "512", label: "512 MB" },
  { value: "1024", label: "1 GB" },
  { value: "2048", label: "2 GB" },
  { value: "5120", label: "5 GB" },
  { value: "10240", label: "10 GB" },
]

const diskWatermarkOptions: { value: string; label: string }[] = [
  { value: "10", label: "10%" },
  { value: "15", label: "15%" },
  { value: "20", label: "20%" },
  { value: "25", label: "25%" },
  { value: "30", label: "30%" },
]

function buildQuotaOptions(
  base: { value: string; label: string }[],
  current: number | null | undefined,
  formatLabel: (v: number) => string,
): { value: string; label: string }[] {
  if (current === null || current === undefined) return base
  const str = String(current)
  if (base.some((o) => o.value === str)) return base
  return [...base, { value: str, label: formatLabel(current) }].sort(
    (a, b) => Number(a.value) - Number(b.value),
  )
}

function formatMbLabel(mb: number): string {
  return mb >= 1024 && mb % 1024 === 0 ? `${mb / 1024} GB` : `${mb} MB`
}

type RetentionConfig = {
  enabled: boolean
  interval_hours: number
  default_retention: number | null
  image_retention: number | null
  session_retention_hours: number | null
  system_metrics_retention: number | null
  max_images_mb?: number | null
  max_telemetry_mb?: number | null
  min_free_disk_percent?: number | null
  storage?: TelemetryStorageStats
  images_storage?: ImageStorageStats | null
  disk?: PartitionDiskInfo | null
  images_disk?: PartitionDiskInfo | null
}

type BackupConfig = {
  enabled: boolean
  interval_secs: number
  keep: number
  include_telemetry?: boolean
}

type BackupSummary = {
  id: string
  created_at: string
  total_bytes: number
}

type MarketPreset = {
  id: string
  url: string
  is_default?: boolean
}

type MarketConfig = {
  market_url: string
  saved_url: string | null
  default_url: string
  presets?: MarketPreset[]
}

type MarketProbeResult = {
  ok: boolean
  market_url: string
  index_url: string
  latency_ms: number
  status_code?: number
  extension_count?: number
  market_version?: string
  error_code?: string
  message: string
}

function normalizeClientMarketUrl(raw: string): string {
  return raw
    .trim()
    .replace(/\/+$/, "")
    .replace(/\/main\/extensions\/index\.json$/, "")
    .replace(/\/+$/, "")
    .replace(/\/main$/, "")
    .replace(/\/+$/, "")
}

function isValidHttpUrl(raw: string): boolean {
  const trimmed = raw.trim()
  if (!trimmed) return false
  try {
    const parsed = new URL(trimmed)
    return (
      (parsed.protocol === "http:" || parsed.protocol === "https:") &&
      Boolean(parsed.hostname) &&
      !parsed.username &&
      !parsed.password &&
      !parsed.search &&
      !parsed.hash
    )
  } catch {
    return false
  }
}

function DataManagementSection() {
  const { t } = useTranslation(["common", "settings"])
  const { toast } = useToast()
  const user = useStore((s) => s.user)
  const readOnly = Boolean(user && user.role !== "admin")

  const [config, setConfig] = useState<RetentionConfig | null>(null)
  const [loading, setLoading] = useState(true)
  const [cleaning, setCleaning] = useState(false)

  const refreshConfig = useCallback(() => {
    return api
      .get<RetentionConfig>("/settings/retention")
      .then((data) => setConfig(data))
      .catch(() => {})
  }, [])

  useEffect(() => {
    refreshConfig().finally(() => setLoading(false))
  }, [refreshConfig])

  const saveConfig = async (updates: Partial<NonNullable<typeof config>>) => {
    if (!config) return
    const prev = config
    const newConfig = { ...config, ...updates }
    setConfig(newConfig)
    const payload = {
      enabled: newConfig.enabled,
      interval_hours: newConfig.interval_hours,
      default_retention: newConfig.default_retention,
      image_retention: newConfig.image_retention,
      session_retention_hours: newConfig.session_retention_hours,
      system_metrics_retention: newConfig.system_metrics_retention,
      max_images_mb: newConfig.max_images_mb ?? null,
      max_telemetry_mb: newConfig.max_telemetry_mb ?? null,
      min_free_disk_percent: newConfig.min_free_disk_percent ?? null,
    }
    try {
      await api.put("/settings/retention", payload)
      toast({ title: t("settings:retentionUpdated") })
      void refreshConfig()
    } catch {
      toast({ title: t("settings:retentionUpdateFailed"), variant: "destructive" })
      setConfig(prev)
    }
  }

  const handleCleanup = async () => {
    setCleaning(true)
    try {
      const result = await api.post<{ points_removed?: number }>("/settings/retention/cleanup", {})
      toast({
        title: t("settings:cleanupSuccess", { count: result.points_removed ?? 0 }),
      })
      void refreshConfig()
    } catch {
      toast({ title: t("settings:cleanupFailed"), variant: "destructive" })
    } finally {
      setCleaning(false)
    }
  }

  if (loading) {
    return <div className="h-40 w-full animate-pulse rounded-xl bg-muted" />
  }

  if (!config) return null

  return (
    <section>
      <h3 className={settingsSectionTitle}>{t("settings:dataManagement")}</h3>
      <div className={settingsGroup}>
        <SettingsRow
          inlineControl
          label={t("settings:autoCleanup")}
          description={t("settings:autoCleanupDesc")}
        >
          <Switch
            checked={config.enabled}
            onCheckedChange={(checked) => saveConfig({ enabled: checked })}
            disabled={readOnly}
          />
        </SettingsRow>

        <SettingsRow
          label={t("settings:defaultRetention")}
          description={t("settings:defaultRetentionDesc")}
        >
          <Select
            value={hoursToOption(config.default_retention)}
            onValueChange={(v) => saveConfig({ default_retention: optionToHours(v) })}
            disabled={readOnly || !config.enabled}
          >
            <SelectTrigger className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {retentionOptions.map((opt) => (
                <SelectItem key={opt.value} value={opt.value}>
                  {t(opt.labelKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </SettingsRow>

        <SettingsRow
          label={t("settings:imageRetention")}
          description={t("settings:imageRetentionDesc")}
        >
          <Select
            value={hoursToOption(config.image_retention)}
            onValueChange={(v) => saveConfig({ image_retention: optionToHours(v) })}
            disabled={readOnly || !config.enabled}
          >
            <SelectTrigger className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {retentionOptions.map((opt) => (
                <SelectItem key={opt.value} value={opt.value}>
                  {t(opt.labelKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </SettingsRow>

        <SettingsRow
          label={t("settings:sessionRetention")}
          description={t("settings:sessionRetentionDesc")}
        >
          <Select
            value={hoursToOption(config.session_retention_hours)}
            onValueChange={(v) =>
              saveConfig({ session_retention_hours: optionToHours(v) })
            }
            disabled={readOnly || !config.enabled}
          >
            <SelectTrigger className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {retentionOptions.map((opt) => (
                <SelectItem key={opt.value} value={opt.value}>
                  {t(opt.labelKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </SettingsRow>

        <SettingsRow
          label={t("settings:systemMetricsRetention")}
          description={t("settings:systemMetricsRetentionDesc")}
        >
          <Select
            value={hoursToOption(config.system_metrics_retention)}
            onValueChange={(v) =>
              saveConfig({ system_metrics_retention: optionToHours(v) })
            }
            disabled={readOnly || !config.enabled}
          >
            <SelectTrigger className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {systemMetricsRetentionOptions.map((opt) => (
                <SelectItem key={opt.value} value={opt.value}>
                  {t(opt.labelKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </SettingsRow>

        <SettingsRow
          label={t("settings:maxImagesQuota")}
          description={t("settings:maxImagesQuotaDesc")}
        >
          <Select
            value={hoursToOption(config.max_images_mb)}
            onValueChange={(v) => saveConfig({ max_images_mb: optionToHours(v) })}
            disabled={readOnly || !config.enabled}
          >
            <SelectTrigger className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="never">{t("settings:quotaUnlimited")}</SelectItem>
              {buildQuotaOptions(imageQuotaOptions, config.max_images_mb, formatMbLabel).map((opt) => (
                <SelectItem key={opt.value} value={opt.value}>
                  {opt.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </SettingsRow>

        <SettingsRow
          label={t("settings:maxTelemetryQuota")}
          description={t("settings:maxTelemetryQuotaDesc")}
        >
          <Select
            value={hoursToOption(config.max_telemetry_mb)}
            onValueChange={(v) => saveConfig({ max_telemetry_mb: optionToHours(v) })}
            disabled={readOnly || !config.enabled}
          >
            <SelectTrigger className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="never">{t("settings:quotaUnlimited")}</SelectItem>
              {buildQuotaOptions(telemetryQuotaOptions, config.max_telemetry_mb, formatMbLabel).map((opt) => (
                <SelectItem key={opt.value} value={opt.value}>
                  {opt.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </SettingsRow>

        <SettingsRow
          label={t("settings:minFreeDiskWatermark")}
          description={t("settings:minFreeDiskWatermarkDesc")}
        >
          <Select
            value={hoursToOption(config.min_free_disk_percent)}
            onValueChange={(v) =>
              saveConfig({ min_free_disk_percent: optionToHours(v) })
            }
            disabled={readOnly || !config.enabled}
          >
            <SelectTrigger className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="never">{t("settings:watermarkDisabled")}</SelectItem>
              {buildQuotaOptions(
                diskWatermarkOptions,
                config.min_free_disk_percent,
                (p) => `${p}%`,
              ).map((opt) => (
                <SelectItem key={opt.value} value={opt.value}>
                  {opt.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </SettingsRow>

        <TelemetryStorageRow storage={config.storage} />
        <ImagesStorageRow storage={config.images_storage} />
        <DiskWatermarkRow
          disk={config.disk}
          imagesDisk={config.images_disk}
          minFreePercent={config.min_free_disk_percent}
        />

        <div className={cn(settingsFooter, "flex justify-end")}>
          <Button
            variant="outline"
            size="sm"
            onClick={handleCleanup}
            disabled={readOnly || cleaning}
          >
            {cleaning ? (
              <Loader2 className="h-4 w-4 mr-2 animate-spin" />
            ) : (
              <Database className="h-4 w-4 mr-2" />
            )}
            {cleaning ? t("settings:cleanupRunning") : t("settings:cleanupNow")}
          </Button>
        </div>
      </div>
    </section>
  )
}

function BackupSettingsSection() {
  const { t } = useTranslation(["common", "settings"])
  const { toast } = useToast()
  const user = useStore((s) => s.user)
  const isAdmin = user?.role === "admin"
  const readOnly = Boolean(user && !isAdmin)

  const [config, setConfig] = useState<BackupConfig | null>(null)
  const [loading, setLoading] = useState(true)
  const [backing, setBacking] = useState(false)
  const [lastBackup, setLastBackup] = useState<BackupSummary | null>(null)

  const refreshLastBackup = useCallback(() => {
    if (!isAdmin) return
    api
      .get<{ backups?: BackupSummary[] }>("/settings/backups")
      .then((data) => {
        const list = data?.backups ?? []
        setLastBackup(list.length > 0 ? list[0] : null)
      })
      .catch(() => {})
  }, [isAdmin])

  useEffect(() => {
    api
      .get<BackupConfig>("/settings/backup-config")
      .then((data) => setConfig(data))
      .catch(() => {})
      .finally(() => setLoading(false))
    refreshLastBackup()
  }, [refreshLastBackup])

  const saveConfig = async (updates: Partial<NonNullable<typeof config>>) => {
    if (!config) return
    const next = { ...config, ...updates }
    setConfig(next)
    try {
      await api.put("/settings/backup-config", next)
    } catch {
      toast({ title: t("common:failed"), variant: "destructive" })
      setConfig(config)
    }
  }

  const runNow = async () => {
    setBacking(true)
    try {
      await api.post("/settings/backup", {})
      toast({ title: t("settings:backupNowDone") })
      refreshLastBackup()
    } catch {
      toast({ title: t("common:failed"), variant: "destructive" })
    } finally {
      setBacking(false)
    }
  }

  if (loading) {
    return <div className="h-32 w-full animate-pulse rounded-xl bg-muted" />
  }
  if (!config) return null

  const intervalOpts = [
    { v: 6 * 3600, l: t("settings:backupInterval6h") },
    { v: 12 * 3600, l: t("settings:backupInterval12h") },
    { v: 24 * 3600, l: t("settings:backupInterval1d") },
    { v: 48 * 3600, l: t("settings:backupInterval2d") },
    { v: 7 * 24 * 3600, l: t("settings:backupInterval7d") },
  ]
  const keepOpts = [1, 2, 3, 5, 7, 14]
  const lastLabel = lastBackup
    ? `${new Date(lastBackup.created_at).toLocaleString()} (${(
        lastBackup.total_bytes /
        1024 /
        1024
      ).toFixed(1)} MB)`
    : t("settings:backupLastNone")

  return (
    <section>
      <h3 className={settingsSectionTitle}>{t("settings:backupSchedule")}</h3>
      <div className={settingsGroup}>
        <SettingsRow
          inlineControl
          label={t("settings:backupEnabled")}
          description={t("settings:backupEnabledDesc")}
        >
          <Switch
            checked={config.enabled}
            onCheckedChange={(v) => saveConfig({ enabled: v })}
            disabled={readOnly}
          />
        </SettingsRow>
        <SettingsRow
          label={t("settings:backupInterval")}
          description={t("settings:backupIntervalDesc")}
        >
          <Select
            value={String(config.interval_secs)}
            onValueChange={(v) => saveConfig({ interval_secs: +v })}
            disabled={readOnly || !config.enabled}
          >
            <SelectTrigger className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {intervalOpts.map((o) => (
                <SelectItem key={o.v} value={String(o.v)}>
                  {o.l}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </SettingsRow>
        <SettingsRow
          label={t("settings:backupKeep")}
          description={t("settings:backupKeepDesc")}
        >
          <Select
            value={String(config.keep)}
            onValueChange={(v) => saveConfig({ keep: +v })}
            disabled={readOnly || !config.enabled}
          >
            <SelectTrigger className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {keepOpts.map((k) => (
                <SelectItem key={k} value={String(k)}>
                  {k}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </SettingsRow>
        <SettingsRow
          inlineControl
          label={t("settings:backupIncludeTelemetry")}
          description={t("settings:backupIncludeTelemetryDesc")}
        >
          <Switch
            checked={Boolean(config.include_telemetry)}
            onCheckedChange={(v) => saveConfig({ include_telemetry: v })}
            disabled={readOnly}
          />
        </SettingsRow>
        {isAdmin && (
          <div
            className={cn(
              settingsFooter,
              "flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between",
            )}
          >
            <span className="text-sm text-muted-foreground">
              {t("settings:backupLast")}: {lastLabel}
            </span>
            <Button variant="outline" size="sm" onClick={runNow} disabled={backing}>
              {backing ? (
                <Loader2 className="h-4 w-4 animate-spin" />
              ) : (
                <Database className="h-4 w-4" />
              )}
              {t("settings:backupNow")}
            </Button>
          </div>
        )}
      </div>
    </section>
  )
}

function MarketSourceSection() {
  const { t } = useTranslation(["common", "settings"])
  const { toast } = useToast()
  const isAdmin = useStore((s) => s.user?.role === "admin")
  const [config, setConfig] = useState<MarketConfig | null>(null)
  const [loading, setLoading] = useState(true)
  const [selectedPreset, setSelectedPreset] = useState<string>("default")
  const [draft, setDraft] = useState("")
  const [saving, setSaving] = useState(false)
  const [testing, setTesting] = useState(false)
  const [probeResult, setProbeResult] = useState<MarketProbeResult | null>(null)
  const [canForceSave, setCanForceSave] = useState(false)
  const probeSeqRef = useRef(0)

  const resolvePresetId = (cfg: MarketConfig): string => {
    const presets = cfg.presets ?? []
    if (!cfg.saved_url) {
      return presets.find((p) => p.is_default)?.id ?? "default"
    }
    const normalized = normalizeClientMarketUrl(cfg.saved_url)
    const matched = presets.find((p) => normalizeClientMarketUrl(p.url) === normalized)
    return matched ? matched.id : "custom"
  }

  useEffect(() => {
    if (!isAdmin) {
      setLoading(false)
      return
    }
    api
      .get<MarketConfig>("/settings/market")
      .then((data) => {
        setConfig(data)
        setSelectedPreset(resolvePresetId(data))
        setDraft(data.saved_url ?? "")
      })
      .catch(() => {})
      .finally(() => setLoading(false))
  }, [isAdmin])

  if (!isAdmin) return null
  if (loading) {
    return <div className="h-32 w-full animate-pulse rounded-xl bg-muted" />
  }
  if (!config) return null

  const presets = config.presets?.length
    ? config.presets
    : [{ id: "default", url: config.default_url, is_default: true }]

  const presetLabel = (preset: MarketPreset) => {
    switch (preset.id) {
      case "default":
        return t("settings:marketSourcePresetDefault")
      case "cn-mirror":
        return t("settings:marketSourcePresetCnMirror")
      case "legacy-github":
        return t("settings:marketSourcePresetLegacy")
      default:
        return preset.id
    }
  }

  const activePreset = presets.find((p) => p.id === selectedPreset)
  const savedPreset = config.saved_url
    ? presets.find(
        (p) =>
          normalizeClientMarketUrl(p.url) ===
          normalizeClientMarketUrl(config.saved_url ?? ""),
      )
    : undefined
  const isCustom = selectedPreset === "custom"
  const isDefault = !config.saved_url
  const previewUrl = activePreset?.url ?? config.default_url
  const statusLabel = isDefault
    ? t("settings:marketSourceDefault")
    : savedPreset
      ? t("settings:marketSourceActivePreset", { name: presetLabel(savedPreset) })
      : t("settings:marketSourceCustom")

  const handlePresetChange = (value: string) => {
    probeSeqRef.current += 1
    setTesting(false)
    setSelectedPreset(value)
    setProbeResult(null)
    setCanForceSave(false)
    if (
      value === "custom" &&
      presets.some(
        (p) =>
          normalizeClientMarketUrl(p.url) === normalizeClientMarketUrl(draft),
      )
    ) {
      setDraft("")
    }
  }

  const pendingUrl = isCustom
    ? normalizeClientMarketUrl(draft)
    : activePreset?.is_default
      ? ""
      : normalizeClientMarketUrl(activePreset?.url ?? "")

  const currentUrl = config.saved_url ? normalizeClientMarketUrl(config.saved_url) : ""
  const isDirty = pendingUrl !== currentUrl
  const customUrlInvalid = isCustom && draft.trim().length > 0 && !isValidHttpUrl(draft)
  const testTargetUrl = isCustom ? pendingUrl : previewUrl
  const canTest =
    !testing &&
    !saving &&
    Boolean(testTargetUrl) &&
    (!isCustom || isValidHttpUrl(draft))
  const canSave =
    !saving &&
    !testing &&
    isDirty &&
    (!isCustom || isValidHttpUrl(draft))

  const handleTest = async () => {
    if (!testTargetUrl) return
    const seq = ++probeSeqRef.current
    setTesting(true)
    setCanForceSave(false)
    try {
      const res = await api.post<MarketProbeResult>(
        "/settings/market/test",
        { market_url: testTargetUrl },
        { skipErrorToast: true },
      )
      if (seq !== probeSeqRef.current) return
      setProbeResult(res)
      setCanForceSave(
        !res.ok &&
          isDirty &&
          res.error_code !== "invalid_url" &&
          res.error_code !== "ssrf_blocked",
      )
    } catch (error) {
      if (seq !== probeSeqRef.current) return
      const message = error instanceof Error ? error.message : t("common:failed")
      setProbeResult({
        ok: false,
        market_url: testTargetUrl,
        index_url: "",
        latency_ms: 0,
        message,
      })
      setCanForceSave(isDirty)
    } finally {
      if (seq === probeSeqRef.current) {
        setTesting(false)
      }
    }
  }

  const save = async (url: string, skipVerify = false) => {
    const normalized = url ? normalizeClientMarketUrl(url) : ""
    probeSeqRef.current += 1
    setTesting(false)
    setSaving(true)
    try {
      const payload = skipVerify
        ? { market_url: normalized, skip_verify: true }
        : { market_url: normalized }
      const data = await api.put<{
        market_url: string
        saved_url: string | null
        verified?: boolean
        extension_count?: number
        latency_ms?: number
      }>("/settings/market", payload, { skipErrorToast: true })
      const nextCfg: MarketConfig = {
        ...config,
        market_url: data.market_url,
        saved_url: data.saved_url,
      }
      setConfig(nextCfg)
      setSelectedPreset(resolvePresetId(nextCfg))
      setDraft(data.saved_url ?? "")
      setCanForceSave(false)
      if (!normalized) {
        setProbeResult(null)
        toast({ title: t("settings:marketSourceSaved") })
      } else if (data.verified) {
        const count = data.extension_count ?? 0
        setProbeResult({
          ok: true,
          market_url: normalized,
          index_url: "",
          latency_ms: data.latency_ms ?? 0,
          extension_count: count,
          message: "",
        })
        toast({ title: t("settings:marketSourceSavedVerified", { count }) })
      } else {
        setProbeResult(null)
        toast({ title: t("settings:marketSourceSavedUnverified") })
      }
    } catch (error) {
      const msg = error instanceof Error ? error.message : t("common:failed")
      const code = error instanceof ApiError ? error.code : undefined
      setProbeResult({
        ok: false,
        market_url: normalized,
        index_url: "",
        latency_ms: 0,
        message: msg,
      })
      setCanForceSave(normalized.length > 0 && code === "MARKET_PROBE_FAILED")
      toast({ title: msg, variant: "destructive" })
    } finally {
      setSaving(false)
    }
  }

  return (
    <section>
      <h3 className={settingsSectionTitle}>{t("settings:marketSource")}</h3>
      <div className={settingsGroup}>
        <SettingsRow
          label={t("settings:marketSourceUrl")}
          description={t("settings:marketSourceDesc")}
        >
          <Select value={selectedPreset} onValueChange={handlePresetChange}>
            <SelectTrigger className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {presets.map((preset) => (
                <SelectItem key={preset.id} value={preset.id}>
                  {presetLabel(preset)}
                </SelectItem>
              ))}
              <SelectItem value="custom">
                {t("settings:marketSourcePresetCustom")}
              </SelectItem>
            </SelectContent>
          </Select>
        </SettingsRow>
        {isCustom && (
          <SettingsRow
            label={t("settings:marketSourceCustomUrl")}
            description={t("settings:marketSourceCustomHint")}
            controlClassName="sm:w-72 md:w-80"
          >
            <div className="w-full">
              <Input
                value={draft}
                onChange={(e) => {
                  probeSeqRef.current += 1
                  setTesting(false)
                  setDraft(e.target.value)
                  setProbeResult(null)
                  setCanForceSave(false)
                }}
                placeholder="https://extensions.example.com/public"
                aria-invalid={customUrlInvalid}
                className={cn(
                  "w-full font-mono text-xs",
                  customUrlInvalid &&
                    "border-destructive focus-visible:ring-destructive",
                )}
                spellCheck={false}
              />
              {customUrlInvalid && (
                <p className="mt-1 text-xs text-destructive">
                  {t("settings:marketSourceInvalidUrl")}
                </p>
              )}
            </div>
          </SettingsRow>
        )}
        {probeResult && (
          <div className="pb-3.5">
            <div
              className={cn(
                "flex flex-col gap-2 rounded-lg border px-3 py-2 text-xs sm:flex-row sm:items-center sm:justify-between",
                !probeResult.ok
                  ? "border-error bg-error-light text-error"
                  : (probeResult.extension_count ?? 0) === 0
                    ? "border-warning bg-warning-light text-warning"
                    : "border-success bg-success-light text-success",
              )}
            >
              <div className="flex min-w-0 items-start gap-2">
                {!probeResult.ok ? (
                  <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                ) : (probeResult.extension_count ?? 0) === 0 ? (
                  <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                ) : (
                  <CheckCircle2 className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                )}
                <span className="min-w-0 break-words">
                  {!probeResult.ok
                    ? t("settings:marketSourceTestFail", {
                        error: probeResult.message,
                      })
                    : (probeResult.extension_count ?? 0) === 0
                      ? t("settings:marketSourceTestEmpty", {
                          ms: probeResult.latency_ms,
                        })
                      : t("settings:marketSourceTestPass", {
                          count: probeResult.extension_count ?? 0,
                          ms: probeResult.latency_ms,
                        })}
                </span>
              </div>
              {!probeResult.ok && canForceSave && (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="shrink-0"
                  onClick={() => save(pendingUrl, true)}
                  disabled={saving}
                >
                  {t("settings:marketSourceForceSave")}
                </Button>
              )}
            </div>
          </div>
        )}
        <div
          className={cn(
            settingsFooter,
            "flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between",
          )}
        >
          <div className="flex min-w-0 flex-1 items-center gap-2 text-xs text-muted-foreground">
            <span className="shrink-0">{statusLabel}</span>
            {!isCustom && previewUrl && (
              <>
                <span aria-hidden="true" className="shrink-0 text-border">
                  ·
                </span>
                <code
                  className="min-w-0 truncate font-mono text-xs text-muted-foreground"
                  title={previewUrl}
                >
                  {previewUrl}
                </code>
                <button
                  type="button"
                  onClick={() => {
                    copyToClipboard(previewUrl)
                    toast({ title: t("common:copied", { defaultValue: "Copied" }) })
                  }}
                  className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  aria-label={t("common:copy", { defaultValue: "Copy" })}
                  title={t("common:copy", { defaultValue: "Copy" })}
                >
                  <Copy className="h-3 w-3" />
                </button>
              </>
            )}
          </div>
          <div className="flex shrink-0 items-center justify-end gap-2">
            {!isDefault && (
              <Button
                variant="outline"
                size="sm"
                onClick={() => save("")}
                disabled={saving || testing}
              >
                {t("settings:marketSourceReset")}
              </Button>
            )}
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={handleTest}
              disabled={!canTest}
            >
              {testing ? (
                <Loader2 className="h-4 w-4 animate-spin" />
              ) : (
                <PlugZap className="h-4 w-4" />
              )}
              {t(
                testing
                  ? "settings:marketSourceTesting"
                  : "settings:marketSourceTestConnection",
              )}
            </Button>
            <Button
              size="sm"
              onClick={() => save(pendingUrl)}
              disabled={!canSave}
            >
              {saving ? <Loader2 className="h-4 w-4 animate-spin" /> : null}
              {t("common:save")}
            </Button>
          </div>
        </div>
      </div>
    </section>
  )
}

function DiagnosticDataSection() {
  const { t } = useTranslation(["common", "settings"])
  const { handleError, showSuccess } = useErrorHandler()
  const [downloading, setDownloading] = useState(false)
  const [logDays, setLogDays] = useState<string>("7")

  const handleDownload = async () => {
    setDownloading(true)
    try {
      const days = Number.parseInt(logDays, 10) || 0
      const { filename } = await api.downloadLogs(days > 0 ? days : undefined)
      showSuccess(t("settings:downloadLogsSuccess", { filename }))
    } catch (error) {
      handleError(error, { operation: "Download diagnostic logs" })
    } finally {
      setDownloading(false)
    }
  }

  return (
    <section>
      <h3 className={settingsSectionTitle}>{t("settings:diagnosticData")}</h3>
      <div className={settingsGroup}>
        <SettingsRow
          label={t("settings:logTimeRange")}
          description={t("settings:diagnosticDataDesc")}
        >
          <Select value={logDays} onValueChange={setLogDays}>
            <SelectTrigger className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="1">{t("settings:logRangeToday")}</SelectItem>
              <SelectItem value="3">{t("settings:logRangeLast3Days")}</SelectItem>
              <SelectItem value="7">{t("settings:logRangeLast7Days")}</SelectItem>
            </SelectContent>
          </Select>
        </SettingsRow>

        <div className={cn(settingsFooter, "flex justify-end")}>
          <Button
            variant="outline"
            size="sm"
            onClick={handleDownload}
            disabled={downloading}
          >
            {downloading ? (
              <Loader2 className="h-4 w-4 mr-2 animate-spin" />
            ) : (
              <Download className="h-4 w-4 mr-2" />
            )}
            {downloading ? t("settings:downloadingLogs") : t("settings:downloadLogs")}
          </Button>
        </div>
      </div>
    </section>
  )
}

export function DataOpsSettingsTab() {
  const { t } = useTranslation("settings")
  const user = useStore((s) => s.user)
  const readOnly = Boolean(user && user.role !== "admin")

  return (
    <div className="space-y-6 pb-8">
      {readOnly && (
        <div className="rounded-lg border border-border bg-muted px-3.5 py-2.5 text-xs text-muted-foreground">
          {t("adminOnlyEditHint")}
        </div>
      )}
      <DataManagementSection />
      <ImageStorageSection />
      <BackupSettingsSection />
      <MarketSourceSection />
      <DiagnosticDataSection />
    </div>
  )
}
