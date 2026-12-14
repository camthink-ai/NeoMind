import { useState, useEffect, useCallback, useRef } from "react"
import { useTranslation } from "react-i18next"
import {
  ArrowUpCircle,
  Check,
  CheckCircle2,
  Copy,
  RefreshCw,
} from "lucide-react"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { BrandName } from "@/components/shared/BrandName"
import { api, isTauriEnv } from "@/lib/api"
import { useErrorHandler } from "@/hooks/useErrorHandler"
import { useUpdateCheck } from "@/hooks/useUpdateCheck"
import { useAppStore } from "@/store"
import {
  AboutSkeleton,
  HostResourcesSection,
  ProjectLinksSection,
  RuntimeProcessSection,
} from "./AboutResourceCards"
import {
  buildDiagnosticsSummary,
  formatHumanBytes,
  formatUptimeCompact,
  formatVersionTag,
  normalizeVersion,
  type SystemInfo,
} from "./aboutUtils"

function HeroStatItem({
  label,
  value,
  mono = false,
}: {
  label: string
  value: string
  mono?: boolean
}) {
  return (
    <div className="min-w-0">
      <div className="truncate text-[11px] text-muted-foreground">{label}</div>
      <div
        className={`mt-0.5 truncate text-xs font-medium text-foreground ${mono ? "font-mono tabular-nums" : ""}`}
        title={value}
      >
        {value}
      </div>
    </div>
  )
}

