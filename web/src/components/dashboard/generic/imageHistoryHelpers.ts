import { cn } from '@/lib/utils'
import type { DataSource } from '@/types/dashboard'
import { getSourceId } from '@/types/dashboard'

export type ImageHistoryFit = 'contain' | 'cover' | 'fill' | 'none' | 'scale-down'

/** Default / recommended fit for PIR-like captures — contain avoids stretch. */
export const IMAGE_HISTORY_DEFAULT_FIT: ImageHistoryFit = 'contain'

/**
 * Frame classes: fill the grid cell when the parent stretches (`h-full` +
 * `flex-1`), with a sensible min-height so non-grid hosts stay usable.
 */
export function imageHistoryFrameClass(size: 'sm' | 'md' | 'lg' = 'md'): string {
  const minH = size === 'sm' ? 'min-h-[120px]' : size === 'lg' ? 'min-h-[240px]' : 'min-h-[180px]'
  return cn('w-full flex-1 relative', minH)
}

/** Map fit prop → object-* utility. Unknown values fall back to contain. */
export function imageHistoryObjectFitClass(
  fit: ImageHistoryFit = IMAGE_HISTORY_DEFAULT_FIT,
): string {
  switch (fit) {
    case 'cover':
      return 'object-cover'
    case 'fill':
      return 'object-fill'
    case 'none':
      return 'object-none'
    case 'scale-down':
      return 'object-scale-down'
    case 'contain':
    default:
      return 'object-contain'
  }
}

/**
 * Force image-history telemetry semantics onto a data source.
 * Always clears `timeWindow` so persisted `last_1hour` cannot shrink a
 * widget configured for 48h/120h (PIR boards store both).
 */
export function normalizeDataSourceForImages(
  ds: DataSource | undefined,
  limit: number = 200,
  timeRange: number = 48,
): DataSource | undefined {
  if (!ds) return undefined

  if (ds.type === 'telemetry') {
    return {
      ...ds,
      limit,
      timeRange,
      timeWindow: undefined,
      params: { ...ds.params, includeRawPoints: true, isImage: true },
      transform: 'raw',
    }
  }

  if (ds.type === 'device' || ds.type === 'metric') {
    const sourceId = getSourceId(ds)
    return {
      type: 'telemetry',
      sourceId,
      metricId: ds.metricId ?? ds.property ?? 'image',
      timeRange,
      limit,
      aggregate: 'raw',
      params: { includeRawPoints: true, isImage: true },
      transform: 'raw',
      refresh: ds.refresh ?? 60,
    }
  }

  return {
    ...ds,
    limit,
    timeRange,
    timeWindow: undefined,
    params: { ...ds.params, isImage: true },
  }
}
