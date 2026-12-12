/**
 * Device Telemetry & Realtime Actions
 *
 * Extracted from deviceSlice.ts to keep files focused and concise.
 */

import type { StoreApi } from 'zustand'
import type { Device } from '@/types'
import type { DeviceSlice } from './deviceSlice'
import { api } from '@/lib/api'
import { logError } from '@/lib/errors'
import { BatchUpdater } from '@/lib/throttle'
import { fetchCache } from '@/lib/utils/async'
import { findDevice } from '@/lib/deviceUtils'

type DeviceSliceSet = StoreApi<DeviceSlice>['setState']
type TouchDeviceActivityFn = ((deviceId: string) => void) & { _reset?: () => void }

// Module-level helper for setting nested properties immutably
const setNestedProperty = (obj: Record<string, unknown>, path: string, value: unknown): Record<string, unknown> => {
  const parts = path.split('.')

  // Create a completely new object tree with new references at every level
  const result = { ...obj }
  let current = result

  for (let i = 0; i < parts.length - 1; i++) {
    const part = parts[i]
    // Get the nested object (or create new one)
    const nestedObj = typeof current[part] === 'object' && current[part] !== null
      ? { ...(current[part] as Record<string, unknown>) }
      : {}
    current[part] = nestedObj
    current = nestedObj
  }

  current[parts[parts.length - 1]] = value
  return result
}

// Helper to get a nested value by dot-separated path
const getNestedValue = (obj: Record<string, unknown>, path: string): unknown => {
  const parts = path.split('.')
  let current: unknown = obj
  for (const part of parts) {
    if (current === null || current === undefined || typeof current !== 'object') return undefined
    current = (current as Record<string, unknown>)[part]
  }
  return current
}

// Module-level helper to build nested object from flat dot-separated key paths.
// Skips entries with null/undefined values.
export const buildNestedValues = (metrics: Record<string, unknown>): Record<string, unknown> => {
  const result: Record<string, unknown> = {}
  for (const [key, raw] of Object.entries(metrics)) {
    // For { value, timestamp } envelope objects, extract the actual value
    const value = raw !== null && typeof raw === 'object' && 'value' in (raw as Record<string, unknown>)
      ? (raw as { value: unknown }).value
      : raw
    if (value === null || value === undefined) continue
    const parts = key.split('.')
    let current = result
    for (let i = 0; i < parts.length - 1; i++) {
      if (!(parts[i] in current) || typeof current[parts[i]] !== 'object' || current[parts[i]] === null) {
        current[parts[i]] = {}
      }
      current = current[parts[i]] as Record<string, unknown>
    }
    current[parts[parts.length - 1]] = value
  }
  return result
}

// Shallow equality check for current_values — avoids expensive JSON.stringify
const shallowEqualValues = (a: Record<string, unknown>, b: Record<string, unknown>): boolean => {
  const keysA = Object.keys(a)
  const keysB = Object.keys(b)
  if (keysA.length !== keysB.length) return false
  for (const key of keysA) {
    if (a[key] !== b[key]) return false
  }
  return true
}

// Module-level batch updater for device metric updates
let metricBatchUpdater: BatchUpdater<{ deviceId: string; property: string; value: unknown; isVirtual?: boolean }> | null = null

export function createDeviceTelemetryActions(
  set: DeviceSliceSet,
): Pick<
  DeviceSlice,
  | 'fetchDevicesCurrentBatch'
  | 'touchDeviceActivity'
  | 'updateDeviceStatus'
  | 'updateDeviceTransportStatus'
  | 'updateDeviceMetric'
  | '_applyCurrentValuesBatch'
