import type React from 'react'
import type { DashboardComponent, DataSourceOrList } from '@/types/dashboard'
import { ValueCard } from '@/components/dashboard/generic/ValueCard'
import { LEDIndicator } from '@/components/dashboard/generic/LEDIndicator'
import { Sparkline } from '@/components/dashboard/generic/Sparkline'
import { ProgressBar } from '@/components/dashboard/generic/ProgressBar'
import { LineChart, AreaChart } from '@/components/dashboard/generic/LineChart'
import { BarChart } from '@/components/dashboard/generic/BarChart'
import { PieChart } from '@/components/dashboard/generic/PieChart'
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

export const builtInTypes = new Set([
  'value-card', 'counter', 'metric-card',
  'led-indicator', 'sparkline', 'progress-bar', 'gauge', 'kpi-group',
  'line-chart', 'area-chart', 'bar-chart', 'pie-chart',
  'toggle-switch', 'image-display', 'image-history',
  'web-display', 'markdown-display', 'section-header', 'status-table', 'clock-banner',
  'map-display', 'video-display', 'custom-layer',
  'device-card', 'alert-feed',
])

export type RuntimeComponent = DashboardComponent & {
  config?: Record<string, unknown>
  dataSource?: DataSourceOrList
  display?: Record<string, unknown>
}

export const builtInComponentMap: Record<string, React.ComponentType<Record<string, unknown>>> = {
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

/** Clear the Renderers telemetry cache — retained for backward compatibility */
export function clearRenderersTelemetryCache(): void {}

export function scheduleDashboardIdleTask(task: () => void, timeout = 1500): () => void {
  if (typeof window === 'undefined') { task(); return () => {} }
  type WindowWithIdle = Window & {
    requestIdleCallback?: (cb: () => void, options?: { timeout: number }) => number
    cancelIdleCallback?: (id: number) => void
  }
  const win = window as WindowWithIdle
  const requestIdle = win.requestIdleCallback
  const cancelIdle = win.cancelIdleCallback
  if (requestIdle && cancelIdle) {
    const id = requestIdle(task, { timeout })
    return () => cancelIdle(id)
  }
  const timer = window.setTimeout(task, Math.min(timeout, 300))
  return () => window.clearTimeout(timer)
}

export function getCommonDisplayProps(component: DashboardComponent) {
  const config = (component as RuntimeComponent).config || {}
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

export function getChartHeight(component: DashboardComponent): number | 'auto' {
  const h = component.position.h
  return Math.max(h * 120 - 60, 120)
}
