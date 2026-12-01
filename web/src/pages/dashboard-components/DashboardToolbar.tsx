/**
 * Dashboard Toolbar
 *
 * Top header bar containing dashboard tabs/name, edit/add/share/fullscreen buttons,
 * and the component library sidebar trigger.
 *
 * Pure presentational component — receives data and callbacks as props.
 */

import {
  Check,
  Settings2,
  Plus,
  Share2,
  Maximize,
  Camera,
  Download,
  Upload,
  FileJson,
  Link2,
  Sparkles,
  Loader2,
  RefreshCw,
  Undo2,
  Redo2,
  Clock,
  LayoutGrid,
} from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { cn } from '@/lib/utils'
import { Button } from '@/components/ui/button'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu'
import {
  Tooltip,
  TooltipContent,
  TooltipProvider,
  TooltipTrigger,
} from '@/components/ui/tooltip'
import { DashboardTabBar } from '@/components/dashboard/DashboardTabBar'
import { ComponentLibrarySidebar } from './ComponentLibrarySidebar'
import type { Dashboard } from '@/types/dashboard'
import type { ComponentCategory } from './componentLibraryUtils'
import type { MarketComponentEntry, FrontendComponentMeta } from '@/types/frontend-component'

export interface DashboardToolbarProps {
  // Dashboard data
  sortedDashboards: Dashboard[]
  currentDashboardId: string | null
  layoutMode: 'sidebar' | 'tabs'

  // Dashboard handlers
  onDashboardSwitch: (id: string) => void
  onDashboardCreate: (name: string) => Promise<void>
  onDashboardRename: (id: string, name: string) => void
  onDashboardDuplicate: (id: string) => void
  onDashboardDelete: (id: string) => Promise<void>
  /** Persist a new manual order (array of dashboard IDs, index 0 = first). */
  onDashboardReorder?: (newOrder: string[]) => void
  onSwitchToSidebar: () => void
  onOpenCreateDialog?: () => void
  onExportJson?: () => void
  onOpenImportJson?: () => void

  // Edit mode
  editMode: boolean
  setEditMode: (mode: boolean) => void

  // Global view controls & undo/redo
  globalTimeWindow?: string
  onGlobalTimeWindowChange?: (value: string) => void
  density?: 'compact' | 'normal' | 'spacious'
  onDensityChange?: (value: 'compact' | 'normal' | 'spacious') => void
  onRefreshAll?: () => void
  canUndo?: boolean
  canRedo?: boolean
  onUndo?: () => void
  onRedo?: () => void

  // Mobile state
  isMobile: boolean
  setMobileSelectedId: (id: string | null) => void
  setMobileEditBarOpen: (open: boolean) => void

  // Share
  onOpenShare: () => void

  // Screenshot
  onScreenshotDownload?: () => void
  onCopyImageUrl?: () => void
  onScreenshotSendToAi?: () => void
  screenshotBusy?: boolean
  canSendToAi?: boolean
  hasComponents?: boolean

  // Fullscreen
  onToggleFullscreen: () => void

  // Component library sidebar
  componentLibraryOpen: boolean
  setComponentLibraryOpen: (open: boolean) => void
  libraryTab: 'components' | 'extensions' | 'marketplace' | 'custom'
  onLibraryTabChange: (tab: 'components' | 'extensions' | 'marketplace' | 'custom') => void
  librarySearch: string
  onLibrarySearchChange: (q: string) => void
  filteredLibrary: ComponentCategory[]
  onAddComponent: (componentType: string) => void

  // Marketplace
  marketComponents: MarketComponentEntry[]
  marketLoading: boolean
  installedComponents: FrontendComponentMeta[]
  onRefreshMarket: () => Promise<void>
  installingId: string | null
  onInstall: (id: string) => Promise<void>
  onUninstall: (id: string) => Promise<void>
  onRefreshComponent: (id: string) => Promise<void>
  onSetInstalling: (id: string | null) => void
  updatesAvailable: Record<string, { current: string; latest: string }>
  importDialogOpen: boolean
  onImportDialogOpenChange: (open: boolean) => void
}

