/**
 * API calls, caching, and in-flight deduplication for useDataSource.
 * Consolidates telemetryFetch.ts, systemFetch.ts, cache.ts, and batchFetch.ts.
 */

import type { TelemetryAggregate, TimeWindowConfig, DataSource } from '@/types/dashboard'
import { getUnifiedField } from '@/types/dashboard'
import { useStore } from '@/store'
import { logError, isNetworkError } from '@/lib/errors'
import { getTimeRange } from '@/lib/telemetryTransform'
import { normalizeImageValue } from './helpers'

// ============================================================================
// Cache (replaces TypedCache class instances)
// ============================================================================

interface CacheEntry<T> { data: T; timestamp: number; meta?: Record<string, unknown> }

function createCache<T>(ttl: number, maxSize: number) {
  const cache = new Map<string, CacheEntry<T>>()

  return {
    get(key: string): T | undefined {
      const entry = cache.get(key)
      if (!entry) return undefined
      if (Date.now() - entry.timestamp > ttl) { cache.delete(key); return undefined }
      return entry.data
    },
    getWithMeta(key: string): { data: T; meta?: Record<string, unknown> } | undefined {
      const entry = cache.get(key)
      if (!entry) return undefined
      if (Date.now() - entry.timestamp > ttl) { cache.delete(key); return undefined }
      return { data: entry.data, meta: entry.meta }
    },
    set(key: string, data: T, meta?: Record<string, unknown>): void {
      if (cache.size >= maxSize) { const k = cache.keys().next().value; if (k) cache.delete(k) }
      cache.set(key, { data, timestamp: Date.now(), meta })
    },
    updateMeta(key: string, meta: Record<string, unknown>): boolean {
      const entry = cache.get(key)
      if (!entry) return false
      entry.meta = meta
      return true
    },
    delete(key: string): boolean { return cache.delete(key) },
    deleteWhere(predicate: (meta: Record<string, unknown> | undefined, key: string) => boolean): void {
      for (const [key, entry] of cache) {
        if (predicate(entry.meta, key)) cache.delete(key)
      }
    },
    cleanup(): void {
      const now = Date.now()
      for (const [key, entry] of cache) {
        if (now - entry.timestamp > ttl) cache.delete(key)
      }
    },
  }
}

type SystemStatsRaw = Awaited<ReturnType<typeof import('@/lib/api').api.getSystemStats>>

interface NetworkInfoPayload {
  ssid?: string
  ip?: string
  server_url?: string
  lan_reachable?: boolean
  connectivity?: unknown
}

interface ReadyHealthPayload {
  dependencies?: {
    mqtt?: boolean
    database?: boolean
  }
}

type ExtensionsListPayload =
  | unknown[]
  | {
      extensions?: unknown[]
      data?: unknown[]
      count?: number
    }

const telemetryCache = createCache<{ data: number[]; raw?: unknown[]; latestTimestamp?: number | null }>(30000, 100)
const systemStatsCache = createCache<unknown>(30000, 40)
const systemStatsRawCache = createCache<SystemStatsRaw>(2000, 2)
let systemStatsRawInflight: Promise<SystemStatsRaw | null> | null = null
const platformInventoryCache = createCache<PlatformInventorySnapshot>(15000, 2)
let platformInventoryInflight: Promise<PlatformInventorySnapshot | null> | null = null
export const extensionDataCache = createCache<unknown>(30000, 100)

let cacheCleanupInterval: ReturnType<typeof setInterval> | null = null
if (typeof window !== 'undefined') {
  cacheCleanupInterval = setInterval(() => {
    telemetryCache.cleanup()
    systemStatsCache.cleanup()
    extensionDataCache.cleanup()
  }, 60000)
  window.addEventListener('beforeunload', () => {
    if (cacheCleanupInterval) { clearInterval(cacheCleanupInterval); cacheCleanupInterval = null }
  })
}

export function clearGlobalCacheIntervals() {
  if (cacheCleanupInterval) { clearInterval(cacheCleanupInterval); cacheCleanupInterval = null }
}

/** Clear all telemetry cache entries — forces fresh fetch on next data request */
export function clearTelemetryCache() {
  telemetryCache.deleteWhere(() => true)
  systemStatsCache.deleteWhere(() => true)
  systemStatsRawCache.deleteWhere(() => true)
  platformInventoryCache.deleteWhere(() => true)
}

// ============================================================================
// Shared extractors for telemetry data points (module scope for reuse)
// ============================================================================

const extractValue = (point: unknown): number => {
  if (typeof point === 'number') return point
  if (typeof point === 'object' && point !== null) {
    const p = point as Record<string, unknown>
    const rawValue = p.value ?? p.v ?? p.avg ?? p.min ?? p.max ?? 0
    if (typeof rawValue === 'number') return rawValue
    if (typeof rawValue === 'string') { const parsed = parseFloat(rawValue); return isNaN(parsed) ? 0 : parsed }
    if (typeof rawValue === 'boolean') return rawValue ? 1 : 0
    return 0
  }
  return 0
}

const extractTimestamp = (point: unknown): number => {
  if (typeof point === 'object' && point !== null) {
    const p = point as Record<string, unknown>
    const ts = p.timestamp ?? p.time ?? p.t
    if (typeof ts === 'number') return ts > 10000000000 ? Math.floor(ts / 1000) : ts
  }
  return Math.floor(Date.now() / 1000)
}

// ============================================================================
// Telemetry fetching (from telemetryFetch.ts)
// ============================================================================

let telemetryRefreshEpoch = 0

export function getTelemetryRefreshEpoch(): number {
  return telemetryRefreshEpoch
}

export function bumpTelemetryRefreshEpoch(): number {
  telemetryRefreshEpoch += 1
  return telemetryRefreshEpoch
}

const telemetryInflight = new Map<string, Promise<{ data: number[]; raw?: unknown[]; success: boolean; latestTimestamp?: number | null }>>()

/**
 * Decide what image raw points to store in the telemetry cache.
 * URL/path frames are cheap — keep the full page. Huge base64 payloads
 * truncate to the newest 5 to bound memory.
 */
