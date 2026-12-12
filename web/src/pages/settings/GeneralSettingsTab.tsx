import { useEffect, useState } from "react"
import { useTranslation } from "react-i18next"
import { Loader2, Rocket } from "lucide-react"
import { Button } from "@/components/ui/button"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { useTheme } from "@/components/ui/themeContext"
import { useToast } from "@/hooks/use-toast"
import { useGlobalTimezone } from "@/hooks/useTimeFormat"
import { LanAccessSection } from "@/components/settings/LanAccessSection"
import { getLocalizedTimezones } from "@/lib/time"
import { cn } from "@/lib/utils"
import { useStore } from "@/store"
import {
  loadPreferences,
  savePreferences,
  type Language,
  type Preferences,
  type TimeFormat,
} from "@/lib/preferences"
import {
  SettingsRow,
  settingsFooter,
  settingsGroup,
  settingsSectionTitle,
} from "./SettingsRow"

function formatLiveTimeInTimezone(
  timezone: string,
  format: TimeFormat,
  locale: string,
): string {
  try {
    const intlLocale = locale.startsWith("zh") ? "zh-CN" : "en-US"
    return new Intl.DateTimeFormat(intlLocale, {
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
      timeZone: timezone,
      hour12: format === "12h",
    }).format(new Date())
  } catch {
    return new Date().toLocaleTimeString()
  }
}

