import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest'
import { useStore } from '@/store'
import { api } from '@/lib/api'
import * as apiClient from '@/lib/api/client'
import { fetchDerivedMetricLatest, fetchSystemStats } from '../fetch'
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

  it('falls back to stats.agents and stats.transforms when /agents or /automations/transforms are forbidden via share proxy', async () => {
    vi.spyOn(api, 'getSystemStats').mockResolvedValue({
      version: '1.4.3',
      uptime: 100,
      platform: 'linux',
      arch: 'x86_64',
      cpu_count: 8,
      total_memory: 32 * 1024 ** 3,
      used_memory: 4 * 1024 ** 3,
      free_memory: 1 * 1024 ** 3,
      available_memory: 28 * 1024 ** 3,
      cpu_usage: 12.5,
      gpus: [],
      disks: [],
      networks: [],
      data_dir: null,
      stats: {
        devices: { total_devices: 32, online_devices: 1, offline_devices: 31, devices_with_metrics: 12 },
        rules: { total_rules: 3, enabled_rules: 2, disabled_rules: 1, triggered_today: 0 },
        alerts: { active_alerts: 1, alerts_today: 1 },
        agents: { total: 6, active: 4 },
        transforms: { total: 5, enabled: 3 },
      },
    })

    vi.spyOn(apiClient, 'fetchAPI').mockImplementation(async (endpoint: string) => {
      if (endpoint.startsWith('/agents') || endpoint.startsWith('/automations/transforms')) {
        throw new Error('403 FORBIDDEN')
      }
      if (endpoint.startsWith('/messages')) return { total: 9 }
      if (endpoint.startsWith('/llm-backends')) return { backends: [{ id: 'b1', name: 'Local', is_active: true, healthy: true }], count: 1, active_id: 'b1' }
      if (endpoint.startsWith('/system/network-info')) return { ip: '10.0.0.2', connectivity: { lan: { status: 'connected' }, wifi: { status: 'unavailable' } } }
      if (endpoint.startsWith('/health/ready')) return { dependencies: { mqtt: true, database: true } }
      if (endpoint.startsWith('/extensions')) return [{ id: 'ext1' }]
      return {}
    })

    const [agentsTotal, agentsActive, transformsTotal, transformsEnabled] = await Promise.all([
      fetchSystemStats('agents_total'),
      fetchSystemStats('agents_active'),
      fetchSystemStats('transforms_total'),
      fetchSystemStats('transforms_enabled'),
    ])

    expect(agentsTotal).toEqual({ data: 6, success: true })
    expect(agentsActive).toEqual({ data: 4, success: true })
    expect(transformsTotal).toEqual({ data: 5, success: true })
    expect(transformsEnabled).toEqual({ data: 3, success: true })
  })
})
