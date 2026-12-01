/**
 * Dashboard Renderers
 *
 * BuiltInComponent, renderDashboardComponent, ComponentWrapper.
 * Extracted from VisualDashboard.tsx to reduce file size.
 * Also used by SharedDashboard.tsx.
 */

import { useState, useCallback, memo } from 'react'
import { useTranslation } from 'react-i18next'
import { cn } from '@/lib/utils'
import { useTouchHover } from '@/hooks/useMobile'
import {
  Settings2,
  Copy,
  Trash2,
  Maximize2,
} from 'lucide-react'
import { Button } from '@/components/ui/button'
import type { DashboardComponent, DataSourceOrList, DataSource } from '@/types/dashboard'
import { getSourceId } from '@/types/dashboard'
import ComponentRenderer, { ComponentErrorFallback } from '@/components/dashboard/registry/ComponentRenderer'
import { ErrorBoundary } from '@/components/shared/ErrorBoundary'
import { useDeviceBindingStatus } from '@/components/dashboard/shared/useDeviceBindingStatus'
import { DanglingBindingState, StaleDataBadge } from '@/components/dashboard/shared/BindingStateOverlays'
import { useDashboardView } from '@/components/dashboard/shared'

// Direct imports for built-in components (bypass ComponentRenderer to avoid
// its store subscriptions causing blank frames during scroll)
import { ValueCard } from '@/components/dashboard/generic/ValueCard'
import { LEDIndicator } from '@/components/dashboard/generic/LEDIndicator'
import { Sparkline } from '@/components/dashboard/generic/Sparkline'
import { ProgressBar } from '@/components/dashboard/generic/ProgressBar'
import { LineChart } from '@/components/dashboard/generic/LineChart'
import { AreaChart } from '@/components/dashboard/generic/LineChart'
import { BarChart } from '@/components/dashboard/generic/BarChart'
import { PieChart } from '@/components/dashboard/generic/PieChart'
import { confirm } from '@/components/ui/use-confirm'
import { CommandButton } from '@/components/dashboard/generic/CommandButton'
import { ImageDisplay } from '@/components/dashboard/generic/ImageDisplay'
import { ImageHistory } from '@/components/dashboard/generic/ImageHistory'
import { WebDisplay } from '@/components/dashboard/generic/WebDisplay'
import { MarkdownDisplay } from '@/components/dashboard/generic/MarkdownDisplay'
import { MapDisplay } from '@/components/dashboard/generic/MapDisplay'
import { VideoDisplay } from '@/components/dashboard/generic/VideoDisplay'
import { CustomLayer } from '@/components/dashboard/generic/CustomLayer'
import { GaugeChart } from '@/components/dashboard/generic/GaugeChart'
import { KpiGroupCard } from '@/components/dashboard/generic/KpiGroupCard'
import { SectionHeader } from '@/components/dashboard/generic/SectionHeader'
import { StatusTable } from '@/components/dashboard/generic/StatusTable'
import { ClockBanner } from '@/components/dashboard/generic/ClockBanner'
import { DeviceCard } from '@/components/dashboard/generic/DeviceCard'
import { AlertFeed } from '@/components/dashboard/generic/AlertFeed'

const builtInTypes = new Set([
  'value-card', 'counter', 'metric-card',
  'led-indicator', 'sparkline', 'progress-bar', 'gauge', 'kpi-group',
  'line-chart', 'area-chart', 'bar-chart', 'pie-chart',
  'toggle-switch', 'image-display', 'image-history',
  'web-display', 'markdown-display', 'section-header', 'status-table', 'clock-banner',
  'map-display', 'video-display', 'custom-layer',
  'device-card', 'alert-feed',
])

const builtInComponentMap: Record<string, React.ComponentType<any>> = {
  'value-card': ValueCard,
  'counter': ValueCard,
  'metric-card': ValueCard,
  'led-indicator': LEDIndicator,
  'sparkline': Sparkline,
  'progress-bar': ProgressBar,
  'gauge': GaugeChart,
  'kpi-group': KpiGroupCard,
  'line-chart': LineChart,
  'area-chart': AreaChart,
  'bar-chart': BarChart,
  'pie-chart': PieChart,
  'toggle-switch': CommandButton,
  'image-display': ImageDisplay,
  'image-history': ImageHistory,
  'web-display': WebDisplay,
  'markdown-display': MarkdownDisplay,
  'section-header': SectionHeader,
  'status-table': StatusTable,
  'clock-banner': ClockBanner,
  'map-display': MapDisplay,
  'video-display': VideoDisplay,
  'custom-layer': CustomLayer,
  'device-card': DeviceCard,
  'alert-feed': AlertFeed,
}

// ============================================================================
// BuiltInComponent — lightweight direct renderer for built-in widgets
// ============================================================================