export function DashboardToolbar(props: DashboardToolbarProps) {
  const {
    sortedDashboards,
    currentDashboardId,
    layoutMode,
    onDashboardSwitch,
    onDashboardCreate,
    onDashboardRename,
    onDashboardDuplicate,
    onDashboardDelete,
    onDashboardReorder,
    onSwitchToSidebar,
    onOpenCreateDialog,
    onExportJson,
    onOpenImportJson,
    editMode,
    setEditMode,
    globalTimeWindow = 'component',
    onGlobalTimeWindowChange,
    density = 'normal',
    onDensityChange,
    onRefreshAll,
    canUndo = false,
    canRedo = false,
    onUndo,
    onRedo,
    isMobile,
    setMobileSelectedId,
    setMobileEditBarOpen,
    onOpenShare,
    onScreenshotDownload,
    onCopyImageUrl,
    onScreenshotSendToAi,
    screenshotBusy = false,
    canSendToAi = true,
    hasComponents = true,
    onToggleFullscreen,
    componentLibraryOpen,
    setComponentLibraryOpen,
    libraryTab,
    onLibraryTabChange,
    librarySearch,
    onLibrarySearchChange,
    filteredLibrary,
    onAddComponent,
    marketComponents,
    marketLoading,
    installedComponents,
    onRefreshMarket,
    installingId,
    onInstall,
    onUninstall,
    onRefreshComponent,
    onSetInstalling,
    updatesAvailable,
    importDialogOpen,
    onImportDialogOpenChange,
  } = props

  const { t } = useTranslation('dashboardComponents')

  // Sidebar mode on desktop: the action buttons sit directly under the
  // page title (left-aligned) so title + actions read as one header
  // block. Tabs/mobile keep them at the right edge opposite the tab bar.
  const actionsAlignLeft = layoutMode === 'sidebar' && !isMobile

  return (
    <header
      className={cn(
        'shrink-0 flex items-center px-4 sm:px-6 md:px-8 py-2 bg-background z-10',
        actionsAlignLeft ? 'justify-start' : 'justify-between',
      )}
    >
      {/* Mobile: always show the dropdown switcher regardless of layoutMode.
          Sidebar-mode's "open the list drawer" pattern has no trigger on
          touch devices, so we route through DashboardTabBar's mobile UI. */}
      {layoutMode === 'tabs' || isMobile ? (
        <DashboardTabBar
          dashboards={sortedDashboards}
          currentDashboardId={currentDashboardId}
          onSwitch={onDashboardSwitch}
          onCreate={onDashboardCreate}
          onRename={onDashboardRename}
          onDuplicate={onDashboardDuplicate}
          onDelete={onDashboardDelete}
          onReorder={onDashboardReorder}
          onSwitchToSidebar={onSwitchToSidebar}
          onOpenCreateDialog={onOpenCreateDialog}
        />
      ) : (
        /* Sidebar mode on desktop: the page title above already shows the
           current dashboard's name, so the left slot stays empty and only
           the action buttons remain, left-aligned under the title. */
        <span aria-hidden="true" />
      )}

      <TooltipProvider delayDuration={300}>
        {/* Match TabBar left actions: ghost + h-7. Must set sm:h-7 too —
            size="icon" ships sm:h-10 which otherwise wins on desktop.
            ml-* keeps a gap from the tab strip when tabs crowd the row. */}
        <div className="flex items-center gap-1 shrink-0 ml-3 sm:ml-4">
          {onGlobalTimeWindowChange && !isMobile && (
            <Select value={globalTimeWindow || 'component'} onValueChange={onGlobalTimeWindowChange}>
              <SelectTrigger
                className="h-7 w-auto min-w-[96px] gap-1.5 px-2 text-xs border-border bg-background"
                aria-label={t('visualDashboard.toolbarTimeRange.label')}
              >
                <Clock className="h-3.5 w-3.5 text-muted-foreground shrink-0" />
                <SelectValue />
              </SelectTrigger>
              <SelectContent align="end">
                <SelectItem value="component">{t('visualDashboard.followCard')}</SelectItem>
                <SelectItem value="last_15min">{t('visualDashboard.toolbarTimeRange.last15min')}</SelectItem>
                <SelectItem value="last_1hour">{t('visualDashboard.toolbarTimeRange.last1hour')}</SelectItem>
                <SelectItem value="last_6hours">{t('visualDashboard.toolbarTimeRange.last6hours')}</SelectItem>
                <SelectItem value="last_24hours">{t('visualDashboard.toolbarTimeRange.last24hours')}</SelectItem>
                <SelectItem value="last_7days">{t('visualDashboard.toolbarTimeRange.last7days')}</SelectItem>
                <SelectItem value="last_30days">{t('visualDashboard.toolbarTimeRange.last30days')}</SelectItem>
              </SelectContent>
            </Select>
          )}

          {editMode && onDensityChange && !isMobile && (
            <Select value={density || 'normal'} onValueChange={(v) => onDensityChange(v as 'compact' | 'normal' | 'spacious')}>
              <SelectTrigger
                className="h-7 w-auto min-w-[84px] gap-1.5 px-2 text-xs border-border bg-background"
                aria-label={t('visualDashboard.density.label')}
              >
                <LayoutGrid className="h-3.5 w-3.5 text-muted-foreground shrink-0" />
                <SelectValue />
              </SelectTrigger>
              <SelectContent align="end">
                <SelectItem value="compact">{t('visualDashboard.density.compact')}</SelectItem>
                <SelectItem value="normal">{t('visualDashboard.density.normal')}</SelectItem>
                <SelectItem value="spacious">{t('visualDashboard.density.spacious')}</SelectItem>
              </SelectContent>
            </Select>
          )}

          {onRefreshAll && (
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  variant="ghost"
                  size="icon"
                  className="h-7 w-7 sm:h-7 sm:w-7 shrink-0"
                  onClick={onRefreshAll}
                  aria-label={t('visualDashboard.refresh')}
                >
                  <RefreshCw className="h-4 w-4" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">{t('visualDashboard.refresh')}</TooltipContent>
            </Tooltip>
          )}

          {editMode && onUndo && (
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  variant="ghost"
                  size="icon"
                  className="h-7 w-7 sm:h-7 sm:w-7 shrink-0"
                  disabled={!canUndo}
                  onClick={onUndo}
                  aria-label={t('visualDashboard.undo')}
                >
                  <Undo2 className="h-4 w-4" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">{t('visualDashboard.undo')}</TooltipContent>
            </Tooltip>
          )}

          {editMode && onRedo && (
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  variant="ghost"
                  size="icon"
                  className="h-7 w-7 sm:h-7 sm:w-7 shrink-0"
                  disabled={!canRedo}
                  onClick={onRedo}
                  aria-label={t('visualDashboard.redo')}
                >
                  <Redo2 className="h-4 w-4" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">{t('visualDashboard.redo')}</TooltipContent>
            </Tooltip>
          )}

          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                variant={editMode ? "default" : "ghost"}
                size="icon"
                onClick={() => {
                  const nextMode = !editMode
                  setEditMode(nextMode)
                  if (!nextMode && isMobile) {
                    setMobileSelectedId(null)
                    setMobileEditBarOpen(false)
                  }
                }}
                className="h-7 w-7 sm:h-7 sm:w-7 shrink-0"
              >
                {editMode ? (
                  <Check className="h-4 w-4" />
                ) : (
                  <Settings2 className="h-4 w-4" />
                )}
              </Button>
            </TooltipTrigger>
            <TooltipContent side="bottom">
              {editMode ? t('common.done') : t('common:editDashboard')}
            </TooltipContent>
          </Tooltip>

          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                variant="ghost"
                size="icon"
                className="h-7 w-7 sm:h-7 sm:w-7 shrink-0"
                disabled={!editMode}
                onClick={() => editMode && setComponentLibraryOpen(true)}
              >
                <Plus className="h-4 w-4" />
              </Button>
            </TooltipTrigger>
            <TooltipContent side="bottom">{t('visualDashboard.addComponent')}</TooltipContent>
          </Tooltip>

          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                variant="ghost"
                size="icon"
                className="h-7 w-7 sm:h-7 sm:w-7 shrink-0"
                onClick={() => onOpenShare()}
              >
                <Share2 className="h-4 w-4" />
              </Button>
            </TooltipTrigger>
            <TooltipContent side="bottom">{t('visualDashboard.share.title')}</TooltipContent>
          </Tooltip>

          {(onScreenshotDownload || onCopyImageUrl || onScreenshotSendToAi) && (
            <DropdownMenu>
              <Tooltip>
                <TooltipTrigger asChild>
                  <DropdownMenuTrigger asChild>
                    <Button
                      variant="ghost"
                      size="icon"
                      className="h-7 w-7 sm:h-7 sm:w-7 shrink-0"
                      disabled={!hasComponents || screenshotBusy}
                      aria-label={t('visualDashboard.screenshot.title')}
                    >
                      {screenshotBusy ? (
                        <Loader2 className="h-4 w-4 animate-spin" />
                      ) : (
                        <Camera className="h-4 w-4" />
                      )}
                    </Button>
                  </DropdownMenuTrigger>
                </TooltipTrigger>
                <TooltipContent side="bottom">
                  {screenshotBusy
                    ? t('visualDashboard.screenshot.capturing')
                    : t('visualDashboard.screenshot.title')}
                </TooltipContent>
              </Tooltip>
              <DropdownMenuContent align="end">
                {onScreenshotDownload && (
                  <DropdownMenuItem onClick={onScreenshotDownload} disabled={screenshotBusy}>
                    <Download className="mr-2 h-4 w-4" />
                    <span>{t('visualDashboard.screenshot.downloadPng')}</span>
                  </DropdownMenuItem>
                )}
                {onCopyImageUrl && (
                  <DropdownMenuItem onClick={onCopyImageUrl} disabled={screenshotBusy}>
                    <Link2 className="mr-2 h-4 w-4" />
                    <span>{t('visualDashboard.screenshot.copyImageUrl')}</span>
                  </DropdownMenuItem>
                )}
                {canSendToAi && onScreenshotSendToAi && (
                  <DropdownMenuItem onClick={onScreenshotSendToAi} disabled={screenshotBusy}>
                    <Sparkles className="mr-2 h-4 w-4" />
                    <span>{t('visualDashboard.screenshot.sendToAi')}</span>
                  </DropdownMenuItem>
                )}
              </DropdownMenuContent>
            </DropdownMenu>
          )}

          <ComponentLibrarySidebar
            open={componentLibraryOpen}
            onOpenChange={setComponentLibraryOpen}
            libraryTab={libraryTab}
            onLibraryTabChange={onLibraryTabChange}
            librarySearch={librarySearch}
            onLibrarySearchChange={onLibrarySearchChange}
            filteredLibrary={filteredLibrary}
            onAddComponent={onAddComponent}
            marketComponents={marketComponents}
            marketLoading={marketLoading}
            installedComponents={installedComponents}
            onRefreshMarket={onRefreshMarket}
            installingId={installingId}
            onInstall={onInstall}
            onUninstall={onUninstall}
            onRefreshComponent={onRefreshComponent}
            onSetInstalling={onSetInstalling}
            updatesAvailable={updatesAvailable}
            importDialogOpen={importDialogOpen}
            onImportDialogOpenChange={onImportDialogOpenChange}
          />

          {(onExportJson || onOpenImportJson) && (
            <DropdownMenu>
              <Tooltip>
                <TooltipTrigger asChild>
                  <DropdownMenuTrigger asChild>
                    <Button
                      variant="ghost"
                      size="icon"
                      className="h-7 w-7 sm:h-7 sm:w-7 shrink-0"
                      aria-label={t('visualDashboard.jsonIO.title')}
                    >
                      <FileJson className="h-4 w-4" />
                    </Button>
                  </DropdownMenuTrigger>
                </TooltipTrigger>
                <TooltipContent side="bottom">
                  {t('visualDashboard.jsonIO.title')}
                </TooltipContent>
              </Tooltip>
              <DropdownMenuContent align="end">
                {onExportJson && (
                  <DropdownMenuItem onClick={onExportJson} disabled={!currentDashboardId}>
                    <Download className="mr-2 h-4 w-4" />
                    <span>{t('visualDashboard.jsonIO.exportJson')}</span>
                  </DropdownMenuItem>
                )}
                {onOpenImportJson && (
                  <DropdownMenuItem onClick={onOpenImportJson}>
                    <Upload className="mr-2 h-4 w-4" />
                    <span>{t('visualDashboard.jsonIO.importJson')}</span>
                  </DropdownMenuItem>
                )}
              </DropdownMenuContent>
            </DropdownMenu>
          )}

          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                variant="ghost"
                size="icon"
                className="h-7 w-7 sm:h-7 sm:w-7 shrink-0"
                onClick={onToggleFullscreen}
              >
                <Maximize className="h-4 w-4" />
              </Button>
            </TooltipTrigger>
            <TooltipContent side="bottom">{t('visualDashboard.fullscreen')}</TooltipContent>
          </Tooltip>
        </div>

      </TooltipProvider>
    </header>
  )
}
