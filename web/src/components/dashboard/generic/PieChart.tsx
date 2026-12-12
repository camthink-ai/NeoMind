/**
 * Pie Chart Component
 *
 * Unified with dashboard design system.
 * Supports telemetry data binding for categorical/part-to-whole data.
 *
 * Enhanced with time-series aggregation support:
 * - Aggregate multiple data points into single values
 * - Support for different aggregation methods (latest, avg, sum, etc.)
 * - Time window selection for data scope
 */

import { useMemo, memo } from 'react'
import { useTranslation } from 'react-i18next'
import {
  PieChart as RechartsPieChart,
  Pie,
  Cell,
  Tooltip,
  Legend,
} from 'recharts'
import { Skeleton } from '@/components/ui/skeleton'
import { cn } from '@/lib/utils'
import { DataMapper, type CategoricalMappingConfig } from '@/lib/dataMapping'
import { parseStrictNumber } from '@/lib/safeValueFormat'
import { dashboardCardBase, dashboardComponentSize } from '@/design-system/tokens/size'
import { indicatorFontWeight } from '@/design-system/tokens/indicator'
import { chartColors as designChartColors, chartColorsHex } from '@/design-system/tokens/color'
import type { DataSource, DataSourceOrList, TelemetryAggregate, TimeWindowType } from '@/types/dashboard'
import { getSourceId } from '@/types/dashboard'
import { ChartContainer, ChartTooltip, EmptyState, ErrorState, useChartDimensions, useStaggeredData, createMemoRenderer, useChartPipeline } from '../shared'
import { useShareMode } from '../shareMode'
import { isNameValueData, isNumberArray, isMultiSourceData, isMultiSourceScalarData } from '../shared'
import {
  aggregateData,
} from '@/lib/telemetryTransform'

// Use design system chart colors
const _chartColors = designChartColors

// Fallback colors as hex values for SVG
const fallbackColors = chartColorsHex

/**
 * Transform telemetry points to pie chart data using DataMapper.
 * Handles: [{ name, value }, { label, val }, { category, count }, { timestamp, value }] or raw numbers
 *
 * For categorical data (strings), groups by value and counts occurrences.
 * The aggregate parameter controls behavior:
 * - 'count': Always group by value and count (for distribution charts)
 * - Other: Auto-detect categorical vs numeric data
 */
function transformTelemetryToPieData(
  data: unknown,
  dataMapping?: CategoricalMappingConfig,
  aggregate?: TelemetryAggregate,
  t?: (key: string, params?: Record<string, unknown>) => string
): PieData[] {
  if (!data || !Array.isArray(data)) return []

  // Handle simple number array
  if (data.length > 0 && typeof data[0] === 'number') {
    return (data as number[]).map((value, index) => ({
      name: t ? t('chart.item', { count: index + 1 }) : `Item ${index + 1}`,
      value,
    }))
  }

  // Check if already in PieData format FIRST (has both name and value)
  if (data.length > 0 && typeof data[0] === 'object' && data[0] !== null && 'value' in data[0] && 'name' in data[0]) {
    return data as PieData[]
  }

  // Handle raw telemetry points format: [{ timestamp, value }, ...]
  if (data.length > 0 && typeof data[0] === 'object' && data[0] !== null && 'value' in data[0]) {
    const telemetryPoints = data as Array<{ timestamp?: number; value: unknown }>

    const hasCategorical = telemetryPoints.some(
      (p) => typeof p.value === 'boolean' || (parseStrictNumber(p.value) === null && p.value !== null && p.value !== undefined),
    )
    const forceCounting = aggregate === 'count'

    if (hasCategorical || forceCounting) {
      const counts = new Map<string, number>()
      for (const point of telemetryPoints) {
        let key: string
        const num = parseStrictNumber(point.value)
        if (num !== null) {
          key = String(Math.round(num * 100) / 100)
        } else if (typeof point.value === 'boolean') {
          key = point.value ? 'True' : 'False'
        } else if (typeof point.value === 'object' && point.value !== null) {
          key = JSON.stringify(point.value)
        } else {
          key = String(point.value ?? 'unknown')
        }
        counts.set(key, (counts.get(key) ?? 0) + 1)
      }

      return Array.from(counts.entries())
        .sort((a, b) => b[1] - a[1])
        .map(([name, value]) => ({
          name,
          value,
        }))
    }

    // Numeric telemetry points without count aggregation
    return telemetryPoints.map((point, index) => {
      let name = t ? t('chart.item', { count: index + 1 }) : `Item ${index + 1}`
      if (point.timestamp) {
        const date = new Date(point.timestamp > 10000000000 ? point.timestamp : point.timestamp * 1000)
        if (!isNaN(date.getTime())) {
          name = date.toLocaleTimeString('en-US', { hour: '2-digit', minute: '2-digit' })
        }
      }
      return {
        name,
        value: parseStrictNumber(point.value) ?? 0,
      }
    })
  }

  // Use DataMapper for categorical data
  const categoricalPoints = DataMapper.mapToCategorical(data, dataMapping)

  return categoricalPoints.map(p => ({
    name: p.name,
    value: p.value,
    color: p.color,
  }))
}

