import { useCallback, useEffect, useState } from "react"
import { useTranslation } from "react-i18next"
import { Database, Download, Loader2 } from "lucide-react"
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
import { api } from "@/lib/api"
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

type MarketConfig = {
  market_url: string
  saved_url: string | null
  default_url: string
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
  const [draft, setDraft] = useState("")
  const [saving, setSaving] = useState(false)

  useEffect(() => {
    if (!isAdmin) {
      setLoading(false)
      return
    }
    api
      .get<MarketConfig>("/settings/market")
      .then((data) => {
        setConfig(data)
        setDraft(data.market_url ?? "")
      })
      .catch(() => {})
      .finally(() => setLoading(false))
  }, [isAdmin])

  if (!isAdmin) return null
  if (loading) {
    return <div className="h-32 w-full animate-pulse rounded-xl bg-muted" />
  }
  if (!config) return null

  const save = async (url: string) => {
    setSaving(true)
    try {
      const data = await api.put<{ market_url: string; saved_url: string | null }>("/settings/market", { market_url: url })
      setConfig((c) =>
        c ? { ...c, market_url: data.market_url, saved_url: data.saved_url } : c,
      )
      setDraft(data.market_url ?? "")
      toast({ title: t("settings:marketSourceSaved") })
    } catch {
      toast({ title: t("common:failed"), variant: "destructive" })
    } finally {
      setSaving(false)
    }
  }

  const isDefault = !config.saved_url

  return (
    <section>
      <h3 className={settingsSectionTitle}>{t("settings:marketSource")}</h3>
      <div className={settingsGroup}>
        <SettingsRow
          className="sm:flex-col sm:items-stretch"
          controlClassName="sm:w-full"
          label={t("settings:marketSourceUrl")}
          description={t("settings:marketSourceDesc")}
        >
          <Input
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            placeholder={config.default_url}
            className="w-full font-mono text-xs"
            spellCheck={false}
          />
        </SettingsRow>
        <div
          className={cn(
            settingsFooter,
            "flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between",
          )}
        >
          <span className="text-xs text-muted-foreground">
            {isDefault ? t("settings:marketSourceDefault") : t("settings:marketSourceCustom")}
          </span>
          <div className="flex gap-2">
            {!isDefault && (
              <Button
                variant="outline"
                size="sm"
                onClick={() => save("")}
                disabled={saving}
              >
                {t("settings:marketSourceReset")}
              </Button>
            )}
            <Button
              size="sm"
              onClick={() => save(draft)}
              disabled={saving || draft.trim() === config.market_url}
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