export function GeneralSettingsTab() {
  const { t, i18n } = useTranslation(["common", "settings"])
  const { theme, setTheme } = useTheme()
  const { toast } = useToast()
  const user = useStore((s) => s.user)
  const openOnboarding = useStore((s) => s.openOnboarding)
  const readOnlyServer = Boolean(user && user.role !== "admin")

  const [preferences, setPreferences] = useState<Preferences>(() => ({
    ...loadPreferences(),
    language: i18n.language.startsWith("zh") ? "zh" : "en",
  }))
  const [, setTick] = useState(0)

  // Keep live clock preview ticking smoothly while this tab is visible.
  useEffect(() => {
    const timer = window.setInterval(() => setTick((n) => (n + 1) % 60), 1000)
    return () => window.clearInterval(timer)
  }, [])

  const {
    timezone: globalTimezone,
    isLoading: timezoneLoading,
    updateTimezone,
    availableTimezones,
  } = useGlobalTimezone()

  const handleLanguageChange = (lang: Language) => {
    const next: Preferences = { ...preferences, language: lang }
    setPreferences(next)
    savePreferences(next)
    void i18n.changeLanguage(lang)
  }

  const handleTimeFormatChange = (format: TimeFormat) => {
    const next: Preferences = { ...preferences, timeFormat: format }
    setPreferences(next)
    savePreferences(next)
  }

  const localizedTimezones = getLocalizedTimezones(t)
  const timezoneSource =
    availableTimezones.length > 0 ? availableTimezones : localizedTimezones
  const timezoneOptions = timezoneSource.map((tz: { id: string; name: string }) => ({
    ...tz,
    name: localizedTimezones.find((l) => l.id === tz.id)?.name ?? tz.name,
  }))

  const themeOptions = [
    { value: "light" as const, label: t("settings:light") },
    { value: "dark" as const, label: t("settings:dark") },
    { value: "system" as const, label: t("settings:themeSystem") },
  ]

  const timeFormatOptions = [
    { value: "24h" as TimeFormat, label: t("settings:timeFormat24hShort") },
    { value: "12h" as TimeFormat, label: t("settings:timeFormat12hShort") },
  ]

  return (
    <div className="space-y-6 pb-8">
      {/* Appearance & Language */}
      <section>
        <h3 className={settingsSectionTitle}>
          {t("settings:appearanceAndLanguage")}
        </h3>
        <div className={settingsGroup}>
          <SettingsRow
            label={t("settings:theme")}
            description={t("settings:themeDesc")}
          >
            <div
              role="radiogroup"
              aria-label={t("settings:theme")}
              className="inline-flex h-9 w-full items-center rounded-lg border border-border bg-muted p-0.5 sm:w-auto"
            >
              {themeOptions.map((opt) => {
                const active = theme === opt.value
                return (
                  <button
                    key={opt.value}
                    type="button"
                    role="radio"
                    aria-checked={active}
                    onClick={() => setTheme(opt.value)}
                    className={cn(
                      "flex-1 sm:flex-initial rounded-md px-3 py-1 text-xs font-medium whitespace-nowrap transition-colors",
                      active
                        ? "bg-background text-foreground shadow-none border border-border"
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
            label={t("settings:language")}
            description={t("settings:languageDesc")}
          >
            <Select
              value={preferences.language}
              onValueChange={(v) => handleLanguageChange(v as Language)}
            >
              <SelectTrigger className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="zh">简体中文</SelectItem>
                <SelectItem value="en">English</SelectItem>
              </SelectContent>
            </Select>
          </SettingsRow>
        </div>
      </section>

      {/* Time & Timezone */}
      <section>
        <h3 className={settingsSectionTitle}>{t("settings:timeSettings")}</h3>
        <div className={settingsGroup}>
          <SettingsRow
            label={t("settings:timeFormat")}
            description={t("settings:timeFormatDesc")}
          >
            <div
              role="radiogroup"
              aria-label={t("settings:timeFormat")}
              className="inline-flex h-9 w-full items-center rounded-lg border border-border bg-muted p-0.5 sm:w-auto"
            >
              {timeFormatOptions.map((opt) => {
                const active = preferences.timeFormat === opt.value
                return (
                  <button
                    key={opt.value}
                    type="button"
                    role="radio"
                    aria-checked={active}
                    onClick={() => handleTimeFormatChange(opt.value)}
                    className={cn(
                      "flex-1 sm:flex-initial rounded-md px-3 py-1 text-xs font-medium whitespace-nowrap transition-colors",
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
            label={t("settings:systemTimezone")}
            description={t("settings:systemTimezoneDesc")}
          >
            <div className="flex w-full items-center gap-2">
              {timezoneLoading && (
                <Loader2 className="h-4 w-4 shrink-0 animate-spin text-muted-foreground" />
              )}
              <Select
                value={globalTimezone}
                onValueChange={async (value) => {
                  try {
                    await updateTimezone(value)
                    toast({ title: t("settings:timezoneUpdated") })
                  } catch {
                    toast({
                      title: t("settings:timezoneUpdateFailed"),
                      variant: "destructive",
                    })
                  }
                }}
                disabled={timezoneLoading || readOnlyServer}
              >
                <SelectTrigger className="w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {timezoneOptions.map((tz: { id: string; name: string }) => (
                    <SelectItem key={tz.id} value={tz.id}>
                      {tz.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          </SettingsRow>

          <div
            className={cn(
              settingsFooter,
              "flex flex-wrap items-center justify-between gap-2",
            )}
          >
            <span className="text-xs text-muted-foreground">
              {t("settings:currentTime")}
            </span>
            <span className="font-mono text-sm tabular-nums text-foreground">
              {formatLiveTimeInTimezone(
                globalTimezone,
                preferences.timeFormat,
                i18n.language,
              )}
            </span>
          </div>
        </div>
      </section>

      {/* Desktop-only LAN access control */}
      <LanAccessSection showSectionTitle />

      {/* Getting Started / Onboarding entry */}
      <section>
        <h3 className={settingsSectionTitle}>{t("settings:gettingStarted")}</h3>
        <div className={settingsGroup}>
          <SettingsRow
            label={t("common:onboarding.title")}
            description={t("settings:onboardingSettingsDesc")}
          >
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => openOnboarding()}
              className="w-full sm:w-auto gap-1.5"
            >
              <Rocket className="h-3.5 w-3.5" />
              <span>{t("settings:openOnboarding")}</span>
            </Button>
          </SettingsRow>
        </div>
      </section>
    </div>
  )
}