export function selectImageRawForCache(rawPoints: unknown[]): unknown[] {
  if (rawPoints.length <= 5) return rawPoints
  const looksHeavy = rawPoints.some((p) => {
    if (typeof p === 'string') {
      return p.length > 2000 && !p.startsWith('http') && !p.startsWith('/api/')
    }
    if (p && typeof p === 'object') {
      const v = (p as Record<string, unknown>).value ?? (p as Record<string, unknown>).v
      if (typeof v !== 'string') return false
      if (v.startsWith('data:image/') && v.length > 8000) return true
      return (
        v.length > 2000 &&
        !v.startsWith('http') &&
        !v.startsWith('/api/') &&
        !v.startsWith('data:image/')
      )
    }
    return false
  })
  return looksHeavy ? rawPoints.slice(-5) : rawPoints
}

export async function fetchHistoricalTelemetry(
  deviceId: string,
  metricId: string,
  timeRange: number = 1,
  limit: number = 50,
  aggregate: TelemetryAggregate = 'raw',
  includeRawPoints: boolean = false,
  bypassCache: boolean = false,
  timeWindow?: TimeWindowConfig,
  isImageSource: boolean = false,
): Promise<{ data: number[]; raw?: unknown[]; success: boolean; latestTimestamp?: number | null }> {
  // Include a time bucket (minute-aligned) + explicit custom bounds in the cache key
  // so stale data is never served when custom start/end changes.
  const timeBucket = Math.floor(Date.now() / 60000)
  const cacheKey = `${deviceId}|${metricId}|${timeRange}|${limit}|${aggregate}|${timeWindow?.type ?? 'rel'}|${timeWindow?.startTime ?? ''}|${timeWindow?.endTime ?? ''}|${telemetryRefreshEpoch}|${timeBucket}`
  const cached = telemetryCache.get(cacheKey)

  if (!bypassCache && cached) return { data: cached.data, raw: cached.raw, success: true, latestTimestamp: cached.latestTimestamp ?? null }
  if (!bypassCache && telemetryInflight.has(cacheKey)) return telemetryInflight.get(cacheKey)!

  const fetchPromise = (async () => {
    try {
      const api = (await import('@/lib/api')).api
      const now = Date.now()

      // Calculate precise start/end using getTimeRange for all window types
      let startSec: number
      let endSec: number
      if (timeWindow) {
        const range = getTimeRange(timeWindow)
        startSec = range.start
        endSec = range.end
      } else {
        const effectiveTimeRange = timeRange > 0 ? timeRange : 5 / 60
        startSec = Math.floor((now - effectiveTimeRange * 60 * 60 * 1000) / 1000)
        endSec = Math.floor(now / 1000)
      }

      const isImgByMetric = !!(metricId && (
        metricId.toLowerCase().includes('image') ||
        metricId.toLowerCase().includes('img') ||
        metricId.toLowerCase().includes('frame') ||
        metricId.toLowerCase().includes('snapshot') ||
        metricId.toLowerCase().includes('values.image')
      ))
      const isImgMetric = isImageSource || isImgByMetric
      const useBucketed = !isImgMetric && aggregate === 'raw' && includeRawPoints
      const fetchLimit = isImgMetric
        ? limit
        : useBucketed
          ? Math.max(limit || 50, 50)
          : timeWindow
            ? 3000
            : Math.max(limit * 2, timeRange <= 1 ? 100 : Math.min(Math.ceil(timeRange * 17), 1000))

      // Use unified telemetry endpoint for transform/ai/system sources, device endpoint otherwise
      const isUnifiedSource =
        deviceId.startsWith('transform:') ||
        deviceId.startsWith('ai:') ||
        deviceId.startsWith('system:')
      let metricData: unknown[] | undefined
      let latestTimestamp: number | null = null

      const apiStart = performance.now()
      if (isUnifiedSource) {
        const response = await api.queryTelemetry(deviceId, metricId, startSec, endSec, fetchLimit, useBucketed)
        metricData = response?.data as unknown[] | undefined
        latestTimestamp = response?.latest_timestamp ?? null
      } else {
        const response = await api.getDeviceTelemetry(deviceId, metricId, startSec, endSec, fetchLimit, undefined, useBucketed)
        latestTimestamp = response?.latest_timestamp ?? null

        // Find metric data — exact match, then case-insensitive
        if (response?.data && typeof response.data === 'object') {
          const dataObj = response.data as Record<string, unknown>
          if (Array.isArray(dataObj[metricId])) {
            metricData = dataObj[metricId] as unknown[]
          } else {
            const lowerMetricId = metricId.toLowerCase()
            for (const key of Object.keys(dataObj)) {
              if (key.toLowerCase() === lowerMetricId && Array.isArray(dataObj[key])) {
                metricData = dataObj[key] as unknown[]
                break
              }
            }
          }
        }
      }

      const apiElapsed = performance.now() - apiStart
      if (apiElapsed > 2000) {
        console.warn(`[Telemetry] Slow query: ${deviceId}/${metricId} took ${Math.round(apiElapsed)}ms`)
      }

      if (Array.isArray(metricData) && metricData.length > 0) {
        const allValues = metricData.map(extractValue).filter((v: number) => typeof v === 'number' && !isNaN(v))

        let values: number[]
        let rawPoints: unknown[] | undefined

        if (aggregate === 'latest') {
          values = [allValues[0] ?? 0]
          if (includeRawPoints) {
            const pt = metricData[0]
            const rv = typeof pt === 'object' && pt !== null ? (pt as Record<string, unknown>).value ?? (pt as Record<string, unknown>).v ?? pt : pt
            rawPoints = [{ timestamp: extractTimestamp(pt), value: rv }]
          }
        } else if (aggregate === 'first') {
          values = [allValues[allValues.length - 1] ?? 0]
          if (includeRawPoints) {
            const pt = metricData[metricData.length - 1]
            const rv = typeof pt === 'object' && pt !== null ? (pt as Record<string, unknown>).value ?? (pt as Record<string, unknown>).v ?? pt : pt
            rawPoints = [{ timestamp: extractTimestamp(pt), value: rv }]
          }
        } else if (aggregate === 'avg') {
          const aggVal = allValues.length > 0 ? allValues.reduce((a, b) => a + b, 0) / allValues.length : 0
          values = [aggVal]
          if (includeRawPoints) { const latest = metricData[0]; rawPoints = [{ timestamp: extractTimestamp(latest), value: aggVal }] }
        } else if (aggregate === 'min') {
          const aggVal = allValues.reduce((a, b) => Math.min(a, b), Infinity)
          values = [aggVal]
          if (includeRawPoints) { const latest = metricData[0]; rawPoints = [{ timestamp: extractTimestamp(latest), value: aggVal }] }
        } else if (aggregate === 'max') {
          const aggVal = allValues.reduce((a, b) => Math.max(a, b), -Infinity)
          values = [aggVal]
          if (includeRawPoints) { const latest = metricData[0]; rawPoints = [{ timestamp: extractTimestamp(latest), value: aggVal }] }
        } else if (aggregate === 'sum') {
          const aggVal = allValues.reduce((a, b) => a + b, 0)
          values = [aggVal]
          if (includeRawPoints) { const latest = metricData[0]; rawPoints = [{ timestamp: extractTimestamp(latest), value: aggVal }] }
        } else if (aggregate === 'delta') {
          const aggVal = (allValues[0] ?? 0) - (allValues[allValues.length - 1] ?? 0)
          values = [aggVal]
          if (includeRawPoints) { const latest = metricData[0]; rawPoints = [{ timestamp: extractTimestamp(latest), value: aggVal }] }
        } else if (aggregate === 'count') {
          const aggVal = allValues.length
          values = [aggVal]
          if (includeRawPoints) { const latest = metricData[0]; rawPoints = [{ timestamp: extractTimestamp(latest), value: aggVal }] }
        } else if (aggregate === 'rate') {
          const firstTs = extractTimestamp(metricData[metricData.length - 1] ?? metricData[0])
          const lastTs = extractTimestamp(metricData[0])
          const timeDiff = lastTs - firstTs
          const aggVal = (timeDiff > 0 && allValues.length >= 2)
            ? ((allValues[0] ?? 0) - (allValues[allValues.length - 1] ?? 0)) / timeDiff
            : 0
          values = [aggVal]
          if (includeRawPoints) { const latest = metricData[0]; rawPoints = [{ timestamp: extractTimestamp(latest), value: aggVal }] }
        } else {
          // raw — sort once then cap, instead of O(n²) per-point insertion.
          // Backend returns newest-first; sort ascending (oldest-first) for display.
          // Sort indices by timestamp ascending to avoid creating wrapper objects
          const indices = metricData.map((_, i) => i)
          indices.sort((a, b) => extractTimestamp(metricData[a]) - extractTimestamp(metricData[b]))
          const ascData = indices.map(i => metricData[i])

          // Apply limit only for non-bucketed queries; bucketed queries already span [start, end] at target density
          const displayLimit = useBucketed ? Math.max(limit || 50, ascData.length) : (limit || 50)
          const trimmed = ascData.length > displayLimit
            ? ascData.slice(ascData.length - displayLimit)
            : ascData
          values = trimmed.map(extractValue).filter((v: number) => typeof v === 'number' && !isNaN(v))
          rawPoints = includeRawPoints ? trimmed.map((point) => {
            if (typeof point === 'number') return { timestamp: Math.floor(Date.now() / 1000), value: point }
            if (typeof point === 'object' && point !== null) {
              const p = point as Record<string, unknown>
              const ts = p.timestamp ?? p.time ?? p.t
              const timestamp = typeof ts === 'number' ? (ts > 10000000000 ? Math.floor(ts / 1000) : ts) : Math.floor(Date.now() / 1000)
              // For image sources, pre-normalize raw base64 to data URL once here
              // so toImageHistoryItems doesn't re-compute expensive normalization on every render
              if (isImgMetric) {
                const rawVal = p.value ?? p.v
                const normalized = normalizeImageValue(rawVal)
                if (normalized !== rawVal) {
                  return { ...p, timestamp, value: normalized }
                }
              }
              return { ...p, timestamp }
            }
            return { timestamp: Math.floor(Date.now() / 1000), value: point }
          }) : undefined
        }

        const rawToCache =
          isImgMetric && rawPoints ? selectImageRawForCache(rawPoints) : rawPoints
        telemetryCache.set(cacheKey, { data: values, raw: rawToCache, latestTimestamp: null }, { cachedAt: Date.now() })
        return { data: values, raw: rawPoints, success: true, latestTimestamp: null }
      }

      return { data: [], success: false, latestTimestamp }
    } catch (error) {
      // Network errors are expected when offline — log as warning, not error
      if (isNetworkError(error)) {
        console.warn('[Fetch historical telemetry] Network error (offline?)')
      } else {
        logError(error, { operation: 'Fetch historical telemetry' })
      }
      return { data: [], success: false, latestTimestamp: null }
    }
  })()

  if (!bypassCache) {
    telemetryInflight.set(cacheKey, fetchPromise)
    fetchPromise.finally(() => telemetryInflight.delete(cacheKey))
  }

  return fetchPromise
}

