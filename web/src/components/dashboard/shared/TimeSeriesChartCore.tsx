/**
 * TimeSeriesChartCore
 *
 * Shared Recharts time-series engine backing both LineChart and AreaChart.
 * Eliminates duplicate normalization, state handling, and SVG renderer setup,
 * while adding unit formatting, fixed Y bounds, threshold reference lines,
 * point visibility, unified WidgetCardFrame, and an optional summary strip.
 */

import { useMemo, useId } from 'react'
import { useTranslation } from 'react-i18next'
import {
  LineChart as RechartsLineChart,
  AreaChart as RechartsAreaChart,
  Line,
  Area,
  XAxis,
  YAxis,
  CartesianGrid,
  Tooltip,
  Legend,
  ReferenceLine,
} from 'recharts'
import { Skeleton } from '@/components/ui/skeleton'
import { DataMapper, type TimeSeriesMappingConfig } from '@/lib/dataMapping'
import { createChartTimeFormatter } from '@/lib/telemetryTransform'
import { chartColorsHex } from '@/design-system/tokens/color'
import type { DataSourceOrList, TelemetryAggregate } from '@/types/dashboard'
import { ChartContainer } from './ChartContainer'
import { ChartTooltip } from './ChartTooltip'
import { EmptyState, ErrorState } from './DefaultStates'
import { WidgetCardFrame, type WidgetCardStyle } from './WidgetCardFrame'
import { useChartDimensions, useStaggeredData, createMemoRenderer } from './chartHooks'
import { useChartPipeline, alignMultiSource, type SeriesData } from './useChartPipeline'
import { useShareMode } from '../ShareModeContext'
import {
  isSeriesDataArray,
  isNumberArray,
  isMultiSourceData,
  extractNumericValue,
} from './dataFormatDetection'

const fallbackColors = chartColorsHex

const DEFAULT_LINE_DATA: SeriesData[] = [
  { name: 'Sample', data: [10, 15, 12, 18, 14, 20, 16, 22, 19, 25], color: undefined },
]

const DEFAULT_AREA_DATA: SeriesData[] = [
  { name: 'Revenue', data: [12, 19, 15, 25, 22, 30, 28, 35, 32, 40, 38, 45], color: undefined },
]

function transformTelemetryToChartData(
  data: unknown,
  dataMapping?: TimeSeriesMappingConfig
): { labels: string[]; values: number[] } {
  if (!data) return { labels: [], values: [] }

  if (Array.isArray(data)) {
    if (data.length > 0 && typeof data[0] === 'number') {
      return {
        labels: data.map((_, i) => `${i + 1}`),
        values: data as number[],
      }
    }

    if (data.length > 0 && typeof data[0] === 'object' && data[0] !== null && 'data' in data[0]) {
      const seriesData = data[0] as SeriesData
      return {
        labels: seriesData.data.map((_, i) => `${i + 1}`),
        values: seriesData.data,
      }
    }

    const timeSeriesPoints = DataMapper.mapToTimeSeries(data, dataMapping)
    const values = timeSeriesPoints.map(p => p.value)
    const timestamps = timeSeriesPoints.map(p => p.timestamp).filter((t): t is number => t !== undefined)
    const fmtTime = createChartTimeFormatter(timestamps)
    const labels = timeSeriesPoints.map((p, idx) => {
      if (p.timestamp) {
        const formatted = fmtTime(p.timestamp)
        if (formatted) return formatted
      }
      return p.label || `${idx + 1}`
    })

    return { labels, values }
  }

  return { labels: [], values: [] }
}

function formatSummaryStat(value: number, unit?: string): string {
  const abs = Math.abs(value)
  const formatted = Number.isInteger(value)
    ? String(value)
    : abs >= 100
      ? value.toFixed(0)
      : value.toFixed(1)
  return unit ? `${formatted} ${unit}` : formatted
}

export function formatYAxisTick(value: unknown, unit?: string): string {
  const num = typeof value === 'number' ? value : Number(value)
  if (!Number.isFinite(num)) return unit ? `${value ?? ''}${unit}` : String(value ?? '')
  const abs = Math.abs(num)
  let formatted: string
  if (abs >= 1_000_000) {
    formatted = `${Number((num / 1_000_000).toFixed(1))}M`
  } else if (abs >= 1000) {
    formatted = `${Number((num / 1000).toFixed(1))}k`
  } else {
    formatted = Number.isInteger(num) ? String(num) : String(Number(num.toFixed(1)))
  }
  return unit ? `${formatted}${unit}` : formatted
}

