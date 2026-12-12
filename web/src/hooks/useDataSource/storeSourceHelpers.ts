/**
 * Pure helpers extracted from useStoreSource.ts to keep files focused and concise.
 */

import type { DataSource } from '@/types/dashboard'
import { getUnifiedId, getUnifiedField, getEventDeviceId } from '@/types/dashboard'
import type { Device } from '@/types'
import {
  extractValueFromData,
  safeExtractValue,
  findDevice,
  buildDeviceMap,
  resolveDeviceInfoValue,
  insertAndMaintain,
  isImageDataSource,
} from './helpers'
import { fetchDeviceTelemetry, fetchDerivedMetricLatest, fetchedDevices, hasActiveFetch } from './fetch'
import { parseExprRefs, refParts, evalExpression } from '@/lib/expressionSource'
import { getTs } from './eventProcessors'

const PERF_THRESHOLD = 100
let perfDebugEnabled = false
if (typeof localStorage !== 'undefined') {
  try { perfDebugEnabled = localStorage.getItem('DEBUG_SCROLL') === 'true' } catch { /* SSR */ }
}

export function perfMark(label: string) {
  if (!perfDebugEnabled) return
  performance.mark(`uds:${label}`)
}

export function perfEnd(label: string) {
  if (!perfDebugEnabled) return
  try {
    performance.measure(`uds:${label}`, `uds:${label}`)
    const entries = performance.getEntriesByName(`uds:${label}`, 'measure')
    const last = entries[entries.length - 1]
    if (last && last.duration > PERF_THRESHOLD) {
      console.warn(`[perf] useDataSource ${label}: ${Math.round(last.duration)}ms`)
    }
  } catch { /* ignore */ }
}

/**
 * Process a single telemetry point into currentData.
 * Returns updated data or undefined if no change was needed.
 */
export function processSingleTelemetryPoint(
  currentData: unknown,
  newPoint: { timestamp: number; time: number; value: unknown },
  dataSources: DataSource[],
  dsIndex: number,
  ds: DataSource,
  preserveMultiple: boolean,
  maxLimit: number
): unknown | undefined {
  const isImg = isImageDataSource(ds)

  let currentArray: unknown[] = []
  if (Array.isArray(currentData)) {
    if (preserveMultiple && dataSources.length > 1) {
      if (dsIndex >= 0 && Array.isArray((currentData as unknown[])[dsIndex])) {
        currentArray = (currentData as unknown[])[dsIndex] as unknown[]
      }
    } else if (dataSources.length === 1 || !preserveMultiple) {
      currentArray = currentData as unknown[]
    }
  }

  const updated = insertAndMaintain(currentArray, newPoint, getTs, maxLimit, isImg)

  if (preserveMultiple && dataSources.length > 1) {
    // Guard: currentData may be null/undefined on first invocation
    const existing = Array.isArray(currentData) ? currentData as unknown[] : []
    return existing.length > 0
      ? existing.map((item, i) => i === dsIndex ? updated : item)
      : dataSources.map((_, i) => i === dsIndex ? updated : [])
  }
  return updated
}

// ============================================================================
// Global device map cache — shared across all useStoreSource instances
// ============================================================================

let cachedDeviceMapResult: { devicesRef: unknown; map: Map<string, Device> } | null = null

export function getCachedDeviceMap(devices: Device[]): Map<string, Device> {
  if (cachedDeviceMapResult && cachedDeviceMapResult.devicesRef === devices) {
    return cachedDeviceMapResult.map
  }
  const map = buildDeviceMap(devices)
  cachedDeviceMapResult = { devicesRef: devices, map }
  return map
}

