import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest'
import { useStore } from '@/store'
import { api } from '@/lib/api'
import { fetchDerivedMetricLatest } from '../fetch'
import { extractValueFromData } from '../helpers'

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
})
