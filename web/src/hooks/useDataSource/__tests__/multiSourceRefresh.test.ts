import { describe, it, expect, beforeEach, vi } from 'vitest'
import { useStore } from '@/store'
import { processNonTelemetryEvent } from '../eventProcessors'
import type { DataSource } from '@/types/dashboard'
import type { Device } from '@/types'

describe('multi-source refresh & WS slot preservation', () => {
  beforeEach(() => {
    useStore.setState({
      devices: [
        {
          id: 'dev-1',
          device_id: 'dev-1',
          name: 'Sensor 1',
          device_type: 'sensor',
          adapter_type: 'mqtt',
          status: 'online',
          online: true,
          last_seen: '',
          current_values: { temp: 21.5 },
        } satisfies Device,
      ],
      deviceTelemetry: {
        'dev-1': { temp: 21.5 },
      },
    })
  })

  it('preserves existing system slot values when a mixed [system, device] widget receives a device WS event', () => {
    const sysDs: DataSource = {
      type: 'system',
      source: 'system',
      id: 'host',
      field: 'cpu_usage',
      metricId: 'cpu_usage',
      mode: 'latest',
    }
    const devDs: DataSource = {
      type: 'device',
      source: 'device',
      id: 'dev-1',
      field: 'temp',
      mode: 'latest',
    }

    let current: unknown = [42.8, 21.5]
    const setData = (updater: (prev: unknown) => unknown) => {
      current = updater(current)
    }

    useStore.setState({ deviceTelemetry: { 'dev-1': { temp: 26.2 } } })

    processNonTelemetryEvent(
      { device_id: 'dev-1', metric: 'temp', value: 26.2 },
      'DeviceMetric',
      true,
      'temp',
      true,
      [sysDs, devDs],
      true,
      undefined,
      '-',
      setData,
      () => {},
    )

    expect(current).toEqual([42.8, 26.2])
  })

  it('preserves previous valid device slot when incoming telemetry update lacks that property transiently', () => {
    const devDs: DataSource = {
      type: 'device',
      source: 'device',
      id: 'dev-1',
      field: 'temp',
      mode: 'latest',
    }
    const humidityDs: DataSource = {
      type: 'device',
      source: 'device',
      id: 'dev-1',
      field: 'humidity',
      mode: 'latest',
    }

    useStore.setState({
      devices: [
        {
          id: 'dev-1',
          device_id: 'dev-1',
          name: 'Sensor 1',
          device_type: 'sensor',
          adapter_type: 'mqtt',
          status: 'online',
          online: true,
          last_seen: '',
          current_values: { humidity: 58 },
        } satisfies Device,
      ],
      deviceTelemetry: {
        'dev-1': { humidity: 58 },
      },
    })

    let current: unknown = [21.5, 55]
    const setData = (updater: (prev: unknown) => unknown) => {
      current = updater(current)
    }

    processNonTelemetryEvent(
      { device_id: 'dev-1', metric: 'humidity', value: 58 },
      'DeviceMetric',
      true,
      'humidity',
      true,
      [devDs, humidityDs],
      true,
      undefined,
      '-',
      setData,
      () => {},
    )

    expect(current).toEqual([21.5, 58])
  })

  it('does not overwrite single-source system data with null on device WS events', () => {
    const sysDs: DataSource = {
      type: 'system',
      source: 'system',
      id: 'host',
      field: 'cpu_usage',
      metricId: 'cpu_usage',
      mode: 'latest',
    }

    const setDataSpy = vi.fn()

    processNonTelemetryEvent(
      { device_id: 'dev-1', metric: 'temp', value: 26.2 },
      'DeviceMetric',
      true,
      'temp',
      true,
      [sysDs],
      false,
      undefined,
      null,
      setDataSpy,
      () => {},
    )

    expect(setDataSpy).not.toHaveBeenCalled()
  })
})