export interface PieData {
  name: string
  value: number
  color?: string
}

export interface PieChartProps {
  // Data source configuration
  dataSource?: DataSourceOrList  // Support both single and multiple data sources

  // Data
  data?: PieData[]

  // Display options
  title?: string
  height?: number | 'auto'
  showLegend?: boolean
  showTooltip?: boolean
  showLabels?: boolean

  // Style
  variant?: 'pie' | 'donut'
  innerRadius?: number | string
  outerRadius?: number | string

  // === Telemetry options ===
  // Legacy options (kept for backward compatibility)
  limit?: number
  timeRange?: number

  // === New: Data transformation options ===
  // How to aggregate time-series data
  aggregate?: TelemetryAggregate
  // Time window for data
  timeWindow?: TimeWindowType

  // Data mapping configuration
  dataMapping?: CategoricalMappingConfig

  // Styling
  colors?: string[]
  size?: 'sm' | 'md' | 'lg'
  className?: string
}

export const PieChart = memo(function PieChart({
  dataSource,
  data: propData,
  title,
  height: _height = 'auto',
  showLegend = false,
  showTooltip = true,
  showLabels = false,
  variant = 'donut',
  innerRadius = '60%',
  outerRadius = '80%',
  limit = 10,
  timeRange = 1,
  aggregate = 'latest',  // Default to latest value for pie charts
  timeWindow,
  dataMapping,
  colors,
  size = 'md',
  className,
}: PieChartProps) {
  const { t } = useTranslation('dashboardComponents')
  const config = dashboardComponentSize[size]

  const effectiveDataSource = useMemo<DataSourceOrList | undefined>(() => {
    if (!dataSource || !timeWindow) return dataSource
    const applyTw = (ds: DataSource) => (ds && !ds.timeWindow ? { ...ds, timeWindow: { type: timeWindow } } : ds)
    return Array.isArray(dataSource) ? dataSource.map(applyTw) : applyTw(dataSource)
  }, [dataSource, timeWindow])

  // Shared data pipeline — same pattern as LineChart/AreaChart
  const {
    sources, data, loading, error, effectiveAggregate,
    hasData: _hasData, showLoading, getSeriesName, getDeviceName, latestTimestamp,
  } = useChartPipeline<PieData[] | number[] | number[][]>({
    dataSource: effectiveDataSource,
    aggregate,
    limit,
    timeRange,
    fallback: propData ?? [],
    preserveMultiple: true,
    preserveLatest: true,
  })

  // Normalize data to PieData[] format
  const chartData: PieData[] = useMemo(() => {
    const chartColors = colors || fallbackColors

    // Multi-source scalar data - pair each scalar directly with its source label
    if (isMultiSourceScalarData(data, sources.length)) {
      const scalarList = data as unknown[]
      return sources.map((ds, i) => {
        const raw = parseStrictNumber(scalarList[i]) ?? 0
        const value = Number.isInteger(raw) ? raw : Math.round(raw * 100) / 100
        return {
          name: getSeriesName(ds, i),
          value,
          color: chartColors[i % chartColors.length],
        }
      })
    }

    // Multi-source data - combine into single pie chart
    if (isMultiSourceData(data, sources.length)) {
      return sources.map((ds, i) => {
        const arr = data[i]
        const seriesLabel = getSeriesName(ds, i)
        if (!Array.isArray(arr)) {
          return {
            name: seriesLabel,
            value: 0,
            color: chartColors[i % chartColors.length],
          }
        }

        // Check if data contains telemetry points with value property
        const firstItem = arr[0] as { value?: unknown; timestamp?: number } | undefined
        const hasTelemetryPoints = typeof firstItem === 'object' && firstItem !== null && 'value' in firstItem

        if (hasTelemetryPoints) {
          // Extract values from telemetry points
          const values = (arr as Array<{ value?: unknown }>).map(item => {
            const val = item.value
            return typeof val === 'number' ? val : parseFloat(String(val)) || 0
          }).filter(v => !isNaN(v))

          if (values.length > 0) {
            // Create timePoints for aggregation (use actual timestamps if available)
            const now = Date.now() / 1000
            const timePoints = (arr as Array<{ value?: unknown; timestamp?: number }>).map((item, idx) => ({
              timestamp: item.timestamp || (now - (values.length - idx) * 60),
              value: values[idx],
            }))

            const aggregatedValue = aggregateData(timePoints, effectiveAggregate)
            return {
              name: seriesLabel,
              value: aggregatedValue ?? 0,
              color: chartColors[i % chartColors.length],
            }
          }
        }

        // Handle simple number array
        const numericValues = (arr as unknown[]).filter(v => typeof v === 'number')
        if (numericValues.length > 0) {
          const now = Date.now() / 1000
          const timePoints = numericValues.map((v, idx) => ({
            timestamp: now - (numericValues.length - idx) * 60,
            value: v as number,
          }))
          const aggregatedValue = aggregateData(timePoints, effectiveAggregate)
          return {
            name: seriesLabel,
            value: aggregatedValue ?? 0,
            color: chartColors[i % chartColors.length],
          }
        }

        return {
          name: seriesLabel,
          value: 0,
          color: chartColors[i % chartColors.length],
        }
      })
    }

    // Handle telemetry data FIRST (when dataSource is provided)
    if (dataSource && isNameValueData(data)) {
      return data as PieData[]
    }

    // Transform telemetry points (handles both numeric and categorical data)
    if (dataSource && Array.isArray(data) && data.length > 0 && !isNameValueData(data)) {
      const transformed = transformTelemetryToPieData(data, dataMapping, effectiveAggregate, t)
      if (transformed.length > 0) {
        return transformed
      }
    }

    // Handle number array from data source - apply aggregation
    if (dataSource && isNumberArray(data)) {
      const values = data as number[]
      const timePoints = values.map((v, idx) => ({
        timestamp: Date.now() / 1000 - (values.length - idx) * 60,
        value: v,
      }))

      const aggregatedValue = aggregateData(timePoints, effectiveAggregate)
      return [{
        name: getSourceId(sources[0]) ? getDeviceName(getSourceId(sources[0])!) : 'Value',
        value: aggregatedValue ?? values[values.length - 1] ?? 0,
      }]
    }

    // If no dataSource, use propData (static data)
    if (!dataSource && propData && Array.isArray(propData) && propData.length > 0) {
      return propData
    }

    // If dataSource is set but data is empty, return empty array (will show EmptyState)
    if (dataSource && !loading && Array.isArray(data) && data.length === 0) {
      return []
    }

    // Return default sample data for preview only (no dataSource)
    return [
      { name: t('chart.categoryA'), value: 30 },
      { name: t('chart.categoryB'), value: 45 },
      { name: t('chart.categoryC'), value: 25 },
    ]
  }, [data, propData, dataSource, sources, dataMapping, effectiveAggregate, loading, t, colors, getSeriesName, getDeviceName])

  if (showLoading) {
    return (
      <div className={cn(dashboardCardBase, 'h-full flex flex-col', config.padding, className)}>
        {title && (
          <div className={cn('mb-3', indicatorFontWeight.title, config.titleText)}>{title}</div>
        )}
        <Skeleton className={cn('w-full', 'flex-1 min-h-0')} />
      </div>
    )
  }

  if (error && dataSource) {
    return <ErrorState size={size} className={className} />
  }

  // Only show empty state when loading is fully complete
  if (!loading && chartData.length === 0) {
    return <EmptyState size={size} className={className} latestTimestamp={latestTimestamp} message={title ? `${title} - ${t('defaultStates.noData')}` : undefined} />
  }

  const effectiveColors = colors || fallbackColors

  return (
    <div className={cn(dashboardCardBase, config.padding, className)}>
      {title && (
        <div className={cn('mb-3 truncate', indicatorFontWeight.title, config.titleText)} title={title}>{title}</div>
      )}
      <ChartContainer>
        <PieChartWithDimensions chartData={chartData} showTooltip={showTooltip} showLegend={showLegend} showLabels={showLabels} variant={variant} innerRadius={innerRadius} outerRadius={outerRadius} effectiveColors={effectiveColors} />
      </ChartContainer>
    </div>
  )
})

