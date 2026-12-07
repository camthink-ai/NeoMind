import type { UnifiedDataSourceInfo } from '@/types'

export const DEFAULT_EVENT_TYPES = ['device_metric', 'extension_output'] as const
export const ONLINE_EVENT_TYPES = ['device_online', 'device_offline'] as const
export const TRANSPORT_EVENT_TYPES = ['device_transport_online', 'device_transport_offline'] as const
export const ALL_KNOWN_EVENT_TYPES = [
  ...DEFAULT_EVENT_TYPES,
  ...ONLINE_EVENT_TYPES,
  ...TRANSPORT_EVENT_TYPES,
] as const

export function isEventGroupEnabled(eventTypes: string[], group: readonly string[]): boolean {
  if (eventTypes.length === 0) return true
  return group.some((ev) => eventTypes.includes(ev))
}

export function toggleEventGroup(eventTypes: string[], group: readonly string[]): string[] {
  const base = eventTypes.length === 0 ? [...ALL_KNOWN_EVENT_TYPES] : [...eventTypes]
  const enabled = group.some((ev) => base.includes(ev))
  if (enabled) {
    const groupSet = new Set<string>(group)
    const next = base.filter((ev) => !groupSet.has(ev))
    return next.length > 0 ? next : eventTypes
  }
  const existing = new Set(base)
  for (const ev of group) {
    if (!existing.has(ev)) {
      base.push(ev)
      existing.add(ev)
    }
  }
  return base
}

export function ensureEventTypes(eventTypes: string[], required: readonly string[]): string[] {
  if (eventTypes.length === 0 || required.some((ev) => eventTypes.includes(ev))) {
    return eventTypes
  }
  const existing = new Set(eventTypes)
  const next = [...eventTypes]
  for (const ev of required) {
    if (!existing.has(ev)) {
      next.push(ev)
      existing.add(ev)
    }
  }
  return next
}

export function withDeviceConnectivitySources(
  sources: UnifiedDataSourceInfo[],
  labels: { online: string; transport: string }
): UnifiedDataSourceInfo[] {
  const existingIds = new Set(sources.map((s) => s.id))
  const seenDevices = new Map<string, string>()
  for (const src of sources) {
    if (src.source_type === 'device' && !seenDevices.has(src.source_name)) {
      seenDevices.set(src.source_name, src.source_display_name || src.source_name)
    }
  }
  if (seenDevices.size === 0) return sources

  const extra: UnifiedDataSourceInfo[] = []
  for (const [deviceId, displayName] of seenDevices) {
    const onlineId = `device:${deviceId}:__online`
    if (!existingIds.has(onlineId)) {
      extra.push({
        id: onlineId,
        source_type: 'device',
        source_name: deviceId,
        source_display_name: displayName,
        field: '__online',
        field_display_name: labels.online,
        data_type: 'boolean',
      })
    }
    const transportId = `device:${deviceId}:__transport_connected`
    if (!existingIds.has(transportId)) {
      extra.push({
        id: transportId,
        source_type: 'device',
        source_name: deviceId,
        source_display_name: displayName,
        field: '__transport_connected',
        field_display_name: labels.transport,
        data_type: 'boolean',
      })
    }
  }
  return extra.length > 0 ? [...sources, ...extra] : sources
}

/** Derive compact source filter patterns from selected field IDs. */
export function derivePatterns(selectedIds: Set<string>, allSources: UnifiedDataSourceInfo[]): string[] {
  if (selectedIds.size === 0) return []

  const byPrefix = new Map<string, Set<string>>()
  const prefixAllFields = new Map<string, number>()

  for (const src of allSources) {
    const prefix = `${src.source_type}:${src.source_name}:`
    prefixAllFields.set(prefix, (prefixAllFields.get(prefix) || 0) + 1)
  }

  for (const id of selectedIds) {
    const parts = id.split(':')
    if (parts.length < 3) continue
    const prefix = `${parts[0]}:${parts[1]}:`
    if (!byPrefix.has(prefix)) byPrefix.set(prefix, new Set())
    byPrefix.get(prefix)!.add(id)
  }

  const patterns: string[] = []
  for (const [prefix, ids] of byPrefix) {
    const totalForPrefix = prefixAllFields.get(prefix) || Infinity
    if (ids.size >= totalForPrefix) {
      patterns.push(prefix)
    } else {
      for (const id of ids) patterns.push(id)
    }
  }
  return patterns
}
