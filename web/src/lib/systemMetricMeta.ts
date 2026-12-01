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
