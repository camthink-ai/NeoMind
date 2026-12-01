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
    refresh: 5,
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
    refresh: 15,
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
        title: 'Host & System Monitor',
        position: { x: 0, y: 0, w: 12, h: 1 },
        config: { hourFormat: '24h', showSeconds: true, showDate: true, showSystemSummary: true },
      },
      {
        type: 'gauge',
        title: 'CPU',
        position: { x: 0, y: 1, w: 2, h: 3 },
        dataSource: sysLatest('host', 'cpu_usage'),
        config: { variant: 'arc', min: 0, max: 100, unit: '%', warningThreshold: 70, dangerThreshold: 90, cardStyle: 'accent' },
      },
      {
        type: 'gauge',
        title: 'Memory',
        position: { x: 2, y: 1, w: 2, h: 3 },
        dataSource: sysLatest('host', 'memory_percent'),
        config: { variant: 'arc', min: 0, max: 100, unit: '%', warningThreshold: 75, dangerThreshold: 90, cardStyle: 'accent' },
      },
      {
        type: 'gauge',
        title: 'Disk',
        position: { x: 4, y: 1, w: 2, h: 3 },
        dataSource: sysLatest('host', 'disk_usage_percent'),
        config: { variant: 'arc', min: 0, max: 100, unit: '%', warningThreshold: 80, dangerThreshold: 95, cardStyle: 'accent' },
      },
      {
        type: 'kpi-group',
        title: 'Host & Runtime Overview',
        position: { x: 6, y: 1, w: 6, h: 3 },
        dataSource: [
          sysLatest('host', 'used_memory_gb'),
          sysLatest('host', 'disk_free_gb'),
          sysLatest('neomind', 'data_dir_mb'),
          sysLatest('neomind', 'process_cpu_percent'),
          sysLatest('neomind', 'process_memory_mb'),
          sysLatest('neomind', 'uptime_secs'),
        ],
        config: { columns: 3, showTrend: true },
      },
      {
        type: 'area-chart',
        title: 'CPU & Memory Trend',
        position: { x: 0, y: 4, w: 6, h: 3 },
        dataSource: [
          sysSeries('host', 'cpu_usage'),
          sysSeries('host', 'memory_percent'),
        ],
        config: { unit: '%', showLegend: true, showSummary: true, showGrid: true },
      },
      {
        type: 'area-chart',
        title: 'Network I/O',
        position: { x: 6, y: 4, w: 6, h: 3 },
        dataSource: [
          sysSeries('host', 'net_rx_kbps'),
          sysSeries('host', 'net_tx_kbps'),
        ],
        config: { unit: 'KB/s', showLegend: true, showSummary: true, showGrid: true },
      },
      {
        type: 'status-table',
        title: 'System Telemetry',
        position: { x: 0, y: 7, w: 7, h: 3 },
        dataSource: [
          sysSeries('host', 'cpu_usage'),
          sysSeries('host', 'memory_percent'),
          sysSeries('host', 'used_memory_gb'),
          sysSeries('host', 'disk_usage_percent'),
          sysSeries('host', 'net_rx_kbps'),
          sysSeries('neomind', 'process_cpu_percent'),
          sysSeries('neomind', 'process_memory_mb'),
          sysSeries('neomind', 'uptime_secs'),
        ],
        config: { tableMode: 'metrics', showSparkline: true },
      },
      {
        type: 'area-chart',
        title: 'NeoMind Memory Trend',
        position: { x: 7, y: 7, w: 5, h: 3 },
        dataSource: [
          sysSeries('neomind', 'process_memory_mb'),
        ],
        config: { unit: 'MB', showSummary: true, showGrid: true },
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
