import { describe, it, expect } from 'vitest'
import type { UnifiedDataSourceInfo } from '@/types'
import {
  DEFAULT_EVENT_TYPES,
  ONLINE_EVENT_TYPES,
  TRANSPORT_EVENT_TYPES,
  ALL_KNOWN_EVENT_TYPES,
  isEventGroupEnabled,
  toggleEventGroup,
  ensureEventTypes,
  withDeviceConnectivitySources,
  derivePatterns,
} from '../pushTargetHelpers'

function makeSource(
  sourceType: string,
  sourceName: string,
  field: string,
  displayName = sourceName
): UnifiedDataSourceInfo {
  return {
    id: `${sourceType}:${sourceName}:${field}`,
    source_type: sourceType,
    source_name: sourceName,
    source_display_name: displayName,
    field,
    field_display_name: field,
    data_type: 'float',
  }
}

describe('PushTargetDialog helpers', () => {
  describe('isEventGroupEnabled & toggleEventGroup', () => {
    it('treats empty eventTypes array as wildcard (all groups enabled)', () => {
      expect(isEventGroupEnabled([], DEFAULT_EVENT_TYPES)).toBe(true)
      expect(isEventGroupEnabled([], ONLINE_EVENT_TYPES)).toBe(true)
      expect(isEventGroupEnabled([], TRANSPORT_EVENT_TYPES)).toBe(true)
    })

    it('adds and removes connectivity event groups while preserving custom event types', () => {
      let current: string[] = [...DEFAULT_EVENT_TYPES, 'alert_created']
      expect(isEventGroupEnabled(current, ONLINE_EVENT_TYPES)).toBe(false)

      current = toggleEventGroup(current, ONLINE_EVENT_TYPES)
      expect(current).toEqual([
        'device_metric',
        'extension_output',
        'alert_created',
        'device_online',
        'device_offline',
      ])
      expect(isEventGroupEnabled(current, ONLINE_EVENT_TYPES)).toBe(true)

      current = toggleEventGroup(current, TRANSPORT_EVENT_TYPES)
      expect(isEventGroupEnabled(current, TRANSPORT_EVENT_TYPES)).toBe(true)

      current = toggleEventGroup(current, ONLINE_EVENT_TYPES)
      expect(current).not.toContain('device_online')
      expect(current).not.toContain('device_offline')
      expect(current).toContain('alert_created')
    })

    it('materializes wildcard [] when unchecking one group without disabling all', () => {
      const next = toggleEventGroup([], TRANSPORT_EVENT_TYPES)
      expect(next).toEqual([...DEFAULT_EVENT_TYPES, ...ONLINE_EVENT_TYPES])
      expect(next.length).toBeLessThan(ALL_KNOWN_EVENT_TYPES.length)
    })

    it('refuses to uncheck the last active group so eventTypes never becomes empty', () => {
      const onlyOnline = [...ONLINE_EVENT_TYPES]
      expect(toggleEventGroup(onlyOnline, ONLINE_EVENT_TYPES)).toBe(onlyOnline)
    })
  })

  describe('ensureEventTypes', () => {
    it('keeps wildcard [] unchanged', () => {
      expect(ensureEventTypes([], ONLINE_EVENT_TYPES)).toEqual([])
    })

    it('is a no-op if any required event is already enabled', () => {
      const existing = ['device_metric', 'device_online']
      expect(ensureEventTypes(existing, ONLINE_EVENT_TYPES)).toBe(existing)
    })

    it('appends missing event types when not enabled', () => {
      const next = ensureEventTypes(['device_metric', 'extension_output'], TRANSPORT_EVENT_TYPES)
      expect(next).toEqual([
        'device_metric',
        'extension_output',
        'device_transport_online',
        'device_transport_offline',
      ])
    })
  })

  describe('withDeviceConnectivitySources & derivePatterns', () => {
    it('adds __online and __transport_connected once per device', () => {
      const base: UnifiedDataSourceInfo[] = [
        makeSource('device', 'cam01', 'temp', 'Camera 01'),
        makeSource('device', 'cam01', 'humidity', 'Camera 01'),
        makeSource('system', 'host', 'cpu_usage', 'System'),
      ]

      const enriched = withDeviceConnectivitySources(base, {
        online: 'Online status (__online)',
        transport: 'Transport connected (__transport_connected)',
      })

      const ids = enriched.map((s) => s.id)
      expect(ids).toEqual([
        'device:cam01:temp',
        'device:cam01:humidity',
        'system:host:cpu_usage',
        'device:cam01:__online',
        'device:cam01:__transport_connected',
      ])
    })

    it('does not duplicate connectivity entries if backend already returned them', () => {
      const base: UnifiedDataSourceInfo[] = [
        makeSource('device', 'cam01', 'temp'),
        makeSource('device', 'cam01', '__online'),
      ]

      const enriched = withDeviceConnectivitySources(base, {
        online: 'Online status',
        transport: 'Transport connected',
      })

      expect(enriched.filter((s) => s.id === 'device:cam01:__online')).toHaveLength(1)
      expect(enriched.filter((s) => s.id === 'device:cam01:__transport_connected')).toHaveLength(1)
    })

    it('keeps __online exact instead of collapsing into device:cam01:, while full device selection collapses', () => {
      const enriched = withDeviceConnectivitySources(
        [makeSource('device', 'cam01', 'temp')],
        { online: 'Online', transport: 'Transport' }
      )

      // Only selecting __online must remain exact (so backend connectivity filter stays targeted)
      expect(derivePatterns(new Set(['device:cam01:__online']), enriched)).toEqual([
        'device:cam01:__online',
      ])

      // Selecting only regular metric temp stays exact rather than collapsing across synthetic metrics
      expect(derivePatterns(new Set(['device:cam01:temp']), enriched)).toEqual([
        'device:cam01:temp',
      ])

      // Selecting every field under device:cam01 collapses to the device prefix
      expect(
        derivePatterns(
          new Set([
            'device:cam01:temp',
            'device:cam01:__online',
            'device:cam01:__transport_connected',
          ]),
          enriched
        )
      ).toEqual(['device:cam01:'])
    })
  })
})
