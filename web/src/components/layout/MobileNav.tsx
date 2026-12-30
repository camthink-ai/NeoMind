/**
 * MobileNav - Hamburger navigation drawer (mobile-only)
 *
 * Style mirrors SessionSidebar: w-72 drawer with a header (title + X close),
 * ScrollArea list, p-2 rounded-lg items with bg-muted active state. The
 * hamburger trigger lives in each page's MobilePageHeader; drawer open-state
 * is shared via the `useMobileNav` store.
 *
 * Sections (top → bottom):
 *   1. Nav destinations — one flat list
 *   2. Utility zone (divided) — theme, language, onboarding guide
 *   3. User card + Logout anchored at the bottom
 *
 * Desktop layout is unchanged.
 */

import { useEffect, useMemo } from "react"
import {
  getExtensionPageLabel,
  useExtensionPages as useExtensionPagesHook,
} from "@/hooks/useExtensionPages"
import { openExtensionOverlay } from "@/components/extensions/ExtensionOverlayHost"
import { extensionIcon, mergeExtensionNavItems } from "./navItems"
import { useNavigate, useLocation } from "react-router-dom"
import { useTranslation } from "react-i18next"
import { isUnreadAlert } from "@/store/selectors/alertSelectors"
import {
  Bell,
  Box,
  MessageSquare,
  Sparkles,
  LayoutGrid,
  Workflow,
  Database,
  Settings,
  X,
  LogOut,
  Rocket,
  Sun,
  Moon,
  Monitor,
  Globe,
  ChevronDown,
  type LucideIcon,
} from "lucide-react"
import { useStore } from "@/store"
import { useMobileNav } from "@/store/mobileNav"
import { cn } from "@/lib/utils"
import { useIsMobile } from "@/hooks/useMobile"
import { useTheme } from "@/components/ui/themeContext"
import { Button } from "@/components/ui/button"
import { Badge } from "@/components/ui/badge"
import { Avatar, AvatarFallback } from "@/components/ui/avatar"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import {
  Sheet,
  SheetContent,
  SheetTitle,
} from "@/components/ui/sheet"
import { useOnboarding } from "@/hooks/useOnboarding"

interface NavEntry {
  id: string
  path: string
  icon: LucideIcon
  labelKey: string
  label?: string
}

const BASE_PRIMARY: NavEntry[] = [
  { id: "chat", path: "/chat", icon: MessageSquare, labelKey: "nav.dashboard" },
  { id: "agents", path: "/agents", icon: Sparkles, labelKey: "nav.agents" },
  { id: "devices", path: "/devices", icon: Box, labelKey: "nav.devices" },
  { id: "dashboard", path: "/visual-dashboard", icon: LayoutGrid, labelKey: "nav.visual-dashboard" },
]

const SYSTEM_ENTRIES: NavEntry[] = [
  { id: "automation", path: "/automation", icon: Workflow, labelKey: "nav.automation" },
  { id: "data", path: "/data", icon: Database, labelKey: "nav.data" },
  { id: "messages", path: "/messages", icon: Bell, labelKey: "nav.messages" },
  { id: "settings", path: "/settings", icon: Settings, labelKey: "nav.settings" },
]

function getUserInitials(username: string) {
  return username.slice(0, 2).toUpperCase()
}