// Expose cache for event processing (telemetry cache refresh scheduling)
export { telemetryCache }

// ============================================================================
// System stats fetching (from systemFetch.ts)
// ============================================================================

async function getSystemStatsRawSingleFlight(): Promise<SystemStatsRaw | null> {
  const cached = systemStatsRawCache.get('raw')
  if (cached) return cached
  if (systemStatsRawInflight) return systemStatsRawInflight

  systemStatsRawInflight = (async () => {
    try {
      const api = (await import('@/lib/api')).api
      const stats = await api.getSystemStats()
      if (stats) systemStatsRawCache.set('raw', stats)
      return stats ?? null
    } finally {
      systemStatsRawInflight = null
    }
  })()
  return systemStatsRawInflight
}

interface HardwareConnectivityPayload {
  lan?: { available?: boolean; connected?: boolean; status?: string; interface?: string | null }
  wifi?: { available?: boolean; connected?: boolean; status?: string; interface?: string | null; ssid?: string | null }
  bluetooth?: { available?: boolean; enabled?: boolean; connected?: boolean; status?: string; controller?: string | null }
  cellular?: { available?: boolean; connected?: boolean; status?: string; interface?: string | null }
}

interface PlatformInventorySnapshot {
  agentsTotal: number
  agentsActive: number
  transformsTotal: number
  transformsEnabled: number
  messagesTotal: number
  llmBackendsTotal: number
  llmActiveBackend: string | null
  llmActiveModel: string | null
  llmStatus: 'online' | 'error' | 'unconfigured'
  wifiSsid: string | null
  networkIp: string | null
  serverUrl: string | null
  lanReachable: boolean | null
  connectivity: HardwareConnectivityPayload | null
  mqttReady: boolean | null
  databaseReady: boolean | null
  extensionsTotal: number
}

