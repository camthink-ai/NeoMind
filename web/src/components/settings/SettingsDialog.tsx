/**
 * SettingsDialog — full-bleed settings overlay with categorized navigation,
 * quick search, and modular domain tabs.
 */
import { lazy, Suspense, useEffect, useState } from "react"
import { createPortal } from "react-dom"
import { useTranslation } from "react-i18next"
import { ChevronLeft } from "lucide-react"
import { useStore } from "@/store"
import type { SettingsSection } from "@/store/types"
import { useIsMobile } from "@/hooks/useMobile"
import { useBodyScrollLock } from "@/hooks/useBodyScrollLock"
import { getExtensionPageTitle, useExtensionPages } from "@/hooks/useExtensionPages"
import { ExtensionPageHost } from "@/components/extensions/ExtensionPageHost"
import { OVERLAY_OPEN_EVENT } from "@/components/extensions/ExtensionOverlayHost"
import { MobileTabStrip } from "@/components/shared/MobileTabStrip"
import { AboutTab } from "@/pages/settings/AboutTab"
import { GeneralSettingsTab } from "@/pages/settings/GeneralSettingsTab"
import { AiMemorySettingsTab } from "@/pages/settings/AiMemorySettingsTab"
import { DevicePolicySettingsTab } from "@/pages/settings/DevicePolicySettingsTab"
import { WebSearchSettingsSection } from "@/pages/settings/WebSearchSettingsSection"
import { DataOpsSettingsTab } from "@/pages/settings/DataOpsSettingsTab"
import { InstancesSettingsTab } from "@/pages/settings/InstancesSettingsTab"
import { UnifiedLLMBackendsTab } from "@/components/llm/UnifiedLLMBackendsTab"
import { UnifiedDeviceConnectionsTab } from "@/components/connections"
import { Skeleton } from "@/components/ui/skeleton"
import { ImBridgesTab } from "@/components/im/ImBridgesTab"

const ExtensionsSettingsTab = lazy(() =>
  import("@/pages/settings/ExtensionsSettingsTab").then((m) => ({
    default: m.ExtensionsSettingsTab,
  })),
)
import {
  SettingsNav,
  type CanonicalSettingsSection,
} from "@/pages/settings/SettingsNav"
import {
  getSettingsNavGroups,
  getSettingsSections,
} from "@/pages/settings/settingsNavConfig"
import { normalizeSettingsSection } from "@/store/slices/settingsSlice"