export function MobileNav() {
  const isMobile = useIsMobile()
  const { t, i18n } = useTranslation("common")
  const navigate = useNavigate()
  const { pages: extensionPages } = useExtensionPagesHook()
  const openSettings = useStore((state) => state.openSettings)
  const openOnboarding = useStore((state) => state.openOnboarding)
  const location = useLocation()
  const user = useStore((s) => s.user)
  const PRIMARY = useMemo(
    () => mergeExtensionNavItems(BASE_PRIMARY as never, extensionPages, i18n.language) as NavEntry[],
    [extensionPages, i18n.language],
  )
  const overlayPages = useMemo(
    () => extensionPages.filter((p) => p.nav_section === "overlay"),
    [extensionPages],
  )
  const logout = useStore((s) => s.logout)
  const alerts = useStore((s) => s.alerts)
  const fetchAlerts = useStore((s) => s.fetchAlerts)
  const { open, setOpen } = useMobileNav()

  // Mobile layout does not mount AlertsMenu; fetch and periodically poll alerts
  // so the mobile nav drawer's unread messages badge stays current.
  useEffect(() => {
    if (!isMobile) return
    void fetchAlerts()
    const interval = setInterval(() => {
      void fetchAlerts()
    }, 60_000)
    return () => clearInterval(interval)
  }, [isMobile, fetchAlerts])

  // When the nav drawer opens, blur any focused input so the soft keyboard
  // starts dismissing immediately. iOS PWA's `interactive-widget=resizes-
  // content` only resizes the layout viewport once the keyboard is fully
  // gone (300ms animation); if the user taps a menu item while the keyboard
  // is still mid-dismiss, the new page renders in the shrunk viewport and
  // ends up with content under the notch. Blurring on drawer-open gives
  // the keyboard the full drawer-appearance animation to dismiss before
  // any navigation can happen.
  useEffect(() => {
    if (!open) return
    if (document.activeElement instanceof HTMLElement) {
      document.activeElement.blur()
    }
  }, [open])

  const { status: onboardingStatus } = useOnboarding()

  const { theme, setTheme } = useTheme()

  const unreadCount = useMemo(
    () => alerts.filter(isUnreadAlert).length,
    [alerts],
  )

  if (!isMobile) return null

  const current = location.pathname.endsWith("/") && location.pathname !== "/" ? location.pathname.slice(0, -1) : location.pathname
  const isActive = (path: string) => {
    if (path === "/chat") return current === "/" || current === "/chat" || current.startsWith("/chat/")
    return current === path || current.startsWith(`${path}/`)
  }

  const go = (path: string) => {
    setOpen(false)
    // NOTE: previously wrapped in startTransition(), which marked the route
    // change as low-priority. Combined with the immediate setOpen(false),
    // the drawer would close but the page could lag behind by a tick —
    // users reported "taps don't navigate" because the visual close didn't
    // line up with the (deferred) route change, prompting a second tap that
    // interrupted the first. Navigation from a menu item is an explicit
    // user action and should fire at full priority.
    navigate(path)
  }

  const onboardingIncomplete =
    !!onboardingStatus &&
    !onboardingStatus.dismissed &&
    (!onboardingStatus.steps.llm.completed || !onboardingStatus.steps.device.completed)

  const renderItem = (entry: NavEntry) => {
    const Icon = entry.icon
    const active = isActive(entry.path)
    return (
      <button
        key={entry.id}
        type="button"
        onClick={() => {
          if (entry.id === "settings") {
            setOpen(false)
            openSettings()
          } else {
            go(entry.path)
          }
        }}
        // p-3 (12px) + 20px content = ~44px, Apple HIG minimum touch target.
        // Previously p-2 → 36px which missed taps when the finger drifted even
        // a few pixels, especially near the rounded-lg corners.
        className={cn(
          "group relative flex w-full items-center gap-3 rounded-lg p-3 text-left transition-colors",
          active ? "" : "hover:bg-muted-50 active:bg-muted",
        )}
      >
        <Icon
          className={cn("h-5 w-5 shrink-0", active ? "text-foreground" : "text-muted-foreground")}
        />
        <span
          className={cn(
            "min-w-0 flex-1 truncate text-sm",
            active ? "font-medium text-foreground" : "text-muted-foreground",
          )}
        >
          {entry.label ?? t(entry.labelKey)}
        </span>
        {entry.id === "messages" && unreadCount > 0 && (
          <Badge variant="destructive" className="h-5 min-w-5 justify-center px-1 text-xs">
            {unreadCount > 99 ? "99+" : unreadCount}
          </Badge>
        )}
      </button>
    )
  }

  return (
    <Sheet open={open} onOpenChange={setOpen}>
      <SheetContent
        side="left"
        className="mobile-nav-sheet flex w-72 flex-col gap-0 p-0"
        // Use --chrome (opaque in both light & dark) instead of the default
        // bg-background (dark mode has /97% alpha → slightly see-through,
        // which lets the SheetOverlay tint bleed through and makes the drawer
        // read as a darker/different layer than the page). --chrome matches
        // MobilePageHeader so the drawer visually belongs to the same chrome
        // layer as the top bar — no color split on mobile.
        style={{ backgroundColor: "var(--chrome)" }}
      >
        <SheetTitle className="sr-only">{t("system.menu")}</SheetTitle>

        {/* Header */}
        <div className="safe-top shrink-0">
          <div className="flex h-12 items-center justify-between border-b border-border px-3">
            <h2 className="text-sm font-semibold text-foreground">{t("system.menu")}</h2>
            <Button
              variant="ghost"
              size="icon"
              onClick={() => setOpen(false)}
              className="h-8 w-8 rounded-lg sm:h-8 sm:w-8"
              aria-label={t("system.back")}
            >
              <X className="h-4 w-4" />
            </Button>
          </div>
        </div>

        {/* Nav list — native overflow-y-auto instead of Radix ScrollArea.
            Radix ScrollArea's pointer-event handling on iOS swallows tap
            events that land during momentum-scroll settle, which made menu
            items feel unresponsive ("tap doesn't navigate"). Native scroll
            has no such interception. One flat destination list — the nav
            split reads as noise; only the utility zone below is separated. */}
        <div className="flex-1 min-h-0 overflow-y-auto overflow-x-hidden">
          <div className="space-y-1 px-2 pb-2 pt-1">
            {PRIMARY.map(renderItem)}
            {overlayPages.map((page) => {
              const Icon = extensionIcon(page.icon)
              return (
                <button
                  key={`ext-overlay-${page.extension_id}-${page.type}`}
                  type="button"
                  onClick={() => {
                    setOpen(false)
                    openExtensionOverlay(page.extension_id)
                  }}
                  className="group relative flex w-full items-center gap-3 rounded-lg p-3 text-left transition-colors hover:bg-muted-50 active:bg-muted"
                >
                  <Icon className="h-5 w-5 shrink-0 text-muted-foreground" />
                  <span className="min-w-0 flex-1 truncate text-sm text-muted-foreground">
                    {getExtensionPageLabel(page, i18n.language)}
                  </span>
                </button>
              )
            })}
            {SYSTEM_ENTRIES.map(renderItem)}
          </div>

          {/* Utility zone — theme / language / guide. Divider separates it
              from the nav destinations; rows reuse the nav-row geometry
              (p-3, icon column) so the three zones read as one list. */}
          <div className="border-t border-border px-2 pb-2 pt-2">
            {/* Theme row — one tap target opening a labelled menu. The old
                three-icon strip made you decode glyphs and hunt the active
                state; a value row reads like the Language row below it. */}
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <button
                  type="button"
                  className="group relative flex w-full items-center gap-3 rounded-lg p-3 text-left transition-all hover:bg-muted-50"
                  aria-label={t("theme.label", "Theme")}
                >
                  <span className="flex h-5 w-5 shrink-0 items-center justify-center">
                    {theme === "light" ? (
                      <Sun className="h-4 w-4 text-muted-foreground" />
                    ) : theme === "dark" ? (
                      <Moon className="h-4 w-4 text-muted-foreground" />
                    ) : (
                      <Monitor className="h-4 w-4 text-muted-foreground" />
                    )}
                  </span>
                  <span className="min-w-0 flex-1 truncate text-sm text-muted-foreground">
                    {t("theme.label", "Theme")}
                  </span>
                  <span className="shrink-0 text-xs font-medium text-muted-foreground">
                    {theme === "light"
                      ? t("theme.light", "Light")
                      : theme === "dark"
                        ? t("theme.dark", "Dark")
                        : t("theme.system", "System")}
                  </span>
                  <ChevronDown className="h-4 w-4 shrink-0 text-muted-foreground" />
                </button>
              </DropdownMenuTrigger>
              {/* Anchor to the row's right edge — the value + chevron is the
                  affordance the menu belongs to, Select-style. */}
              <DropdownMenuContent align="end" className="min-w-40">
                <DropdownMenuRadioGroup
                  value={theme}
                  onValueChange={(v) => setTheme(v as "light" | "dark" | "system")}
                >
                  <DropdownMenuRadioItem value="light">{t("theme.light", "Light")}</DropdownMenuRadioItem>
                  <DropdownMenuRadioItem value="dark">{t("theme.dark", "Dark")}</DropdownMenuRadioItem>
                  <DropdownMenuRadioItem value="system">{t("theme.system", "System")}</DropdownMenuRadioItem>
                </DropdownMenuRadioGroup>
              </DropdownMenuContent>
            </DropdownMenu>

            {/* Language toggle row — same shape as other nav rows */}
            <button
              type="button"
              onClick={() => {
                const next = i18n.language === "zh" ? "en" : "zh"
                i18n.changeLanguage(next)
              }}
              className="group relative flex w-full items-center gap-3 rounded-lg p-3 text-left transition-all hover:bg-muted-50"
            >
              <span className="flex h-5 w-5 shrink-0 items-center justify-center">
                <Globe className="h-4 w-4 text-muted-foreground" />
              </span>
              <span className="min-w-0 flex-1 truncate text-sm text-muted-foreground">
                {t("system.language")}
              </span>
              <span className="shrink-0 text-xs font-medium text-muted-foreground">
                {i18n.language === "zh" ? "中文" : "English"}
              </span>
            </button>

            {/* Onboarding guide */}
            <button
              type="button"
              onClick={() => {
                setOpen(false)
                openOnboarding()
              }}
              className={cn(
                "group relative flex w-full items-center gap-3 rounded-lg p-3 text-left transition-all hover:bg-muted-50",
              )}
            >
              <span className="flex h-5 w-5 shrink-0 items-center justify-center">
                <Rocket className="h-4 w-4 text-muted-foreground" />
              </span>
              <span className="min-w-0 flex-1 truncate text-sm text-muted-foreground">
                {t("onboarding.title")}
              </span>
              {onboardingIncomplete && (
                <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-primary" />
              )}
            </button>
          </div>
        </div>

        {/* User card + Logout — anchored at the bottom of the drawer,
            outside the scroll container so they never ride up next to the
            menu items on short lists. The drawer is a flex-col, so this
            shrink-0 footer always sits above safe-bottom. */}
        <div className="shrink-0 border-t border-border px-2 pt-2">
          {user && (
            <div className="mb-1 flex w-full items-center gap-2 rounded-lg p-2">
              <button
                type="button"
                onClick={() => {
                  setOpen(false)
                  openSettings("general")
                }}
                className="flex min-w-0 flex-1 items-center gap-3 rounded-lg p-1 text-left transition-all hover:bg-muted-50"
              >
                <Avatar className="h-9 w-9 shrink-0 rounded-lg">
                  <AvatarFallback className="bg-muted text-xs font-medium text-foreground">
                    {getUserInitials(user.username)}
                  </AvatarFallback>
                </Avatar>
                <div className="min-w-0 flex-1">
                  <p className="truncate text-sm font-medium text-foreground">{user.username}</p>
                  {user.role && (
                    <p className="truncate text-xs text-muted-foreground">{user.role}</p>
                  )}
                </div>
              </button>
              {/* Logout — to the right of the username */}
              <Button
                variant="ghost"
                size="icon"
                onClick={() => {
                  setOpen(false)
                  logout()
                }}
                className="h-9 w-9 shrink-0 rounded-lg text-error hover:text-error hover:bg-error-light sm:h-9 sm:w-9"
                aria-label={t("logout")}
              >
                <LogOut className="h-4 w-4" />
              </Button>
            </div>
          )}
        </div>

        {/* Safe-bottom spacer */}
        <div className="safe-bottom shrink-0" />
      </SheetContent>
    </Sheet>
  )
}
