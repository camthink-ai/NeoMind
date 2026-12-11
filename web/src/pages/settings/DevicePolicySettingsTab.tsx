import { useEffect, useState } from "react"
import { useTranslation } from "react-i18next"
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
import { SettingsRow, settingsGroup, settingsSectionTitle } from "./SettingsRow"

interface OnboardConfig {
  enabled: boolean
  max_samples: number
  draft_retention_secs: number
}

interface DeviceDefaultsState {
  default_offline_timeout_secs: number
  auto_onboard_enabled: boolean
}

const DEFAULT_ONBOARD: OnboardConfig = {
  enabled: true,
  max_samples: 10,
  draft_retention_secs: 86400,
}

const DEFAULT_DEVICE: DeviceDefaultsState = {
  default_offline_timeout_secs: 300,
  auto_onboard_enabled: true,
}

export function DevicePolicySettingsTab() {
  const { t } = useTranslation(["common", "settings", "devices"])
  const { toast } = useToast()
  const user = useStore((s) => s.user)
  const readOnlyDevice = Boolean(user && user.role !== "admin")

  const [onboard, setOnboard] = useState<OnboardConfig | null>(null)
  const [deviceDefaults, setDeviceDefaults] = useState<DeviceDefaultsState | null>(null)
  const [loading, setLoading] = useState(true)

  useEffect(() => {
    let active = true
    Promise.all([
      api.getOnboardConfig().catch(() => DEFAULT_ONBOARD),
      api.get<DeviceDefaultsState>("/settings/device").catch(() => DEFAULT_DEVICE),
    ])
      .then(([onboardRes, deviceRes]) => {
        if (!active) return
        setOnboard({ ...DEFAULT_ONBOARD, ...onboardRes })
        setDeviceDefaults({ ...DEFAULT_DEVICE, ...deviceRes })
      })
      .finally(() => {
        if (active) setLoading(false)
      })
    return () => {
      active = false
    }
  }, [])

  const saveOnboard = async (updates: Partial<OnboardConfig>) => {
    if (!onboard) return
    const prev = onboard
    const next = { ...onboard, ...updates }
    setOnboard(next)
    try {
      await api.updateOnboardConfig(next)
    } catch {
      toast({
        title: t("common:failed"),
        description: t("devices:pending.configSaveFailed"),
        variant: "destructive",
      })
      setOnboard(prev)
    }
  }

  const saveDeviceDefaults = async (updates: Partial<DeviceDefaultsState>) => {
    if (!deviceDefaults) return
    const prev = deviceDefaults
    const next = { ...deviceDefaults, ...updates }
    setDeviceDefaults(next)
    try {
      await api.put("/settings/device", updates)
    } catch {
      toast({ title: t("settings:saveFailed"), variant: "destructive" })
      setDeviceDefaults(prev)
    }
  }

  if (loading || !onboard || !deviceDefaults) {
    return <div className="h-64 w-full animate-pulse rounded-xl bg-muted" />
  }

  const formatDurationLabel = (secs: number): string => {
    if (secs >= 86400 && secs % 86400 === 0) {
      return t("settings:durationDays", { count: secs / 86400 })
    }
    if (secs >= 3600 && secs % 3600 === 0) {
      return t("settings:durationHours", { count: secs / 3600 })
    }
    return t("settings:durationMinutes", { count: Math.max(1, Math.round(secs / 60)) })
  }

  const baseRetentionOpts = [3600, 21600, 43200, 86400, 259200, 604800]
  const retentionOpts = baseRetentionOpts.includes(onboard.draft_retention_secs)
    ? baseRetentionOpts
    : [...baseRetentionOpts, onboard.draft_retention_secs].sort((a, b) => a - b)

  const baseTimeoutOpts = [60, 120, 300, 600, 1800]
  const timeoutOpts = baseTimeoutOpts.includes(
    deviceDefaults.default_offline_timeout_secs,
  )
    ? baseTimeoutOpts
    : [...baseTimeoutOpts, deviceDefaults.default_offline_timeout_secs].sort(
        (a, b) => a - b,
      )

  return (
    <div className="space-y-6 pb-8">
      <section>
        <h3 className={settingsSectionTitle}>{t("settings:devicePolicyTitle")}</h3>
        <div className={settingsGroup}>
          <SettingsRow
            inlineControl
            label={t("devices:pending.configSettings.enabled")}
            description={t("devices:pending.configSettings.enabledDesc")}
          >
            <Switch
              checked={onboard.enabled}
              onCheckedChange={(checked) => void saveOnboard({ enabled: checked })}
            />
          </SettingsRow>

          <SettingsRow
            label={t("devices:pending.configSettings.maxSamples")}
            description={t("devices:pending.configSettings.maxSamplesDesc")}
          >
            <Input
              type="number"
              min={1}
              max={100}
              key={`samples-${onboard.max_samples}`}
              defaultValue={onboard.max_samples}
              disabled={!onboard.enabled}
              onBlur={(e) => {
                const parsed = parseInt(e.target.value, 10)
                if (Number.isNaN(parsed)) return
                const clamped = Math.min(100, Math.max(1, parsed))
                if (clamped !== onboard.max_samples) {
                  void saveOnboard({ max_samples: clamped })
                }
              }}
              className="w-full tabular-nums sm:w-32"
            />
          </SettingsRow>

          <SettingsRow
            label={t("devices:pending.configSettings.retention")}
            description={t("devices:pending.configSettings.retentionDesc")}
          >
            <Select
              value={String(onboard.draft_retention_secs)}
              onValueChange={(v) => void saveOnboard({ draft_retention_secs: +v })}
              disabled={!onboard.enabled}
            >
              <SelectTrigger className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {retentionOpts.map((sec) => (
                  <SelectItem key={sec} value={String(sec)}>
                    {formatDurationLabel(sec)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </SettingsRow>

          <SettingsRow
            label={t("settings:defaultOfflineTimeout")}
            description={t("settings:defaultOfflineTimeoutDesc")}
          >
            <Select
              value={String(deviceDefaults.default_offline_timeout_secs)}
              onValueChange={(v) =>
                void saveDeviceDefaults({ default_offline_timeout_secs: +v })
              }
              disabled={readOnlyDevice}
            >
              <SelectTrigger className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {timeoutOpts.map((sec) => (
                  <SelectItem key={sec} value={String(sec)}>
                    {formatDurationLabel(sec)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </SettingsRow>
        </div>
      </section>
    </div>
  )
}
