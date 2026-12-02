import { MapPin, Server, Zap, Activity, Puzzle, Workflow, Database } from 'lucide-react'

export type CategoryType = 'device-metric' | 'device-command' | 'device' | 'system' | 'extension' | 'extension-command' | 'transform' | 'ai' | 'ai'

// Device info property definitions factory (uses translations)
export function getDeviceInfoProperties(t: (key: string) => string) {
  return [
    { id: 'name', name: t('dataSource.deviceName') },
    { id: 'status', name: t('dataSource.status') },
    { id: 'online', name: t('dataSource.onlineStatus') },
    { id: 'last_seen', name: t('dataSource.lastSeen') },
    { id: 'device_type', name: t('dataSource.deviceType') },
    { id: 'plugin_name', name: t('dataSource.adapter') },
    { id: 'adapter_id', name: t('dataSource.adapterId') },
  ]
}

export interface SystemMetricDef {
  id: string
  scope: 'host' | 'neomind'
  name: string
  description: string
  unit: string
  dataType: 'number' | 'bytes' | 'string'
  isStatic?: boolean
}

// System metrics definitions factory (uses translations)
export function getSystemMetrics(t: (key: string) => string): SystemMetricDef[] {
  return [
    // Dynamic host metrics (system:host)
    { id: 'cpu_usage', scope: 'host', name: t('systemDataSource.cpuUsage'), description: t('systemDataSource.cpuUsageDesc'), unit: '%', dataType: 'number' },
    { id: 'memory_percent', scope: 'host', name: t('systemDataSource.memoryPercent'), description: t('systemDataSource.memoryPercentDesc'), unit: '%', dataType: 'number' },
    { id: 'used_memory_gb', scope: 'host', name: t('systemDataSource.usedMemory'), description: t('systemDataSource.usedMemoryDesc'), unit: 'GB', dataType: 'bytes' },
    { id: 'available_memory_gb', scope: 'host', name: t('systemDataSource.availableMemory'), description: t('systemDataSource.availableMemoryDesc'), unit: 'GB', dataType: 'bytes' },
    { id: 'free_memory_gb', scope: 'host', name: t('systemDataSource.freeMemory'), description: t('systemDataSource.freeMemoryDesc'), unit: 'GB', dataType: 'bytes' },
    { id: 'disk_usage_percent', scope: 'host', name: t('systemDataSource.diskUsagePercent'), description: t('systemDataSource.diskUsagePercentDesc'), unit: '%', dataType: 'number' },
    { id: 'disk_used_gb', scope: 'host', name: t('systemDataSource.diskUsedGb'), description: t('systemDataSource.diskUsedGbDesc'), unit: 'GB', dataType: 'bytes' },
    { id: 'disk_free_gb', scope: 'host', name: t('systemDataSource.diskFreeGb'), description: t('systemDataSource.diskFreeGbDesc'), unit: 'GB', dataType: 'bytes' },
    { id: 'net_rx_kbps', scope: 'host', name: t('systemDataSource.netRxKbps'), description: t('systemDataSource.netRxKbpsDesc'), unit: 'KB/s', dataType: 'number' },
    { id: 'net_tx_kbps', scope: 'host', name: t('systemDataSource.netTxKbps'), description: t('systemDataSource.netTxKbpsDesc'), unit: 'KB/s', dataType: 'number' },
    { id: 'host_ip', scope: 'host', name: t('systemDataSource.hostIp'), description: t('systemDataSource.hostIpDesc'), unit: '', dataType: 'string', isStatic: true },
    { id: 'lan_status', scope: 'host', name: t('systemDataSource.lanStatus'), description: t('systemDataSource.lanStatusDesc'), unit: '', dataType: 'string', isStatic: true },
    { id: 'wifi_ssid', scope: 'host', name: t('systemDataSource.wifiSsid'), description: t('systemDataSource.wifiSsidDesc'), unit: '', dataType: 'string', isStatic: true },
    { id: 'bluetooth_status', scope: 'host', name: t('systemDataSource.bluetoothStatus'), description: t('systemDataSource.bluetoothStatusDesc'), unit: '', dataType: 'string', isStatic: true },
    { id: 'cellular_status', scope: 'host', name: t('systemDataSource.cellularStatus'), description: t('systemDataSource.cellularStatusDesc'), unit: '', dataType: 'string', isStatic: true },
    { id: 'network_interfaces_count', scope: 'host', name: t('systemDataSource.networkInterfacesCount'), description: t('systemDataSource.networkInterfacesCountDesc'), unit: '', dataType: 'number', isStatic: true },
    { id: 'cpu_temp_c', scope: 'host', name: t('systemDataSource.cpuTempC'), description: t('systemDataSource.cpuTempCDesc'), unit: '°C', dataType: 'number' },
    { id: 'gpu_usage', scope: 'host', name: t('systemDataSource.gpuUsage'), description: t('systemDataSource.gpuUsageDesc'), unit: '%', dataType: 'number' },
    { id: 'gpu_memory_percent', scope: 'host', name: t('systemDataSource.gpuMemoryPercent'), description: t('systemDataSource.gpuMemoryPercentDesc'), unit: '%', dataType: 'number' },
    // Dynamic NeoMind metrics (system:neomind)
    { id: 'process_cpu_percent', scope: 'neomind', name: t('systemDataSource.processCpuPercent'), description: t('systemDataSource.processCpuPercentDesc'), unit: '%', dataType: 'number' },
    { id: 'process_memory_mb', scope: 'neomind', name: t('systemDataSource.processMemoryMb'), description: t('systemDataSource.processMemoryMbDesc'), unit: 'MB', dataType: 'bytes' },
    { id: 'data_dir_mb', scope: 'neomind', name: t('systemDataSource.dataDirMb'), description: t('systemDataSource.dataDirMbDesc'), unit: 'MB', dataType: 'bytes' },
    { id: 'uptime_secs', scope: 'neomind', name: t('systemDataSource.uptime'), description: t('systemDataSource.uptimeDesc'), unit: 's', dataType: 'number' },
    { id: 'devices_total', scope: 'neomind', name: t('systemDataSource.devicesTotal'), description: t('systemDataSource.devicesTotalDesc'), unit: '', dataType: 'number' },
    { id: 'devices_online', scope: 'neomind', name: t('systemDataSource.devicesOnline'), description: t('systemDataSource.devicesOnlineDesc'), unit: '', dataType: 'number' },
    { id: 'devices_offline', scope: 'neomind', name: t('systemDataSource.devicesOffline'), description: t('systemDataSource.devicesOfflineDesc'), unit: '', dataType: 'number' },
    { id: 'active_alerts', scope: 'neomind', name: t('systemDataSource.activeAlerts'), description: t('systemDataSource.activeAlertsDesc'), unit: '', dataType: 'number' },
    { id: 'rules_triggered_today', scope: 'neomind', name: t('systemDataSource.rulesTriggeredToday'), description: t('systemDataSource.rulesTriggeredTodayDesc'), unit: '', dataType: 'number' },
    { id: 'rules_total', scope: 'neomind', name: t('systemDataSource.rulesTotal'), description: t('systemDataSource.rulesTotalDesc'), unit: '', dataType: 'number', isStatic: true },
    { id: 'rules_enabled', scope: 'neomind', name: t('systemDataSource.rulesEnabled'), description: t('systemDataSource.rulesEnabledDesc'), unit: '', dataType: 'number', isStatic: true },
    { id: 'alerts_today', scope: 'neomind', name: t('systemDataSource.alertsToday'), description: t('systemDataSource.alertsTodayDesc'), unit: '', dataType: 'number', isStatic: true },
    { id: 'agents_total', scope: 'neomind', name: t('systemDataSource.agentsTotal'), description: t('systemDataSource.agentsTotalDesc'), unit: '', dataType: 'number', isStatic: true },
    { id: 'agents_active', scope: 'neomind', name: t('systemDataSource.agentsActive'), description: t('systemDataSource.agentsActiveDesc'), unit: '', dataType: 'number', isStatic: true },
    { id: 'transforms_total', scope: 'neomind', name: t('systemDataSource.transformsTotal'), description: t('systemDataSource.transformsTotalDesc'), unit: '', dataType: 'number', isStatic: true },
    { id: 'transforms_enabled', scope: 'neomind', name: t('systemDataSource.transformsEnabled'), description: t('systemDataSource.transformsEnabledDesc'), unit: '', dataType: 'number', isStatic: true },
    { id: 'messages_total', scope: 'neomind', name: t('systemDataSource.messagesTotal'), description: t('systemDataSource.messagesTotalDesc'), unit: '', dataType: 'number', isStatic: true },
    { id: 'llm_backends_total', scope: 'neomind', name: t('systemDataSource.llmBackendsTotal'), description: t('systemDataSource.llmBackendsTotalDesc'), unit: '', dataType: 'number', isStatic: true },
    { id: 'llm_active_backend', scope: 'neomind', name: t('systemDataSource.llmActiveBackend'), description: t('systemDataSource.llmActiveBackendDesc'), unit: '', dataType: 'string', isStatic: true },
    { id: 'llm_status', scope: 'neomind', name: t('systemDataSource.llmStatus'), description: t('systemDataSource.llmStatusDesc'), unit: '', dataType: 'string', isStatic: true },
    { id: 'mqtt_status', scope: 'neomind', name: t('systemDataSource.mqttStatus'), description: t('systemDataSource.mqttStatusDesc'), unit: '', dataType: 'string', isStatic: true },
    { id: 'database_status', scope: 'neomind', name: t('systemDataSource.databaseStatus'), description: t('systemDataSource.databaseStatusDesc'), unit: '', dataType: 'string', isStatic: true },
    { id: 'extensions_total', scope: 'neomind', name: t('systemDataSource.extensionsTotal'), description: t('systemDataSource.extensionsTotalDesc'), unit: '', dataType: 'number', isStatic: true },
    { id: 'host_summary_md', scope: 'neomind', name: t('systemDataSource.hostSummaryMd'), description: t('systemDataSource.hostSummaryMdDesc'), unit: '', dataType: 'string', isStatic: true },
    { id: 'services_summary_md', scope: 'neomind', name: t('systemDataSource.servicesSummaryMd'), description: t('systemDataSource.servicesSummaryMdDesc'), unit: '', dataType: 'string', isStatic: true },
    // Static info properties (excluded from timeseries charts)
    { id: 'cpu_count', scope: 'host', name: t('systemDataSource.cpuCount'), description: t('systemDataSource.cpuCountDesc'), unit: 'cores', dataType: 'number', isStatic: true },
    { id: 'total_memory_gb', scope: 'host', name: t('systemDataSource.totalMemory'), description: t('systemDataSource.totalMemoryDesc'), unit: 'GB', dataType: 'bytes', isStatic: true },
    { id: 'platform', scope: 'host', name: t('systemDataSource.platform'), description: t('systemDataSource.platformDesc'), unit: '', dataType: 'string', isStatic: true },
    { id: 'arch', scope: 'host', name: t('systemDataSource.arch'), description: t('systemDataSource.archDesc'), unit: '', dataType: 'string', isStatic: true },
    { id: 'version', scope: 'neomind', name: t('systemDataSource.version'), description: t('systemDataSource.versionDesc'), unit: '', dataType: 'string', isStatic: true },
  ]
}