const INVENTORY_SYSTEM_METRICS = new Set<string>([
  'agents_total',
  'agents_active',
  'transforms_total',
  'transforms_enabled',
  'messages_total',
  'llm_backends_total',
  'llm_active_backend',
  'llm_status',
  'host_ip',
  'lan_status',
  'wifi_ssid',
  'bluetooth_status',
  'cellular_status',
  'network_interfaces_count',
  'mqtt_status',
  'database_status',
  'extensions_total',
  'host_summary_md',
  'services_summary_md',
])

function isLoopbackOrEmptyNet(n: { name?: string; ip?: string }): boolean {
  const ip = String(n?.ip ?? '').trim()
  const name = String(n?.name ?? '').trim().toLowerCase()
  if (!ip) return true
  if (name === 'lo' || name === 'lo0' || name.startsWith('utun') || name.startsWith('awdl') || name.startsWith('llw')) {
    return true
  }
  return ip === '127.0.0.1' || ip.startsWith('127.') || ip === '::1' || ip.startsWith('fe80:')
}

function getActiveNetworkInterfaces(networks?: Array<{ name?: string; ip?: string; mac?: string }>): Array<{ name: string; ip: string; mac?: string }> {
  if (!Array.isArray(networks)) return []
  return networks
    .filter((n) => n && !isLoopbackOrEmptyNet(n))
    .map((n) => ({ name: String(n.name ?? ''), ip: String(n.ip ?? ''), mac: n.mac ? String(n.mac) : undefined }))
}

function resolvePrimaryHostIp(stats: SystemStatsRaw | null, inv: PlatformInventorySnapshot | null): string {
  const active = getActiveNetworkInterfaces(stats?.networks)
  if (active.length > 0 && active[0].ip) return active[0].ip
  if (inv?.networkIp) return inv.networkIp
  if (Array.isArray(stats?.networks) && stats.networks[0]?.ip) return String(stats.networks[0].ip)
  return '127.0.0.1'
}

function resolveLanStatus(stats: SystemStatsRaw | null, inv: PlatformInventorySnapshot | null): string {
  if (inv?.lanReachable === false) return 'Local Only'
  const hw = inv?.connectivity?.lan
  if (hw?.status === 'connected') return 'Connected'
  if (hw?.status === 'available') return 'Available'
  if (hw?.status === 'unavailable') return 'Unavailable'
  if (inv?.lanReachable === true) return 'Connected'
  if (getActiveNetworkInterfaces(stats?.networks).length > 0 || Boolean(inv?.networkIp)) {
    return 'Connected'
  }
  return 'Offline'
}

function resolveWifiDisplay(stats: SystemStatsRaw | null, inv: PlatformInventorySnapshot | null): string {
  const hw = inv?.connectivity?.wifi
  if (hw?.status) {
    if (hw.status === 'connected' || hw.connected) {
      const hwSsid = hw.ssid ? String(hw.ssid).trim() : ''
      if (hwSsid && !hwSsid.toLowerCase().includes('redacted')) return hwSsid
      return 'Connected'
    }
    if (hw.status === 'available' || hw.available) return 'Available'
    return 'Unavailable'
  }
  const raw = inv?.wifiSsid ? String(inv.wifiSsid).trim() : ''
  if (raw) {
    if (raw.toLowerCase().includes('redacted')) return 'WiFi Active'
    return raw
  }
  const activeCount = getActiveNetworkInterfaces(stats?.networks).length
  return activeCount > 0 || inv?.networkIp ? 'Wired' : 'Offline'
}

function detectBluetoothStatus(inv: PlatformInventorySnapshot | null): string {
  const hw = inv?.connectivity?.bluetooth
  if (hw?.status) {
    if (hw.status === 'connected') return 'Connected'
    if (hw.status === 'available') return 'Available'
    if (hw.status === 'disabled') return 'Off'
    return 'Unavailable'
  }
  if (typeof navigator !== 'undefined' && 'bluetooth' in navigator) {
    return 'Supported'
  }
  return 'Unavailable'
}

function detectCellularStatus(
  networks?: Array<{ name?: string; ip?: string }>,
  inv?: PlatformInventorySnapshot | null,
): string {
  const hw = inv?.connectivity?.cellular
  if (hw?.status) {
    if (hw.status === 'connected' || hw.connected) return 'Connected'
    if (hw.status === 'available' || hw.available) return 'Available'
    return 'Unavailable'
  }
  if (Array.isArray(networks)) {
    const hasModem = networks.some(
      (n) => n?.ip && /^(wwan|rmnet|ppp|pdp_ip|lte|modem|cdc)/i.test(String(n.name ?? '')),
    )
    if (hasModem) return 'Connected'
  }
  if (typeof navigator !== 'undefined') {
    const conn = (navigator as Navigator & { connection?: { type?: string } }).connection
    if (conn?.type === 'cellular') return 'Connected'
  }
  return 'None'
}

