/**
 * DataTransformConfig Component
 *
 * Configuration UI for time-series data transformation.
 * Uses unified Field component for consistent styling.
 */

import { useMemo, useEffect } from 'react'
import { useTranslation } from 'react-i18next'
import { format } from 'date-fns'
import { CalendarIcon, Layers } from 'lucide-react'
import { Label } from '@/components/ui/label'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { Calendar } from '@/components/ui/calendar'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import { Field } from '@/components/ui/field'
import type {
  TelemetryAggregate,
  TimeWindowType,
  DataSource,
  DataSourceOrList,
} from '@/types/dashboard'
import { normalizeDataSource } from '@/types/dashboard'
import { cn } from "@/lib/utils"
import { textNano } from "@/design-system/tokens/typography"

export interface DataTransformConfigProps {
  dataSource?: DataSourceOrList
  onChange: (updates: Partial<DataSource>) => void
  // Show/hide specific options based on chart type
  chartType?: 'pie' | 'bar' | 'line' | 'area' | 'card' | 'sparkline' | 'led' | 'progress'
  readonly?: boolean
  // Simplified mode for single-value components (card, led, progress)
  simplified?: boolean
}

// ============================================================================
// Options Data
// ============================================================================

// Time window options factory (uses translations)
function getTimeWindowOptions(t: (key: string) => string): Array<{ value: TimeWindowType; label: string }> {
  return [
    { value: 'now', label: t('dataTransform.timeWindow.now') },
    { value: 'last_5min', label: t('dataTransform.timeWindow.last5min') },
    { value: 'last_15min', label: t('dataTransform.timeWindow.last15min') },
    { value: 'last_30min', label: t('dataTransform.timeWindow.last30min') },
    { value: 'last_1hour', label: t('dataTransform.timeWindow.last1hour') },
    { value: 'last_6hours', label: t('dataTransform.timeWindow.last6hours') },
    { value: 'last_24hours', label: t('dataTransform.timeWindow.last24hours') },
    { value: 'last_7days', label: t('dataTransform.timeWindow.last7days') },
    { value: 'last_30days', label: t('dataTransform.timeWindow.last30days') },
    { value: 'today', label: t('dataTransform.timeWindow.today') },
    { value: 'yesterday', label: t('dataTransform.timeWindow.yesterday') },
    { value: 'this_week', label: t('dataTransform.timeWindow.thisWeek') },
    { value: 'custom', label: t('dataTransform.timeWindow.custom') },
  ]
}

// All available aggregation options
const ALL_AGGREGATE_OPTIONS: Array<{ value: TelemetryAggregate; labelKey: string }> = [
  { value: 'latest', labelKey: 'dataTransform.aggregate.latest' },
  { value: 'first', labelKey: 'dataTransform.aggregate.first' },
  { value: 'avg', labelKey: 'dataTransform.aggregate.avg' },
  { value: 'min', labelKey: 'dataTransform.aggregate.min' },
  { value: 'max', labelKey: 'dataTransform.aggregate.max' },
  { value: 'sum', labelKey: 'dataTransform.aggregate.sum' },
  { value: 'count', labelKey: 'dataTransform.aggregate.count' },
  { value: 'delta', labelKey: 'dataTransform.aggregate.delta' },
  { value: 'rate', labelKey: 'dataTransform.aggregate.rate' },
  { value: 'raw', labelKey: 'dataTransform.aggregate.raw' },
]

// Aggregation options for each chart type (only show meaningful options).
// Keys MUST match the short chartType values passed by ComponentConfigDialog
// (componentType.replace(/-chart$/, '') → 'line', 'bar', 'pie', etc.).
const AGGREGATE_OPTIONS_BY_CHART_TYPE: Record<string, TelemetryAggregate[]> = {
  // Time-series line/area charts: only raw — these charts render every point
  // as a connected line, so single-value aggregations (avg/min/max/sum) are
  // meaningless. The frontend does not implement time-bucket downsampling.
  'line': ['raw'],
  'area': ['raw'],
  // Bar chart: supports both raw points and single-value aggregations
  'bar': ['raw', 'avg', 'count', 'latest', 'min', 'max', 'sum'],
  // Sparkline: only raw — renders all points as a compact trend line
  'sparkline': ['raw'],
  // Pie chart: part-to-whole, single values only
  'pie': ['latest', 'avg', 'sum', 'count'],
  // Single-value indicators: latest or aggregated values over selected window
  'card': ['latest', 'avg', 'min', 'max', 'sum', 'count'],
  'led': ['latest', 'avg', 'min', 'max'],
  'progress': ['latest', 'avg', 'min', 'max', 'sum', 'count'],
  // Image history: raw points for history
  'image-history': ['raw', 'latest'],
  // Default: show all options
  'default': ['latest', 'first', 'avg', 'min', 'max', 'sum', 'count', 'delta', 'rate', 'raw'],
}