> {
  return {
    // Batch fetch current values for multiple devices
    // Optimized for dashboard - fetches all device current_values in one API call
    // Note: Silently skip if backend doesn't support this endpoint (405 error)
    fetchDevicesCurrentBatch: async (deviceIds, signal) => {
      if (!deviceIds || deviceIds.length === 0) {
        return
      }

      try {
        const data = await api.getDevicesCurrentBatch(deviceIds, signal)

        // Check if request was aborted before updating state
        if (signal?.aborted) return

        // Update devices array with fetched current_values
        const deviceDataMap = data.devices || {}

        const _t0 = performance.now()
        set((state) => {
          let changed = false
          const telemetryPatch: Record<string, Record<string, unknown>> = {}

          // Track which device IDs from the batch already exist in store
          const existingIds = new Set<string>()

          for (const device of state.devices) {
            const id = device.id || device.device_id
            existingIds.add(id)
            const deviceData = deviceDataMap[id]
            if (!deviceData) continue

            const newValues = buildNestedValues(deviceData.current_values)

            // Check if telemetry actually changed (compare against deviceTelemetry first, then current_values)
            const existing = state.deviceTelemetry[id] || device.current_values || {}
            if (existing && shallowEqualValues(existing, newValues)) continue

            changed = true
            // Preserve virtual metrics (from transforms) when replacing telemetry
            const virtualData = (state.deviceTelemetry[id] as Record<string, unknown> | undefined)?.virtual
            telemetryPatch[id] = virtualData ? { ...newValues, virtual: virtualData } : newValues
          }

          // For devices not yet in store, add placeholder entries with current_values
          // so that readDataFromStore can find them synchronously on first mount
          const newDevices: Device[] = []
          for (const [id, deviceData] of Object.entries(deviceDataMap)) {
            if (existingIds.has(id)) continue
            if (!deviceData?.current_values) continue
            const newValues = buildNestedValues(deviceData.current_values)
            if (Object.keys(newValues).length === 0) continue
            changed = true
            telemetryPatch[id] = newValues
            newDevices.push({
              id,
              device_id: id,
              name: id,
              status: 'unknown',
              online: false,
              current_values: newValues,
            } as Device)
          }

          if (!changed) return state

          return {
            deviceTelemetry: { ...state.deviceTelemetry, ...telemetryPatch },
            devices: newDevices.length > 0 ? [...state.devices, ...newDevices] : state.devices,
          }
        })
        const _dt = performance.now() - _t0
        if (_dt > 100) console.warn(`[perf] fetchDevicesCurrentBatch set(): ${Math.round(_dt)}ms`)

        // Invalidate fetch cache so callers can retry if needed
        fetchCache.invalidate('devicesCurrentBatch')
      } catch (error) {
        const errorMessage = (error as Error).message
        // Silently ignore expected errors
        if (errorMessage.includes('405') || errorMessage.includes('Method Not Allowed')) return
        if (errorMessage.includes('aborted') || (error as Error).name === 'AbortError') return
        logError(error, { operation: 'Fetch devices current batch' })
        fetchCache.invalidate('devicesCurrentBatch')
      }
    },

    // Throttle map: deviceId → epoch-ms of last touchDeviceActivity write.
    touchDeviceActivity: (() => {
      const lastTouch = new Map<string, number>()
      const THROTTLE_MS = 5000

      const fn: TouchDeviceActivityFn = (deviceId: string) => {
        const now = Date.now()
        const last = lastTouch.get(deviceId) ?? 0
        if (now - last < THROTTLE_MS) return
        lastTouch.set(deviceId, now)

        const isoNow = new Date(now).toISOString()
        set((state) => ({
          devices: state.devices.map((device) =>
            device.id === deviceId || device.device_id === deviceId
              ? {
                  ...device,
                  last_seen: isoNow,
                  // Mark as online — we just received data from it
                  online: true,
                  status: device.status === 'offline' || device.status === 'disconnected'
                    ? 'online'
                    : device.status,
                }
              : device
          ),
        }))
        set((state) => ({
          selectedDevice:
            state.selectedDevice?.id === deviceId ||
            state.selectedDevice?.device_id === deviceId
              ? {
                  ...state.selectedDevice,
                  last_seen: isoNow,
                  online: true,
                  status: state.selectedDevice.status === 'offline' || state.selectedDevice.status === 'disconnected'
                    ? 'online'
                    : state.selectedDevice.status,
                }
              : state.selectedDevice,
        }))
      }

      // Expose the throttle map for testing / reset
      fn._reset = () => lastTouch.clear()
      return fn
    })(),

    // Update device status from real-time events
    updateDeviceStatus: (deviceId: string, status: 'online' | 'offline') => {
      const now = new Date().toISOString()
      set((state) => ({
        devices: state.devices.map((device) =>
          device.id === deviceId || device.device_id === deviceId
            ? { ...device, status, online: status === 'online', last_seen: now }
            : device
        ),
      }))
      // Also update selectedDevice if it matches
      set((state) => ({
        selectedDevice:
          state.selectedDevice?.id === deviceId ||
          state.selectedDevice?.device_id === deviceId
            ? { ...state.selectedDevice, status, online: status === 'online', last_seen: now }
            : state.selectedDevice,
      }))
    },

    // Update transport connection state from DeviceTransportOnline/Offline events
    updateDeviceTransportStatus: (deviceId: string, connected: boolean) => {
      const now = Math.floor(Date.now() / 1000)
      set((state) => ({
        devices: state.devices.map((device) =>
          device.id === deviceId || device.device_id === deviceId
            ? { ...device, transport_connected: connected, transport_changed_at: now }
            : device
        ),
      }))
      set((state) => ({
        selectedDevice:
          state.selectedDevice?.id === deviceId ||
          state.selectedDevice?.device_id === deviceId
            ? { ...state.selectedDevice, transport_connected: connected, transport_changed_at: now }
            : state.selectedDevice,
      }))
    },

    // Update device metric from real-time events
    // Supports nested property paths like "values.battery" or "temperature"
    // If device doesn't exist in store, silently skip (will be added by fetchDevices)
    // Batches multiple metric updates within a single RAF tick for performance
    updateDeviceMetric: (deviceId: string, property: string, value: unknown, isVirtual?: boolean) => {
      if (!metricBatchUpdater) {
        metricBatchUpdater = new BatchUpdater((updates) => {
          set((state) => {
            // Group updates by device and track whether any non-virtual physical update arrived.
            const deviceUpdates = new Map<string, Map<string, unknown>>()
            const nonVirtualIds = new Set<string>()
            for (const [, update] of updates) {
              if (!deviceUpdates.has(update.deviceId)) {
                deviceUpdates.set(update.deviceId, new Map())
              }
              deviceUpdates.get(update.deviceId)!.set(update.property, update.value)
              if (!update.isVirtual) {
                nonVirtualIds.add(update.deviceId)
              }
            }

            // Write telemetry to deviceTelemetry map (does NOT touch devices array)
            const telemetryPatch: Record<string, Record<string, unknown>> = {}
            const statusChangeIds = new Set<string>()

            const now = new Date().toISOString()
            for (const [devId, props] of deviceUpdates) {
              // Skip devices that no longer exist (deleted between push and flush).
              // Derived namespaces (ai:{agent} / transform:{id}) are exempt: they
              // are not registered devices, but their events ARE the realtime
              // feed for bindings on those sources.
              const isDerivedNamespace = devId.startsWith('ai:') || devId.startsWith('transform:')
              const device = findDevice(state.devices, devId)
              if (!isDerivedNamespace && !device && !state.deviceTelemetry[devId]) continue

              const existing = state.deviceTelemetry[devId] || {}
              let merged = { ...existing }
              let telemetryChanged = false
              for (const [prop, val] of props) {
                const oldVal =
                  prop in merged
                    ? merged[prop]
                    : prop.includes('.')
                      ? getNestedValue(merged, prop)
                      : merged[prop]
                if (oldVal === val) continue
                merged = setNestedProperty(merged, prop, val)
                // Keep pre-existing flat dotted keys (e.g. "virtual.ocr.carrier") in sync
                // so direct flat-key lookups never read stale values.
                if (prop.includes('.') && prop in merged) {
                  merged[prop] = val
                }
                telemetryChanged = true
              }
              if (telemetryChanged) {
                telemetryPatch[devId] = merged
                // Detect status transition (offline→online) only for non-virtual physical telemetry
                if (nonVirtualIds.has(devId) && device && device.status !== 'online') {
                  statusChangeIds.add(devId)
                }
              }
            }

            if (Object.keys(telemetryPatch).length === 0) return state

            // Only update devices array for status changes (offline→online)
            let updatedDevices = state.devices
            if (statusChangeIds.size > 0) {
              updatedDevices = state.devices.map((device) => {
                const id = device.id || device.device_id
                if (!statusChangeIds.has(id)) return device
                return { ...device, last_seen: now, status: 'online', online: true }
              })
            }

            // Update selectedDevice if affected; virtual writes never mark offline devices live
            let updatedSelectedDevice = state.selectedDevice
            const selKey = state.selectedDevice?.id || state.selectedDevice?.device_id
            if (selKey) {
              const selTelemetry = telemetryPatch[selKey]
              if (selTelemetry && state.selectedDevice) {
                const isPhysicalUpdate = nonVirtualIds.has(selKey)
                updatedSelectedDevice = {
                  ...state.selectedDevice,
                  current_values: selTelemetry,
                  ...(isPhysicalUpdate
                    ? {
                        last_seen: now,
                        ...(state.selectedDevice.status !== 'online' ? { status: 'online', online: true } : {}),
                      }
                    : {}),
                }
              }
            }

            return {
              deviceTelemetry: { ...state.deviceTelemetry, ...telemetryPatch },
              devices: updatedDevices,
              selectedDevice: updatedSelectedDevice,
            }
          })
        })
      }
      metricBatchUpdater.push(`${deviceId}:${property}`, { deviceId, property, value, isVirtual })
    },

    // Apply current_values batch from fetchDeviceTelemetry directly via set(),
    // bypassing BatchUpdater RAF so store subscribers are notified immediately.
    _applyCurrentValuesBatch: (results, _deviceIds) => {
      set((state) => {
        let changed = false
        const telemetryPatch: Record<string, Record<string, unknown>> = {}

        // Build telemetry patch for devices that exist in store
        const existingIds = new Set<string>()
        for (const device of state.devices) {
          const id = device.id || device.device_id
          existingIds.add(id)
          const entry = results[id] as { current_values?: Record<string, unknown> } | undefined
          if (!entry?.current_values) continue
          const newValues = buildNestedValues(entry.current_values)
          if (!newValues || Object.keys(newValues).length === 0) continue
          changed = true
          // Preserve virtual metrics (from transforms) when replacing telemetry
          const existingTelemetry = state.deviceTelemetry[id] as Record<string, unknown> | undefined
          const virtualData = existingTelemetry?.virtual
          telemetryPatch[id] = virtualData ? { ...newValues, virtual: virtualData } : newValues
        }

        // Add placeholder entries for devices not yet in store
        const newDevices: Device[] = []
        for (const [id, entry] of Object.entries(results)) {
          if (existingIds.has(id)) continue
          const cv = (entry as { current_values?: Record<string, unknown> })?.current_values
          if (!cv) continue
          const newValues = buildNestedValues(cv)
          if (Object.keys(newValues).length === 0) continue
          changed = true
          telemetryPatch[id] = newValues
          newDevices.push({ id, device_id: id, name: id, status: 'unknown', online: false, current_values: newValues } as Device)
        }

        if (!changed) return state

        // Update selectedDevice if its telemetry is in the patch
        let updatedSelectedDevice = state.selectedDevice
        const selKey = state.selectedDevice?.id || state.selectedDevice?.device_id
        if (selKey && telemetryPatch[selKey]) {
          updatedSelectedDevice = { ...state.selectedDevice!, current_values: telemetryPatch[selKey] }
        }

        return {
          deviceTelemetry: { ...state.deviceTelemetry, ...telemetryPatch },
          devices: newDevices.length > 0 ? [...state.devices, ...newDevices] : state.devices,
          selectedDevice: updatedSelectedDevice,
        }
      })
    },
  }
}