async function getPlatformInventorySingleFlight(): Promise<PlatformInventorySnapshot | null> {
  const cached = platformInventoryCache.get('raw')
  if (cached) return cached
  if (platformInventoryInflight) return platformInventoryInflight

  platformInventoryInflight = (async () => {
    try {
      const { fetchAPI } = await import('@/lib/api/client')
      const silent = { skipErrorToast: true, skipGlobalError: true }
      const settled = await Promise.allSettled([
        fetchAPI<{ agents?: Array<{ status?: string }>; count?: number }>('/agents?view=summary', silent),
        fetchAPI<{ transforms?: Array<{ enabled?: boolean }>; count?: number }>('/automations/transforms', silent),
        fetchAPI<{ total?: number; messages?: unknown[] }>('/messages?limit=1', silent),
        fetchAPI<{
          backends?: Array<{ id?: string; name?: string; model?: string; is_active?: boolean; healthy?: boolean }>
          active_id?: string | null
          count?: number
        }>('/llm-backends', silent),
        fetchAPI<{ data?: NetworkInfoPayload } & NetworkInfoPayload>('/system/network-info', silent),
        fetchAPI<{ data?: ReadyHealthPayload } & ReadyHealthPayload>('/health/ready', silent),
        fetchAPI<ExtensionsListPayload>('/extensions', silent),
      ])
      if (settled.every((res) => res.status === 'rejected')) {
        return null
      }
      const [agentsRes, transformsRes, messagesRes, llmRes, netRes, readyRes, extRes] = settled

      const needStatsFallback = agentsRes.status !== 'fulfilled' || transformsRes.status !== 'fulfilled'
      const fallbackStats = needStatsFallback ? await getSystemStatsRawSingleFlight() : null

      const agentsList = agentsRes.status === 'fulfilled' && Array.isArray(agentsRes.value?.agents)
        ? agentsRes.value.agents
        : []
      const agentsTotal = agentsRes.status === 'fulfilled'
        ? (agentsRes.value?.count ?? agentsList.length)
        : (fallbackStats?.stats?.agents?.total ?? 0)
      const agentsActive = agentsRes.status === 'fulfilled'
        ? agentsList.filter((a) => {
            const st = String(a?.status ?? '').toLowerCase()
            return st === 'active' || st === 'executing'
          }).length
        : (fallbackStats?.stats?.agents?.active ?? 0)

      const transformsList = transformsRes.status === 'fulfilled' && Array.isArray(transformsRes.value?.transforms)
        ? transformsRes.value.transforms
        : []
      const transformsTotal = transformsRes.status === 'fulfilled'
        ? (transformsRes.value?.count ?? transformsList.length)
        : (fallbackStats?.stats?.transforms?.total ?? 0)
      const transformsEnabled = transformsRes.status === 'fulfilled'
        ? transformsList.filter((tr) => Boolean(tr?.enabled)).length
        : (fallbackStats?.stats?.transforms?.enabled ?? 0)

      const messagesTotal = messagesRes.status === 'fulfilled'
        ? (messagesRes.value?.total ?? messagesRes.value?.messages?.length ?? 0)
        : 0

      const llmBackends = llmRes.status === 'fulfilled' && Array.isArray(llmRes.value?.backends)
        ? llmRes.value.backends
        : []
      const llmBackendsTotal = llmRes.status === 'fulfilled'
        ? (llmRes.value?.count ?? llmBackends.length)
        : 0
      const activeId = llmRes.status === 'fulfilled' ? llmRes.value?.active_id : null
      const activeBackend = llmBackends.find(
        (b) => b?.is_active || (activeId && b?.id === activeId),
      ) ?? null

      const llmStatus: PlatformInventorySnapshot['llmStatus'] = activeBackend
        ? (activeBackend.healthy === false ? 'error' : 'online')
        : 'unconfigured'

      const netPayload = netRes.status === 'fulfilled' ? (netRes.value?.data ?? netRes.value) : null
      const wifiSsid = netPayload?.ssid ? String(netPayload.ssid) : null
      const networkIp = netPayload?.ip ? String(netPayload.ip) : null
      const serverUrl = netPayload?.server_url ? String(netPayload.server_url) : null
      const lanReachable = typeof netPayload?.lan_reachable === 'boolean' ? netPayload.lan_reachable : null
      const connectivity =
        netPayload?.connectivity && typeof netPayload.connectivity === 'object'
          ? (netPayload.connectivity as HardwareConnectivityPayload)
          : null

      const readyPayload = readyRes.status === 'fulfilled' ? (readyRes.value?.data ?? readyRes.value) : null
      const deps = readyPayload?.dependencies ?? null
      const mqttReady = typeof deps?.mqtt === 'boolean' ? deps.mqtt : null
      const databaseReady = typeof deps?.database === 'boolean' ? deps.database : null

      const extPayload = extRes.status === 'fulfilled' ? extRes.value : null
      const extensionsTotal = Array.isArray(extPayload)
        ? extPayload.length
        : Array.isArray(extPayload?.extensions)
          ? extPayload.extensions.length
          : Array.isArray(extPayload?.data)
            ? extPayload.data.length
            : (extPayload?.count ?? 0)

      const snapshot: PlatformInventorySnapshot = {
        agentsTotal,
        agentsActive,
        transformsTotal,
        transformsEnabled,
        messagesTotal,
        llmBackendsTotal,
        llmActiveBackend: activeBackend ? (activeBackend.name || activeBackend.model || activeBackend.id || null) : null,
        llmActiveModel: activeBackend?.model ?? null,
        llmStatus,
        wifiSsid,
        networkIp,
        serverUrl,
        lanReachable,
        connectivity,
        mqttReady,
        databaseReady,
        extensionsTotal,
      }
      platformInventoryCache.set('raw', snapshot)
      return snapshot
    } catch {
      return null
    } finally {
      platformInventoryInflight = null
    }
  })()

  return platformInventoryInflight
}

