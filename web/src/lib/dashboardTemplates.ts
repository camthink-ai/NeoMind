/**
 * Built-in Dashboard Templates (v1.4.3 Zero-Device-First)
 *
 * Synced with `crates/neomind-storage/src/dashboards.rs::default_templates()`.
 * Enhanced in web UI to showcase 14 built-in widgets and full platform/host observability
 * with zero backend modifications required.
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

function sysLatest(scope: 'host' | 'neomind', metric: string, refresh = 5): DataSource {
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
    refresh,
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
    description: 'High-density live view of host CPU, memory, disk, network, platform inventory, and LLM runtime — zero devices required',
    category: 'overview',
    icon: 'Activity',
    layout: BUILTIN_DEFAULT_LAYOUT,
    requiredResources: { devices: 0, agents: 0, rules: 0 },
    components: [
      // Row 0: Split live header strip
      {
        type: 'clock-banner',
        title: 'Host & System Monitor',
        position: { x: 0, y: 0, w: 12, h: 1 },
        config: {
          variant: 'split',
          hourFormat: '24h',
          showSeconds: true,
          showDate: true,
          showSystemSummary: true,
        },
      },
      // Row 1: Top status bar — LLM status, active LLM backend, uptime, disk capacity
      {
        type: 'led-indicator',
        title: 'LLM Backend',
        position: { x: 0, y: 1, w: 3, h: 1 },
        dataSource: sysLatest('neomind', 'llm_status', 15),
        config: {
          variant: 'badge-card',
          defaultState: 'unknown',
          showGlow: true,
          rules: [
            { values: 'online', state: 'on', label: 'Ready' },
            { values: 'error', state: 'error', label: 'Error' },
            { values: 'unconfigured', state: 'warning', label: 'Unconfigured' },
          ],
        },
      },
      {
        type: 'value-card',
        title: 'Active LLM',
        position: { x: 3, y: 1, w: 3, h: 1 },
        dataSource: sysLatest('neomind', 'llm_active_backend', 15),
        config: { variant: 'compact', icon: 'sparkles' },
      },
      {
        type: 'value-card',
        title: 'Server Uptime',
        position: { x: 6, y: 1, w: 3, h: 1 },
        dataSource: sysLatest('neomind', 'uptime_secs', 10),
        config: { variant: 'compact', valueFormat: 'duration', icon: 'clock' },
      },
      {
        type: 'progress-bar',
        title: 'Disk Capacity',
        position: { x: 9, y: 1, w: 3, h: 1 },
        dataSource: sysLatest('host', 'disk_usage_percent', 15),
        config: {
          variant: 'segmented',
          max: 100,
          target: 80,
          warningThreshold: 80,
          dangerThreshold: 95,
          showPercentage: true,
        },
      },
      // Row 2: Compute section divider
      {
        type: 'section-header',
        title: 'Host Compute & Memory',
        position: { x: 0, y: 2, w: 12, h: 1 },
        config: {
          variant: 'divider',
          subtitle: 'Live host utilization & memory allocation',
        },
      },
      // Row 3..5: Gauges + CPU/Mem trend + Memory allocation donut
      {
        type: 'gauge',
        title: 'CPU',
        position: { x: 0, y: 3, w: 2, h: 3 },
        dataSource: sysLatest('host', 'cpu_usage'),
        config: { variant: 'arc', min: 0, max: 100, unit: '%', warningThreshold: 70, dangerThreshold: 90 },
      },
      {
        type: 'gauge',
        title: 'Memory',
        position: { x: 2, y: 3, w: 2, h: 3 },
        dataSource: sysLatest('host', 'memory_percent'),
        config: { variant: 'ring', min: 0, max: 100, unit: '%', warningThreshold: 75, dangerThreshold: 90 },
      },
      {
        type: 'area-chart',
        title: 'CPU & Memory Trend',
        position: { x: 4, y: 3, w: 5, h: 3 },
        dataSource: [
          sysSeries('host', 'cpu_usage'),
          sysSeries('host', 'memory_percent'),
        ],
        config: { unit: '%', showLegend: true, showSummary: true, showGrid: true },
      },
      {
        type: 'pie-chart',
        title: 'Memory Allocation',
        position: { x: 9, y: 3, w: 3, h: 3 },
        dataSource: [
          sysLatest('host', 'used_memory_gb'),
          sysLatest('host', 'available_memory_gb'),
        ],
        config: { innerRadius: 55, showLegend: true, unit: 'GB' },
      },
      // Row 6: Platform inventory & network section bar
      {
        type: 'section-header',
        title: 'Platform Inventory & Network',
        position: { x: 0, y: 6, w: 12, h: 1 },
        config: {
          variant: 'bar',
          subtitle: 'Devices, AI Agents, Rules, Transforms, Messages & Network I/O',
        },
      },
      // Row 7..9: Icon KPI Group (6 inventory counters) + Dual-series Network Line Chart
      {
        type: 'kpi-group',
        title: 'Platform Overview',
        position: { x: 0, y: 7, w: 6, h: 3 },
        dataSource: [
          sysLatest('neomind', 'devices_total', 15),
          sysLatest('neomind', 'agents_total', 15),
          sysLatest('neomind', 'rules_total', 15),
          sysLatest('neomind', 'transforms_total', 15),
          sysLatest('neomind', 'messages_total', 15),
          sysLatest('neomind', 'llm_backends_total', 15),
        ],
        config: { variant: 'icon', columns: 3, showTrend: false },
      },
      {
        type: 'line-chart',
        title: 'Network I/O',
        position: { x: 6, y: 7, w: 6, h: 3 },
        dataSource: [
          sysSeries('host', 'net_rx_kbps'),
          sysSeries('host', 'net_tx_kbps'),
        ],
        config: { unit: 'KB/s', showLegend: true, showSummary: true, showGrid: true },
      },
      // Row 10..12: Resource distribution bar chart + NeoMind Memory sparkline KPI + Host & LLM summary callout
      {
        type: 'bar-chart',
        title: 'Resource Distribution',
        position: { x: 0, y: 10, w: 4, h: 3 },
        dataSource: [
          sysLatest('neomind', 'devices_total', 15),
          sysLatest('neomind', 'agents_total', 15),
          sysLatest('neomind', 'rules_total', 15),
          sysLatest('neomind', 'transforms_total', 15),
          sysLatest('neomind', 'llm_backends_total', 15),
        ],
        config: { showGrid: true },
      },
      {
        type: 'value-card',
        title: 'NeoMind Memory',
        position: { x: 4, y: 10, w: 4, h: 3 },
        dataSource: sysSeries('neomind', 'process_memory_mb'),
        config: { variant: 'sparkline-bg', unit: 'MB', showTrend: true, icon: 'cpu' },
      },
      {
        type: 'markdown-display',
        title: 'Host & LLM Environment',
        position: { x: 8, y: 10, w: 4, h: 3 },
        dataSource: sysLatest('neomind', 'host_summary_md', 30),
        config: { variant: 'callout', size: 'sm' },
      },
      // Row 13..15: Live System Telemetry table + System Alerts & Messages feed
      {
        type: 'status-table',
        title: 'System Telemetry',
        position: { x: 0, y: 13, w: 7, h: 3 },
        dataSource: [
          sysSeries('host', 'cpu_usage'),
          sysSeries('host', 'memory_percent'),
          sysSeries('host', 'disk_usage_percent'),
          sysSeries('host', 'net_rx_kbps'),
          sysSeries('host', 'net_tx_kbps'),
          sysSeries('neomind', 'process_cpu_percent'),
          sysSeries('neomind', 'process_memory_mb'),
          sysSeries('neomind', 'data_dir_mb'),
        ],
        config: { tableMode: 'metrics', showSparkline: true },
      },
      {
        type: 'alert-feed',
        title: 'System Alerts & Messages',
        position: { x: 7, y: 13, w: 5, h: 3 },
        config: { maxItems: 10, severityFilter: 'all', activeOnly: false },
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
