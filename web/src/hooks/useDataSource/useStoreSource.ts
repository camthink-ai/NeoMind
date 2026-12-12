/**
 * useStoreSource — handles store-based data reading, store subscriptions,
 * and device WebSocket event processing for device/metric/command/device-info sources.
 */

import { useEffect, useCallback, useRef, useMemo } from 'react'
import type { DataSource } from '@/types/dashboard'
import { getUnifiedId, getUnifiedField, getUnifiedMode, getUnifiedSource, getEventDeviceId } from '@/types/dashboard'
import type { Device } from '@/types'
import type { NeoMindStore } from '@/store'
import { useStore } from '@/store'
import { useEvents } from '@/hooks/useEvents'
import { logError } from '@/lib/errors'
import {
  extractValueFromData, eventMetricMatches,
  getDataSourceLimit, findDevice,
  isImageDataSource, normalizeImageValue,
} from './helpers'
import { telemetryCache } from './fetch'
import { parseExprRefs, refParts } from '@/lib/expressionSource'
import { processTelemetryEvent, processNonTelemetryEvent, type DeviceEventData } from './eventProcessors'
import {
  getCachedDeviceMap,
  getDeviceEventValueKey,
  perfEnd,
  perfMark,
  processSingleTelemetryPoint,
  resolveNonTelemetryDataSource,
} from './storeSourceHelpers'

export interface StoreSourceState<T> {
  data: T | null
  setData: (value: T | ((prev: T | null) => T | null)) => void
  setDataRaw: (d: unknown) => void
  setLoading: (l: boolean) => void
  setError: (e: string | null) => void
  setLastUpdate: (ts: number | null) => void
  dataSourcesRef: React.MutableRefObject<DataSource[]>
  optionsRef: React.MutableRefObject<{
    enabled: boolean
    transform?: (data: unknown) => T
    fallback?: T
    preserveMultiple: boolean
  }>
  /** Source-scoped loading adapters for useReducer state machine */
  sourceAdapters?: {
    startLoading: () => void
    finishLoading: () => void
  }
}