function buildHostSummaryMarkdown(stats: SystemStatsRaw | null, inv: PlatformInventorySnapshot | null): string {
  const lines: string[] = []
  if (stats?.platform || stats?.arch) {
    lines.push(`- **OS / Arch**: \`${stats.platform || '-'} / ${stats.arch || '-'}\``)
  }
  if (typeof stats?.cpu_count === 'number') {
    const totalMemGb = typeof stats.total_memory === 'number'
      ? ` · ${(stats.total_memory / (1024 ** 3)).toFixed(1)} GB RAM`
      : ''
    lines.push(`- **Compute**: ${stats.cpu_count} cores${totalMemGb}`)
  }
  const activeNets = getActiveNetworkInterfaces(stats?.networks)
  const primaryIp = resolvePrimaryHostIp(stats, inv)
  const primaryName = activeNets[0]?.name ? ` (${activeNets[0].name})` : ''
  lines.push(`- **Network**: \`${primaryIp}\`${primaryName}`)
  if (Array.isArray(stats?.gpus) && stats.gpus.length > 0 && stats.gpus[0]?.name) {
    lines.push(`- **GPU**: ${stats.gpus[0].name}`)
  }
  if (stats?.version) {
    lines.push(`- **NeoMind**: \`v${String(stats.version).replace(/^v/i, '')}\``)
  }
  if (inv) {
    const llmText = inv.llmActiveBackend
      ? `\`${inv.llmActiveBackend}\`${inv.llmActiveModel && inv.llmActiveModel !== inv.llmActiveBackend ? ` (${inv.llmActiveModel})` : ''} · ${inv.llmBackendsTotal} configured`
      : 'Not configured'
    lines.push(`- **LLM Backend**: ${llmText}`)
    lines.push(`- **Automation**: ${inv.agentsActive}/${inv.agentsTotal} agents · ${inv.transformsEnabled}/${inv.transformsTotal} transforms`)
  }
  if (stats?.data_dir?.path) {
    lines.push(`- **Data Dir**: \`${stats.data_dir.path}\``)
  }
  return lines.join('\n')
}

function buildServicesSummaryMarkdown(stats: SystemStatsRaw | null, inv: PlatformInventorySnapshot | null): string {
  const lines: string[] = []
  const osArch = [stats?.platform, stats?.arch].filter(Boolean).join(' / ') || '-'
  const coresMem = typeof stats?.cpu_count === 'number'
    ? ` · ${stats.cpu_count}c${typeof stats.total_memory === 'number' ? ` / ${(stats.total_memory / (1024 ** 3)).toFixed(0)}GB` : ''}`
    : ''
  const ver = stats?.version ? ` · \`v${String(stats.version).replace(/^v/i, '')}\`` : ''
  const gpuLabel = Array.isArray(stats?.gpus) && stats.gpus.length > 0 && stats.gpus[0]?.name
    ? ` · \`${stats.gpus[0].name}\``
    : ''
  lines.push(`- **Host**: \`${osArch}\`${coresMem}${gpuLabel}${ver}`)

  const activeNets = getActiveNetworkInterfaces(stats?.networks)
  const primaryIp = resolvePrimaryHostIp(stats, inv)
  const nicBadges = activeNets.slice(0, 3).map((n) => `\`${n.name}: ${n.ip}\``).join(' · ')
  const lanNote = inv?.lanReachable === true ? 'LAN' : inv?.lanReachable === false ? 'Local' : ''
  lines.push(`- **IP / Endpoint**: \`${primaryIp}\`${lanNote ? ` (${lanNote})` : ''}${inv?.serverUrl ? ` · \`${inv.serverUrl}\`` : ''}`)
  if (nicBadges) {
    lines.push(`- **Interfaces (${activeNets.length})**: ${nicBadges}`)
  }

  const lanText = resolveLanStatus(stats, inv)
  const wifiText = resolveWifiDisplay(stats, inv)
  const bleText = detectBluetoothStatus(inv)
  const cellText = detectCellularStatus(stats?.networks, inv)
  lines.push(`- **Radio & Links**: LAN \`${lanText}\` · WiFi \`${wifiText}\` · BLE \`${bleText}\` · Cellular \`${cellText}\``)

  const dbText = inv?.databaseReady === true ? 'OK' : inv?.databaseReady === false ? 'Error' : 'Unknown'
  const mqttText = inv?.mqttReady ? 'Embedded' : inv?.mqttReady === false ? 'External' : 'Unknown'
  const llmText = inv?.llmActiveBackend ? `\`${inv.llmActiveBackend}\` (${inv.llmBackendsTotal})` : 'None'
  const extCount = inv?.extensionsTotal ?? 0
  lines.push(`- **Services**: DB \`${dbText}\` · MQTT \`${mqttText}\` · LLM ${llmText} · Ext \`${extCount}\``)

  if (inv) {
    const rulesCount = stats?.stats?.rules?.total_rules ?? 0
    lines.push(`- **Runtime**: ${inv.agentsActive}/${inv.agentsTotal} agents · ${rulesCount} rules · ${inv.transformsEnabled}/${inv.transformsTotal} transforms`)
  }
  return lines.join('\n')
}

