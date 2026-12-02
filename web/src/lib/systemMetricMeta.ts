/**
 * Canonical metadata and compact formatters for built-in `system:host` and
 * `system:neomind` telemetry metrics.
 */

export type SystemMetricKind = 'percent' | 'duration' | 'kbps' | 'mb' | 'gb' | 'temp' | 'count'

export interface SystemMetricMeta {
  id: string
  scope: 'host' | 'neomind'
  labelEn: string
  labelZh: string
  unit: string
  kind?: SystemMetricKind
  warningThreshold?: number
  dangerThreshold?: number
}

const SYSTEM_METRIC_TABLE: Record<string, SystemMetricMeta> = {
  cpu_usage: {
    id: 'cpu_usage',
    scope: 'host',
    labelEn: 'CPU Usage',
    labelZh: 'CPU 使用率',
    unit: '%',
    kind: 'percent',
    warningThreshold: 70,
    dangerThreshold: 90,
  },
  memory_percent: {
    id: 'memory_percent',
    scope: 'host',
    labelEn: 'Memory Usage',
    labelZh: '内存占用',
    unit: '%',
    kind: 'percent',
    warningThreshold: 75,
    dangerThreshold: 90,
  },
  used_memory_gb: {
    id: 'used_memory_gb',
    scope: 'host',
    labelEn: 'RAM Used',
    labelZh: '已用内存',
    unit: 'GB',
    kind: 'gb',
  },
  available_memory_gb: {
    id: 'available_memory_gb',
    scope: 'host',
    labelEn: 'RAM Available',
    labelZh: '可用内存',
    unit: 'GB',
    kind: 'gb',
  },
  free_memory_gb: {
    id: 'free_memory_gb',
    scope: 'host',
    labelEn: 'RAM Free',
    labelZh: '空闲内存',
    unit: 'GB',
    kind: 'gb',
  },
  disk_usage_percent: {
    id: 'disk_usage_percent',
    scope: 'host',
    labelEn: 'Disk Usage',
    labelZh: '磁盘使用率',
    unit: '%',
    kind: 'percent',
    warningThreshold: 80,
    dangerThreshold: 95,
  },
  disk_used_gb: {
    id: 'disk_used_gb',
    scope: 'host',
    labelEn: 'Disk Used',
    labelZh: '已用磁盘',
    unit: 'GB',
    kind: 'gb',
  },
  disk_free_gb: {
    id: 'disk_free_gb',
    scope: 'host',
    labelEn: 'Disk Free',
    labelZh: '可用磁盘',
    unit: 'GB',
    kind: 'gb',
  },
  net_rx_kbps: {
    id: 'net_rx_kbps',
    scope: 'host',
    labelEn: 'Net RX',
    labelZh: '网络下行',
    unit: 'KB/s',
    kind: 'kbps',
  },
  net_tx_kbps: {
    id: 'net_tx_kbps',
    scope: 'host',
    labelEn: 'Net TX',
    labelZh: '网络上行',
    unit: 'KB/s',
    kind: 'kbps',
  },
  cpu_temp_c: {
    id: 'cpu_temp_c',
    scope: 'host',
    labelEn: 'CPU Temp',
    labelZh: 'CPU 温度',
    unit: '°C',
    kind: 'temp',
    warningThreshold: 75,
    dangerThreshold: 90,
  },
  gpu_usage: {
    id: 'gpu_usage',
    scope: 'host',
    labelEn: 'GPU Usage',
    labelZh: 'GPU 使用率',
    unit: '%',
    kind: 'percent',
    warningThreshold: 80,
    dangerThreshold: 95,
  },
  gpu_memory_percent: {
    id: 'gpu_memory_percent',
    scope: 'host',
    labelEn: 'GPU Memory',
    labelZh: 'GPU 显存',
    unit: '%',
    kind: 'percent',
    warningThreshold: 80,
    dangerThreshold: 95,
  },
  process_cpu_percent: {
    id: 'process_cpu_percent',
    scope: 'neomind',
    labelEn: 'NeoMind CPU',
    labelZh: '进程 CPU',
    unit: '%',
    kind: 'percent',
  },
  process_memory_mb: {
    id: 'process_memory_mb',
    scope: 'neomind',
    labelEn: 'NeoMind RAM',
    labelZh: '进程内存',
    unit: 'MB',
    kind: 'mb',
  },
  data_dir_mb: {
    id: 'data_dir_mb',
    scope: 'neomind',
    labelEn: 'Data Dir',
    labelZh: '数据目录',
    unit: 'MB',
    kind: 'mb',
  },
  uptime_secs: {
    id: 'uptime_secs',
    scope: 'neomind',
    labelEn: 'Uptime',
    labelZh: '运行时长',
    unit: '',
    kind: 'duration',
  },
  devices_total: {
    id: 'devices_total',
    scope: 'neomind',
    labelEn: 'Total Devices',
    labelZh: '设备总数',
    unit: '',
    kind: 'count',
  },
  devices_online: {
    id: 'devices_online',
    scope: 'neomind',
    labelEn: 'Online Devices',
    labelZh: '在线设备',
    unit: '',
    kind: 'count',
  },
  devices_offline: {
    id: 'devices_offline',
    scope: 'neomind',
    labelEn: 'Offline Devices',
    labelZh: '离线设备',
    unit: '',
    kind: 'count',
  },
  active_alerts: {
    id: 'active_alerts',
    scope: 'neomind',
    labelEn: 'Active Alerts',
    labelZh: '活跃告警',
    unit: '',
    kind: 'count',
  },
  rules_triggered_today: {
    id: 'rules_triggered_today',
    scope: 'neomind',
    labelEn: 'Rules Today',
    labelZh: '今日触发规则',
    unit: '',
    kind: 'count',
  },
  cpu_count: {
    id: 'cpu_count',
    scope: 'host',
    labelEn: 'CPU Cores',
    labelZh: 'CPU 核心数',
    unit: 'cores',
    kind: 'count',
  },
  total_memory_gb: {
    id: 'total_memory_gb',
    scope: 'host',
    labelEn: 'Total RAM',
    labelZh: '总内存',
    unit: 'GB',
    kind: 'gb',
  },
  platform: {
    id: 'platform',
    scope: 'host',
    labelEn: 'Platform',
    labelZh: '系统平台',
    unit: '',
  },
  arch: {
    id: 'arch',
    scope: 'host',
    labelEn: 'Arch',
    labelZh: '系统架构',
    unit: '',
  },
  version: {
    id: 'version',
    scope: 'neomind',
    labelEn: 'Version',
    labelZh: '版本',
    unit: '',
  },
  process_threads: {
    id: 'process_threads',
    scope: 'neomind',
    labelEn: 'Threads',
    labelZh: '进程线程数',
    unit: '',
    kind: 'count',
  },
  rules_total: {
    id: 'rules_total',
    scope: 'neomind',
    labelEn: 'Total Rules',
    labelZh: '规则总数',
    unit: '',
    kind: 'count',
  },
  rules_enabled: {
    id: 'rules_enabled',
    scope: 'neomind',
    labelEn: 'Enabled Rules',
    labelZh: '启用规则数',
    unit: '',
    kind: 'count',
  },
  alerts_today: {
    id: 'alerts_today',
    scope: 'neomind',
    labelEn: 'Alerts Today',
    labelZh: '今日告警数',
    unit: '',
    kind: 'count',
  },
  agents_total: {
    id: 'agents_total',
    scope: 'neomind',
    labelEn: 'AI Agents',
    labelZh: '智能体总数',
    unit: '',
    kind: 'count',
  },
  agents_active: {
    id: 'agents_active',
    scope: 'neomind',
    labelEn: 'Active Agents',
    labelZh: '活跃智能体',
    unit: '',
    kind: 'count',
  },
  transforms_total: {
    id: 'transforms_total',
    scope: 'neomind',
    labelEn: 'Transforms',
    labelZh: '数据转换数',
    unit: '',
    kind: 'count',
  },
  transforms_enabled: {
    id: 'transforms_enabled',
    scope: 'neomind',
    labelEn: 'Active Transforms',
    labelZh: '启用转换数',
    unit: '',
    kind: 'count',
  },
  messages_total: {
    id: 'messages_total',
    scope: 'neomind',
    labelEn: 'Messages',
    labelZh: '消息总数',
    unit: '',
    kind: 'count',
  },
  llm_backends_total: {
    id: 'llm_backends_total',
    scope: 'neomind',
    labelEn: 'LLM Backends',
    labelZh: 'LLM 后端数',
    unit: '',
    kind: 'count',
  },
  llm_active_backend: {
    id: 'llm_active_backend',
    scope: 'neomind',
    labelEn: 'Active LLM',
    labelZh: '当前 LLM 后端',
    unit: '',
  },
  llm_status: {
    id: 'llm_status',
    scope: 'neomind',
    labelEn: 'LLM Status',
    labelZh: 'LLM 状态',
    unit: '',
  },
  host_ip: {
    id: 'host_ip',
    scope: 'host',
    labelEn: 'Host IP',
    labelZh: '主机 IP',
    unit: '',
  },
  lan_status: {
    id: 'lan_status',
    scope: 'host',
    labelEn: 'LAN',
    labelZh: '局域网',
    unit: '',
  },
  wifi_ssid: {
    id: 'wifi_ssid',
    scope: 'host',
    labelEn: 'WiFi',
    labelZh: 'WiFi',
    unit: '',
  },
  bluetooth_status: {
    id: 'bluetooth_status',
    scope: 'host',
    labelEn: 'Bluetooth',
    labelZh: '蓝牙支持',
    unit: '',
  },
  cellular_status: {
    id: 'cellular_status',
    scope: 'host',
    labelEn: 'Cellular',
    labelZh: '蜂窝网络',
    unit: '',
  },
  network_interfaces_count: {
    id: 'network_interfaces_count',
    scope: 'host',
    labelEn: 'Interfaces',
    labelZh: '活跃网卡',
    unit: '',
    kind: 'count',
  },
  mqtt_status: {
    id: 'mqtt_status',
    scope: 'neomind',
    labelEn: 'MQTT Broker',
    labelZh: 'MQTT 服务',
    unit: '',
  },
  database_status: {
    id: 'database_status',
    scope: 'neomind',
    labelEn: 'Database',
    labelZh: '存储状态',
    unit: '',
  },
  extensions_total: {
    id: 'extensions_total',
    scope: 'neomind',
    labelEn: 'Extensions',
    labelZh: '扩展组件',
    unit: '',
    kind: 'count',
  },
  host_summary_md: {
    id: 'host_summary_md',
    scope: 'neomind',
    labelEn: 'Host & Runtime Info',
    labelZh: '主机与服务摘要',
    unit: '',
  },
  services_summary_md: {
    id: 'services_summary_md',
    scope: 'neomind',
    labelEn: 'Host, Network & Services',
    labelZh: '主机、网络与服务概览',
    unit: '',
  },
}