export function SettingsDialog() {
  const { t, i18n } = useTranslation(["common", "settings", "extensions", "devices", "agents", "instances"])
  const isMobile = useIsMobile()
  const user = useStore((s) => s.user)
  const isAdmin = !user || user.role === "admin"

  const open = useStore((s) => s.settingsDialogOpen)
  const initialSection = useStore((s) => s.settingsSection)
  const closeSettings = useStore((s) => s.closeSettings)
  const openSettings = useStore((s) => s.openSettings)
  const { pages: extensionPages } = useExtensionPages()

  const createBackend = useStore((state) => state.createBackend)
  const updateBackend = useStore((state) => state.updateBackend)
  const deleteBackend = useStore((state) => state.deleteBackend)
  const testBackend = useStore((state) => state.testBackend)

  const [activeSection, setActiveSection] = useState<CanonicalSettingsSection>(() =>
    normalizeSettingsSection(initialSection),
  )

  // Sync the active section when opened from anywhere via openSettings(section).
  useEffect(() => {
    if (open) {
      const next = normalizeSettingsSection(initialSection)
      setActiveSection(!isAdmin && next === "web-search" ? "general" : next)
    }
  }, [open, initialSection, isAdmin])

  useBodyScrollLock(open, { mobileOnly: true })
  useEffect(() => {
    const onOpenSettings = (event: Event) => {
      const detail = (event as CustomEvent<{ section?: SettingsSection }>).detail
      const next = normalizeSettingsSection(detail?.section)
      setActiveSection(!isAdmin && next === "web-search" ? "general" : next)
      openSettings(detail?.section)
    }
    window.addEventListener("neomind:open-settings", onOpenSettings as EventListener)
    return () => {
      window.removeEventListener("neomind:open-settings", onOpenSettings as EventListener)
    }
  }, [openSettings, isAdmin])
  useEffect(() => {
    if (!open) return
    const onOverlayOpen = () => {
      closeSettings()
    }
    window.addEventListener(OVERLAY_OPEN_EVENT, onOverlayOpen)
    return () => {
      window.removeEventListener(OVERLAY_OPEN_EVENT, onOverlayOpen)
    }
  }, [open, closeSettings])
  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented) return
      const hasNestedOverlay = Boolean(
        document.querySelector(
          '[role="alertdialog"], [role="dialog"]:not([data-settings-dialog]):not(.hidden), [data-radix-popper-content-wrapper]',
        ),
      )
      if (hasNestedOverlay) return
      e.preventDefault()
      closeSettings()
    }
    window.addEventListener("keydown", onKey)
    return () => window.removeEventListener("keydown", onKey)
  }, [open, closeSettings])

  if (!open) return null

  const groups = getSettingsNavGroups(t, { isAdmin, extensionPages, language: i18n.language })
  const sections = getSettingsSections(t, { isAdmin, extensionPages, language: i18n.language })
  const sectionExists = sections.some((s) => s.value === activeSection)
  const effectiveSection: CanonicalSettingsSection =
    !isAdmin && activeSection === "web-search"
      ? "general"
      : sectionExists
        ? activeSection
        : "general"
  const activeMeta = sections.find((s) => s.value === effectiveSection)

  const dialogRoot =
    typeof document !== "undefined"
      ? document.getElementById("dialog-root") || document.body
      : null
  if (!dialogRoot) return null

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      data-settings-dialog="true"
      aria-label={t("common:nav.settings")}
      className="fixed inset-0 z-[100] flex flex-col bg-background animate-fade-in"
    >
      <div className="flex flex-1 min-h-0 flex-col md:flex-row">
        {/* Mobile header + horizontal tab strip */}
        {isMobile && (
          <div className="shrink-0">
            <div
              className="relative flex items-center bg-background px-3 safe-top"
              style={{
                height: "calc(4rem + env(safe-area-inset-top, 0px) + var(--titlebar-inset, 0px))",
              }}
            >
              <button
                type="button"
                onClick={closeSettings}
                className="flex h-11 w-11 items-center justify-center rounded-full text-foreground active:bg-muted"
                aria-label={t("common:back", { defaultValue: "Back" })}
              >
                <ChevronLeft className="h-5 w-5" />
              </button>
              <h1 className="pointer-events-none absolute inset-x-16 truncate text-center text-base font-semibold">
                {t("common:nav.settings")}
              </h1>
            </div>
            <MobileTabStrip
              items={sections}
              value={effectiveSection}
              onValueChange={setActiveSection}
              ariaLabel={t("common:nav.settings")}
              className="mb-2 px-4"
            />
          </div>
        )}

        {/* Fixed desktop navigation rail */}
        <SettingsNav
          groups={groups}
          activeSection={effectiveSection}
          onSectionChange={setActiveSection}
          onBack={closeSettings}
        />

        {/* Independently scrolling content pane */}
        <main className="min-h-0 min-w-0 flex-1 overflow-x-hidden overflow-y-auto scrollbar-none">
          <div
            className="mx-auto w-full max-w-4xl min-w-0 px-5 py-6 md:px-10 md:pb-8"
            style={
              !isMobile
                ? {
                    paddingTop:
                      "calc(2rem + env(safe-area-inset-top, 0px) + var(--titlebar-inset, 0px))",
                  }
                : undefined
            }
          >
            {effectiveSection !== "about" && activeMeta && (
              <header className="mb-6 hidden md:flex items-start justify-between gap-4">
                <div className="min-w-0">
                  <h2 className="text-xl font-semibold tracking-tight text-foreground">
                    {activeMeta.label}
                  </h2>
                  {activeMeta.subtitle && (
                    <p className="mt-1 text-sm text-muted-foreground">
                      {activeMeta.subtitle}
                    </p>
                  )}
                </div>
                {activeMeta.autoSave && (
                  <span className="inline-flex shrink-0 items-center gap-1.5 rounded-full border border-border bg-muted px-2.5 py-1 text-xs text-muted-foreground">
                    <span className="h-1.5 w-1.5 rounded-full bg-success" />
                    <span>{t("settings:autoSaveBadge")}</span>
                  </span>
                )}
              </header>
            )}

            {effectiveSection === "general" && <GeneralSettingsTab />}
            {effectiveSection === "instances" && <InstancesSettingsTab />}
            {effectiveSection === "llm" && (
              <UnifiedLLMBackendsTab
                onCreateBackend={createBackend}
                onUpdateBackend={updateBackend}
                onDeleteBackend={deleteBackend}
                onTestBackend={testBackend}
              />
            )}
            {effectiveSection === "ai-memory" && <AiMemorySettingsTab />}
            {effectiveSection === "web-search" && <WebSearchSettingsSection standalone />}
            {effectiveSection === "extensions" && (
              <Suspense
                fallback={
                  <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-2">
                    <Skeleton className="h-36 rounded-xl" />
                    <Skeleton className="h-36 rounded-xl" />
                  </div>
                }
              >
                <ExtensionsSettingsTab />
              </Suspense>
            )}
            {effectiveSection === "connections" && <UnifiedDeviceConnectionsTab />}
            {effectiveSection === "device-policy" && <DevicePolicySettingsTab />}
            {effectiveSection === "im" && <ImBridgesTab />}
            {effectiveSection === "data-ops" && <DataOpsSettingsTab />}
            {effectiveSection === "about" && <AboutTab />}
            {activeMeta?.extensionPage && (
              <ExtensionPageHost
                key={`settings-ext-${activeMeta.extensionPage.extension_id}-${activeMeta.extensionPage.type}`}
                bundleUrl={activeMeta.extensionPage.bundle_url}
                exportName={activeMeta.extensionPage.export_name}
                globalName={activeMeta.extensionPage.global_name}
                title={getExtensionPageTitle(activeMeta.extensionPage, i18n.language)}
                embedded
              />
            )}
          </div>
        </main>
      </div>
    </div>,
    dialogRoot,
  )
}
