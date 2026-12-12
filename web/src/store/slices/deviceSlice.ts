/**
 * Device Slice
 *
 * Handles device state, device types, and telemetry.
 */

import type { StateCreator } from 'zustand'
import type {
  DeviceState,
  TelemetryState,
} from '../types'
import type {
  Device,
  DeviceType,
  AddDeviceRequest,
} from '@/types'
import { api, getApiErrorStatus } from '@/lib/api'
import { logError } from '@/lib/errors'
import { fetchCache } from '@/lib/utils/async'
import {
  buildNestedValues,
  createDeviceTelemetryActions,
} from './deviceTelemetryActions'

/** Status fragment shared by the device detail/list DTOs and event
 * payloads. The backend always includes these fields on device responses;
 * typed once here so consumers stop re-asserting each field via `as any`. */
interface DeviceStatusFragment {
  online?: boolean
  status?: string
  last_seen?: string
  transport_connected?: boolean
  transport_changed_at?: number
}

export interface DeviceSlice extends DeviceState, TelemetryState {
  // Actions
  setSelectedDevice: (device: Device | null) => void
  setSelectedDeviceId: (id: string | null) => void
  setAddDeviceDialogOpen: (open: boolean) => void
  setAddDeviceTypeDialogOpen: (open: boolean) => void
  setDeviceDetailsDialogOpen: (open: boolean) => void

  fetchDevices: () => Promise<void>
  fetchDeviceTypes: () => Promise<void>
  addDevice: (request: AddDeviceRequest) => Promise<boolean>
  updateDevice: (id: string, request: Partial<AddDeviceRequest>) => Promise<boolean>
  deleteDevice: (id: string) => Promise<boolean>
  /**
   * Returns a truthy delivery result when the backend accepted the send,
   * or `false` on failure. Callers must not treat truthy as device ACK —
   * inspect `delivery` / use `deriveCommandDeliveryLadder`.
   */
  sendCommand: (
    deviceId: string,
    command: string,
    params?: Record<string, unknown>,
  ) => Promise<import('@/lib/commandDeliveryLadder').SendCommandDeliveryResult | false>

  addDeviceType: (definition: DeviceType) => Promise<boolean>
  deleteDeviceType: (id: string) => Promise<boolean>
  validateDeviceType: (definition: DeviceType) => Promise<{ valid: boolean; errors?: string[]; warnings?: string[]; message: string }>
  generateMDL: (req: { device_name: string; description?: string; uplink_example: string; downlink_example?: string }) => Promise<DeviceType>

  clearDeviceDetails: () => void
  fetchDeviceDetails: (id: string) => Promise<Device | null>
  fetchDeviceTypeDetails: (deviceType: string) => Promise<DeviceType | null>

  fetchTelemetryData: (deviceId: string, metric?: string, start?: number, end?: number, limit?: number, offset?: number, cursor?: number | null) => Promise<void>
  fetchTelemetrySummary: (deviceId: string, hours?: number) => Promise<void>
  fetchDeviceCurrentState: (deviceId: string) => Promise<void>  // New: unified device + metrics
  fetchDevicesCurrentBatch: (deviceIds: string[], signal?: AbortSignal) => Promise<void>  // Batch fetch for dashboard
  fetchCommandHistory: (deviceId: string, limit?: number) => Promise<void>

  // Update device metric from real-time events
  updateDeviceStatus: (deviceId: string, status: 'online' | 'offline') => void
  // Lightweight "device is alive" ping from DeviceMetric events — updates
  // last_seen + online=true. Throttled per-device to at most once / 5s to
  // avoid excessive re-renders on high-frequency telemetry streams.
  touchDeviceActivity: (deviceId: string) => void
  // Update transport connection state from real-time events (MQTT session)
  updateDeviceTransportStatus: (deviceId: string, connected: boolean) => void
  // Update device metric from real-time events (`isVirtual=true` preserves device offline/last_seen)
  updateDeviceMetric: (deviceId: string, property: string, value: unknown, isVirtual?: boolean) => void
  // Apply current_values batch directly (bypasses BatchUpdater RAF for instant store notification)
  _applyCurrentValuesBatch: (results: Record<string, unknown>, deviceIds: string[]) => void
}