export function getSystemMetricMeta(metricId?: string): SystemMetricMeta | undefined {
  if (!metricId) return undefined
  return SYSTEM_METRIC_TABLE[metricId]
}

export function getSystemMetricLabel(metricId: string, lang?: string): string {
  const meta = SYSTEM_METRIC_TABLE[metricId]
  if (!meta) return metricId.replace(/[-_]/g, ' ')
  return lang?.toLowerCase().startsWith('zh') ? meta.labelZh : meta.labelEn
}

export function formatDurationCompact(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds < 0) return '0s'
  const total = Math.floor(seconds)
  const days = Math.floor(total / 86400)
  const hours = Math.floor((total % 86400) / 3600)
  const mins = Math.floor((total % 3600) / 60)
  const secs = total % 60
  if (days > 0) return `${days}d ${hours}h`
  if (hours > 0) return `${hours}h ${mins}m`
  if (mins > 0) return `${mins}m ${secs}s`
  return `${secs}s`
}

function formatNum(num: number, decimalsOverride?: number): string {
  if (decimalsOverride !== undefined) return num.toFixed(decimalsOverride)
  if (Number.isInteger(num)) return String(num)
  return num.toFixed(1)
}

export function formatSystemMetricValue(
  metricId: string | undefined,
  raw: unknown,
  decimalsOverride?: number,
): { text: string; unit?: string; num: number | null } {
  if (raw === null || raw === undefined || raw === '-') {
    return { text: '--', unit: undefined, num: null }
  }
  const num =
    typeof raw === 'number'
      ? raw
      : typeof raw === 'string' && /^-?\d+(\.\d+)?$/.test(raw.trim())
        ? Number(raw)
        : NaN
  if (!Number.isFinite(num)) {
    return { text: String(raw), unit: undefined, num: null }
  }

  const meta = metricId ? SYSTEM_METRIC_TABLE[metricId] : undefined
  if (meta?.kind === 'duration' || metricId === 'uptime_secs') {
    return { text: formatDurationCompact(num), unit: undefined, num }
  }
  if (meta?.kind === 'kbps' && Math.abs(num) >= 1024) {
    return {
      text: (num / 1024).toFixed(decimalsOverride ?? 2),
      unit: 'MB/s',
      num,
    }
  }
  if (meta?.kind === 'mb' && Math.abs(num) >= 1024) {
    return {
      text: (num / 1024).toFixed(decimalsOverride ?? 2),
      unit: 'GB',
      num,
    }
  }
  return {
    text: formatNum(num, decimalsOverride),
    unit: meta?.unit || undefined,
    num,
  }
}
