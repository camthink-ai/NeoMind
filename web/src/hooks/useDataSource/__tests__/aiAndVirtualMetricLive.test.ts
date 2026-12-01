import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest'
import { useStore } from '@/store'
import { api } from '@/lib/api'
import { fetchDerivedMetricLatest } from '../fetch'
import { extractValueFromData } from '../helpers'
import { processNonTelemetryEvent } from '../eventProcessors'
import type { DataSource } from '@/types/dashboard'

const flushRaf = () => new Promise<void>((resolve) => setTimeout(resolve, 25))

describe('ai & virtual metric live store updates', () => {
  beforeEach(() => {
    useStore.setState({
      devices: [
        {
          id: '20006C',
          device_id: '20006C',
          name: 'NE302',
          device_type: 'ne302_camera',
          status: 'offline',
          online: false,
          last_seen: 0,
          current_values: {
            'virtual.ocr.carrier': 'OLD_CARRIER',
          },
        } as any,
      ],
      selectedDevice: {
        id: '20006C',
        device_id: '20006C',
        name: 'NE302',
        status: 'offline',
        online: false,
        last_seen: 0,
        current_values: {
          'virtual.ocr.carrier': 'OLD_CARRIER',
        },
      } as any,
      deviceTelemetry: {
        '20006C': {
          'virtual.ocr.carrier': 'OLD_CARRIER',
        },
      },
    })
  })

  afterEach(() => {
    vi.restoreAllMocks()
  })

  it('updates virtual dotted device metrics without shadowing or flipping offline status', async () => {
    useStore.getState().updateDeviceMetric('20006C', 'virtual.ocr.carrier', 'DPD', true)
    await flushRaf()

    const state = useStore.getState()
    const cv = state.deviceTelemetry['20006C']
    expect(extractValueFromData(cv, 'virtual.ocr.carrier')).toBe('DPD')

    const dev = state.devices.find((d) => d.id === '20006C') as any
    expect(dev.status).toBe('offline')
    expect(dev.online).toBe(false)
    expect((state.selectedDevice as any).status).toBe('offline')
    expect(extractValueFromData((state.selectedDevice as any).current_values, 'virtual.ocr.carrier')).toBe('DPD')
  })

  it('populates derived ai:{id} telemetry in store via updateDeviceMetric and fetchDerivedMetricLatest', async () => {
    useStore.getState().updateDeviceMetric('ai:agt_1a1ef357', 'carrier', 'DPD', true)
    await flushRaf()

    expect(extractValueFromData(useStore.getState().deviceTelemetry['ai:agt_1a1ef357'], 'carrier')).toBe('DPD')

    const querySpy = vi.spyOn(api, 'queryTelemetry').mockResolvedValueOnce({
      source_id: 'ai:agt_1a1ef357',
      count: 2,
      data: [
        { timestamp: 1000, value: 'OLD', quality: null },
        { timestamp: 2000, value: 'NEXT DAY SERVICE', quality: null },
      ],
    })

    await fetchDerivedMetricLatest('ai:agt_1a1ef357', 'service')
    await flushRaf()

    expect(querySpy).toHaveBeenCalledTimes(1)
    expect(extractValueFromData(useStore.getState().deviceTelemetry['ai:agt_1a1ef357'], 'service')).toBe('NEXT DAY SERVICE')
  })

  it('processes WS DeviceMetric events for ai and transform latest-mode bindings', () => {
    const aiDs = {
      type: 'transform',
      source: 'ai',
      id: 'agt_1a1ef357',
      sourceId: 'ai:agt_1a1ef357',
      field: 'carrier',
      metricId: 'carrier',
      mode: 'latest',
    } as DataSource

    let latestValue: unknown
    const setData = (updater: (prev: unknown) => unknown) => {
      latestValue = updater(latestValue)
    }
    processNonTelemetryEvent(
      { device_id: 'ai:agt_1a1ef357', metric: 'carrier', value: 'DPD', is_virtual: true },
      'DeviceMetric',
      true,
      'carrier',
      true,
      [aiDs],
      false,
      undefined,
      '-',
      setData,
      () => {},
    )
    expect(latestValue).toBe('DPD')

    const trDs = {
      type: 'transform',
      source: 'transform',
      id: 'tr_1',
      sourceId: 'transform:tr_1',
      field: 'avg_temp',
      metricId: 'avg_temp',
      mode: 'latest',
    } as DataSource
    processNonTelemetryEvent(
      { device_id: 'transform:tr_1', metric: 'avg_temp', value: 26.4, is_virtual: true },
      'DeviceMetric',
      true,
      'avg_temp',
      true,
      [trDs],
      false,
      undefined,
      '-',
      setData,
      () => {},
    )
    expect(latestValue).toBe(26.4)
  })

  it('evaluates single-source expression and preserves previous value when partial refs are missing', () => {
    const exprDs = {
      type: 'telemetry',
      source: 'expression',
      mode: 'latest',
      expr: 'dev_a.temp + dev_b.offset',
    } as DataSource

    let latestValue: unknown = '-'
    const setData = (updater: (prev: unknown) => unknown) => {
      latestValue = updater(latestValue)
    }

    // Seed dev_a only -> dev_b missing -> keeps fallback '-'
    useStore.setState({
      deviceTelemetry: {
        dev_a: { temp: 20 },
      },
    })
    processNonTelemetryEvent(
      { device_id: 'dev_a', metric: 'temp', value: 20 },
      'DeviceMetric',
      true,
      'temp',
      true,
      [exprDs],
      false,
      undefined,
      '-',
      setData,
      () => {},
    )
    expect(latestValue).toBe('-')

    // Both refs present -> evaluates to 25
    useStore.setState({
      deviceTelemetry: {
        dev_a: { temp: 20 },
        dev_b: { offset: 5 },
      },
    })
    processNonTelemetryEvent(
      { device_id: 'dev_b', metric: 'offset', value: 5 },
      'DeviceMetric',
      true,
      'offset',
      true,
      [exprDs],
      false,
      undefined,
      '-',
      setData,
      () => {},
    )
    expect(latestValue).toBe(25)

    // Remove dev_b (partial ref missing) -> preserves existing 25 instead of resetting to '-'
    useStore.setState({
      deviceTelemetry: {
        dev_a: { temp: 22 },
      },
    })
    processNonTelemetryEvent(
      { device_id: 'dev_a', metric: 'temp', value: 22 },
      'DeviceMetric',
      true,
      'temp',
      true,
      [exprDs],
      false,
      undefined,
      '-',
      setData,
      () => {},
    )
    expect(latestValue).toBe(25)
  })
})