export async function fetchSystemStats(metric: string): Promise<{ data: unknown; success: boolean }> {
  const cacheKey = `system|${metric}`
  const cached = systemStatsCache.get(cacheKey)
  if (cached !== undefined) return { data: cached, success: true }

  try {
    const needsInventory = INVENTORY_SYSTEM_METRICS.has(metric)
    const [stats, inv] = await Promise.all([
      getSystemStatsRawSingleFlight(),
      needsInventory ? getPlatformInventorySingleFlight() : Promise.resolve(null),
    ])
    if (!stats && !inv) return { data: null, success: false }

    const BYTES_PER_GIB = 1024 * 1024 * 1024
    const BYTES_PER_MIB = 1024 * 1024
    let value: unknown = null
    switch (metric) {
      case 'cpu_usage': value = stats?.cpu_usage ?? null; break
      case 'cpu_count': value = stats?.cpu_count ?? null; break
      case 'total_memory_gb':
      case 'total_memory': value = stats ? stats.total_memory / BYTES_PER_GIB : null; break
      case 'used_memory_gb':
      case 'used_memory': value = stats ? stats.used_memory / BYTES_PER_GIB : null; break
      case 'free_memory_gb':
      case 'free_memory': {
        const freeBytes = stats
          ? (stats.free_memory > 0
              ? stats.free_memory
              : Math.max(0, (stats.total_memory ?? 0) - (stats.used_memory ?? 0)))
          : null
        value = freeBytes !== null ? freeBytes / BYTES_PER_GIB : null
        break
      }
      case 'available_memory_gb':
      case 'available_memory': {
        const availBytes = stats
          ? (stats.available_memory > 0
              ? stats.available_memory
              : Math.max(0, (stats.total_memory ?? 0) - (stats.used_memory ?? 0)))
          : null
        value = availBytes !== null ? availBytes / BYTES_PER_GIB : null
        break
      }
      case 'memory_percent':
        value = stats ? (stats.total_memory > 0 ? (stats.used_memory / stats.total_memory) * 100 : 0) : null
        break
      case 'disk_usage_percent': value = stats?.disk_usage_percent ?? null; break
      case 'disk_used_gb': value = stats?.disk_used_gb ?? null; break
      case 'disk_free_gb': value = stats?.disk_free_gb ?? null; break
      case 'net_rx_kbps': value = stats?.net_rx_kbps ?? null; break
      case 'net_tx_kbps': value = stats?.net_tx_kbps ?? null; break
      case 'cpu_temp_c': value = stats?.cpu_temp_c ?? null; break
      case 'gpu_usage': value = stats?.gpu_usage ?? null; break
      case 'gpu_memory_percent': value = stats?.gpu_memory_percent ?? null; break
      case 'process_cpu_percent': value = stats?.process?.cpu_usage ?? null; break
      case 'process_memory_mb':
        value = stats?.process ? stats.process.memory_bytes / BYTES_PER_MIB : null
        break
      case 'process_threads':
        value = stats?.process?.threads ?? null
        break
      case 'data_dir_mb':
        value = stats?.data_dir ? stats.data_dir.bytes / BYTES_PER_MIB : null
        break
      case 'uptime_secs':
      case 'uptime': value = stats?.uptime ?? null; break
      case 'devices_total':
      case 'device_count': value = stats?.stats?.devices?.total_devices ?? null; break
      case 'devices_online':
      case 'online_devices': value = stats?.stats?.devices?.online_devices ?? null; break
      case 'devices_offline':
      case 'offline_devices': value = stats?.stats?.devices?.offline_devices ?? null; break
      case 'active_alerts': value = stats?.stats?.alerts?.active_alerts ?? null; break
      case 'alerts_today': value = stats?.stats?.alerts?.alerts_today ?? null; break
      case 'rules_total': value = stats?.stats?.rules?.total_rules ?? null; break
      case 'rules_enabled': value = stats?.stats?.rules?.enabled_rules ?? null; break
      case 'rules_triggered_today': value = stats?.stats?.rules?.triggered_today ?? null; break
      case 'platform': value = stats?.platform ?? null; break
      case 'arch': value = stats?.arch ?? null; break
      case 'version': value = stats?.version ?? null; break
      case 'agents_total': value = inv?.agentsTotal ?? 0; break
      case 'agents_active': value = inv?.agentsActive ?? 0; break
      case 'transforms_total': value = inv?.transformsTotal ?? 0; break
      case 'transforms_enabled': value = inv?.transformsEnabled ?? 0; break
      case 'messages_total': value = inv?.messagesTotal ?? 0; break
      case 'llm_backends_total': value = inv?.llmBackendsTotal ?? 0; break
      case 'llm_active_backend': value = inv?.llmActiveBackend || 'Unconfigured'; break
      case 'llm_status': value = inv?.llmStatus ?? 'unconfigured'; break
      case 'host_ip': value = resolvePrimaryHostIp(stats, inv); break
      case 'lan_status': value = resolveLanStatus(stats, inv); break
      case 'wifi_ssid': value = resolveWifiDisplay(stats, inv); break
      case 'bluetooth_status': value = detectBluetoothStatus(inv); break
      case 'cellular_status': value = detectCellularStatus(stats?.networks, inv); break
      case 'network_interfaces_count': value = getActiveNetworkInterfaces(stats?.networks).length; break
      case 'mqtt_status': value = inv?.mqttReady ? 'Running' : inv?.mqttReady === false ? 'External' : 'Unknown'; break
      case 'database_status': value = inv?.databaseReady === true ? 'OK' : inv?.databaseReady === false ? 'Error' : 'Unknown'; break
      case 'extensions_total': value = inv?.extensionsTotal ?? 0; break
      case 'host_summary_md': value = buildHostSummaryMarkdown(stats, inv); break
      case 'services_summary_md': value = buildServicesSummaryMarkdown(stats, inv); break
    }

    if (value !== null && value !== undefined) systemStatsCache.set(cacheKey, value)
    return { data: value, success: true }
  } catch (error) {
    if (isNetworkError(error)) {
      console.warn('[Fetch system stats] Network error (offline?)')
    } else {
      logError(error, { operation: 'Fetch system stats' })
    }
    return { data: null, success: false }
  }
}

// ============================================================================
// Polling dispatch — generic fetch for non-WS sources
// ============================================================================

/**
 * Dispatch a polling fetch for a DataSource based on its source type.
 * Used by usePollingSource for all non-WS sources (system, rule, message, http, etc.)
 * Add new source types here — usePollingSource itself is generic.
 */
export async function pollDataSource(ds: DataSource): Promise<unknown> {
  const source = ds.source
  const field = getUnifiedField(ds)

  switch (source) {
    case 'system': {
      if (!field) return null
      const response = await fetchSystemStats(field)
      return response.data
    }
    // Future sources — add cases here:
    // case 'rule': { ... }
    // case 'message': { ... }
    // case 'http': { ... }
    default:
      throw new Error(`Unsupported polling source: ${source}`)
  }
}

// ============================================================================
// Batch device fetch (from batchFetch.ts)
// ============================================================================

export const fetchedDevices = new Set<string>()

const activeFetches = new Map<string, Promise<{ success: boolean; metricsCount: number }>>()
let pendingDeviceIds = new Set<string>()
let pendingResolvers = new Map<string, Array<(result: { success: boolean; metricsCount: number }) => void>>()
let batchScheduled = false

function applyBatchResults(
  results: Record<string, unknown>,
  deviceIds: string[],
  resolvers: Map<string, Array<(result: { success: boolean; metricsCount: number }) => void>>
) {
  // Use direct set() instead of updateDeviceMetric (which goes through BatchUpdater RAF)
  // to avoid an extra ~16ms delay before store subscribers are notified.
  const store = useStore.getState()
  store._applyCurrentValuesBatch(results, deviceIds)
  for (const id of deviceIds) {
    const entry = results[id] as { current_values?: Record<string, unknown> } | undefined
    let metricsCount = 0
    if (entry?.current_values && typeof entry.current_values === 'object') {
      metricsCount = Object.values(entry.current_values).filter(v => v !== null && v !== undefined).length
    }
    if (metricsCount > 0) {
      fetchedDevices.add(id)
      if (fetchedDevices.size > 200) { const first = fetchedDevices.values().next().value; if (first) fetchedDevices.delete(first) }
    }
    activeFetches.delete(id)
    resolvers.get(id)?.forEach(r => r({ success: metricsCount > 0, metricsCount }))
    resolvers.delete(id)
  }
}

