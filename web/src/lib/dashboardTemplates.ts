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
    description: 'High-density live view of host CPU, memory, disk, network, connectivity, services, and LLM runtime — zero devices required',
    category: 'overview',
    icon: 'Activity',
    layout: BUILTIN_DEFAULT_LAYOUT,
    requiredResources: { devices: 0, agents: 0, rules: 0 },
    components: [
      // Row 0: Split live header strip (12 cols)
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
      // Row 1 (y=1, h=1): 6 compact h=1 status tiles across 12 cols
      {
        type: 'led-indicator',
        title: 'LLM Service',
        position: { x: 0, y: 1, w: 2, h: 1 },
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
        position: { x: 2, y: 1, w: 2, h: 1 },
        dataSource: sysLatest('neomind', 'llm_active_backend', 15),
        config: { variant: 'default', size: 'sm', icon: 'sparkles' },
      },
      {
        type: 'value-card',
        title: 'Host IP',
        position: { x: 4, y: 1, w: 2, h: 1 },
        dataSource: sysLatest('host', 'host_ip', 30),
        config: { variant: 'default', size: 'sm', icon: 'globe' },
      },
      {
        type: 'value-card',
        title: 'Server Uptime',
        position: { x: 6, y: 1, w: 2, h: 1 },
        dataSource: sysLatest('neomind', 'uptime_secs', 10),
        config: { variant: 'default', size: 'sm', valueFormat: 'duration', icon: 'clock' },
      },
      {
        type: 'value-card',
        title: 'NeoMind RAM',
        position: { x: 8, y: 1, w: 2, h: 1 },
        dataSource: sysSeries('neomind', 'process_memory_mb'),
        config: { variant: 'sparkline-bg', size: 'sm', unit: 'MB', showTrend: true, icon: 'cpu' },
      },
      {
        type: 'progress-bar',
        title: 'Disk Usage',
        position: { x: 10, y: 1, w: 2, h: 1 },
        dataSource: sysLatest('host', 'disk_usage_percent', 15),
        config: {
          variant: 'segmented',
          size: 'sm',
          max: 100,
          target: 80,
          warningThreshold: 80,
          dangerThreshold: 95,
          showPercentage: true,
        },
      },
      // Row 2..4 (y=2, h=3): Compute & Memory — CPU/Memory/GPU Arc Gauges (2+2+2) + Area Trend (4) + Memory Donut (2)
      {
        type: 'gauge',
        title: 'CPU',
        position: { x: 0, y: 2, w: 2, h: 3 },
        dataSource: sysLatest('host', 'cpu_usage'),
        config: { variant: 'arc', min: 0, max: 100, unit: '%', warningThreshold: 70, dangerThreshold: 90 },
      },
      {
        type: 'gauge',
        title: 'Memory',
        position: { x: 2, y: 2, w: 2, h: 3 },
        dataSource: sysLatest('host', 'memory_percent'),
        config: { variant: 'arc', min: 0, max: 100, unit: '%', warningThreshold: 75, dangerThreshold: 90 },
      },
      {
        type: 'gauge',
        title: 'GPU',
        position: { x: 4, y: 2, w: 2, h: 3 },
        dataSource: sysLatest('host', 'gpu_usage'),
        config: { variant: 'arc', min: 0, max: 100, unit: '%', warningThreshold: 80, dangerThreshold: 95 },
      },
      {
        type: 'area-chart',
        title: 'CPU & Memory Trend',
        position: { x: 6, y: 2, w: 4, h: 3 },
        dataSource: [
          sysSeries('host', 'cpu_usage'),
          sysSeries('host', 'memory_percent'),
        ],
        config: { unit: '%', showLegend: true, showSummary: true, showGrid: true },
      },
      {
        type: 'pie-chart',
        title: 'Memory Allocation',
        position: { x: 10, y: 2, w: 2, h: 3 },
        dataSource: [
          sysLatest('host', 'used_memory_gb'),
          sysLatest('host', 'available_memory_gb'),
        ],
        config: { variant: 'donut', innerRadius: '58%', outerRadius: '82%', showLegend: true, unit: 'GB' },
      },
      // Row 5 (y=5, h=1): Dedicated 4-Channel Connectivity Status Strip (3+3+3+3 = 12)
      {
        type: 'led-indicator',
        title: 'LAN',
        position: { x: 0, y: 5, w: 3, h: 1 },
        dataSource: sysLatest('host', 'lan_status', 30),
        config: {
          variant: 'badge-card',
          defaultState: 'unknown',
          showGlow: true,
          rules: [
            { values: 'Connected', state: 'on', label: 'Connected' },
            { values: 'Available', state: 'off', label: 'Available' },
            { values: 'Local Only', state: 'warning', label: 'Local Only' },
            { values: 'Offline,Unavailable', state: 'off', label: 'Unavailable' },
          ],
        },
      },
      {
        type: 'led-indicator',
        title: 'Wi-Fi',
        position: { x: 3, y: 5, w: 3, h: 1 },
        dataSource: sysLatest('host', 'wifi_ssid', 30),
        config: {
          variant: 'badge-card',
          defaultState: 'off',
          showGlow: true,
          rules: [
            { values: 'Unavailable,Offline', state: 'off', label: 'Unavailable' },
            { values: 'Wired', state: 'off', label: 'Wired' },
            { values: 'Available', state: 'off', label: 'Available' },
            { values: 'Connected,WiFi Active', state: 'on', label: 'Connected' },
            { state: 'on', label: '{{value}}' },
          ],
        },
      },
      {
        type: 'led-indicator',
        title: 'Bluetooth',
        position: { x: 6, y: 5, w: 3, h: 1 },
        dataSource: sysLatest('host', 'bluetooth_status', 60),
        config: {
          variant: 'badge-card',
          defaultState: 'off',
          showGlow: true,
          rules: [
            { values: 'Connected', state: 'on', label: 'Connected' },
            { values: 'Available,Supported', state: 'on', label: 'Available' },
            { values: 'Off', state: 'warning', label: 'Off' },
            { values: 'Unavailable', state: 'off', label: 'Unavailable' },
          ],
        },
      },
      {
        type: 'led-indicator',
        title: 'Cellular',
        position: { x: 9, y: 5, w: 3, h: 1 },
        dataSource: sysLatest('host', 'cellular_status', 60),
        config: {
          variant: 'badge-card',
          defaultState: 'off',
          showGlow: true,
          rules: [
            { values: 'Connected', state: 'on', label: 'Connected' },
            { values: 'Available', state: 'warning', label: 'Available' },
            { values: 'Unavailable,None', state: 'off', label: 'Unavailable' },
          ],
        },
      },
      // Row 6..16 (y=6..16): 3-Column Asymmetric Mosaic (KPI+Table | Sparkline+Map+Network | Services+Vision+Markdown)
      {
        type: 'kpi-group',
        title: 'Platform Overview',
        position: { x: 0, y: 6, w: 3, h: 3 },
        dataSource: [
          sysLatest('neomind', 'devices_total', 15),
          sysLatest('neomind', 'agents_total', 15),
          sysLatest('neomind', 'rules_total', 15),
          sysLatest('neomind', 'transforms_total', 15),
          sysLatest('neomind', 'messages_total', 15),
          sysLatest('neomind', 'llm_backends_total', 15),
        ],
        config: { variant: 'icon', columns: 3, showTrend: false, size: 'sm' },
      },
      {
        type: 'sparkline',
        title: 'NeoMind CPU (%)',
        position: { x: 3, y: 6, w: 5, h: 2 },
        dataSource: sysSeries('neomind', 'process_cpu_percent'),
        config: { colorMode: 'fixed', color: '#a170eb', fill: true, curved: true, showValue: true, showCard: true, size: 'sm' },
      },
      {
        type: 'led-indicator',
        title: 'MQTT Broker',
        position: { x: 8, y: 6, w: 2, h: 1 },
        dataSource: sysLatest('neomind', 'mqtt_status', 30),
        config: {
          variant: 'badge-card',
          defaultState: 'unknown',
          showGlow: true,
          rules: [
            { values: 'Running', state: 'on', label: 'Running' },
            { values: 'External', state: 'warning', label: 'External' },
          ],
        },
      },
      {
        type: 'led-indicator',
        title: 'Database',
        position: { x: 10, y: 6, w: 2, h: 1 },
        dataSource: sysLatest('neomind', 'database_status', 30),
        config: {
          variant: 'badge-card',
          defaultState: 'unknown',
          showGlow: true,
          rules: [
            { values: 'OK', state: 'on', label: 'OK' },
            { values: 'Error', state: 'error', label: 'Error' },
          ],
        },
      },
      {
        type: 'image-display',
        title: 'CamThink · NeoMind',
        position: { x: 8, y: 7, w: 4, h: 5 },
        config: {
          src: '/demo-edge-vision.jpg',
          fit: 'cover',
          rounded: true,
          showTitle: true,
          zoomable: true,
          caption: 'CamThink Edge AI Hardware · Powered by NeoMind',
        },
      },
      {
        type: 'map-display',
        title: 'Map Display',
        position: { x: 3, y: 8, w: 5, h: 5 },
        config: {
          zoom: 10,
          minZoom: 2,
          maxZoom: 18,
          showControls: true,
          showLayers: true,
          showFullscreen: true,
          interactive: true,
          tileLayer: 'osm',
          autoRegionMarker: true,
        },
      },
      {
        type: 'status-table',
        title: 'System Telemetry',
        position: { x: 0, y: 9, w: 3, h: 4 },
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
        type: 'markdown-display',
        title: 'Host, Network & Services',
        position: { x: 8, y: 12, w: 4, h: 5 },
        dataSource: sysLatest('neomind', 'services_summary_md', 30),
        config: { variant: 'callout', size: 'sm' },
      },
      {
        type: 'line-chart',
        title: 'Network I/O',
        position: { x: 0, y: 13, w: 8, h: 4 },
        dataSource: [
          sysSeries('host', 'net_rx_kbps'),
          sysSeries('host', 'net_tx_kbps'),
        ],
        config: { unit: 'KB/s', showLegend: true, showSummary: true, showGrid: true },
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
