import type { DataSource } from '@/types/dashboard'

export function getSourceSummary(ds: DataSource): string {
  const sourceId = ds.sourceId ?? ''
  switch (ds.type) {
    case 'device':
    case 'telemetry':
    case 'metric':
      return sourceId ? `${sourceId}:${ds.metricId ?? ds.property ?? ''}` : 'device'
    case 'device-info':
      return sourceId ? `${sourceId}:${ds.infoProperty ?? ''}` : 'device-info'
    case 'command':
      return sourceId ? `${sourceId}:${ds.command ?? ''}` : 'command'
    case 'system':
      return `sys:${ds.systemMetric ?? ''}`
    case 'extension':
    case 'extension-metric':
      return ds.extensionId ? `ext:${ds.extensionId}:${ds.extensionMetric ?? ''}` : 'ext'
    case 'extension-command':
      return ds.extensionId ? `cmd:${ds.extensionId}:${ds.extensionCommand ?? ''}` : 'cmd'
    case 'transform':
      return `tf:${ds.transformId ?? ''}`
    default:
      return sourceId || 'source'
  }
}
