import type {
  UnifiedDataSourceInfo,
  PushTarget,
  PushTargetType,
  ExternalBroker,
  CreatePushTargetRequest,
} from '@/types'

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

/** Detect masked secret placeholder values returned by the API. */
export function isMaskedSecret(value: string | undefined | null): boolean {
  if (!value) return false
  const trimmed = value.trim()
  if (!trimmed) return false
  return (
    trimmed === '*****' ||
    trimmed === '****' ||
    /^\*{3,}$/.test(trimmed) ||
    /^\*{3,}|\*{3,}$/.test(trimmed)
  )
}

export interface PushTargetFormDefaults {
  name: string
  targetType: PushTargetType
  webhookUrl: string
  webhookAuthType: 'none' | 'token' | 'basic'
  webhookAuthToken: string
  webhookAuthUser: string
  webhookAuthPass: string
  mqttMode: 'select' | 'manual'
  mqttBroker: string
  mqttTopic: string
  mqttPort: number
  mqttUsername: string
  mqttPassword: string
  mqttQos: number
  scheduleType: 'event_driven' | 'interval'
  eventTypes: string[]
  intervalSecs: number
  batchEnabled: boolean
  batchSize: number
  batchIntervalMs: number
  batchFormat: 'flat' | 'nested'
  pendingPatterns: string[] | null
}

/** Build initial/hydrated form values for either create (`null`) or edit mode. */
export function initialPushTargetValues(
  target: PushTarget | null | undefined,
): PushTargetFormDefaults {
  const isWebhook = !target || target.target_type === 'webhook'
  const bc = target?.batch_config
  const hasBatch = Boolean(bc && bc.batch_size > 1)
  const patterns = target?.data_filter.source_patterns ?? []

  return {
    name: target?.name ?? '',
    targetType: target?.target_type ?? 'webhook',
    webhookUrl: isWebhook ? target?.config?.url || '' : '',
    webhookAuthType: isWebhook
      ? target?.config?.auth_token
        ? 'token'
        : target?.config?.auth_basic
          ? 'basic'
          : 'none'
      : 'none',
    webhookAuthToken: isWebhook ? target?.config?.auth_token || '' : '',
    webhookAuthUser: isWebhook ? target?.config?.auth_basic?.username || '' : '',
    webhookAuthPass: isWebhook ? target?.config?.auth_basic?.password || '' : '',
    mqttMode: target && target.target_type === 'mqtt' ? 'manual' : 'select',
    mqttBroker: !isWebhook ? target?.config?.broker || '' : '',
    mqttTopic: !isWebhook ? target?.config?.topic || '' : '',
    mqttPort: !isWebhook ? target?.config?.port || 1883 : 1883,
    mqttUsername: !isWebhook ? target?.config?.username || '' : '',
    mqttPassword: !isWebhook ? target?.config?.password || '' : '',
    mqttQos: !isWebhook ? (target?.config?.qos ?? 1) : 1,
    scheduleType: target?.schedule.type ?? 'event_driven',
    eventTypes:
      target?.schedule.type === 'event_driven' &&
      Array.isArray(target.schedule.event_types)
        ? [...target.schedule.event_types]
        : [...DEFAULT_EVENT_TYPES],
    intervalSecs: target?.schedule.interval_secs || 60,
    batchEnabled: hasBatch,
    batchSize: hasBatch ? bc!.batch_size : 50,
    batchIntervalMs: hasBatch ? bc!.batch_interval_ms || 2000 : 2000,
    batchFormat: hasBatch && bc!.format === 'nested' ? 'nested' : 'flat',
    pendingPatterns: patterns.length > 0 ? patterns : null,
  }
}

export interface BuildPushTargetPayloadInput {
  isEditing: boolean
  editingPushTarget: PushTarget | null
  name: string
  targetType: PushTargetType
  webhookUrl: string
  webhookAuthType: 'none' | 'token' | 'basic'
  webhookAuthToken: string
  webhookAuthUser: string
  webhookAuthPass: string
  mqttBroker: string
  mqttTopic: string
  mqttPort: number
  mqttUsername: string
  mqttPassword: string
  mqttQos: number
  resolvedMqttBroker: ExternalBroker | null
  scheduleType: 'event_driven' | 'interval'
  eventTypes: string[]
  intervalSecs: number
  showAdvanced: boolean
  manualPatterns: string
  selectedSources: Set<string>
  displaySources: UnifiedDataSourceInfo[]
  batchEnabled: boolean
  batchSize: number
  batchIntervalMs: number
  batchFormat: 'flat' | 'nested'
}

