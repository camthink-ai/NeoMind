/**
 * LanAccessSection — desktop-only "allow LAN devices to connect" control.
 *
 * The embedded server binds 0.0.0.0 by default — edge devices connect
 * out of the box; disabling LAN here rebinds HTTP + the MQTT broker to
 * 127.0.0.1 after an app restart. The choice is sticky per install.
 * Renders nothing outside the Tauri desktop app.
 */

import { useCallback, useEffect, useState } from "react"
import { useTranslation } from "react-i18next"
import { invoke } from "@tauri-apps/api/core"
import { Wifi, RotateCw, X } from "lucide-react"
import { Switch } from "@/components/ui/switch"
import { Button } from "@/components/ui/button"
import { isTauriEnv } from "@/lib/api"
import { cn } from "@/lib/utils"
import { SettingsRow, settingsGroup, settingsSectionTitle } from "@/pages/settings/SettingsRow"

interface LanAccessState {
  desired: boolean
  effective: boolean
  restartRequired: boolean
  compatNoticePending: boolean
}

export function LanAccessSection({
  compact = false,
  showSectionTitle = false,
}: {
  compact?: boolean
  showSectionTitle?: boolean
}) {
  const { t } = useTranslation("settings")
  const [state, setState] = useState<LanAccessState | null>(null)

  useEffect(() => {
    if (!isTauriEnv()) return
    invoke<LanAccessState>("get_lan_access")
      .then(setState)
      .catch((err) => console.warn("[LanAccess] state unavailable:", err))
  }, [])

  const toggle = useCallback(async (enabled: boolean) => {
    try {
      const next = await invoke<LanAccessState>("set_lan_access", { enabled })
      setState(next)
    } catch (err) {
      console.warn("[LanAccess] set failed:", err)
    }
  }, [])

  const dismissNotice = useCallback(async () => {
    try {
      await invoke("dismiss_lan_notice")
    } catch {
      /* best-effort */
    }
    setState((s) => (s ? { ...s, compatNoticePending: false } : s))
  }, [])

  if (!isTauriEnv() || !state) return null

  const card = (
    <div className={cn(settingsGroup, compact && "mx-3 px-3 sm:px-4")}>
      {state.compatNoticePending && (
        <div className="-mx-4 sm:-mx-5 flex items-center gap-2.5 border-b border-border bg-muted px-4 py-2.5 sm:px-5">
          <Wifi className="h-4 w-4 shrink-0 text-muted-foreground" />
          <div className="min-w-0 flex-1 text-xs leading-relaxed text-foreground">
            {t("lan.compatNotice")}
          </div>
          <button
            type="button"
            aria-label={t("lan.dismiss")}
            className="shrink-0 rounded-sm p-1 text-muted-foreground transition-colors hover:bg-background hover:text-foreground"
            onClick={() => void dismissNotice()}
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      <SettingsRow
        inlineControl
        label={
          <span className="inline-flex items-center gap-2">
            <span>{t("lan.title")}</span>
            <span className="inline-flex items-center gap-1 rounded-full border border-border bg-muted px-2 py-0.5 text-[11px] font-normal text-muted-foreground">
              <span
                className={cn(
                  "h-1.5 w-1.5 rounded-full",
                  state.effective ? "bg-success" : "bg-muted-foreground",
                )}
              />
              {state.effective ? t("enabled") : t("disabled")}
            </span>
          </span>
        }
        description={t("lan.description")}
      >
        <Switch
          checked={state.desired}
          onCheckedChange={(v) => void toggle(v)}
          aria-label={t("lan.title")}
        />
      </SettingsRow>

      {state.restartRequired && (
        <div className="-mx-4 sm:-mx-5 flex items-center justify-between gap-3 border-t border-border bg-muted px-4 py-2.5 sm:px-5">
          <span className="min-w-0 flex-1 text-xs text-foreground">
            {t("lan.restartRequired")}
          </span>
          <Button
            size="sm"
            variant="outline"
            className="h-7 shrink-0 gap-1.5 text-xs"
            onClick={() => {
              void invoke("relaunch_app").catch(() => {
                /* updater relaunch fallback */
              })
            }}
          >
            <RotateCw className="h-3 w-3" />
            {t("lan.restartNow")}
          </Button>
        </div>
      )}
    </div>
  )

  if (!showSectionTitle) return card

  return (
    <section>
      <h3 className={settingsSectionTitle}>{t("lan.sectionTitle")}</h3>
      {card}
    </section>
  )
}
