import { act, render } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

type Handler = (event: unknown) => void
const handlers = new Map<string, Set<Handler>>()

vi.mock('@/lib/events', () => ({
  getEventsConnection: () => ({
    on: (type: string, fn: Handler) => {
      let set = handlers.get(type)
      if (!set) {
        set = new Set()
        handlers.set(type, set)
      }
      set.add(fn)
      return () => set?.delete(fn)
    },
  }),
}))

const bumpDataVersion = vi.fn()
const fetchExtensions = vi.fn()
const fetchAlerts = vi.fn()
const hasAnyRecentSelfSync = vi.fn(() => false)

vi.mock('@/store', () => ({
  useStore: {
    getState: () => ({
      fetchDevices: vi.fn(),
      fetchDeviceTypes: vi.fn(),
      fetchExtensions,
      fetchInstances: vi.fn(),
      loadBackends: vi.fn(),
      loadSessions: vi.fn(),
      fetchDashboards: vi.fn(),
      fetchAlerts,
      bumpDataVersion,
    }),
  },
}))

vi.mock('@/lib/utils/async', () => ({
  fetchCache: { invalidate: vi.fn() },
}))

vi.mock('@/store/slices/dashboardCrudSlice', () => ({
  hasAnyRecentSelfSync: () => hasAnyRecentSelfSync(),
}))

import { useDataChangeEvents } from '../useDataChangeEvents'

function Host() {
  useDataChangeEvents()
  return null
}

function emit(type: string, event: unknown) {
  for (const fn of handlers.get(type) ?? []) {
    fn(event)
  }
}