// Category configuration factory (uses translations)
export function getCategories(t: (key: string) => string) {
  return [
    { id: 'device' as const, name: t('dataSource.device'), icon: MapPin, description: t('dataSource.deviceDesc') },
    { id: 'device-metric' as const, name: t('dataSource.metrics'), icon: Server, description: t('dataSource.metricsDesc') },
    { id: 'device-command' as const, name: t('dataSource.commands'), icon: Zap, description: t('dataSource.commandsDesc') },
    { id: 'system' as const, name: t('systemDataSource.title'), icon: Activity, description: t('systemDataSource.description') },
    { id: 'extension' as const, name: t('extensions:dataSource.extensionSource') || 'Extension Metrics', icon: Puzzle, description: t('extensions:dataSource.selectExtension') || 'Select extension metrics' },
    { id: 'extension-command' as const, name: t('extensions:dataSource.extensionCommand') || 'Extension Commands', icon: Zap, description: t('extensions:dataSource.selectExtensionCommand') || 'Select extension commands' },
    { id: 'transform' as const, name: t('dataSource.transform'), icon: Workflow, description: t('dataSource.transformDesc') },
    { id: 'ai' as const, name: t('dataSource.aiAgent'), icon: Database, description: t('dataSource.aiAgentDesc') },
  ]
}