// Aggregation method options factory (uses translations)
function getAggregateOptions(
  t: (key: string) => string,
  chartType: string
): Array<{ value: TelemetryAggregate; label: string }> {
  const allowedValues = AGGREGATE_OPTIONS_BY_CHART_TYPE[chartType] ?? AGGREGATE_OPTIONS_BY_CHART_TYPE['default']
  return ALL_AGGREGATE_OPTIONS
    .filter(opt => allowedValues.includes(opt.value))
    .map(opt => ({ value: opt.value, label: t(opt.labelKey) }))
}

// Data point limit / sampling density options factory (uses translations)
function getDataPointOptions(t: (key: string) => string): Array<{ value: number; label: string }> {
  return [
    { value: 50, label: t('dataTransform.dataPoints.50') },
    { value: 60, label: t('dataTransform.dataPoints.60') },
    { value: 120, label: t('dataTransform.dataPoints.120') },
    { value: 240, label: t('dataTransform.dataPoints.240') },
    { value: 500, label: t('dataTransform.dataPoints.500') },
  ]
}

// Simplified aggregate options factory (uses translations)
function getSimplifiedAggregateOptions(t: (key: string) => string): Array<{ value: TelemetryAggregate; label: string }> {
  return [
    { value: 'latest', label: t('dataTransform.aggregate.latest') },
    { value: 'avg', label: t('dataTransform.aggregate.avg') },
  ]
}

// ============================================================================
// Defaults by Chart Type
// ============================================================================

const DEFAULTS_BY_CHART: Record<string, { aggregate: TelemetryAggregate; limit: number }> = {
  pie: { aggregate: 'latest', limit: 10 },
  bar: { aggregate: 'raw', limit: 50 },
  line: { aggregate: 'raw', limit: 50 },
  area: { aggregate: 'raw', limit: 50 },
  card: { aggregate: 'latest', limit: 1 },
  sparkline: { aggregate: 'raw', limit: 50 },
  led: { aggregate: 'latest', limit: 1 },
  progress: { aggregate: 'latest', limit: 1 },
}

// ============================================================================
// Component
// ============================================================================

