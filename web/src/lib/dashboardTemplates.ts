/**
 * Built-in Dashboard Templates (v1.4.3 Zero-Device-First)
 *
 * Kept 1-to-1 aligned with `crates/neomind-storage/src/dashboards.rs::default_templates()`
 * so both the web UI and CLI/API produce identical dashboards.
 */

import type {
  Dashboard,
  DashboardComponent,
  DashboardLayout,
  DashboardTemplate,
  DataSource,
} from '@/types/dashboard'

export const BUILTIN_DEFAULT_LAYOUT: DashboardLayout = {
  columns: 12,
  rows: 'auto',
  breakpoints: { lg: 1200, md: 996, sm: 768, xs: 480 },
}

function sysLatest(scope: 'host' | 'neomind', metric: string): DataSource {
  return {
    type: 'system',
    source: 'system',
    id: scope,
    sourceId: scope,
    field: metric,
    property: metric,
    metricId: metric,
    systemMetric: metric as DataSource['systemMetric'],
    mode: 'latest',
    refresh: 5000,
  } as DataSource
}

function sysSeries(scope: 'host' | 'neomind', metric: string): DataSource {
  return {
    type: 'system',
    source: 'system',
    id: scope,
    sourceId: scope,
    field: metric,
    property: metric,
    metricId: metric,
    systemMetric: metric as DataSource['systemMetric'],
    mode: 'timeseries',
    limit: 120,
    timeWindow: { type: 'last_1hour' },
    refresh: 15000,
  } as DataSource
}

export const BUILTIN_DASHBOARD_TEMPLATES: DashboardTemplate[] = [
  {
    id: 'system-health',
    name: 'Host & System Monitor',
    description: 'Zero-device edge host CPU, memory, disk, network, and NeoMind runtime monitor',
    category: 'overview',
    icon: 'Activity',
    layout: BUILTIN_DEFAULT_LAYOUT,
    requiredResources: { devices: 0, agents: 0, rules: 0 },
    components: [
      {
        type: 'clock-banner',
        title: 'System Overview',
        position: { x: 0, y: 0, w: 12, h: 1 },
        config: { hourFormat: '24h', showSeconds: true, showDate: true, showSystemSummary: true },
      },
      {
        type: 'section-header',
        title: 'Host & Runtime Resources',
        position: { x: 0, y: 1, w: 12, h: 1 },
        config: { variant: 'bar' },
      },
      {
        type: 'gauge',
        title: 'CPU Usage',
        position: { x: 0, y: 2, w: 3, h: 3 },
        dataSource: sysLatest('host', 'cpu_usage'),
        config: { variant: 'arc', min: 0, max: 100, unit: '%', warningThreshold: 70, dangerThreshold: 90 },
      },
      {
        type: 'gauge',
        title: 'Memory Usage',
        position: { x: 3, y: 2, w: 3, h: 3 },
        dataSource: sysLatest('host', 'memory_percent'),
        config: { variant: 'arc', min: 0, max: 100, unit: '%', warningThreshold: 75, dangerThreshold: 90 },
      },
      {
        type: 'kpi-group',
        title: 'Runtime Summary',
        position: { x: 6, y: 2, w: 6, h: 3 },
        dataSource: [
          sysLatest('host', 'disk_usage_percent'),
          sysLatest('neomind', 'process_memory_mb'),
          sysLatest('neomind', 'process_cpu_percent'),
          sysLatest('neomind', 'uptime_secs'),
        ],
        config: { columns: 2, showTrend: true },
      },
      {
        type: 'line-chart',
        title: 'CPU & Memory Trend',
        position: { x: 0, y: 5, w: 6, h: 4 },
        dataSource: [
          sysSeries('host', 'cpu_usage'),
          sysSeries('host', 'memory_percent'),
        ],
        config: { unit: '%', showLegend: true, showSummary: true, showGrid: true },
      },
      {
        type: 'line-chart',
        title: 'Network Throughput',
        position: { x: 6, y: 5, w: 6, h: 4 },
        dataSource: [
          sysSeries('host', 'net_rx_kbps'),
          sysSeries('host', 'net_tx_kbps'),
        ],
        config: { unit: 'KB/s', showLegend: true, showGrid: true },
      },
      {
        type: 'status-table',
        title: 'System Metrics',
        position: { x: 0, y: 9, w: 12, h: 4 },
        dataSource: [
          sysSeries('host', 'cpu_usage'),
          sysSeries('host', 'memory_percent'),
          sysSeries('host', 'disk_usage_percent'),
          sysSeries('neomind', 'process_cpu_percent'),
          sysSeries('neomind', 'process_memory_mb'),
          sysSeries('neomind', 'uptime_secs'),
        ],
        config: { tableMode: 'metrics', showSparkline: true },
      },
    ] as Omit<DashboardComponent, 'id'>[],
  },
  {
    id: 'blank',
    name: 'Blank Canvas',
    description: 'Start from scratch with an empty dashboard',
    category: 'custom',
    icon: 'Square',
    layout: BUILTIN_DEFAULT_LAYOUT,
    components: [],
  },
]

function makeComponentId(type: string, index: number): string {
  const rand = Math.random().toString(36).slice(2, 8)
  return `${type}_${index}_${rand}`
}

/**
 * Instantiate a new dashboard payload from a built-in template.
 * Resolves legacy `'overview'` to `'system-health'`; falls back to `'blank'` if unknown.
 */
export function buildDashboardFromTemplate(
  templateId: string,
  name?: string,
): Omit<Dashboard, 'id' | 'createdAt' | 'updatedAt'> {
  const normalizedId = templateId === 'overview' ? 'system-health' : templateId
  const template =
    BUILTIN_DASHBOARD_TEMPLATES.find((t) => t.id === normalizedId) ??
    BUILTIN_DASHBOARD_TEMPLATES.find((t) => t.id === 'blank')!

  const components: DashboardComponent[] = template.components.map((comp, idx) => ({
    ...structuredClone(comp),
    id: makeComponentId(comp.type, idx),
  })) as DashboardComponent[]

  return {
    name: name?.trim() || template.name,
    layout: structuredClone(template.layout),
    components,
  }
}