const PieChartRenderer = createMemoRenderer(({ chartData, showTooltip, showLegend, showLabels, variant, innerRadius, outerRadius, effectiveColors, animate, width, height }: {
  chartData: PieData[]
  showTooltip: boolean
  showLegend: boolean
  showLabels: boolean
  variant: string
  innerRadius: number | string
  outerRadius: number | string
  effectiveColors: readonly string[]
  animate: boolean
  width: number
  height: number
}) => {
  const minDim = Math.min(width, height)
  const resolvedInnerRadius = variant === 'donut'
    ? (typeof innerRadius === 'number' && minDim > 0
      ? Math.min(innerRadius, Math.max(0, Math.floor(minDim * 0.28)))
      : innerRadius)
    : 0
  return (
    <RechartsPieChart width={width} height={height} margin={{ top: 0, right: 0, bottom: 0, left: 0 }}>
      <Pie
        data={chartData}
        cx="50%"
        cy="50%"
        labelLine={false}
        label={
          showLabels
            ? (entry) => {
                const name = String(entry.name ?? '')
                return name.length > 14 ? `${name.slice(0, 13)}…` : name
              }
            : false
        }
        innerRadius={resolvedInnerRadius}
        outerRadius={outerRadius}
        dataKey="value"
        isAnimationActive={animate}
        animationDuration={animate ? 600 : 0}
      >
        {chartData.map((entry, index) => (
          <Cell key={`cell-${index}`} fill={entry.color || effectiveColors[index % effectiveColors.length]} stroke="none" />
        ))}
      </Pie>
      {showTooltip && <Tooltip content={<ChartTooltip />} />}
      {showLegend && <Legend iconSize={8} iconType="circle" wrapperStyle={{ fontSize: 11, paddingTop: 4 }} />}
    </RechartsPieChart>
  )
})

function PieChartWithDimensions({ chartData, showTooltip, showLegend, showLabels, variant, innerRadius, outerRadius, effectiveColors }: {
  chartData: PieData[]
  showTooltip: boolean
  showLegend: boolean
  showLabels: boolean
  variant: string
  innerRadius: number | string
  outerRadius: number | string
  effectiveColors: readonly string[]
}) {
  const { isSnapshot = false } = useShareMode()
  const animate = !isSnapshot
  const { ref, width, height, turn } = useChartDimensions()
  const staggeredChartData = useStaggeredData(chartData, turn)
  return (
    <div ref={ref} style={{ width: '100%', height: '100%' }}>
      {width > 0 && height > 0 && (
        <PieChartRenderer chartData={staggeredChartData} showTooltip={showTooltip} showLegend={showLegend} showLabels={showLabels} variant={variant} innerRadius={innerRadius} outerRadius={outerRadius} effectiveColors={effectiveColors} animate={animate} width={width} height={height} />
      )}
    </div>
  )
}