export function computeYAxisWidth(
  data: Array<Record<string, unknown>>,
  seriesCount: number,
  unit?: string,
): number {
  let maxLen = formatYAxisTick(0, unit).length
  const count = Math.max(1, seriesCount)
  for (const row of data) {
    for (let i = 0; i < count; i++) {
      const val = row[`series${i}`]
      if (typeof val === 'number' && Number.isFinite(val)) {
        const len = formatYAxisTick(val, unit).length
        if (len > maxLen) maxLen = len
      }
    }
  }
  return Math.min(76, Math.max(unit ? 44 : 34, Math.ceil(maxLen * 6.5) + 12))
}

export interface TimeSeriesChartCoreProps {
  mode: 'line' | 'area'
  dataSource?: DataSourceOrList
  series?: SeriesData[]
  labels?: string[]
  title?: string
  height?: number | 'auto'
  showGrid?: boolean
  showLegend?: boolean
  showTooltip?: boolean
  smooth?: boolean
  fillArea?: boolean
  color?: string
  size?: 'sm' | 'md' | 'lg'
  cardStyle?: WidgetCardStyle
  unit?: string
  yMin?: number
  yMax?: number
  warningThreshold?: number
  dangerThreshold?: number
  showSummary?: boolean
  showPoints?: boolean
  limit?: number
  timeRange?: number
  aggregate?: TelemetryAggregate
  dataMapping?: TimeSeriesMappingConfig
  className?: string
}

interface RendererProps {
  data: any[]
  series: SeriesData[]
  showGrid: boolean
  showTooltip: boolean
  showLegend: boolean
  color?: string
  smooth: boolean
  fillArea: boolean
  unit?: string
  yMin?: number
  yMax?: number
  warningThreshold?: number
  dangerThreshold?: number
  showPoints: boolean
  animate: boolean
  width: number
  height: number
  uid: string
}

function renderThresholdLines(warningThreshold?: number, dangerThreshold?: number) {
  return (
    <>
      {warningThreshold !== undefined && Number.isFinite(warningThreshold) && (
        <ReferenceLine
          y={warningThreshold}
          stroke="var(--warning, #f59e0b)"
          strokeDasharray="4 4"
          strokeOpacity={0.85}
        />
      )}
      {dangerThreshold !== undefined && Number.isFinite(dangerThreshold) && (
        <ReferenceLine
          y={dangerThreshold}
          stroke="var(--destructive, #ef4444)"
          strokeDasharray="4 4"
          strokeOpacity={0.85}
        />
      )}
    </>
  )
}

function buildYAxisDomain(yMin?: number, yMax?: number): [number | 'auto', number | 'auto'] | undefined {
  if (yMin === undefined && yMax === undefined) return undefined
  return [
    yMin !== undefined && Number.isFinite(yMin) ? yMin : 'auto',
    yMax !== undefined && Number.isFinite(yMax) ? yMax : 'auto',
  ]
}

const LineChartRenderer = createMemoRenderer(({
  data, series, showGrid, showTooltip, showLegend, color, smooth, fillArea,
  unit, yMin, yMax, warningThreshold, dangerThreshold, showPoints, animate, width, height, uid,
}: RendererProps) => {
  const domain = buildYAxisDomain(yMin, yMax)
  const yAxisWidth = computeYAxisWidth(data, series.length, unit)
  return (
    <RechartsLineChart width={width} height={height} data={data} margin={{ top: 5, right: 5, bottom: 0, left: 0 }}>
      <defs>
        {series.map((s, i) => {
          const seriesColor = s.color || color || fallbackColors[i % fallbackColors.length]
          return (
            <linearGradient key={i} id={`line-grad-${uid}-${i}`} x1="0" y1="0" x2="0" y2="1">
              <stop offset="5%" stopColor={seriesColor} stopOpacity={0.2} />
              <stop offset="95%" stopColor={seriesColor} stopOpacity={0} />
            </linearGradient>
          )
        })}
      </defs>
      {showGrid && <CartesianGrid vertical={false} strokeDasharray="4 4" className="stroke-muted" />}
      <XAxis dataKey="name" axisLine={false} tickLine={false} tickMargin={10} tick={{ fill: 'var(--muted-foreground)', fontSize: 10 }} interval="preserveStartEnd" />
      <YAxis
        axisLine={false}
        tickLine={false}
        tickMargin={8}
        width={yAxisWidth}
        domain={domain}
        tickFormatter={(v) => formatYAxisTick(v, unit)}
        tick={{ fill: 'var(--muted-foreground)', fontSize: 10 }}
      />
      {showTooltip && <Tooltip content={<ChartTooltip unit={unit} />} />}
      {showLegend && <Legend iconSize={8} iconType="circle" wrapperStyle={{ fontSize: 11, paddingTop: 4 }} />}
      {renderThresholdLines(warningThreshold, dangerThreshold)}
      {series.map((s, i) => {
        const seriesColor = s.color || color || fallbackColors[i % fallbackColors.length]
        const dotConfig = showPoints ? { r: 2.5, strokeWidth: 1.5 } : data.length <= 2 ? { r: 4, strokeWidth: 2 } : false
        return (
          <g key={i}>
            {fillArea && <Area type={smooth ? 'monotone' : 'linear'} dataKey={`series${i}`} stroke="none" fill={`url(#line-grad-${uid}-${i})`} isAnimationActive={animate} animationDuration={animate ? 800 : 0} />}
            <Line
              type={smooth ? 'monotone' : 'linear'}
              dataKey={`series${i}`}
              name={s.name}
              stroke={seriesColor}
              strokeWidth={2}
              dot={dotConfig}
              connectNulls
              isAnimationActive={animate}
              animationDuration={animate ? 800 : 0}
              activeDot={{ r: 4, className: 'fill-background stroke-[2px]' }}
              strokeLinejoin="round"
              strokeLinecap="round"
            />
          </g>
        )
      })}
    </RechartsLineChart>
  )
})