export function AboutTab() {
  const { t } = useTranslation(["common", "settings"])
  const { handleError, showSuccess } = useErrorHandler()
  const updateInfo = useAppStore((s) => s.updateInfo)
  const setUpdateDialogOpen = useAppStore((s) => s.setUpdateDialogOpen)
  const setServerUpgradeDialogOpen = useAppStore((s) => s.setServerUpgradeDialogOpen)
  const isAdmin = useAppStore((s) => s.user?.role === "admin")
  const canCheckUpdate = isTauriEnv() || isAdmin

  const [systemInfo, setSystemInfo] = useState<SystemInfo | null>(null)
  const [appVersion, setAppVersion] = useState<string | null>(null)
  const [loading, setLoading] = useState(true)
  const [checkingUpdate, setCheckingUpdate] = useState(false)
  const [refreshingDataDir, setRefreshingDataDir] = useState(false)
  const [copiedSummary, setCopiedSummary] = useState(false)
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)

  useEffect(() => {
    return () => {
      if (copyTimerRef.current) clearTimeout(copyTimerRef.current)
    }
  }, [])

  const handleUpToDate = useCallback(() => {
    showSuccess(t("settings:alreadyUpToDate"))
  }, [showSuccess, t])

  const { checkUpdate, getAppVersion } = useUpdateCheck({
    autoCheck: false,
    onUpToDate: handleUpToDate,
  })

  const handleErrorRef = useRef(handleError)
  handleErrorRef.current = handleError
  const getAppVersionRef = useRef(getAppVersion)
  getAppVersionRef.current = getAppVersion
  const appVersionRef = useRef(appVersion)
  appVersionRef.current = appVersion

  useEffect(() => {
    let cancelled = false
    const loadSystemInfo = async () => {
      try {
        const response = await api.getSystemStats()
        if (!cancelled) setSystemInfo(response)
      } catch (e) {
        if (!cancelled) {
          handleErrorRef.current(e, {
            operation: "Load system info",
            showToast: false,
          })
          if (isTauriEnv() && !appVersionRef.current) {
            try {
              const v = await getAppVersionRef.current()
              if (!cancelled) setAppVersion(v)
            } catch {
              /* ignore */
            }
          }
        }
      } finally {
        if (!cancelled) setLoading(false)
      }
    }
    void loadSystemInfo()
    const id = setInterval(() => void loadSystemInfo(), 5000)
    return () => {
      cancelled = true
      clearInterval(id)
    }
  }, [])

  const refreshDataDir = async () => {
    setRefreshingDataDir(true)
    try {
      const { data_dir } = await api.refreshDataDirUsage()
      setSystemInfo((prev) => (prev ? { ...prev, data_dir } : prev))
    } catch (error) {
      handleError(error, { operation: "Refresh data directory usage" })
    } finally {
      setRefreshingDataDir(false)
    }
  }

  const handleCheckForUpdates = async () => {
    setCheckingUpdate(true)
    try {
      await checkUpdate()
    } catch (error) {
      console.error("[AboutTab] checkUpdate error:", error)
      handleError(error, { operation: "Check for updates" })
    } finally {
      setCheckingUpdate(false)
    }
  }

  const versionTag = formatVersionTag(systemInfo?.version || appVersion)
  const currentNorm = normalizeVersion(systemInfo?.version || appVersion)
  const latestNorm = normalizeVersion(updateInfo?.version)
  const hasNewerUpdate = Boolean(
    updateInfo?.available && latestNorm && latestNorm !== currentNorm,
  )

  const handleCopyText = async (text: string, markSummary = false) => {
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text)
      }
      if (markSummary) {
        setCopiedSummary(true)
        if (copyTimerRef.current) clearTimeout(copyTimerRef.current)
        copyTimerRef.current = setTimeout(() => setCopiedSummary(false), 1800)
      }
      showSuccess(t("settings:systemInfoCopied"))
    } catch (error) {
      handleError(error, { operation: "Copy system info" })
    }
  }

  const updateButtonLabel = hasNewerUpdate
    ? `${t("settings:updateNow")} · ${formatVersionTag(updateInfo?.version)}`
    : t("settings:checkForUpdates")

  return (
    <div className="min-w-0 space-y-6 pb-8">
      {/* Brand & Version Hero Card */}
      <div className="overflow-hidden rounded-xl border border-border bg-card">
        <div className="flex flex-col gap-4 p-5 sm:flex-row sm:items-start sm:justify-between sm:p-6">
          <div className="min-w-0 space-y-2.5">
            <div className="flex min-w-0 flex-wrap items-center gap-2.5">
              <h1 className="text-2xl font-semibold tracking-tight sm:text-3xl">
                <BrandName />
              </h1>
              <Badge variant="secondary" className="font-mono text-xs">
                {versionTag}
              </Badge>
              {systemInfo && (
                <Badge variant="outline" className="font-mono text-xs font-normal">
                  {systemInfo.platform} · {systemInfo.arch}
                </Badge>
              )}
            </div>
            <p className="text-xs font-medium uppercase tracking-wider text-muted-foreground">
              {t("settings:aboutDesc")}
            </p>
            <p className="max-w-xl text-sm leading-relaxed text-muted-foreground">
              {t("settings:aboutDesc1")}
            </p>
          </div>

          <div className="flex shrink-0 flex-wrap items-center gap-2">
            <Button
              size="sm"
              variant="outline"
              className="h-7 gap-1.5 whitespace-nowrap px-2.5 text-xs"
              onClick={() =>
                void handleCopyText(
                  buildDiagnosticsSummary(systemInfo, versionTag),
                  true,
                )
              }
            >
              {copiedSummary ? (
                <Check className="h-3 w-3" />
              ) : (
                <Copy className="h-3 w-3" />
              )}
              <span>{t("settings:copySystemInfo")}</span>
            </Button>

            {canCheckUpdate && (
              <Button
                size="sm"
                variant={hasNewerUpdate ? "default" : "outline"}
                className="h-7 gap-1.5 whitespace-nowrap px-2.5 text-xs"
                disabled={checkingUpdate}
                aria-busy={checkingUpdate}
                title={
                  checkingUpdate
                    ? t("settings:checkingForUpdates")
                    : updateInfo && !hasNewerUpdate
                      ? t("settings:alreadyUpToDate")
                      : undefined
                }
                onClick={() => {
                  if (!hasNewerUpdate) {
                    void handleCheckForUpdates()
                  } else if (isTauriEnv()) {
                    setUpdateDialogOpen(true)
                  } else {
                    setServerUpgradeDialogOpen(true)
                  }
                }}
              >
                {hasNewerUpdate ? (
                  <ArrowUpCircle className="h-3 w-3" />
                ) : checkingUpdate ? (
                  <RefreshCw className="h-3 w-3 animate-spin" />
                ) : updateInfo ? (
                  <CheckCircle2 className="h-3 w-3 text-muted-foreground" />
                ) : (
                  <RefreshCw className="h-3 w-3" />
                )}
                <span>{updateButtonLabel}</span>
              </Button>
            )}
          </div>
        </div>

        {systemInfo && (
          <div className="grid grid-cols-2 gap-4 border-t border-border bg-muted/30 px-5 py-3 sm:grid-cols-4 sm:px-6">
            <HeroStatItem
              label={t("settings:platform")}
              value={`${systemInfo.platform} (${systemInfo.arch})`}
            />
            <HeroStatItem
              label={t("settings:uptime")}
              value={formatUptimeCompact(
                systemInfo.uptime,
                t("common:runStatus.running"),
              )}
              mono
            />
            <HeroStatItem
              label={t("settings:cpuCores")}
              value={`${systemInfo.cpu_count} ${t("settings:cores")}`}
              mono
            />
            <HeroStatItem
              label={
                (systemInfo.gpus ?? []).length > 0
                  ? t("settings:gpu")
                  : t("settings:memory")
              }
              value={
                (systemInfo.gpus ?? []).length > 0
                  ? `${systemInfo.gpus.length} · ${systemInfo.gpus[0]?.vendor ?? "GPU"}`
                  : formatHumanBytes(systemInfo.total_memory)
              }
              mono
            />
          </div>
        )}
      </div>

      {/* Host & Process Diagnostics */}
      {loading ? (
        <AboutSkeleton />
      ) : systemInfo ? (
        <>
          <HostResourcesSection info={systemInfo} />
          <RuntimeProcessSection
            info={systemInfo}
            isAdmin={isAdmin}
            refreshingDataDir={refreshingDataDir}
            onRefreshDataDir={() => void refreshDataDir()}
            onCopyPath={(p) => void handleCopyText(p)}
          />
        </>
      ) : (
        <div className="rounded-xl border border-border bg-card py-8 text-center text-sm text-muted-foreground">
          {t("settings:systemInfoUnavailable")}
        </div>
      )}

      {/* Project Links */}
      <ProjectLinksSection />

      {/* Footer */}
      <div
        className="text-center text-xs text-muted-foreground"
        style={{
          paddingBottom: "calc(env(safe-area-inset-bottom, 0px) + 1rem)",
        }}
      >
        © 2025–2026 CamThink · NeoMind
      </div>
    </div>
  )
}