const BuiltInComponent = memo(function BuiltInComponent({
  component,
  config,
  dataSource,
  display,
  editMode,
  className,
}: {
  component: DashboardComponent
  config: Record<string, any>
  dataSource: any
  display: Record<string, any>
  editMode?: boolean
  className?: string
}) {
  const Comp = builtInComponentMap[component.type]
  const bindingStatus = useDeviceBindingStatus(dataSource)

  if (!Comp) return null

  // Every bound device was removed from the registry — the widget can never
  // receive data again. Say so instead of a misleading "No Data Available".
  if (bindingStatus.allDangling) {
    return (
      <DanglingBindingState
        deviceIds={bindingStatus.danglingDeviceIds}
        className={className}
      />
    )
  }

  const { editMode: _em, transform: _t, ...restConfig } = config
  const { transform: _dt, ...restDisplay } = display

  const widget = (
    <Comp
      dataSource={dataSource}
      editMode={editMode}
      {...restConfig}
      {...restDisplay}
      title={component.title || config.title}
      className={className}
    />
  )

  // Bound device exists but is offline/idle — the card keeps showing the last
  // reported value. A corner dot (not a text pill — compact cards have no room
  // for one) badges it so it can't be mistaken for a live reading.
  // Hidden in edit mode (the hover action toolbar occupies the same corner).
  if (bindingStatus.staleDevices.length > 0 && !editMode) {
    return (
      <div className="relative w-full h-full">
        {widget}
        <StaleDataBadge
          devices={bindingStatus.staleDevices}
          className="absolute top-1.5 right-1.5 z-10"
        />
      </div>
    )
  }

  return widget
})

/** Clear the Renderers telemetry cache — retained for backward compatibility */
export function clearRenderersTelemetryCache(): void {}

export function scheduleDashboardIdleTask(task: () => void, timeout = 1500): () => void {
  if (typeof window === 'undefined') { task(); return () => {} }
  const requestIdle = (window as any).requestIdleCallback as
    | ((cb: () => void, options?: { timeout: number }) => number)
    | undefined
  const cancelIdle = (window as any).cancelIdleCallback as ((id: number) => void) | undefined
  if (requestIdle && cancelIdle) {
    const id = requestIdle(task, { timeout })
    return () => cancelIdle(id)
  }
  const timer = window.setTimeout(task, Math.min(timeout, 300))
  return () => window.clearTimeout(timer)
}

// ============================================================================
// Common display helpers
// ============================================================================

export function getCommonDisplayProps(component: DashboardComponent) {
  const config = (component as any).config || {}
  const w = component.position.w
  const h = component.position.h
  const area = w * h
  let calculatedSize: 'xs' | 'sm' | 'md' | 'lg' = 'md'
  if (area <= 3) calculatedSize = 'xs'
  else if (area <= 6) calculatedSize = 'sm'
  else if (area <= 12) calculatedSize = 'md'
  else calculatedSize = 'lg'
  return {
    size: config.size || calculatedSize,
    showCard: config.showCard ?? true,
    title: component.title || config.title,
    className: 'w-full h-full',
    color: config.color,
  }
}

function _getSpreadableProps(componentType: string, commonProps: Record<string, unknown>): Record<string, unknown> {
  const noStandardSize = ['led-indicator', 'toggle-switch', 'heading', 'tabs', 'agent-monitor-widget', 'ai-analyst']
  const noShowCard = ['value-card', 'led-indicator', 'sparkline', 'progress-bar', 'toggle-switch', 'heading', 'alert-banner', 'agent-monitor-widget', 'ai-analyst', 'tabs']
  const noTitle = ['sparkline', 'led-indicator', 'progress-bar', 'toggle-switch', 'heading', 'alert-banner', 'tabs', 'agent-monitor-widget']
  const result: Record<string, unknown> = {}
  if (!noStandardSize.includes(componentType)) result.size = commonProps.size
  if (!noShowCard.includes(componentType)) result.showCard = commonProps.showCard
  if (!noTitle.includes(componentType)) result.title = commonProps.title
  result.className = commonProps.className
  if (commonProps.color) result.color = commonProps.color
  return result
}

export function getChartHeight(component: DashboardComponent): number | 'auto' {
  const h = component.position.h
  return Math.max(h * 120 - 60, 120)
}

// ============================================================================
// renderDashboardComponent — main widget renderer
// ============================================================================

export function renderDashboardComponent(
  component: DashboardComponent,
  editMode?: boolean,
  onDataSourceChange?: (dataSource: Record<string, any>) => void,
  onConfigChange?: (config: Record<string, any>) => void,
  openFullscreen?: (content: React.ReactNode) => void,
  closeFullscreen?: () => void,
) {
  const config = (component as any).config || {}
  const dataSource = (component as any).dataSource
  const display = (component as any).display || {}

  if (!builtInTypes.has(component.type)) {
    const normalizedComponent = {
      ...component,
      config: { ...config, editMode, height: config.height ?? getChartHeight(component) },
    } as DashboardComponent
    return (
      <ComponentRenderer
        component={normalizedComponent}
        className="w-full h-full"
        onDataSourceChange={onDataSourceChange}
        onConfigChange={onConfigChange}
        openFullscreen={openFullscreen}
        closeFullscreen={closeFullscreen}
      />
    )
  }

  // Per-card boundary for built-in widgets. Without it a single throwing card
  // bubbles to the route-level boundary and replaces the whole dashboard page.
  // This is the SYNCHRONOUS render path (direct component, no async loading),
  // so it does not hit the StrictMode double-mount + async-ErrorBoundary race
  // that CLAUDE.md gotcha #11 warns about for ComponentRenderer's load branch.
  return (
    <ErrorBoundary
      resetKey={`${component.id}:${component.type}`}
      fallback={<ComponentErrorFallback className="w-full h-full" />}
    >
      <BuiltInComponent
        component={component}
        config={config}
        dataSource={dataSource}
        display={display}
        editMode={editMode}
        className="w-full h-full"
      />
    </ErrorBoundary>
  )
}