const AreaChartRenderer = createMemoRenderer(({
  data, series, showGrid, showTooltip, showLegend, color, smooth,
  unit, yMin, yMax, warningThreshold, dangerThreshold, showPoints, animate, width, height, uid,
}: Omit<RendererProps, 'fillArea'>) => {
  const domain = buildYAxisDomain(yMin, yMax)
  const yAxisWidth = computeYAxisWidth(data, series.length, unit)
  return (
    <RechartsAreaChart width={width} height={height} data={data} margin={{ top: 5, right: 5, bottom: 0, left: 0 }}>
      <defs>
        {series.map((s, i) => {
          const seriesColor = s.color || color || fallbackColors[i % fallbackColors.length]
          return (
            <linearGradient key={i} id={`area-grad-${uid}-${i}`} x1="0" y1="0" x2="0" y2="1">
              <stop offset="5%" stopColor={seriesColor} stopOpacity={0.3} />
              <stop offset="95%" stopColor={seriesColor} stopOpacity={0.02} />
            </linearGradient>
          )
        })}
      </defs>
      {showGrid && <CartesianGrid vertical={false} strokeDasharray="4 4" className="stroke-muted" />}
      <XAxis dataKey="name" axisLine={false} tickLine={false} tickMargin={10} tick={{ fill: 'var(--muted-foreground)', fontSize: 10 }} interval="preserveStartEnd" />
      <YAxis
        axisLine={false}
        tickLine={false}
        tickMargin={8}
        width={yAxisWidth}
        domain={domain}
        tickFormatter={(v) => formatYAxisTick(v, unit)}
        tick={{ fill: 'var(--muted-foreground)', fontSize: 10 }}
      />
      {showTooltip && <Tooltip content={<ChartTooltip unit={unit} />} />}
      {showLegend && <Legend iconSize={8} iconType="circle" wrapperStyle={{ fontSize: 11, paddingTop: 4 }} />}
      {renderThresholdLines(warningThreshold, dangerThreshold)}
      {series.map((s, i) => {
        const seriesColor = s.color || color || fallbackColors[i % fallbackColors.length]
        const dotConfig = showPoints ? { r: 2.5, strokeWidth: 1.5 } : data.length <= 2 ? { r: 4, strokeWidth: 2 } : false
        return (
          <Area
            key={i}
            type={smooth ? 'monotone' : 'linear'}
            dataKey={`series${i}`}
            name={s.name}
            stroke={seriesColor}
            strokeWidth={2}
            fill={`url(#area-grad-${uid}-${i})`}
            dot={dotConfig}
            isAnimationActive={animate}
            animationDuration={animate ? 800 : 0}
            strokeLinejoin="round"
            strokeLinecap="round"
            connectNulls
          />
        )
      })}
    </RechartsAreaChart>
  )
})