export function DataTransformConfig({
  dataSource,
  onChange,
  chartType = 'bar',
  readonly = false,
  simplified = false,
}: DataTransformConfigProps) {
  const { t } = useTranslation('dashboardComponents')

  // Normalize to array for consistent handling
  const sources = useMemo(() => normalizeDataSource(dataSource), [dataSource])
  const hasMultipleSources = sources.length > 1
  const firstSource = sources[0]

  // Determine if this component needs simplified options (only explicit simplified prop or LED state indicator)
  const isSimplified = simplified || chartType === 'led'
  const isTimeseriesChart = chartType === 'line' || chartType === 'area' || chartType === 'bar' || chartType === 'sparkline'

  // Choose aggregate options based on mode and chart type
  const aggregateOptions = useMemo(
    () => (isSimplified ? getSimplifiedAggregateOptions(t) : getAggregateOptions(t, chartType)),
    [isSimplified, t, chartType],
  )

  // Raw aggregate from first source (falls back to chart default)
  const rawAggregate = useMemo(() => {
    // For card and progress types, prefer 'latest' over 'raw' as default
    if (chartType === 'card' || chartType === 'progress') {
      return firstSource?.aggregateExt ?? firstSource?.aggregate ?? 'latest'
    }
    return firstSource?.aggregateExt ?? firstSource?.aggregate ?? DEFAULTS_BY_CHART[chartType]?.aggregate ?? 'raw'
  }, [firstSource?.aggregateExt, firstSource?.aggregate, chartType])

  // Clamp against allowed aggregate options so <Select> never renders blank on legacy values (e.g. aggregate: 'raw')
  const effectiveAggregate = useMemo<TelemetryAggregate>(() => {
    if (aggregateOptions.some((o) => o.value === rawAggregate)) {
      return rawAggregate
    }
    const chartDefault = DEFAULTS_BY_CHART[chartType]?.aggregate
    if (chartDefault && aggregateOptions.some((o) => o.value === chartDefault)) {
      return chartDefault
    }
    return aggregateOptions[0]?.value ?? 'latest'
  }, [aggregateOptions, rawAggregate, chartType])

  const filteredTimeWindowOptions = useMemo(() => {
    return getTimeWindowOptions(t).filter((o) => {
      if (isSimplified) {
        return (
          o.value === 'now' ||
          o.value === 'last_5min' ||
          o.value === 'last_15min' ||
          o.value === 'last_30min' ||
          o.value === 'last_1hour'
        )
      }
      if (isTimeseriesChart && o.value === 'now') {
        return false
      }
      return true
    })
  }, [t, isSimplified, isTimeseriesChart])

  const currentTimeWindow = useMemo(() => {
    // Use the same logic as the data pipeline to ensure UI matches actual behavior
    if (firstSource?.timeWindow?.type) return firstSource.timeWindow.type
    // Derive from timeRange using the same mapping as getEffectiveTimeWindow
    const hours = firstSource?.timeRange ?? 1
    if (hours === 0) return 'now'
    const mapping: Array<{ threshold: number; type: TimeWindowType }> = [
      { threshold: 5 / 60, type: 'last_5min' },
      { threshold: 15 / 60, type: 'last_15min' },
      { threshold: 30 / 60, type: 'last_30min' },
      { threshold: 1, type: 'last_1hour' },
      { threshold: 6, type: 'last_6hours' },
      { threshold: 24, type: 'last_24hours' },
      { threshold: 24 * 7, type: 'last_7days' },
      { threshold: 24 * 30, type: 'last_30days' },
    ]
    for (const { threshold, type } of mapping) {
      if (hours <= threshold) return type
    }
    return 'last_30days'
  }, [firstSource])

  const effectiveTimeWindow = useMemo<TimeWindowType>(() => {
    if (filteredTimeWindowOptions.some((o) => o.value === currentTimeWindow)) {
      return currentTimeWindow
    }
    return filteredTimeWindowOptions[0]?.value ?? 'last_1hour'
  }, [filteredTimeWindowOptions, currentTimeWindow])

  const currentLimit = useMemo(() => {
    return firstSource?.limit ?? DEFAULTS_BY_CHART[chartType]?.limit ?? 50
  }, [firstSource, chartType])

  // Detect if sources have different settings (for visual feedback)
  const hasMixedSettings = useMemo(() => {
    if (sources.length <= 1) {
      return { hasMixedAggregate: false, hasMixedTimeWindow: false, hasMixedLimit: false }
    }

    // Check if all sources have the same aggregate setting
    const firstAggregate = firstSource?.aggregateExt ?? firstSource?.aggregate
    const hasMixedAggregate = sources.some(s => {
      const agg = s?.aggregateExt ?? s?.aggregate
      return agg !== firstAggregate
    })

    // Check if all sources have the same time window
    const firstTimeWindow = firstSource?.timeWindow?.type
    const hasMixedTimeWindow = sources.some(s => s?.timeWindow?.type !== firstTimeWindow)

    // Check if all sources have the same limit
    const firstLimit = firstSource?.limit
    const hasMixedLimit = sources.some(s => s?.limit !== firstLimit)

    return { hasMixedAggregate, hasMixedTimeWindow, hasMixedLimit }
  }, [sources, firstSource])

  const isSourceAggregateSupported = useMemo(() => {
    const srcAgg = firstSource?.aggregateExt ?? firstSource?.aggregate
    if (!srcAgg) return true
    return aggregateOptions.some((o) => o.value === srcAgg)
  }, [firstSource?.aggregateExt, firstSource?.aggregate, aggregateOptions])

  // Initialize aggregate to correct default when source carries an unsupported value (e.g. 'raw' on card)
  // Also backfill timeWindow from legacy timeRange when timeWindow is missing.
  useEffect(() => {
    const updates: Partial<DataSource> = {}

    // Normalize timeseries charts: force 'raw' for line/area/sparkline and upgrade legacy 'now' window
    if (chartType === 'line' || chartType === 'area' || chartType === 'sparkline') {
      if (firstSource?.aggregateExt && firstSource.aggregateExt !== 'raw') {
        updates.aggregateExt = 'raw'
        updates.aggregate = 'raw'
      }
    }
    if (isTimeseriesChart && firstSource?.timeWindow?.type === 'now') {
      updates.timeWindow = { type: 'last_1hour' }
      updates.timeRange = 1
    }

    // If firstSource carries a stale/unsupported aggregate (such as aggregate: 'raw' created by data source selector),
    // promote it to effectiveAggregate so state matches the dropdown.
    if (firstSource && !isSourceAggregateSupported) {
      updates.aggregateExt = effectiveAggregate
      if (
        effectiveAggregate === 'raw' ||
        effectiveAggregate === 'avg' ||
        effectiveAggregate === 'min' ||
        effectiveAggregate === 'max' ||
        effectiveAggregate === 'sum'
      ) {
        updates.aggregate = effectiveAggregate
      }
    }

    // Skip remaining timeWindow backfill if already resolved
    if (Object.keys(updates).length === 0 && firstSource?.timeWindow && firstSource?.aggregateExt) return

    // If dataSource has timeRange but no timeWindow, derive timeWindow from timeRange
    // so the fetch pipeline can use absolute time calculations where appropriate
    if (firstSource && firstSource.timeRange != null && !firstSource.timeWindow) {
      const hours = firstSource.timeRange
      if (hours === 0) {
        updates.timeWindow = { type: 'now' }
      } else if (hours <= 5 / 60) {
        updates.timeWindow = { type: 'last_5min' }
      } else if (hours <= 15 / 60) {
        updates.timeWindow = { type: 'last_15min' }
      } else if (hours <= 30 / 60) {
        updates.timeWindow = { type: 'last_30min' }
      } else if (hours <= 1) {
        updates.timeWindow = { type: 'last_1hour' }
      } else if (hours <= 6) {
        updates.timeWindow = { type: 'last_6hours' }
      } else {
        updates.timeWindow = { type: 'last_24hours' }
      }
    }

    if (Object.keys(updates).length > 0) {
      onChange(updates)
    }
  }, [
    chartType,
    isTimeseriesChart,
    firstSource,
    firstSource?.aggregateExt,
    firstSource?.aggregate,
    firstSource?.timeWindow?.type,
    firstSource?.timeRange,
    isSourceAggregateSupported,
    effectiveAggregate,
    onChange,
  ])

  // Update handlers
  const handleAggregateChange = (value: string) => {
    onChange({
      aggregateExt: value as TelemetryAggregate,
      // For backward compatibility, also set aggregate if it maps
      ...(value === 'raw' || value === 'avg' || value === 'min' || value === 'max' || value === 'sum'
        ? { aggregate: value }
        : {}),
    })
  }

  const handleTimeWindowChange = (value: string) => {
    const type = value as TimeWindowType
    if (type === 'custom') {
      const nowSec = Math.floor(Date.now() / 1000)
      const startTime = firstSource?.timeWindow?.startTime ?? (nowSec - 24 * 3600)
      const endTime = firstSource?.timeWindow?.endTime ?? nowSec
      onChange({
        timeWindow: { type: 'custom', startTime, endTime },
        timeRange: Math.max(1, Math.round((endTime - startTime) / 3600)),
      })
      return
    }
    onChange({
      timeWindow: { type },
      // Also update legacy timeRange for backward compatibility
      timeRange: getTimeWindowHours(type),
    })
  }

  const applyCustomBounds = (bound: 'startTime' | 'endTime', nextBoundSec: number) => {
    const nowSec = Math.floor(Date.now() / 1000)
    const prev = firstSource?.timeWindow ?? { type: 'custom' as const }
    const startSec = prev.startTime ?? (nowSec - 24 * 3600)
    const endSec = prev.endTime ?? nowSec
    const nextStart = bound === 'startTime' ? nextBoundSec : startSec
    const nextEnd = bound === 'endTime' ? nextBoundSec : endSec
    onChange({
      timeWindow: {
        type: 'custom',
        startTime: Math.min(nextStart, nextEnd),
        endTime: Math.max(nextStart, nextEnd),
      },
      timeRange: Math.max(1, Math.round(Math.abs(nextEnd - nextStart) / 3600)),
    })
  }

  const getCustomBoundDate = (bound: 'startTime' | 'endTime'): Date => {
    const nowSec = Math.floor(Date.now() / 1000)
    const fallbackSec = bound === 'startTime' ? nowSec - 24 * 3600 : nowSec
    const unixSec = firstSource?.timeWindow?.[bound]
    return new Date((unixSec && Number.isFinite(unixSec) ? unixSec : fallbackSec) * 1000)
  }

  const handleCustomDateChange = (bound: 'startTime' | 'endTime', pickedDate: Date | undefined) => {
    if (!pickedDate) return
    const existing = getCustomBoundDate(bound)
    const combined = new Date(
      pickedDate.getFullYear(),
      pickedDate.getMonth(),
      pickedDate.getDate(),
      existing.getHours(),
      existing.getMinutes(),
      0,
      0,
    )
    applyCustomBounds(bound, Math.floor(combined.getTime() / 1000))
  }

  const handleCustomClockChange = (bound: 'startTime' | 'endTime', timeStr: string) => {
    if (!timeStr) return
    const [hStr, mStr] = timeStr.split(':')
    const h = Number(hStr)
    const m = Number(mStr)
    if (!Number.isInteger(h) || !Number.isInteger(m) || h < 0 || h > 23 || m < 0 || m > 59) return
    const existing = getCustomBoundDate(bound)
    const combined = new Date(
      existing.getFullYear(),
      existing.getMonth(),
      existing.getDate(),
      h,
      m,
      0,
      0,
    )
    applyCustomBounds(bound, Math.floor(combined.getTime() / 1000))
  }

  const handleLimitChange = (value: string) => {
    onChange({ limit: parseInt(value) || 50 })
  }

  return (
    <div className="space-y-4">
      {/* Multi-source indicator */}
      {hasMultipleSources && (
        <div className="flex items-center gap-2 px-3 py-2 bg-info-light border border-info rounded-lg">
          <Layers className="h-4 w-4 text-info shrink-0" />
          <span className="text-xs text-info font-medium">
            {t('dataTransform.appliesToAll', { count: sources.length })}
          </span>
        </div>
      )}

      {/* Time Window - simplified mode only shows now and short windows */}
      <Field className="gap-2">
        <div className="flex items-center justify-between gap-2">
          <Label className="text-xs font-medium text-foreground">{t('dataTransform.timeRange')}</Label>
          {hasMixedSettings?.hasMixedTimeWindow && (
            <span className={cn(textNano, "text-warning bg-warning-light px-1.5 py-0.5 rounded")}>
              {t('dataTransform.mixedValues')}
            </span>
          )}
        </div>
        <Select value={effectiveTimeWindow} onValueChange={handleTimeWindowChange} disabled={readonly}>
          <SelectTrigger className="h-9 sm:h-9 bg-background">
            <SelectValue placeholder={t('dataTransform.selectTimeRange')} />
          </SelectTrigger>
          <SelectContent>
            {filteredTimeWindowOptions.map((option) => (
              <SelectItem key={option.value} value={option.value}>
                {option.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {!isSimplified && effectiveTimeWindow === 'custom' && (
          <div
            data-custom-time-range="true"
            className="grid grid-cols-1 sm:grid-cols-2 gap-3 pt-1 p-3 rounded-lg border border-border bg-muted-20"
          >
            {(
              [
                { bound: 'startTime' as const, label: t('dataTransform.customStart') },
                { bound: 'endTime' as const, label: t('dataTransform.customEnd') },
              ] as const
            ).map(({ bound, label }) => {
              const dateObj = getCustomBoundDate(bound)
              return (
                <div key={bound} className="space-y-2 min-w-0">
                  <Label className="text-xs font-medium text-muted-foreground block">{label}</Label>
                  <Popover>
                    <PopoverTrigger asChild>
                      <Button
                        type="button"
                        variant="outline"
                        disabled={readonly}
                        data-custom-date={bound}
                        className="h-9 sm:h-9 w-full justify-start text-left text-xs font-normal bg-background tabular-nums"
                      >
                        <CalendarIcon className="mr-1.5 h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                        <span>{format(dateObj, 'yyyy-MM-dd')}</span>
                      </Button>
                    </PopoverTrigger>
                    <PopoverContent className="w-auto p-0" align="start">
                      <Calendar
                        mode="single"
                        selected={dateObj}
                        onSelect={(d) => handleCustomDateChange(bound, d)}
                        initialFocus
                      />
                    </PopoverContent>
                  </Popover>
                  <Input
                    type="time"
                    disabled={readonly}
                    data-custom-time={bound}
                    value={format(dateObj, 'HH:mm')}
                    onChange={(e) => handleCustomClockChange(bound, e.target.value)}
                    className="h-9 sm:h-9 w-full text-xs tabular-nums appearance-none bg-background [&::-webkit-calendar-picker-indicator]:hidden [&::-webkit-calendar-picker-indicator]:appearance-none"
                  />
                </div>
              )
            })}
          </div>
        )}
      </Field>

      {/* Aggregation Method — hidden when chart type only supports one option (e.g. line/area = raw only) */}
      {aggregateOptions.length > 1 && (
      <Field className="gap-2">
        <div className="flex items-center justify-between gap-2">
          <Label className="text-xs font-medium text-foreground">{t('dataTransform.aggregation')}</Label>
          {hasMixedSettings?.hasMixedAggregate && (
            <span className={cn(textNano, "text-warning bg-warning-light px-1.5 py-0.5 rounded")}>
              {t('dataTransform.mixedValues')}
            </span>
          )}
        </div>
        <Select value={effectiveAggregate} onValueChange={handleAggregateChange} disabled={readonly}>
          <SelectTrigger className="h-9 sm:h-9 bg-background">
            <SelectValue placeholder={t('dataTransform.selectAggregation')} />
          </SelectTrigger>
          <SelectContent>
            {aggregateOptions.map((option) => (
              <SelectItem key={option.value} value={option.value}>
                {option.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>
      )}

      {/* Data Points Limit - only for charts with raw aggregate */}
      {!isSimplified && (effectiveAggregate === 'raw' || chartType === 'bar' || chartType === 'line' || chartType === 'area' || chartType === 'sparkline') && (
        <Field className="gap-2">
          <div className="flex items-center justify-between gap-2">
            <Label className="text-xs font-medium text-foreground">{t('dataTransform.dataPointLimit')}</Label>
            {hasMixedSettings?.hasMixedLimit && (
              <span className={cn(textNano, "text-warning bg-warning-light px-1.5 py-0.5 rounded")}>
                {t('dataTransform.mixedValues')}
              </span>
            )}
          </div>
          <Select
            value={String(currentLimit)}
            onValueChange={handleLimitChange}
            disabled={readonly}
          >
            <SelectTrigger className="h-9 sm:h-9 bg-background">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {getDataPointOptions(t).map((option) => (
                <SelectItem key={option.value} value={String(option.value)}>
                  {option.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
      )}
    </div>
  )
}

// ============================================================================
// Helper Functions
// ============================================================================

// Helper function to convert time window type to hours
function getTimeWindowHours(type: TimeWindowType): number {
  const conversions: Record<TimeWindowType, number> = {
    'now': 0,
    'last_5min': 5 / 60,
    'last_15min': 15 / 60,
    'last_30min': 30 / 60,
    'last_1hour': 1,
    'last_6hours': 6,
    'last_24hours': 24,
    'last_7days': 24 * 7,
    'last_30days': 24 * 30,
    'today': 24,
    'yesterday': 24,
    'this_week': 24 * 7,
    'custom': 1,
  }
  return conversions[type] ?? 1
}