type DeviceTypeWithCreatedAt = DeviceType & { created_at?: string | number }

export const createDeviceSlice: StateCreator<
  DeviceSlice,
  [],
  [],
  DeviceSlice
> = (set, get) => ({
  // Initial state
  devices: [],
  deviceTelemetry: {},
  deviceTypes: [],
  selectedDevice: null,
  selectedDeviceId: null,
  deviceDetails: null,
  deviceTypeDetails: null,
  devicesLoading: false,
  deviceTypesLoading: false,
  addDeviceDialogOpen: false,
  addDeviceTypeDialogOpen: false,
  deviceDetailsDialogOpen: false,

  // Telemetry state
  telemetryData: null,
  telemetrySummary: null,
  deviceCurrentState: null,
  commandHistory: null,
  telemetryLoading: false,

  // Dialog actions
  setSelectedDevice: (device) => set({ selectedDevice: device }),
  setSelectedDeviceId: (id) => set({ selectedDeviceId: id }),
  setAddDeviceDialogOpen: (open) => set({ addDeviceDialogOpen: open }),
  setAddDeviceTypeDialogOpen: (open) => set({ addDeviceTypeDialogOpen: open }),
  setDeviceDetailsDialogOpen: (open) => set({ deviceDetailsDialogOpen: open }),

  // Device CRUD
  fetchDevices: async () => {
    if (!fetchCache.shouldFetch('devices')) return
    fetchCache.markFetching('devices')
    set({ devicesLoading: true })
    try {
      const data = await api.getDevices()

      // Sort by last_seen descending (newest first), online devices first
      const sortedDevices = (data.devices || []).sort((a, b) => {
        // Online devices first
        if (a.status === 'online' && b.status !== 'online') return -1
        if (a.status !== 'online' && b.status === 'online') return 1
        // Then by last_seen descending
        return new Date(b.last_seen).getTime() - new Date(a.last_seen).getTime()
      })

      // Migrate current_values from devices into deviceTelemetry map
      // Use buildNestedValues to normalize flat dot-notation keys (e.g. "values.imageUrl")
      // and unwrap { value, timestamp } envelopes into plain values.
      // This ensures the same format as fetchDevicesCurrentBatch / _applyCurrentValuesBatch.
      const telemetryInit: Record<string, Record<string, unknown>> = {}
      for (const device of sortedDevices) {
        if (device.current_values && typeof device.current_values === 'object' && Object.keys(device.current_values).length > 0) {
          const nested = buildNestedValues(device.current_values as Record<string, unknown>)
          if (nested && Object.keys(nested).length > 0) {
            telemetryInit[device.id || device.device_id] = nested
          }
        }
      }

      set({ devices: sortedDevices, deviceTelemetry: telemetryInit })
      if (sortedDevices.length === 0) {
        // Don't cache empty results — backend may still be loading devices from DB
        fetchCache.invalidate('devices')
      } else {
        fetchCache.markFetched('devices')
      }
    } catch (error) {
      if (getApiErrorStatus(error) === 401) {
        // Will be handled by auth slice
      }
      logError(error, { operation: 'Fetch devices' })
      set({ devices: [] })
      fetchCache.invalidate('devices')
    } finally {
      set({ devicesLoading: false })
    }
  },

  fetchDeviceTypes: async () => {
    if (!fetchCache.shouldFetch('deviceTypes')) return
    fetchCache.markFetching('deviceTypes')
    set({ deviceTypesLoading: true })
    try {
      const data = await api.getDeviceTypes()
      // Sort by created_at descending (newest first)
      const sortedTypes = ([...(data.device_types || [])] as DeviceTypeWithCreatedAt[]).sort((a, b) => {
        const aTime = a.created_at ? new Date(a.created_at).getTime() : 0
        const bTime = b.created_at ? new Date(b.created_at).getTime() : 0
        return bTime - aTime
      })
      set({ deviceTypes: sortedTypes })
      fetchCache.markFetched('deviceTypes')
    } catch (error) {
      if (getApiErrorStatus(error) === 401) {
        // Will be handled by auth slice
      }
      logError(error, { operation: 'Fetch device types' })
      fetchCache.invalidate('deviceTypes')
    } finally {
      set({ deviceTypesLoading: false })
    }
  },

  addDevice: async (request: AddDeviceRequest) => {
    try {
      const result = await api.addDevice(request)
      // Backend returns { device_id, added: true, updated_existing } after unwrap
      if (result.added || result.device_id) {
        fetchCache.invalidate('devices')
        await get().fetchDevices()
        return true
      }
      return false
    } catch (error) {
      if (getApiErrorStatus(error) === 401) {
        // Will be handled by auth slice
      }
      logError(error, { operation: 'Add device' })
      return false
    }
  },

  updateDevice: async (id: string, request: Partial<AddDeviceRequest>) => {
    try {
      const result = await api.updateDevice(id, request)
      // Backend returns { device_id, updated: true } after unwrap
      if (result.updated) {
        fetchCache.invalidate('devices')
        await get().fetchDevices()
        return true
      }
      return false
    } catch (error) {
      if (getApiErrorStatus(error) === 401) {
        // Will be handled by auth slice
      }
      logError(error, { operation: 'Update device' })
      return false
    }
  },

  deleteDevice: async (id) => {
    const result = await api.deleteDevice(id)
    // Backend returns { device_id, deleted: true } after unwrap
    if (result.deleted) {
      fetchCache.invalidate('devices')
      await get().fetchDevices()
      // Clean up dashboard components referencing this device
      const store = (await import('@/store')).useStore
      store.getState().removeComponentsByDevice(id)
      return true
    }
    return false
  },

  sendCommand: async (deviceId, command, params) => {
    try {
      const result = await api.sendCommand(deviceId, command, params)
      // Backend returns { sent, delivery, delivery_note } after unwrap
      if (result.sent) {
        fetchCache.invalidate('devices')
        await get().fetchDevices()
        return {
          sent: true,
          delivery: result.delivery ?? null,
          delivery_note: result.delivery_note ?? null,
        }
      }
      return false
    } catch (error) {
      logError(error, { operation: 'Send command' })
      return false
    }
  },

  // Device Type CRUD
  addDeviceType: async (definition) => {
    await api.addDeviceType(definition)
    fetchCache.invalidate('deviceTypes')
    await get().fetchDeviceTypes()
    return true
  },

  deleteDeviceType: async (id) => {
    await api.deleteDeviceType(id)
    fetchCache.invalidate('deviceTypes')
    await get().fetchDeviceTypes()
    return true
  },

  validateDeviceType: async (definition) => {
    try {
      return await api.validateDeviceType(definition)
    } catch (error) {
      logError(error, { operation: 'Validate device type' })
      return {
        valid: false,
        errors: [`验证失败: ${(error as Error).message}`],
        message: '验证请求失败'
      }
    }
  },

  generateMDL: async (req) => {
    try {
      return await api.generateMDL(req)
    } catch (error) {
      logError(error, { operation: 'Generate MDL' })
      throw error
    }
  },

  // Clear device detail data (before loading new device to avoid stale data flash)
  clearDeviceDetails: () => {
    set({
      deviceDetails: null,
      deviceTypeDetails: null,
      deviceCurrentState: null,
      telemetryData: null,
    })
  },

  // Device Details
  fetchDeviceDetails: async (id) => {
    try {
      const details = await api.getDevice(id)
      set({ deviceDetails: details })
      // Propagate fresh status fields back to the `devices` list cache so the
      // list page shows consistent state immediately after the user returns
      // from the detail page. Without this, fetchCache TTL (10s) skips the
      // list refetch and the user sees stale online/last_seen for up to 10s.
      // Events fired while the user was on the detail page (which doesn't
      // subscribe to useDeviceEvents) are also lost, so this is the only
      // reliable propagation path.
      if (details) {
        const frag = details as Partial<DeviceStatusFragment>
        const online = !!frag.online
        const status = frag.status
        const lastSeen = frag.last_seen
        const transportConnected = frag.transport_connected
        const transportChangedAt = frag.transport_changed_at
        set((state) => ({
          devices: state.devices.map((d) =>
            d.id === id || d.device_id === id
              ? {
                  ...d,
                  // Only overwrite status fields when the detail fetch provides them
                  // (older backends may omit transport_*)
                  ...(online !== undefined ? { online } : {}),
                  ...(status !== undefined ? { status } : {}),
                  ...(lastSeen !== undefined ? { last_seen: lastSeen } : {}),
                  ...(transportConnected !== undefined ? { transport_connected: transportConnected } : {}),
                  ...(transportChangedAt !== undefined ? { transport_changed_at: transportChangedAt } : {}),
                }
              : d
          ),
        }))
      }
      return details
    } catch (error) {
      logError(error, { operation: 'Fetch device details' })
      return null
    }
  },

  fetchDeviceTypeDetails: async (deviceType) => {
    try {
      const details = await api.getDeviceType(deviceType)
      set({ deviceTypeDetails: details })
      return details
    } catch (error) {
      logError(error, { operation: 'Fetch device type details' })
      return null
    }
  },

  // Telemetry
  fetchTelemetryData: async (deviceId, metric, start, end, limit, offset, cursor) => {
    set({ telemetryLoading: true })
    try {
      const data = await api.getDeviceTelemetry(
        deviceId,
        metric,
        start,
        end,
        limit,
        offset,
        undefined,
        cursor,
      )
      set({ telemetryData: data })
    } catch (error) {
      logError(error, { operation: 'Fetch telemetry data' })
      set({ telemetryData: null })
    } finally {
      set({ telemetryLoading: false })
    }
  },

  fetchTelemetrySummary: async (deviceId, hours) => {
    set({ telemetryLoading: true })
    try {
      const data = await api.getDeviceTelemetrySummary(deviceId, hours)
      set({ telemetrySummary: data })
    } catch (error) {
      logError(error, { operation: 'Fetch telemetry summary' })
      set({ telemetrySummary: null })
    } finally {
      set({ telemetryLoading: false })
    }
  },

  fetchDeviceCurrentState: async (deviceId) => {
    set({ telemetryLoading: true })
    try {
      const data = await api.getDeviceCurrent(deviceId)
      set({ deviceCurrentState: data })

      // Also update device telemetry with current values
      const newValues = buildNestedValues(data.metrics || {})
      // Sync status fields (online/status/last_seen/transport_*) back to the
      // devices list cache — same rationale as fetchDeviceDetails above.
      // These fields live under `data.device` in the /current envelope; reading
      // them from the top level left every field undefined (silent no-op).
      const frag = data.device as Partial<DeviceStatusFragment>
      const online = frag.online
      const status = frag.status
      const lastSeen = frag.last_seen
      const transportConnected = frag.transport_connected
      const transportChangedAt = frag.transport_changed_at
      set((state) => ({
        deviceTelemetry: newValues && Object.keys(newValues).length > 0
          ? { ...state.deviceTelemetry, [deviceId]: newValues }
          : state.deviceTelemetry,
        devices: state.devices.map((d) =>
          d.id === deviceId || d.device_id === deviceId
            ? {
                ...d,
                current_values: newValues,
                ...(online !== undefined ? { online } : {}),
                ...(status !== undefined ? { status } : {}),
                ...(lastSeen !== undefined ? { last_seen: lastSeen } : {}),
                ...(transportConnected !== undefined ? { transport_connected: transportConnected } : {}),
                ...(transportChangedAt !== undefined ? { transport_changed_at: transportChangedAt } : {}),
              }
            : d
        ),
      }))
    } catch (error) {
      logError(error, { operation: 'Fetch device current state' })
      set({ deviceCurrentState: null })
    } finally {
      set({ telemetryLoading: false })
    }
  },

  fetchCommandHistory: async (deviceId, limit) => {
    set({ telemetryLoading: true })
    try {
      const data = await api.getDeviceCommandHistory(deviceId, limit)
      set({ commandHistory: data })
    } catch (error) {
      logError(error, { operation: 'Fetch command history' })
      set({ commandHistory: null })
    } finally {
      set({ telemetryLoading: false })
    }
  },

  ...createDeviceTelemetryActions(set),
})