function ChartWithDimensions(props: Omit<RendererProps, 'width' | 'height' | 'uid' | 'animate'> & { mode: 'line' | 'area' }) {
  const { mode, data, series, showGrid, showTooltip, showLegend, color, smooth, fillArea, unit, yMin, yMax, warningThreshold, dangerThreshold, showPoints } = props
  const { isSnapshot = false } = useShareMode()
  const animate = !isSnapshot
  const { ref, width, height, turn } = useChartDimensions()
  const staggeredData = useStaggeredData(data, turn)
  const staggeredSeries = useStaggeredData(series, turn)
  const uid = useId().replace(/:/g, '')

  return (
    <div ref={ref} style={{ width: '100%', height: '100%' }}>
      {width > 0 && height > 0 && (
        mode === 'area' ? (
          <AreaChartRenderer
            uid={uid}
            data={staggeredData}
            series={staggeredSeries}
            showGrid={showGrid}
            showTooltip={showTooltip}
            showLegend={showLegend}
            color={color}
            smooth={smooth}
            unit={unit}
            yMin={yMin}
            yMax={yMax}
            warningThreshold={warningThreshold}
            dangerThreshold={dangerThreshold}
            showPoints={showPoints}
            animate={animate}
            width={width}
            height={height}
          />
        ) : (
          <LineChartRenderer
            uid={uid}
            data={staggeredData}
            series={staggeredSeries}
            showGrid={showGrid}
            showTooltip={showTooltip}
            showLegend={showLegend}
            color={color}
            smooth={smooth}
            fillArea={fillArea}
            unit={unit}
            yMin={yMin}
            yMax={yMax}
            warningThreshold={warningThreshold}
            dangerThreshold={dangerThreshold}
            showPoints={showPoints}
            animate={animate}
            width={width}
            height={height}
          />
        )
      )}
    </div>
  )
}