// ============================================================================
// ComponentWrapper — edit-mode overlay wrapper
// ============================================================================

interface ComponentWrapperProps {
  component: DashboardComponent
  children: React.ReactNode
  editMode: boolean
  onOpenConfig: (componentId: string) => void
  onRemove: (componentId: string) => void
  onDuplicate: (componentId: string) => void
  onSelect?: (component: DashboardComponent | null) => void
  selectedComponentId?: string | null
  isMobile?: boolean
}

const ComponentWrapper = memo(function ComponentWrapper({
  component,
  children,
  editMode,
  onOpenConfig,
  onRemove,
  onDuplicate,
  onSelect,
  selectedComponentId,
  isMobile = false,
}: ComponentWrapperProps) {
  const [isHovered, setIsHovered] = useState(false)
  const { t } = useTranslation('dashboardComponents')
  const { isHovered: isTouchHovered, hoverProps } = useTouchHover({ enabled: editMode && !isMobile })
  const { onExpandComponent } = useDashboardView()

  const _handleMouseEnter = useCallback(() => setIsHovered(true), [])
  const _handleMouseLeave = useCallback(() => setIsHovered(false), [])
  const handleConfigClick = useCallback(() => onOpenConfig(component.id), [component.id, onOpenConfig])
  const handleDuplicateClick = useCallback(() => onDuplicate(component.id), [component.id, onDuplicate])

  const handleEditButtonClick = useCallback(() => {
    if (isMobile && editMode && onSelect) onSelect(component)
  }, [isMobile, editMode, onSelect, component])
  const handleEditButtonMouseEvent = useCallback((e: React.MouseEvent) => { e.stopPropagation(); handleEditButtonClick() }, [handleEditButtonClick])
  const handleEditButtonTouchEvent = useCallback((e: React.TouchEvent) => { e.preventDefault(); e.stopPropagation(); handleEditButtonClick() }, [handleEditButtonClick])

  const shouldShowActions = editMode && (isHovered || isTouchHovered) && !isMobile
  const isSelected = selectedComponentId === component.id

  return (
    <div className={cn('relative h-full group/card')} {...(!isMobile ? hoverProps : {})}>
      <div className="h-full w-full flex flex-col">{children}</div>
      {!editMode && !isMobile && onExpandComponent && (
        <Button
          type="button"
          variant="secondary"
          size="icon"
          aria-label={t('visualDashboard.expandCard')}
          onClick={(e) => {
            e.stopPropagation()
            onExpandComponent(component)
          }}
          className="absolute top-2 right-2 z-10 h-7 w-7 opacity-0 group-hover/card:opacity-100 focus:opacity-100 transition-opacity shadow-sm border border-border backdrop-blur-sm"
          style={{ backgroundColor: 'color-mix(in oklch, var(--background) 85%, transparent)' }}
        >
          <Maximize2 className="h-3.5 w-3.5" />
        </Button>
      )}
      {shouldShowActions && (
        <div className="absolute top-2 right-2 z-10 flex gap-1">
          <Button variant="secondary" size="icon" className="bg-bg-90 backdrop-blur" onClick={handleConfigClick}>
            <Settings2 className="h-4 w-4" />
          </Button>
          <Button variant="secondary" size="icon" className="bg-bg-90 backdrop-blur" onClick={handleDuplicateClick}>
            <Copy className="h-4 w-4" />
          </Button>
          <Button variant="secondary" size="icon" className="bg-bg-90 backdrop-blur hover:bg-destructive hover:text-destructive-foreground transition-colors"
            onClick={() => { confirm({ title: t('componentWrapper.remove'), description: t('componentWrapper.removeConfirm'), confirmText: t('componentWrapper.remove'), variant: 'destructive' }).then(ok => { if (ok) onRemove(component.id) }) }}>
            <Trash2 className="h-4 w-4" />
          </Button>
        </div>
      )}
      {isMobile && editMode && (
        <div className={cn('absolute inset-0 z-10 flex items-center justify-center rounded-lg', isSelected ? 'bg-transparent' : 'bg-muted-30')}>
          {onSelect && (
            <button className={cn('absolute inset-0', isSelected ? 'pointer-events-none' : 'cursor-pointer')}
              onClick={handleEditButtonMouseEvent} onTouchEnd={handleEditButtonTouchEvent} aria-label={t('componentWrapper.select')} />
          )}
        </div>
      )}
    </div>
  )
})

export { ComponentWrapper }
export { builtInTypes, builtInComponentMap }
