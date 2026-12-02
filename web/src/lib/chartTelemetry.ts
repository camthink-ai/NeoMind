/**
 * Shared telemetry source conversion for chart components.
 *
 * Converts device/metric data sources into telemetry sources suitable
 * for fetching historical time-series data.
 *
 * Always fetches raw data points — aggregation is handled by the frontend
 * (chart components or telemetryTransform) so timestamps are preserved.
 */

import type { DataSource } from '@/types/dashboard'
import { getUnifiedId, getUnifiedField, resolveSystemScope, mapLegacySystemMetric } from '@/types/dashboard'
import {
  getEffectiveTimeWindow,
  timeWindowToHours,
} from '@/lib/telemetryTransform'

/**
 * Convert a data source to a telemetry source for chart data fetching.
 * Handles telemetry, device, system, and metric source types.
 *
 * Always uses aggregate='raw' so the API returns data points with timestamps.
 * Frontend applies the user's chosen aggregation (via aggregateExt) locally.
 */
export function toTelemetrySource(
  dataSource?: DataSource,
  limit: number = 50,
  _timeRange: number = 1,
  options?: { preserveLatest?: boolean }
): DataSource | undefined {
  if (!dataSource) return undefined

  const effectiveTimeWindow = dataSource.timeWindow ?? getEffectiveTimeWindow(dataSource)

  // System telemetry sources (system:host / system:neomind) — must preserve source: 'system'
  if (dataSource.source === 'system' || dataSource.type === 'system') {
    const rawField = getUnifiedField(dataSource) ?? 'cpu_usage'
    const field = mapLegacySystemMetric(rawField)
    const scope = (dataSource.id === 'host' || dataSource.id === 'neomind')
      ? dataSource.id
      : resolveSystemScope(field)
    if (options?.preserveLatest && dataSource.mode === 'latest') {
      return {
        ...dataSource,
        type: 'system',
        source: 'system',
        id: scope,
        sourceId: scope,
        field,
        property: field,
        metricId: field,
        mode: 'latest',
      }
    }
    return {
      ...dataSource,
      type: 'system',
      source: 'system',
      id: scope,
      sourceId: scope,
      field,
      property: field,
      metricId: field,
      mode: 'timeseries',
      limit: dataSource.limit ?? limit,
      timeRange: dataSource.timeRange ?? timeWindowToHours(effectiveTimeWindow.type),
      timeWindow: effectiveTimeWindow,
      aggregate: 'raw',
      params: {
        ...dataSource.params,
        includeRawPoints: true,
      },
      transform: 'raw',
    }
  }

  // AI & Transform telemetry sources (`ai:{id}` / `transform:{id}`) — preserve source namespace
  if (
    dataSource.source === 'ai' ||
    dataSource.source === 'transform' ||
    dataSource.type === 'transform'
  ) {
    const src = dataSource.source === 'ai' ? ('ai' as const) : ('transform' as const)
    const id = getUnifiedId(dataSource) ?? ''
    const field = getUnifiedField(dataSource) ?? 'value'
    const prefixed = id && !id.startsWith(`${src}:`) ? `${src}:${id}` : id
    return {
      ...dataSource,
      type: 'transform',
      source: src,
      id,
      ...(src === 'transform' && id ? { transformId: dataSource.transformId ?? id } : {}),
      sourceId: dataSource.sourceId ?? (prefixed || id),
      field,
      property: field,
      metricId: field,
      mode: 'timeseries',
      limit: dataSource.limit ?? limit,
      timeRange: dataSource.timeRange ?? timeWindowToHours(effectiveTimeWindow.type),
      timeWindow: effectiveTimeWindow,
      aggregate: 'raw',
      params: {
        ...dataSource.params,
        includeRawPoints: true,
      },
      transform: 'raw',
    }
  }

  // Extension metric telemetry sources — preserve source: 'extension' & extensionId/extensionMetric
  if (
    dataSource.source === 'extension' ||
    dataSource.type === 'extension' ||
    dataSource.type === 'extension-metric'
  ) {
    const id = dataSource.extensionId ?? getUnifiedId(dataSource) ?? ''
    const field = getUnifiedField(dataSource) ?? dataSource.extensionMetric ?? 'value'
    return {
      ...dataSource,
      type: 'extension',
      source: 'extension',
      id,
      extensionId: id,
      sourceId: dataSource.sourceId ?? id,
      field,
      property: field,
      extensionMetric: dataSource.extensionMetric ?? field,
      metricId: dataSource.metricId ?? field,
      mode: 'timeseries',
      limit: dataSource.limit ?? limit,
      timeRange: dataSource.timeRange ?? timeWindowToHours(effectiveTimeWindow.type),
      timeWindow: effectiveTimeWindow,
      aggregate: 'raw',
      params: {
        ...dataSource.params,
        includeRawPoints: true,
      },
      transform: 'raw',
    }
  }

  // Expression data sources — preserve inline expr formula in timeseries mode
  if (dataSource.source === 'expression') {
    return {
      ...dataSource,
      source: 'expression',
      mode: 'timeseries',
      limit: dataSource.limit ?? limit,
      timeRange: dataSource.timeRange ?? timeWindowToHours(effectiveTimeWindow.type),
      timeWindow: effectiveTimeWindow,
      aggregate: 'raw',
      params: {
        ...dataSource.params,
        includeRawPoints: true,
      },
      transform: 'raw',
    }
  }

  if (dataSource.type === 'telemetry' || dataSource.mode === 'timeseries') {
    return {
      ...dataSource,
      limit: dataSource.limit ?? limit,
      timeRange: dataSource.timeRange ?? timeWindowToHours(effectiveTimeWindow.type),
      timeWindow: effectiveTimeWindow,
      aggregate: 'raw',
      params: {
        ...dataSource.params,
        includeRawPoints: true,
      },
      transform: 'raw',
    }
  }

  const sourceId = getUnifiedId(dataSource)
  if ((dataSource.type === 'device' || dataSource.type === 'metric' || dataSource.mode === 'latest') && sourceId) {
    const field = getUnifiedField(dataSource) ?? 'value'
    return {
      type: 'telemetry' as const,
      sourceId,
      metricId: field,
      timeRange: dataSource.timeRange ?? timeWindowToHours(effectiveTimeWindow.type),
      limit: dataSource.limit ?? limit,
      aggregate: 'raw' as const,
      aggregateExt: dataSource.aggregateExt,
      timeWindow: effectiveTimeWindow,
      params: { includeRawPoints: true },
      transform: 'raw' as const,
      // Preserve unified fields for consistent routing
      source: 'device' as const,
      mode: 'timeseries' as const,
      id: sourceId,
      field,
    }
  }

  return dataSource
}