export function TimeSeriesChartCore({
  mode,
  dataSource,
  series: propSeries,
  labels: propLabels,
  title,
  height: _height = 'auto',
  showGrid = false,
  showLegend = false,
  showTooltip = true,
  smooth = true,
  fillArea = false,
  color,
  size = 'md',
  cardStyle = 'default',
  unit,
  yMin,
  yMax,
  warningThreshold,
  dangerThreshold,
  showSummary = false,
  showPoints = false,
  limit = 50,
  timeRange = 1,
  aggregate = 'raw',
  dataMapping,
  className,
}: TimeSeriesChartCoreProps) {
  const { t } = useTranslation('dashboardComponents')

  const {
    sources, data, loading, error, latestTimestamp,
    showLoading, getSeriesName,
  } = useChartPipeline<any>({
    dataSource,
    aggregate,
    limit,
    timeRange,
    fallback: propSeries ?? [],
    preserveMultiple: true,
  })

  const normalizedSeries: SeriesData[] = useMemo(() => {
    if (isMultiSourceData(data, sources.length)) {
      const seriesResult = sources.map((ds, idx) => {
        const sourceData = idx < data.length ? data[idx] : []
        let values: number[] = []
        if (Array.isArray(sourceData)) {
          if (isNumberArray(sourceData)) {
            values = sourceData as number[]
          } else {
            const { values: v } = transformTelemetryToChartData(sourceData, dataMapping)
            values = v
          }
        }
        return { name: getSeriesName(ds, idx), data: values, color: undefined } as SeriesData
      })

      if (seriesResult.some(s => s.data.length > 0)) {
        return seriesResult
      }
    }

    if (dataSource && isSeriesDataArray(data)) {
      return data
    }

    if (dataSource && Array.isArray(data) && data.length > 0 && !isSeriesDataArray(data)) {
      const { values } = transformTelemetryToChartData(data, dataMapping)
      if (values.length > 0) {
        const singleSource = sources[0]
        const seriesName = singleSource ? getSeriesName(singleSource, 0) : 'Value'
        return [{ name: seriesName, data: values, color: undefined } as SeriesData]
      }
    }

    if (dataSource && typeof data === 'number') {
      return [{ name: 'Value', data: [data], color: undefined } as SeriesData]
    }

    if (dataSource && isNumberArray(data)) {
      return [{ name: 'Value', data: data as number[], color: undefined } as SeriesData]
    }

    if (!dataSource && propSeries && Array.isArray(propSeries) && propSeries.length > 0) {
      const validSeries = propSeries.filter(s => Array.isArray(s?.data))
      if (validSeries.length > 0) return validSeries
    }

    if (dataSource) return []

    return mode === 'area' ? DEFAULT_AREA_DATA : DEFAULT_LINE_DATA
  }, [data, propSeries, dataSource, dataMapping, sources, getSeriesName, mode])

  const { chartLabels, alignedSeries } = useMemo(() => {
    if (sources.length > 1 && isMultiSourceData(data, sources.length)) {
      const aligned = alignMultiSource(data, sources, getSeriesName, dataMapping)
      if (aligned) return { chartLabels: aligned.chartLabels, alignedSeries: aligned.series }
    }

    if (dataSource && Array.isArray(data) && data.length > 0) {
      const first = data[0]
      if (typeof first === 'object' && first !== null && ('timestamp' in first || 't' in first || 'time' in first)) {
        const { labels: telemetryLabels, values } = transformTelemetryToChartData(data, dataMapping)
        if (telemetryLabels.length > 0) {
          const singleSource = sources[0]
          const seriesName = singleSource ? getSeriesName(singleSource, 0) : 'Value'
          return {
            chartLabels: telemetryLabels,
            alignedSeries: [{ name: seriesName, data: values, color: undefined } as SeriesData],
          }
        }
      }
    }

    if (!dataSource && propLabels && propLabels.length > 0) {
      return { chartLabels: propLabels, alignedSeries: normalizedSeries }
    }

    const maxDataLength = normalizedSeries.map(s => s.data?.length ?? 0).reduce((a, b) => Math.max(a, b), 0)
    return {
      chartLabels: Array.from({ length: maxDataLength }, (_, i) => `${i}`),
      alignedSeries: normalizedSeries,
    }
  }, [data, sources, dataMapping, normalizedSeries, dataSource, propLabels, getSeriesName])

  const series = alignedSeries.length > 0 ? alignedSeries : normalizedSeries

  const chartData = useMemo(() => {
    return chartLabels.map((label, idx) => {
      const point: any = { name: label }
      series.forEach((s, i) => {
        const raw = s.data?.[idx]
        point[`series${i}`] = raw != null ? extractNumericValue(raw) : null
      })
      return point
    })
  }, [chartLabels, series])

  const summary = useMemo(() => {
    if (!showSummary) return null
    const values = chartData
      .map(d => d.series0)
      .filter((v): v is number => typeof v === 'number' && Number.isFinite(v))
    if (values.length === 0) return null
    const latest = values[values.length - 1]
    const min = Math.min(...values)
    const max = Math.max(...values)
    const avg = values.reduce((a, b) => a + b, 0) / values.length
    return { latest, max, min, avg }
  }, [showSummary, chartData])

  if (showLoading) {
    return (
      <WidgetCardFrame cardStyle={cardStyle} size={size} title={title} className={className}>
        <Skeleton className="w-full flex-1 min-h-0" />
      </WidgetCardFrame>
    )
  }

  if (error && dataSource) {
    return <ErrorState size={size} className={className} />
  }

  if ((dataSource && !loading && series.length === 0) || (!loading && chartData.length === 0)) {
    return (
      <EmptyState
        size={size}
        className={className}
        message={title ? `${title} - ${t('defaultStates.noData')}` : undefined}
        latestTimestamp={latestTimestamp}
      />
    )
  }

  return (
    <WidgetCardFrame
      cardStyle={cardStyle}
      size={size}
      title={title}
      accentColor={color}
      headerRight={
        summary ? (
          <div className="flex items-center gap-2 text-[11px] text-muted-foreground tabular-nums">
            <span>
              {t('visualDashboard.summaryLatest')}{' '}
              <strong className="text-foreground font-semibold">{formatSummaryStat(summary.latest, unit)}</strong>
            </span>
            <span className="hidden sm:inline">
              {t('visualDashboard.summaryMax')}{' '}
              <strong className="text-foreground font-medium">{formatSummaryStat(summary.max, unit)}</strong>
            </span>
            <span className="hidden lg:inline">
              {t('visualDashboard.summaryMin')}{' '}
              <strong className="text-foreground font-medium">{formatSummaryStat(summary.min, unit)}</strong>
            </span>
            <span className="hidden xl:inline">
              {t('visualDashboard.summaryAvg')}{' '}
              <strong className="text-foreground font-medium">{formatSummaryStat(summary.avg, unit)}</strong>
            </span>
          </div>
        ) : undefined
      }
      className={className}
    >
      <ChartContainer>
        <ChartWithDimensions
          mode={mode}
          data={chartData}
          series={series}
          showGrid={showGrid}
          showTooltip={showTooltip}
          showLegend={showLegend}
          color={color}
          smooth={smooth}
          fillArea={fillArea}
          unit={unit}
          yMin={yMin}
          yMax={yMax}
          warningThreshold={warningThreshold}
          dangerThreshold={dangerThreshold}
          showPoints={showPoints}
        />
      </ChartContainer>
    </WidgetCardFrame>
  )
}
