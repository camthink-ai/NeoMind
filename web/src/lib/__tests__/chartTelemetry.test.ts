import { describe, it, expect } from 'vitest'
import { toTelemetrySource } from '@/lib/chartTelemetry'
import { getTimeRange } from '@/lib/telemetryTransform'
import { alignMultiSource } from '@/components/dashboard/shared/useChartPipeline'
import { resolveDataSource, getEventDeviceId, type DataSource } from '@/types/dashboard'

describe('chartTelemetry & timeRange pipeline', () => {
  it('preserves system source instead of rewriting to device in toTelemetrySource', () => {
    const raw: DataSource = {
      type: 'system',
      source: 'system',
      id: 'host',
      field: 'cpu_usage',
      mode: 'latest',
      timeRange: 6,
    }
    const converted = toTelemetrySource(raw, 120)
    expect(converted).toBeDefined()
    expect(converted?.source).toBe('system')
    expect(converted?.type).toBe('system')
    expect(converted?.id).toBe('host')
    expect(converted?.field).toBe('cpu_usage')
    expect(converted?.mode).toBe('timeseries')
    expect(converted?.params?.includeRawPoints).toBe(true)
    expect(converted?.transform).toBe('raw')
    expect(getEventDeviceId(converted!)).toBe('system:host')
  })

  it('preserves ai, transform, extension, and expression latest-mode sources instead of rewriting to device', () => {
    const aiConverted = toTelemetrySource(
      {
        type: 'transform',
        source: 'ai',
        id: 'agt_123',
        sourceId: 'ai:agt_123',
        field: 'person_count',
        mode: 'latest',
      },
      80,
    )
    expect(aiConverted?.source).toBe('ai')
    expect(aiConverted?.type).toBe('transform')
    expect(aiConverted?.id).toBe('agt_123')
    expect(aiConverted?.sourceId).toBe('ai:agt_123')
    expect(aiConverted?.field).toBe('person_count')
    expect(aiConverted?.mode).toBe('timeseries')
    expect(getEventDeviceId(aiConverted!)).toBe('ai:agt_123')

    const trConverted = toTelemetrySource(
      {
        type: 'transform',
        source: 'transform',
        id: 'tr_1',
        sourceId: 'transform:tr_1',
        field: 'avg_temp',
        mode: 'latest',
      },
      80,
    )
    expect(trConverted?.source).toBe('transform')
    expect(trConverted?.type).toBe('transform')
    expect(trConverted?.sourceId).toBe('transform:tr_1')
    expect(trConverted?.mode).toBe('timeseries')
    expect(getEventDeviceId(trConverted!)).toBe('transform:tr_1')

    const extConverted = toTelemetrySource(
      {
        type: 'extension',
        source: 'extension',
        id: 'weather',
        extensionId: 'weather',
        field: 'produce:temp',
        mode: 'latest',
      },
      80,
    )
    expect(extConverted?.source).toBe('extension')
    expect(extConverted?.type).toBe('extension')
    expect(extConverted?.extensionId).toBe('weather')
    expect(extConverted?.mode).toBe('timeseries')

    const exprConverted = toTelemetrySource(
      {
        type: 'telemetry',
        source: 'expression',
        mode: 'latest',
        expr: 'dev_a.temp + dev_b.temp',
      },
      80,
    )
    expect(exprConverted?.source).toBe('expression')
    expect(exprConverted?.mode).toBe('timeseries')
    expect(exprConverted?.expr).toBe('dev_a.temp + dev_b.temp')
  })

  it('maps legacy systemMetric aliases and infers scope', () => {
    const legacyHost = resolveDataSource({
      type: 'system',
      systemMetric: 'used_memory',
    } as DataSource)
    expect(legacyHost.source).toBe('system')
    expect(legacyHost.id).toBe('host')
    expect(legacyHost.field).toBe('used_memory_gb')

    const legacyNeomind = resolveDataSource({
      type: 'system',
      systemMetric: 'uptime',
    } as DataSource)
    expect(legacyNeomind.id).toBe('neomind')
    expect(legacyNeomind.field).toBe('uptime_secs')
  })

  it('computes accurate time ranges for last_7days, last_30days, and custom', () => {
    const r7 = getTimeRange({ type: 'last_7days' })
    expect(r7.end - r7.start).toBe(7 * 24 * 3600)

    const r30 = getTimeRange({ type: 'last_30days' })
    expect(r30.end - r30.start).toBe(30 * 24 * 3600)

    const rCustom = getTimeRange({ type: 'custom', startTime: 1700000000, endTime: 1700086400 })
    expect(rCustom).toEqual({ start: 1700000000, end: 1700086400 })
  })

  it('alignMultiSource renders partial series when one source is empty', () => {
    const sources: DataSource[] = [
      { type: 'system', source: 'system', id: 'host', field: 'cpu_usage', mode: 'timeseries' },
      { type: 'system', source: 'system', id: 'host', field: 'gpu_usage', mode: 'timeseries' },
    ]
    const data = [
      [
        { timestamp: 1700000000, value: 22.5 },
        { timestamp: 1700000060, value: 30.0 },
      ],
      [],
    ]
    const aligned = alignMultiSource(data, sources, (ds) => `${ds.id}:${ds.field}`)
    expect(aligned).not.toBeNull()
    expect(aligned?.chartLabels.length).toBe(2)
    expect(aligned?.series).toHaveLength(2)
    expect(aligned?.series[0].data).toEqual([22.5, 30.0])
    expect(aligned?.series[1].data).toEqual([null, null])
  })

  it('preserves mode="latest" on system sources only when preserveLatest option is enabled', () => {
    const latestSys = {
      type: 'system',
      source: 'system',
      id: 'host',
      field: 'used_memory_gb',
      mode: 'latest',
    } as DataSource

    const defaultConverted = toTelemetrySource(latestSys)
    expect(defaultConverted?.mode).toBe('timeseries')

    const preserved = toTelemetrySource(latestSys, 50, 1, { preserveLatest: true })
    expect(preserved?.mode).toBe('latest')
    expect(preserved?.source).toBe('system')
    expect(preserved?.id).toBe('host')
    expect(preserved?.field).toBe('used_memory_gb')
  })
})