export function useStoreSource<T = unknown>(
  dataSources: DataSource[],
  dataSourceKey: string,
  enabled: boolean,
  relevantDeviceIds: Set<string>,
  deviceInfoIds: Set<string>,
  hasTelemetrySource: boolean,
  needsWebSocket: boolean,
  state: StoreSourceState<T>,
  hasExtensionSource?: boolean
): { readDataFromStore: () => void; wsConnected: boolean } {
  const initialFetchDoneRef = useRef<Set<string>>(new Set())
  const lastValidDataRef = useRef<Record<string, unknown>>({})

  // Clean up refs when dataSourceKey changes to prevent stale data and memory growth
  const prevSourceKeyRef = useRef(dataSourceKey)
  if (prevSourceKeyRef.current !== dataSourceKey) {
    prevSourceKeyRef.current = dataSourceKey
    initialFetchDoneRef.current.clear()
    lastValidDataRef.current = {}
  }

  const prevStoreStateRef = useRef<{
    rawDevices: NeoMindStore['devices']
    deviceTelemetry: NeoMindStore['deviceTelemetry']
    map: Map<string, Device>
  } | null>(null)

  // Event processing refs
  const processedDeviceEventsRef = useRef<Set<string>>(new Set())
  const lastProcessedDeviceEventIdRef = useRef<string | null>(null)

  // Guard: skip store subscription telemetry merge when WS event effect already
  // processed the same data point (prevents double-processing of telemetry)
  const wsTelemetryProcessedAtRef = useRef(0)
  const stateRef = useRef(state)
  stateRef.current = state
  const dataSourcesLocalRef = useRef(dataSources)
  dataSourcesLocalRef.current = dataSources
  const relevantDeviceIdsRef = useRef(relevantDeviceIds)
  relevantDeviceIdsRef.current = relevantDeviceIds

  // Cache for nonTelemetrySources — avoids re-filtering on every readDataFromStore call
  const cachedNonTelRef = useRef<{ dsRef: DataSource[]; result: DataSource[] } | null>(null)
  const getNonTelemetrySources = (dsList: DataSource[]): DataSource[] => {
    if (cachedNonTelRef.current && cachedNonTelRef.current.dsRef === dsList) {
      return cachedNonTelRef.current.result
    }
    const result = dsList.filter(
      (ds) => {
        if (ds.mode === 'timeseries') return false
        if (ds.mode === 'latest' && ds.source === 'expression') return true
        if (ds.mode === 'latest' && (ds.source === 'device' || ds.source === 'ai' || ds.source === 'transform')) return true
        if (ds.mode === 'info' && ds.source === 'device') return true
        if (ds.mode === 'command' && ds.source === 'device') return true
        return false
      }
    )
    cachedNonTelRef.current = { dsRef: dsList, result }
    return result
  }

  // ============================================================================
  // readDataFromStore (device/metric/command/device-info)
  // ============================================================================

  const readDataFromStore = useCallback(() => {
    perfMark('readData')
    const currentState = stateRef.current
    const { transform: transformFn, fallback: fallbackVal } = currentState.optionsRef.current
    const currentDataSources = currentState.dataSourcesRef.current
    const storeState = useStore.getState()
    const currentDevices = storeState.devices
    const currentTelemetry = storeState.deviceTelemetry

    if (currentDataSources.length === 0) {
      if (fallbackVal !== undefined) currentState.setData(fallbackVal)
      if (currentState.sourceAdapters) currentState.sourceAdapters.finishLoading()
      else currentState.setLoading(false)
      return
    }

    const nonTelemetrySources = getNonTelemetrySources(currentDataSources)

    // When all sources are telemetry/system/extension, readDataFromStore has nothing to do.
    // Don't touch loading state — those hooks manage their own loading lifecycle.
    if (nonTelemetrySources.length === 0) return

    try {
      const results = nonTelemetrySources.map((ds) =>
        resolveNonTelemetryDataSource({
          ds,
          currentDevices,
          currentTelemetry,
          fallbackVal,
          initialFetchDone: initialFetchDoneRef.current,
          lastValidData: lastValidDataRef.current,
        })
      )

      currentState.setData((prevData) => {
        const isValidSlot = (v: unknown) => v !== undefined && v !== null && v !== '-'
        let finalData: unknown

        if (currentDataSources.length > 1) {
          const nextArr = Array.isArray(prevData)
            ? [...(prevData as unknown[])]
            : new Array(currentDataSources.length).fill(null)
          while (nextArr.length < currentDataSources.length) nextArr.push(null)

          const claimed = new Set<number>()
          nonTelemetrySources.forEach((ds, k) => {
            let slotIdx = currentDataSources.findIndex((s, idx) => s === ds && !claimed.has(idx))
            if (slotIdx === -1) {
              const dsId = getUnifiedId(ds) ?? ''
              const dsField = getUnifiedField(ds) ?? ''
              slotIdx = currentDataSources.findIndex(
                (s, idx) =>
                  !claimed.has(idx) &&
                  s.source === ds.source &&
                  (getUnifiedId(s) ?? '') === dsId &&
                  (getUnifiedField(s) ?? '') === dsField
              )
            }
            if (slotIdx !== -1) {
              claimed.add(slotIdx)
              const nextVal = results[k]
              if (isValidSlot(nextVal) || !isValidSlot(nextArr[slotIdx])) {
                nextArr[slotIdx] = nextVal
              }
            }
          })
          finalData = nextArr
        } else {
          const nextVal = results[0]
          if (!isValidSlot(nextVal) && isValidSlot(prevData)) {
            return prevData
          }
          finalData = nextVal
        }

        return transformFn ? transformFn(finalData) : (finalData as T)
      })
      currentState.setLastUpdate(Date.now())
    } catch (err) {
      const { devicesLoading } = useStore.getState()
      if (!devicesLoading) currentState.setError(err instanceof Error ? err.message : 'Unknown error')
      currentState.setData((currentState.optionsRef.current.fallback ?? 0) as T)
    } finally {
      if (currentState.sourceAdapters) currentState.sourceAdapters.finishLoading()
      else currentState.setLoading(false)
      perfEnd('readData')
    }
  }, [])

  // ============================================================================
  // Store subscription (device/metric/command/device-info real-time)
  // ============================================================================

  useEffect(() => {
    const currentState = stateRef.current
    const currentDataSources = dataSourcesLocalRef.current
    const finishStore = currentState.sourceAdapters
      ? () => currentState.sourceAdapters!.finishLoading()
      : () => currentState.setLoading(false)

    if (currentDataSources.length === 0) {
      const { fallback: fallbackVal } = currentState.optionsRef.current
      if (fallbackVal !== undefined) currentState.setData(fallbackVal)
      finishStore()
      return
    }
    if (!enabled) { finishStore(); return }

    // Subscribe to the store when any source reads live store state (device
    // latest/command/info, derived ai/transform latest, or expression latest).
    const hasDeviceModeSources = currentDataSources.some(ds => {
      const mode = getUnifiedMode(ds)
      const source = getUnifiedSource(ds)
      return (
        (source === 'device' && (mode === 'latest' || mode === 'command' || mode === 'info')) ||
        (mode === 'latest' && (source === 'ai' || source === 'transform' || source === 'expression'))
      )
    })
    if (!hasDeviceModeSources) {
      readDataFromStore()
      // readDataFromStore returns early for telemetry-only/extension-only sources
      // without touching loading state — those hooks manage their own loading lifecycle.
      // Finish the initial counter here so their own startLoading/finishLoading
      // pairs stay balanced.
      finishStore()
      return
    }

    readDataFromStore()
    const initialStore = useStore.getState()
    prevStoreStateRef.current = {
      rawDevices: initialStore.devices,
      deviceTelemetry: initialStore.deviceTelemetry,
      map: getCachedDeviceMap(initialStore.devices),
    }

    let unsubscribed = false

    const processStoreChange = (s: NeoMindStore) => {
      if (unsubscribed) return
      try {
      perfMark('storeChange')

      const prev = prevStoreStateRef.current
      if (!prev) return

      // Early exit: nothing changed at all
      if (s.devices === prev.rawDevices && s.deviceTelemetry === prev.deviceTelemetry) return

      const devicesChanged = s.devices !== prev.rawDevices
      const telemetryChanged = s.deviceTelemetry !== prev.deviceTelemetry
      const devicesLengthChanged = s.devices.length !== prev.rawDevices.length
      let currentValuesChanged = false
      const changedDeviceIds = new Set<string>()

      // Only rebuild device map when reference changes
      const currMap = devicesChanged ? getCachedDeviceMap(s.devices) : prev.map

      // Check telemetry changes (per-device diff for relevant devices only)
      if (telemetryChanged && !devicesLengthChanged) {
        for (const deviceId of relevantDeviceIds) {
          const newTel = s.deviceTelemetry[deviceId]
          const prevTel = prev.deviceTelemetry[deviceId]
          if (newTel !== prevTel) {
            currentValuesChanged = true
            changedDeviceIds.add(deviceId)
          }
        }
      }

      // Check device info changes (status, online, last_seen)
      if (!devicesLengthChanged) {
        const prevMap = prev.map
        for (const deviceId of relevantDeviceIds) {
          if (deviceInfoIds.has(deviceId)) {
            const device = currMap.get(deviceId)
            const prevDevice = prevMap.get(deviceId)
            if (device && prevDevice) {
              if (device.status !== prevDevice.status || device.online !== prevDevice.online || device.last_seen !== prevDevice.last_seen) {
                currentValuesChanged = true
                changedDeviceIds.add(deviceId)
              }
            } else if (device !== prevDevice) {
              // Device added or removed
              currentValuesChanged = true
              changedDeviceIds.add(deviceId)
            }
          }
        }
      }

      if (devicesChanged || devicesLengthChanged || currentValuesChanged) {
        let hasRelevantChange = devicesLengthChanged ||
          (devicesChanged && changedDeviceIds.size === 0)
        if (!hasRelevantChange) {
          for (const id of changedDeviceIds) {
            if (relevantDeviceIds.has(id)) { hasRelevantChange = true; break }
          }
        }
        if (!hasRelevantChange && !currentValuesChanged) {
          // Still update ref to avoid re-checking same state
          prevStoreStateRef.current = { rawDevices: s.devices, deviceTelemetry: s.deviceTelemetry, map: currMap }
          return
        }

        prevStoreStateRef.current = { rawDevices: s.devices, deviceTelemetry: s.deviceTelemetry, map: currMap }
        readDataFromStore()

        // Telemetry merge from store changes — build synthetic events for all
        // changed devices/metrics, then process in a single setData call
        const latestDataSources = currentState.dataSourcesRef.current
        // Only merge telemetry points for timeseries sources, NOT mode='latest'
        // Pre-build index map to avoid O(n) indexOf inside nested loop
        const telSourcesWithIndex: Array<{ ds: DataSource; idx: number }> = []
        for (let i = 0; i < latestDataSources.length; i++) {
          if (latestDataSources[i].mode === 'timeseries') {
            telSourcesWithIndex.push({ ds: latestDataSources[i], idx: i })
          }
        }
        if (telSourcesWithIndex.length > 0 && currentValuesChanged && changedDeviceIds.size > 0) {
          // Skip telemetry merge if WS event effect just processed telemetry data
          // (within last 100ms) to prevent double-processing the same data point
          const skipDueToWsProcessing = (Date.now() - wsTelemetryProcessedAtRef.current) < 100
          if (!skipDueToWsProcessing) {
          const { preserveMultiple: pm, transform: tf } = currentState.optionsRef.current
          const now = Math.floor(Date.now() / 1000)
          const cacheKeysToInvalidate: string[] = []

          currentState.setData((prevData) => {
            let currentData = prevData as unknown

            for (const deviceId of changedDeviceIds) {
              // Read telemetry from split map, fallback to device.current_values
              const cv = s.deviceTelemetry[deviceId] || findDevice(s.devices, deviceId)?.current_values
              if (!cv || typeof cv !== 'object') continue

              for (const { ds, idx } of telSourcesWithIndex) {
                // Only device-sourced telemetry can match changedDeviceIds
                if (ds.source !== 'device') continue
                const dsId = getUnifiedId(ds)
                if (dsId !== deviceId) continue
                const metricId = getUnifiedField(ds) || 'value'
                const latestValue = extractValueFromData(cv, metricId)
                if (latestValue === undefined) continue

                // Inline the processTelemetryEvent logic for a single point
                const imgDs = isImageDataSource(ds)
                const normalizedVal = imgDs ? normalizeImageValue(latestValue) : latestValue
                const newPoint = { timestamp: now, time: now, value: normalizedVal }
                const maxLimit = getDataSourceLimit(ds)

                // Update currentData in-place for next iteration
                const updated = processSingleTelemetryPoint(
                  currentData, newPoint, latestDataSources, idx, ds, pm, maxLimit
                )
                if (updated !== undefined) {
                  currentData = updated
                  cacheKeysToInvalidate.push(`${getUnifiedId(ds)}|${getUnifiedField(ds)}|${ds.aggregateExt ?? 'raw'}|`)
                }
              }
            }

            if (currentData === prevData) return prevData
            return (tf ? tf(currentData) : currentData) as T
          })

          // Invalidate cache outside of setData
          for (const prefix of cacheKeysToInvalidate) {
            telemetryCache.deleteWhere((_, key) => key.startsWith(prefix))
          }
          if (cacheKeysToInvalidate.length > 0) {
            currentState.setLastUpdate(Date.now())
          }
          } // end if (!skipDueToWsProcessing)
        }
      }
      perfEnd('storeChange')
      } catch (err) {
        logError(err, { operation: 'Store subscription change' })
      }
    }

    const unsubscribe = useStore.subscribe((s: NeoMindStore) => {
      processStoreChange(s)
    })

    return () => {
      unsubscribed = true
      unsubscribe()
    }
  }, [dataSourceKey, dataSources.length, enabled, relevantDeviceIds, deviceInfoIds, hasTelemetrySource, hasExtensionSource, readDataFromStore])

  // ============================================================================
  // Device WebSocket event processing
  // ============================================================================

  const { events, isConnected: wsConnected } = useEvents({
    enabled: enabled && needsWebSocket,
    category: 'device',
    onConnected: () => {
      processedDeviceEventsRef.current.clear()
      lastProcessedDeviceEventIdRef.current = null
      // Re-fetch data to fill gaps from disconnect period
      if (relevantDeviceIds.size > 0) {
        readDataFromStore()
      }
    },
  })


  const eventsRef = useRef(events)
  eventsRef.current = events

  const eventsKey = useMemo(() => {
    if (events.length === 0) return 'empty'
    const lastEvent = events[events.length - 1]
    return `events-${events.length}-${lastEvent?.id || 'unknown'}`
  }, [events])

  useEffect(() => {
    const currentEvents = eventsRef.current
    const currentRelevantIds = relevantDeviceIdsRef.current
    const currentState = stateRef.current
    const currentDataSources = currentState.dataSourcesRef.current

    if (currentDataSources.length === 0 || !enabled || currentEvents.length === 0) return
    perfMark('events')

    let startIndex = 0
    const lastProcessedId = lastProcessedDeviceEventIdRef.current
    if (lastProcessedId) {
      // Backward scan — cache-friendly, stops at first match
      let found = -1
      for (let i = currentEvents.length - 1; i >= 0; i--) {
        if (currentEvents[i].id === lastProcessedId) { found = i; break }
      }
      if (found !== -1) startIndex = found + 1
      else { startIndex = 0; const entries = Array.from(processedDeviceEventsRef.current); processedDeviceEventsRef.current = new Set(entries.slice(-50)) }
    }
    if (startIndex > currentEvents.length) { startIndex = 0; processedDeviceEventsRef.current.clear() }

    const newEvents = currentEvents.slice(startIndex)
    if (newEvents.length === 0) return

    const hasTelemetrySrc = hasTelemetrySource

    // Build deviceId → telemetry sources map for O(1) lookup per event.
    // Use getEventDeviceId so transform/ai sources are keyed by their
    // WS event namespace ("transform:{id}"), matching backend event device_id.
    const telemetryByDevice = new Map<string, DataSource[]>()
    if (hasTelemetrySrc) {
      for (const ds of currentDataSources) {
        if (ds.mode !== 'timeseries') continue
        const dsId = getEventDeviceId(ds)
        if (!dsId) continue
        const existing = telemetryByDevice.get(dsId)
        if (existing) existing.push(ds)
        else telemetryByDevice.set(dsId, [ds])
      }
    }

    let lastProcessedIdInBatch: string | null = null

    for (const latestEvent of newEvents) {
      const rawData = latestEvent.data ?? latestEvent
      const eventData = (rawData && typeof rawData === 'object' ? rawData : {}) as DeviceEventData
      const eventType = latestEvent.type

      const hasDeviceId = 'device_id' in eventData
      const rawDeviceId = hasDeviceId ? String(eventData.device_id ?? '') : ''
      const normalizedDeviceId = rawDeviceId.startsWith('device:') ? rawDeviceId.slice(7) : rawDeviceId
      const normalizedEventData: DeviceEventData =
        hasDeviceId && normalizedDeviceId !== rawDeviceId
          ? { ...eventData, device_id: normalizedDeviceId }
          : eventData
      if (hasDeviceId && currentRelevantIds.size > 0) {
        if (!currentRelevantIds.has(normalizedDeviceId) && !currentRelevantIds.has(rawDeviceId)) continue
      }

      // Deterministic event ID: use event content hash to avoid duplicates
      // even when event.id is missing
      const valueKey = hasDeviceId ? getDeviceEventValueKey(eventData.value) : ''
      const uniqueEventId = latestEvent.id || `${eventType}_${eventData.device_id || ''}_${eventData.metric || ''}_${eventData.timestamp || ''}_${valueKey}`
      if (processedDeviceEventsRef.current.has(uniqueEventId)) continue
      processedDeviceEventsRef.current.add(uniqueEventId)
      lastProcessedIdInBatch = uniqueEventId

      if (processedDeviceEventsRef.current.size > 100) {
        const entries = Array.from(processedDeviceEventsRef.current)
        processedDeviceEventsRef.current = new Set(entries.slice(-50))
      }

      const normalizedEventType = eventType?.toLowerCase().replace('.', '')
      const isDeviceMetricEvent = normalizedEventType?.includes('devicemetric') ||
                                   normalizedEventType?.includes('metric') || eventType === 'DeviceMetric'
      const eventMetric = typeof eventData.metric === 'string' ? eventData.metric : ''

      let shouldUpdate = false

      // Update store metrics for both physical device metrics and virtual/derived
      // metrics (`is_virtual: true`, `ai:{id}`, `transform:{id}`), forwarding
      // `isVirtualMetric` so virtual writes never mark offline devices live.
      const isVirtualMetric = eventData.is_virtual === true
      if (isDeviceMetricEvent && hasDeviceId) {
        const targetStoreId =
          rawDeviceId.startsWith('ai:') || rawDeviceId.startsWith('transform:')
            ? rawDeviceId
            : normalizedDeviceId
        const store = useStore.getState()
        if ('metric' in eventData && 'value' in eventData && eventData.metric) {
          store.updateDeviceMetric(targetStoreId, eventData.metric, eventData.value, isVirtualMetric)
        }
        for (const [key, value] of Object.entries(eventData)) {
          if (key !== 'device_id' && key !== 'timestamp' && key !== 'type' && key !== 'id' && key !== 'metric' && key !== 'value' && key !== 'is_virtual') {
            store.updateDeviceMetric(targetStoreId, key, value, isVirtualMetric)
          }
        }
        shouldUpdate = true
      }

      // Check if event matches data sources.
      // Use getEventDeviceId for matching so transform/ai sources match
      // events published with "transform:{id}" / "ai:{id}" device_id.
      for (const ds of currentDataSources) {
        const dsEventId = getEventDeviceId(ds)
        const dsField = getUnifiedField(ds) ?? 'value'
        const dsMode = getUnifiedMode(ds)
        const dsSource = getUnifiedSource(ds)
        const matchesDevice =
          normalizedDeviceId === dsEventId || rawDeviceId === dsEventId

        // Mode-based matching
        if (dsMode === 'latest' && (dsSource === 'device' || dsSource === 'ai' || dsSource === 'transform') && hasDeviceId && matchesDevice && isDeviceMetricEvent) { shouldUpdate = true; break }
        else if (dsMode === 'latest' && dsSource === 'expression' && hasDeviceId && isDeviceMetricEvent &&
          parseExprRefs(ds.expr ?? '').some((r) => {
            const p = refParts(r)
            return p !== null && (p.id === normalizedDeviceId || p.id === rawDeviceId)
          })) { shouldUpdate = true; break }
        else if (dsMode === 'command' && dsSource === 'device' && hasDeviceId && matchesDevice && (isDeviceMetricEvent || (eventType as string) === 'device.command_result')) { shouldUpdate = true; break }
        else if (dsMode === 'timeseries' && hasDeviceId && matchesDevice && isDeviceMetricEvent && (!eventMetric || eventMetricMatches(eventMetric, dsField))) { shouldUpdate = true; break }
        else if (dsMode === 'info' && dsSource === 'device' && hasDeviceId && matchesDevice && (isDeviceMetricEvent || eventType === 'DeviceOnline' || eventType === 'DeviceOffline')) { shouldUpdate = true; break }
      }

      // Telemetry merge (optimized path) — only for timeseries mode
      let telemetryAlreadyProcessed = false

      if (hasTelemetrySrc && isDeviceMetricEvent && hasDeviceId) {
        const deviceTelSources =
          telemetryByDevice.get(normalizedDeviceId) ?? telemetryByDevice.get(rawDeviceId)
        const matchingSources = deviceTelSources
          ? deviceTelSources.filter((ds) => {
              if (!eventMetric) return true
              const metricId = getUnifiedField(ds) || 'value'
              return eventMetric === metricId || eventMetricMatches(eventMetric, metricId)
            })
          : []

        if (matchingSources.length > 0) {
          telemetryAlreadyProcessed = true
          // Mark that WS just processed telemetry — store subscription will skip
          // its telemetry merge for a brief window to avoid double-processing
          wsTelemetryProcessedAtRef.current = Date.now()
          const { preserveMultiple: pm, transform: tf } = currentState.optionsRef.current
          processTelemetryEvent(normalizedEventData, eventMetric, normalizedDeviceId, currentDataSources, pm, tf, (updater) => currentState.setData((prev) => updater(prev) as T), currentState.setLastUpdate)

          // Mark cache entries as stale — include aggregate in prefix to avoid
          // deleting entries for other components with different aggregation
          matchingSources.forEach((ds) => {
            const keyPrefix = `${getEventDeviceId(ds)}|${getUnifiedField(ds)}|`
            telemetryCache.deleteWhere((_, key) => key.startsWith(keyPrefix))
          })
        }
      }

      // Non-telemetry event processing
      if (shouldUpdate && !telemetryAlreadyProcessed) {
        const { preserveMultiple: pm, transform: tf, fallback: fb } = currentState.optionsRef.current
        processNonTelemetryEvent(normalizedEventData, eventType, isDeviceMetricEvent, eventMetric, hasDeviceId, currentDataSources, pm, tf, fb, (updater) => currentState.setData((prev) => updater(prev) as T), currentState.setLastUpdate)
      }
    }

    if (lastProcessedIdInBatch) lastProcessedDeviceEventIdRef.current = lastProcessedIdInBatch
    perfEnd('events')
  }, [enabled, dataSourceKey, eventsKey, hasTelemetrySource])

  // Expose readDataFromStore for useTelemetrySource and wsConnected for polling fallback
  return { readDataFromStore, wsConnected }
}
