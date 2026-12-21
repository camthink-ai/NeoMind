import { describe, it, expect } from 'vitest'
import { fromUnixTimestamp } from '@/lib/time/format'
import { aggregateData } from '@/lib/telemetryTransform'
import { DataMapper } from '@/lib/dataMapping'
import { toNumberArray } from '@/design-system/utils/format'
import { alignMultiSource } from '@/components/dashboard/shared/useChartPipeline'
import type { DataSource } from '@/types/dashboard'

describe('millisecond telemetry timestamp handling', () => {
  it('fromUnixTimestamp handles both seconds and milliseconds', () => {
    const sec = 1797824956
    const ms = 1797824956081
    const fromSec = fromUnixTimestamp(sec)
    const fromMs = fromUnixTimestamp(ms)

    expect(fromSec.getUTCFullYear()).toBe(2026)
    expect(fromMs.getUTCFullYear()).toBe(2026)
    expect(Math.floor(fromMs.getTime() / 1000)).toBe(Math.floor(fromSec.getTime() / 1000))
  })

  it('aggregateData rate computes per-second rate for ms and mixed s/ms points', () => {
    expect(
      aggregateData(
        [
          { timestamp: 1797824956000, value: 10 },
          { timestamp: 1797824957000, value: 15 },
        ],
        'rate',
      ),
    ).toBeCloseTo(5, 6)

    expect(
      aggregateData(
        [
          { timestamp: 1797824956, value: 10 },
          { timestamp: 1797824958000, value: 20 },
        ],
        'rate',
      ),
    ).toBeCloseTo(5, 6)
  })

  it('DataMapper.mapToTimeSeries sorts mixed s/ms chronologically and preserves synthetic indices', () => {
    const mixed = DataMapper.mapToTimeSeries([
      { timestamp: 1797824960, value: 3 },
      { timestamp: 1797824956081, value: 1 },
      { timestamp: 1797824958500, value: 2 },
    ])
    expect(mixed.map(p => p.value)).toEqual([1, 2, 3])

    const synthetic = DataMapper.mapToTimeSeries([
      { timestamp: 2, value: 20 },
      { timestamp: 0, value: 0 },
      { timestamp: 1, value: 10 },
    ])
    expect(synthetic.map(p => p.value)).toEqual([0, 10, 20])
  })

  it('toNumberArray sorts mixed s/ms telemetry points chronologically', () => {
    const values = toNumberArray([
      { timestamp: 1797824960, value: 3 },
      { timestamp: 1797824956081, value: 1 },
      { timestamp: 1797824958500, value: 2 },
    ])
    expect(values).toEqual([1, 2, 3])
  })

  it('alignMultiSource aligns a second-scale source with a millisecond-scale source', () => {
    const sources: DataSource[] = [
      { type: 'device', sourceId: 'dev-sec', property: 'temp' },
      { type: 'device', sourceId: 'dev-ms', property: 'temp' },
    ]
    const data = [
      [
        { timestamp: 1797824956, value: 10 },
        { timestamp: 1797824960, value: 20 },
      ],
      [
        { timestamp: 1797824956000, value: 100 },
        { timestamp: 1797824956500, value: 150 },
        { timestamp: 1797824960000, value: 200 },
      ],
    ]

    const aligned = alignMultiSource(data, sources, (_ds, idx) => `s${idx}`)
    expect(aligned).not.toBeNull()
    expect(aligned!.chartLabels).toHaveLength(3)
    expect(aligned!.series[0].data).toEqual([10, null, 20])
    expect(aligned!.series[1].data).toEqual([100, 150, 200])
  })

  it('picks chronologically newer second timestamp over older ms timestamp', () => {
    const toEpochMs = (ts: number) => (ts >= 1e8 && ts < 1e11 ? ts * 1000 : ts)
    const olderMs = 1797824956081
    const newerSec = 1797824960
    const candidates = [olderMs, newerSec]
    const newest = candidates.reduce((best, cur) => (toEpochMs(cur) > toEpochMs(best) ? cur : best))
    expect(newest).toBe(newerSec)
    expect(toEpochMs(olderMs)).toBe(olderMs)
    expect(toEpochMs(newerSec)).toBe(newerSec * 1000)
  })
})