export function buildPushTargetPayload(
  input: BuildPushTargetPayloadInput,
): CreatePushTargetRequest {
  const {
    isEditing,
    editingPushTarget,
    name,
    targetType,
    webhookUrl,
    webhookAuthType,
    webhookAuthToken,
    webhookAuthUser,
    webhookAuthPass,
    mqttBroker,
    mqttTopic,
    mqttPort,
    mqttUsername,
    mqttPassword,
    mqttQos,
    resolvedMqttBroker,
    scheduleType,
    eventTypes,
    intervalSecs,
    showAdvanced,
    manualPatterns,
    selectedSources,
    displaySources,
    batchEnabled,
    batchSize,
    batchIntervalMs,
    batchFormat,
  } = input

  const safeMqttPassword =
    mqttPassword ||
    (resolvedMqttBroker?.password && !isMaskedSecret(resolvedMqttBroker.password)
      ? resolvedMqttBroker.password
      : '')

  const baseConfig: Record<string, unknown> =
    isEditing && editingPushTarget && editingPushTarget.target_type === targetType
      ? { ...(editingPushTarget.config || {}) }
      : {}

  let config: Record<string, unknown>
  if (targetType === 'webhook') {
    config = {
      ...baseConfig,
      url: webhookUrl,
      method: baseConfig.method ?? 'POST',
      timeout_secs: baseConfig.timeout_secs ?? 30,
    }
    delete config.auth_token
    delete config.auth_basic
    if (webhookAuthType === 'token' && webhookAuthToken.trim()) {
      config.auth_token = webhookAuthToken.trim()
    } else if (webhookAuthType === 'basic' && webhookAuthUser.trim()) {
      config.auth_basic = { username: webhookAuthUser.trim(), password: webhookAuthPass }
    }
  } else {
    config = {
      ...baseConfig,
      broker: resolvedMqttBroker ? resolvedMqttBroker.broker : mqttBroker,
      port: resolvedMqttBroker
        ? resolvedMqttBroker.port
        : Number.isFinite(mqttPort) && mqttPort > 0
          ? Math.round(mqttPort)
          : 1883,
      topic: mqttTopic,
      qos: mqttQos,
    }
    const nextUsername = resolvedMqttBroker?.username
      ? resolvedMqttBroker.username
      : mqttUsername.trim()
        ? mqttUsername
        : undefined
    if (nextUsername) config.username = nextUsername
    else delete config.username
    if (safeMqttPassword) config.password = safeMqttPassword
    else delete config.password
  }

  const safeInterval =
    Number.isFinite(intervalSecs) && intervalSecs >= 1 ? Math.round(intervalSecs) : 60
  const schedule =
    scheduleType === 'event_driven'
      ? { type: 'event_driven' as const, event_types: eventTypes }
      : { type: 'interval' as const, interval_secs: safeInterval }

  const sourcePatterns =
    showAdvanced && manualPatterns.trim()
      ? manualPatterns
          .split(',')
          .map((s) => s.trim())
          .filter(Boolean)
      : derivePatterns(selectedSources, displaySources)

  const dataFilter =
    isEditing && editingPushTarget
      ? { ...editingPushTarget.data_filter, source_patterns: sourcePatterns }
      : { source_patterns: sourcePatterns, only_changes: false }

  const batchConfig = batchEnabled
    ? {
        batch_size: Number.isFinite(batchSize)
          ? Math.min(1000, Math.max(2, Math.round(batchSize)))
          : 50,
        batch_interval_ms: Number.isFinite(batchIntervalMs)
          ? Math.min(60000, Math.max(100, Math.round(batchIntervalMs)))
          : 2000,
        format: batchFormat,
      }
    : isEditing
      ? { batch_size: 1, batch_interval_ms: 1000, format: 'flat' as const }
      : undefined

  return {
    name,
    target_type: targetType,
    config,
    schedule,
    data_filter: dataFilter,
    batch_config: batchConfig,
  }
}