// Convert old allowedTypes format to new format
export function normalizeAllowedTypes(
  allowedTypes?: Array<'device-metric' | 'device-command' | 'device-info' | 'device' | 'metric' | 'command' | 'system' | 'extension' | 'extension-command' | 'transform' | 'ai'>
): CategoryType[] {
  if (!allowedTypes) return ['device', 'device-metric', 'device-command', 'system', 'extension', 'extension-command', 'transform', 'ai']

  const result: CategoryType[] = []

  // Device category (for map markers, etc.)
  if (allowedTypes.includes('device')) result.push('device')

  // New format types
  if (allowedTypes.includes('device-metric')) result.push('device-metric')
  if (allowedTypes.includes('device-command')) result.push('device-command')
  if (allowedTypes.includes('system')) result.push('system')
  if (allowedTypes.includes('extension')) result.push('extension')
  if (allowedTypes.includes('extension-command')) result.push('extension-command')
  if (allowedTypes.includes('transform')) result.push('transform')
  // ai was silently dropped here: every widget passes an explicit list, so
  // schemas could allow 'ai' forever and the category would never appear.
  if (allowedTypes.includes('ai')) result.push('ai')

  // Old format types - map to new format (but not 'device' since it's distinct now)
  if (allowedTypes.includes('metric')) {
    if (!result.includes('device-metric')) result.push('device-metric')
  }
  if (allowedTypes.includes('command')) {
    // When 'command' is specified, include both device-command and extension-command
    if (!result.includes('device-command')) result.push('device-command')
    if (!result.includes('extension-command')) result.push('extension-command')
  }

  return result.length > 0 ? result : ['device', 'device-metric', 'device-command', 'system', 'extension', 'extension-command', 'transform', 'ai']
}