export function resolveNonTelemetryDataSource(params: {
  ds: DataSource
  currentDevices: Device[]
  currentTelemetry: Record<string, Record<string, unknown>>
  fallbackVal: unknown
  initialFetchDone: Set<string>
  lastValidData: Record<string, unknown>
}): unknown {
  const { ds, currentDevices, currentTelemetry, fallbackVal, initialFetchDone, lastValidData } = params
  const mode = ds.mode
  const source = ds.source

  if (mode === 'latest' && source === 'expression') {
    const expr = ds.expr ?? ''
    if (!expr) return fallbackVal ?? null
    const values: Record<string, number> = {}
    for (const ref of parseExprRefs(expr)) {
      const parts = refParts(ref)
      if (!parts) continue
      const cv = currentTelemetry[parts.id]
      const raw = cv && typeof cv === 'object' ? extractValueFromData(cv, parts.field) : undefined
      const num = typeof raw === 'number' ? raw : Number(raw)
      if (Number.isFinite(num)) values[ref] = num
    }
    const evaluated = evalExpression(expr, values)
    const cacheKey = `expr:${expr}`
    if (evaluated.value !== null) {
      lastValidData[cacheKey] = evaluated.value
      return evaluated.value
    }
    return lastValidData[cacheKey] ?? '-'
  }

  if (mode === 'latest' && source === 'device') {
    const deviceId = getUnifiedId(ds)
    if (!deviceId) return fallbackVal ?? null
    const property = getUnifiedField(ds) as string | undefined
    const device = findDevice(currentDevices, deviceId)
    const cv = currentTelemetry[deviceId] || device?.current_values

    if (!property) {
      return device ?? null
    }
    const cacheKey = `${deviceId}:${property}`
    let result: unknown
    if (cv && typeof cv === 'object' && Object.keys(cv).length > 0) {
      const extracted = extractValueFromData(cv, property)
      if (extracted !== undefined) {
        result = extracted
        lastValidData[cacheKey] = extracted
      } else {
        let foundNested = false
        for (const nestedKey of ['values', 'metrics', 'data']) {
          if (cv[nestedKey] && typeof cv[nestedKey] === 'object') {
            const nestedValue = extractValueFromData(cv[nestedKey] as Record<string, unknown>, property)
            if (nestedValue !== undefined) {
              result = nestedValue
              foundNested = true
              lastValidData[cacheKey] = nestedValue
              break
            }
          }
        }
        if (!foundNested) result = lastValidData[cacheKey] ?? '-'
      }
    } else if (device) {
      if (!initialFetchDone.has(deviceId) && !fetchedDevices.has(deviceId) && !hasActiveFetch(deviceId)) {
        initialFetchDone.add(deviceId)
        fetchDeviceTelemetry(deviceId).catch(() => {})
      }
      result = lastValidData[cacheKey] ?? '-'
    } else {
      if (!initialFetchDone.has(deviceId) && !hasActiveFetch(deviceId)) {
        initialFetchDone.add(deviceId)
        import('@/lib/api').then(({ api }) => {
          api.getDevices().then(() => fetchDeviceTelemetry(deviceId)).catch(() => {})
        })
      }
      result = lastValidData[cacheKey] ?? '-'
    }
    return safeExtractValue(result, '-')
  }

  if (mode === 'latest' && (source === 'ai' || source === 'transform')) {
    const sourceKey = getEventDeviceId(ds)
    const property = getUnifiedField(ds) as string | undefined
    if (!sourceKey || !property) return fallbackVal ?? '-'
    const cacheKey = `${sourceKey}:${property}`
    const cv = currentTelemetry[sourceKey]
    const extracted = cv && typeof cv === 'object' ? extractValueFromData(cv, property) : undefined
    let result: unknown
    if (extracted !== undefined) {
      lastValidData[cacheKey] = extracted
      result = extracted
    } else {
      if (!initialFetchDone.has(cacheKey)) {
        initialFetchDone.add(cacheKey)
        fetchDerivedMetricLatest(sourceKey, property).catch(() => {})
      }
      result = lastValidData[cacheKey] ?? '-'
    }
    return safeExtractValue(result, '-')
  }

  if (mode === 'command' && source === 'device') {
    const deviceId = getUnifiedId(ds)
    if (!deviceId) return fallbackVal ?? false
    const property = getUnifiedField(ds) || 'state'
    const device = findDevice(currentDevices, deviceId)
    const cv = currentTelemetry[deviceId] || device?.current_values
    const result = cv && typeof cv === 'object' ? (extractValueFromData(cv, property) ?? false) : false
    return safeExtractValue(result, false)
  }

  if (mode === 'info' && source === 'device') {
    const deviceId = getUnifiedId(ds)
    if (!deviceId) return fallbackVal ?? '-'
    const infoProperty = getUnifiedField(ds) || 'name'
    const device = findDevice(currentDevices, deviceId)
    const result = resolveDeviceInfoValue(device, infoProperty, fallbackVal)
    const safeFallback =
      typeof fallbackVal === 'string' || typeof fallbackVal === 'number' || typeof fallbackVal === 'boolean'
        ? fallbackVal
        : '-'
    return safeExtractValue(result, safeFallback)
  }

  return fallbackVal ?? null
}

export function getDeviceEventValueKey(value: unknown): string {
  if (typeof value === 'object' && value !== null) {
    const objType = (value as { type?: unknown }).type
    const typeLabel = typeof objType === 'string' || typeof objType === 'number' ? String(objType) : ''
    return `obj:${typeLabel}:${String(value).slice(0, 80)}`
  }
  return String(value ?? '')
}