async function flushBatch() {
  const ids = Array.from(pendingDeviceIds)
  const resolvers = pendingResolvers
  pendingDeviceIds = new Set()
  pendingResolvers = new Map()
  batchScheduled = false

  if (ids.length === 0) return

  try {
    const api = (await import('@/lib/api')).api
    const batchResult = await api.getDevicesCurrentBatch(ids)
    if (batchResult?.devices && typeof batchResult.devices === 'object') {
      applyBatchResults(batchResult.devices as Record<string, unknown>, ids, resolvers)
    } else {
      for (const id of ids) {
        activeFetches.delete(id)
        resolvers.get(id)?.forEach(r => r({ success: false, metricsCount: 0 }))
        resolvers.delete(id)
      }
    }
  } catch (error) {
    if (!isNetworkError(error)) {
      logError(error, { operation: 'Batch fetch devices, falling back to individual' })
    }
    // Fallback to individual fetches
    try {
      const api = (await import('@/lib/api')).api
      const CHUNK_SIZE = 5
      const individualResults: Array<PromiseSettledResult<{ id: string; success: boolean; metricsCount: number }>> = []
      // Collect all fetched device data for batch store write
      const fallbackResults: Record<string, unknown> = {}
      const fallbackIds: string[] = []
      for (let i = 0; i < ids.length; i += CHUNK_SIZE) {
        const chunk = ids.slice(i, i + CHUNK_SIZE)
        const chunkResults = await Promise.allSettled(chunk.map(async (id) => {
          try {
            const details = await api.getDeviceCurrent(id)
            let metricsCount = 0
            if (details?.metrics) {
              // Collect for batch apply instead of individual store.updateDeviceMetric
              fallbackResults[id] = { current_values: details.metrics }
              fallbackIds.push(id)
              metricsCount = Object.values(details.metrics).filter((v) => {
                const val = (v as { value?: unknown } | null | undefined)?.value
                return val !== null && val !== undefined
              }).length
            }
            if (metricsCount > 0) fetchedDevices.add(id)
            return { id, success: metricsCount > 0, metricsCount }
          } catch { return { id, success: false, metricsCount: 0 } }
        }))
        individualResults.push(...chunkResults)
      }
      // Apply all collected results at once via direct set()
      if (fallbackIds.length > 0) {
        const store = useStore.getState()
        store._applyCurrentValuesBatch(fallbackResults, fallbackIds)
      }
      for (let i = 0; i < ids.length; i++) {
        const id = ids[i]
        const settled = individualResults[i]
        const result = settled?.status === 'fulfilled' ? settled.value : { success: false, metricsCount: 0 }
        activeFetches.delete(id)
        resolvers.get(id)?.forEach(r => r(result))
        resolvers.delete(id)
      }
    } catch (innerError) {
      logError(innerError, { operation: 'Individual device fetch fallback failed' })
      for (const id of ids) {
        activeFetches.delete(id)
        resolvers.get(id)?.forEach(r => r({ success: false, metricsCount: 0 }))
        resolvers.delete(id)
      }
    }
  }
}

export async function fetchDeviceTelemetry(deviceId: string): Promise<{ success: boolean; metricsCount: number }> {
  // ai:{agent} / transform:{id} namespaces are NOT devices — their latest
  // values live in the unified telemetry store, not device.current_values.
  // Calling the device endpoints yields "Device not found" noise.
  if (deviceId.startsWith('ai:') || deviceId.startsWith('transform:')) {
    return { success: false, metricsCount: 0 }
  }
  const existing = activeFetches.get(deviceId)
  if (existing) return existing

  const promise = new Promise<{ success: boolean; metricsCount: number }>((resolve) => {
    pendingResolvers.set(deviceId, [...(pendingResolvers.get(deviceId) ?? []), resolve])
  })

  activeFetches.set(deviceId, promise)
  pendingDeviceIds.add(deviceId)

  if (!batchScheduled) { batchScheduled = true; queueMicrotask(flushBatch) }

  return promise
}

export function hasActiveFetch(deviceId: string): boolean {
  return activeFetches.has(deviceId)
}

const activeDerivedFetches = new Set<string>()

/**
 * Fetch the latest value for a derived telemetry namespace (`ai:{id}` or `transform:{id}`)
 * and populate `deviceTelemetry[sourceKey][metricId]` with `isVirtual=true` so dashboard
 * cards bound in `mode: 'latest'` render immediately instead of showing blank/dash.
 */
export async function fetchDerivedMetricLatest(sourceKey: string, metricId: string): Promise<void> {
  if (!sourceKey || !metricId) return
  const key = `${sourceKey}:${metricId}`
  if (activeDerivedFetches.has(key)) return
  activeDerivedFetches.add(key)
  try {
    const api = (await import('@/lib/api')).api
    const nowSec = Math.floor(Date.now() / 1000)
    const response = await api.queryTelemetry(
      sourceKey,
      metricId,
      nowSec - 86400 * 30,
      nowSec + 60,
      20,
      false,
    )
    const points = Array.isArray(response?.data) ? response.data : []
    if (points.length === 0) return
    const toEpochMs = (t: number) => (t >= 1e8 && t < 1e11 ? t * 1000 : t)
    let latest = points[0]
    let latestMs = typeof latest?.timestamp === 'number' ? toEpochMs(latest.timestamp) : -Infinity
    for (const pt of points) {
      const ptMs = typeof pt?.timestamp === 'number' ? toEpochMs(pt.timestamp) : -Infinity
      if (ptMs >= latestMs) {
        latest = pt
        latestMs = ptMs
      }
    }
    if (latest && latest.value !== undefined) {
      useStore.getState().updateDeviceMetric(sourceKey, metricId, latest.value, true)
    }
  } catch (err) {
    if (!isNetworkError(err)) {
      logError(err, { operation: `fetchDerivedMetricLatest(${key})` })
    }
  } finally {
    activeDerivedFetches.delete(key)
  }
}