describe('useDataChangeEvents', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    handlers.clear()
    bumpDataVersion.mockClear()
    fetchExtensions.mockClear()
    fetchAlerts.mockClear()
    hasAnyRecentSelfSync.mockReturnValue(false)
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it('broadcasts neomind:data-changed for automations without extensions-changed', () => {
    const dataEvents: CustomEvent[] = []
    const extEvents: CustomEvent[] = []
    const onData = (e: Event) => dataEvents.push(e as CustomEvent)
    const onExt = (e: Event) => extEvents.push(e as CustomEvent)
    window.addEventListener('neomind:data-changed', onData)
    window.addEventListener('extensions-changed', onExt)

    const { unmount } = render(<Host />)
    act(() => {
      emit('DataChanged', {
        data: { domain: 'automations', path: '/api/automations/transforms' },
      })
      vi.advanceTimersByTime(450)
    })

    expect(extEvents).toHaveLength(0)
    expect(dataEvents).toHaveLength(1)
    expect(dataEvents[0].detail).toEqual({
      domain: 'automations',
      paths: ['/api/automations/transforms'],
    })
    expect(bumpDataVersion).toHaveBeenCalledWith('automations')

    unmount()
    window.removeEventListener('neomind:data-changed', onData)
    window.removeEventListener('extensions-changed', onExt)
  })

  it('routes extension-data command events without triggering extensions-changed', () => {
    const dataEvents: CustomEvent[] = []
    const extEvents: CustomEvent[] = []
    const onData = (e: Event) => dataEvents.push(e as CustomEvent)
    const onExt = (e: Event) => extEvents.push(e as CustomEvent)
    window.addEventListener('neomind:data-changed', onData)
    window.addEventListener('extensions-changed', onExt)

    const { unmount } = render(<Host />)
    act(() => {
      emit('DataChanged', {
        data: {
          domain: 'extension-data',
          path: '/api/extensions/vision-hub/command/infer',
        },
      })
      vi.advanceTimersByTime(450)
    })

    expect(extEvents).toHaveLength(0)
    expect(fetchExtensions).not.toHaveBeenCalled()
    expect(dataEvents).toHaveLength(1)
    expect(dataEvents[0].detail).toEqual({
      domain: 'extension-data',
      paths: ['/api/extensions/vision-hub/command/infer'],
      extensionIds: ['vision-hub'],
      commands: ['infer'],
    })

    unmount()
    window.removeEventListener('neomind:data-changed', onData)
    window.removeEventListener('extensions-changed', onExt)
  })

  it('defensively re-routes legacy extensions /command events to extension-data', () => {
    const dataEvents: CustomEvent[] = []
    const extEvents: CustomEvent[] = []
    const onData = (e: Event) => dataEvents.push(e as CustomEvent)
    const onExt = (e: Event) => extEvents.push(e as CustomEvent)
    window.addEventListener('neomind:data-changed', onData)
    window.addEventListener('extensions-changed', onExt)

    const { unmount } = render(<Host />)
    act(() => {
      emit('DataChanged', {
        data: {
          domain: 'extensions',
          path: '/api/extensions/vision-hub/command',
        },
      })
      vi.advanceTimersByTime(450)
    })

    expect(extEvents).toHaveLength(0)
    expect(fetchExtensions).not.toHaveBeenCalled()
    expect(dataEvents).toHaveLength(1)
    expect(dataEvents[0].detail.domain).toBe('extension-data')
    expect(dataEvents[0].detail.extensionIds).toEqual(['vision-hub'])

    unmount()
    window.removeEventListener('neomind:data-changed', onData)
    window.removeEventListener('extensions-changed', onExt)
  })

  it('keeps extensions-changed for real lifecycle reload mutations', () => {
    const extEvents: CustomEvent[] = []
    const onExt = (e: Event) => extEvents.push(e as CustomEvent)
    window.addEventListener('extensions-changed', onExt)

    const { unmount } = render(<Host />)
    act(() => {
      emit('DataChanged', {
        data: {
          domain: 'extensions',
          path: '/api/extensions/vision-hub/reload',
        },
      })
      vi.advanceTimersByTime(450)
    })

    expect(fetchExtensions).toHaveBeenCalledTimes(1)
    expect(extEvents).toHaveLength(1)
    expect(extEvents[0].detail).toEqual({ extensionId: 'vision-hub' })

    unmount()
    window.removeEventListener('extensions-changed', onExt)
  })

  it('does not leak suppressed dashboard self-sync paths into later events', () => {
    const dataEvents: CustomEvent[] = []
    const onData = (e: Event) => dataEvents.push(e as CustomEvent)
    window.addEventListener('neomind:data-changed', onData)

    const { unmount } = render(<Host />)
    act(() => {
      hasAnyRecentSelfSync.mockReturnValue(true)
      emit('DataChanged', {
        data: {
          domain: 'dashboards',
          path: '/api/dashboards/self-echo',
        },
      })
      vi.advanceTimersByTime(450)
    })

    expect(dataEvents).toHaveLength(0)

    act(() => {
      hasAnyRecentSelfSync.mockReturnValue(false)
      emit('DataChanged', {
        data: {
          domain: 'dashboards',
          path: '/api/dashboards/other',
        },
      })
      vi.advanceTimersByTime(450)
    })

    expect(dataEvents).toHaveLength(1)
    expect(dataEvents[0].detail).toEqual({
      domain: 'dashboards',
      paths: ['/api/dashboards/other'],
    })

    unmount()
    window.removeEventListener('neomind:data-changed', onData)
  })

  it('refreshes global alerts on messages DataChanged and MessageCreated events', () => {
    const { unmount } = render(<Host />)

    act(() => {
      emit('DataChanged', {
        data: { domain: 'messages', path: '/api/messages/msg-1/false-positive' },
      })
      vi.advanceTimersByTime(450)
    })
    expect(fetchAlerts).toHaveBeenCalledTimes(1)

    act(() => {
      emit('MessageCreated', { data: { id: 'msg-2' } })
      emit('MessageCreated', { data: { id: 'msg-3' } })
      vi.advanceTimersByTime(450)
    })
    expect(fetchAlerts).toHaveBeenCalledTimes(2)

    unmount()
  })
})
