/**
 * Value Card Component (Unified Styles)
 *
 * Fills 100% of container using unified dashboard styles (`dashboardCardBase` across
 * all card variants so backgrounds, borders, and dark/light surfaces stay consistent).
 * Safely handles numbers, bytes/duration/compact formats, OCR/text strings,
 * leading-zero/long numeric IDs, booleans, and JSON objects.
 */

import { useMemo, useId, memo } from 'react'
import { ArrowUpRight, ArrowDownRight, Minus, Activity, TrendingUp, TrendingDown } from 'lucide-react'
import { cn, getIconForEntity } from '@/lib/utils'
import { getDynamicIcon } from '@/lib/dynamicIcons'
import { indicatorFontWeight, indicatorColors, dashboardCardBase } from '@/design-system'
import { valueCardSize, type ValueCardSize } from '@/design-system/tokens/size'
import { IconDisplay } from '@/components/ui/icon-picker'
import { parseStrictNumber, unwrapTelemetryValue, formatDisplayScalar } from '@/lib/safeValueFormat'
import type { DataSourceOrList, TelemetryAggregate } from '@/types/dashboard'
import { normalizeDataSource } from '@/types/dashboard'
import { useDataSource } from '@/hooks/useDataSource'
import { aggregateData, getEffectiveAggregate } from '@/lib/telemetryTransform'
import { ErrorState, LoadingState } from '../shared'
import { useTrendCache } from '../shared/useTrendCache'

function getTrendCacheKey(dataSource: DataSourceOrList | undefined): string {
  if (!dataSource) return ''
  if (Array.isArray(dataSource)) return `multi:${dataSource.length}`
  if (typeof dataSource === 'string') return `ref:${dataSource}`
  return JSON.stringify(dataSource)
}

export type ValueCardFormat = 'auto' | 'number' | 'percent' | 'bytes' | 'duration' | 'compact'

export interface ValueCardProps {
  dataSource?: DataSourceOrList

  // Display
  title?: string
  unit?: string
  prefix?: string
  icon?: string
  iconType?: 'auto' | 'entity' | 'emoji' | 'class'
  description?: string

  // Formatting & thresholds
  decimals?: number
  valueFormat?: ValueCardFormat
  warningThreshold?: number
  dangerThreshold?: number

  // Trend - auto-calculated from data
  showTrend?: boolean

  // Styling - controls relative scale, not fixed size
  size?: ValueCardSize
  variant?: 'default' | 'vertical' | 'compact' | 'minimal' | 'hero' | 'sparkline-bg'
  iconColor?: string
  valueColor?: string

  className?: string
}

interface ValueIconProps {
  icon?: string
  title?: string
  iconType?: 'auto' | 'entity' | 'emoji' | 'class'
  size: ValueCardSize
  spotlight?: boolean
  className?: string
  iconColor?: string
}

function ValueIcon({
  icon,
  title,
  iconType = 'entity',
  size,
  spotlight = false,
  className,
  iconColor,
}: ValueIconProps) {
  const config = valueCardSize[size]

  if (icon && iconType === 'emoji') {
    const emojiSize = spotlight
      ? size === 'sm' ? '1.35rem' : size === 'md' ? '1.5rem' : '1.75rem'
      : size === 'sm' ? '1rem' : size === 'md' ? '1.125rem' : '1.35rem'
    return (
      <span className={cn('opacity-90 shrink-0 leading-none', className)} style={{ fontSize: emojiSize }}>
        {icon}
      </span>
    )
  }

  const getIcon = () => {
    if (icon) return getDynamicIcon(icon) ?? getIconForEntity(icon)
    if (title) return getIconForEntity(title)
    return Activity
  }

  const IconComponent = getIcon()

  const iconPx = spotlight
    ? size === 'sm' ? 16 : size === 'lg' ? 22 : 18
    : size === 'sm' ? 14 : size === 'lg' ? 18 : 15

  const containerSizeClass = spotlight
    ? size === 'sm' ? 'w-9 h-9 rounded-xl' : size === 'lg' ? 'w-11 h-11 rounded-xl' : 'w-10 h-10 rounded-xl'
    : cn(config.iconContainer, 'rounded-lg')

  const tintedStyle = iconColor
    ? {
        backgroundColor: `color-mix(in oklch, ${iconColor} 12%, transparent)`,
        boxShadow: `inset 0 0 0 1px color-mix(in oklch, ${iconColor} 20%, transparent)`,
        color: iconColor,
      }
    : undefined

  return (
    <div
      className={cn(
        'flex items-center justify-center shrink-0 transition-colors',
        !iconColor && 'bg-muted-50 border border-border text-muted-foreground',
        containerSizeClass,
        className,
      )}
      style={tintedStyle}
    >
      {iconType === 'class' && icon ? (
        <span
          className="shrink-0 inline-flex items-center justify-center"
          style={{ width: iconPx, height: iconPx }}
        >
          <IconDisplay name={icon} className="w-full h-full" />
        </span>
      ) : (
        <IconComponent
          className="shrink-0"
          width={iconPx}
          height={iconPx}
          strokeWidth={1.9}
        />
      )}
    </div>
  )
}

interface FormattedValueParts {
  full: string
  prefix: string
  main: string
  unit: string
}

function formatNumericValue(
  rawValue: number,
  valueFormat: ValueCardFormat,
  decimals?: number,
  prefix: string = '',
  unit?: string,
): FormattedValueParts {
  const roundNum = (n: number) => {
    if (decimals !== undefined) return n.toFixed(decimals)
    const abs = Math.abs(n)
    return String(abs !== 0 && abs < 0.01 ? Number(n.toPrecision(2)) : Math.round(n * 100) / 100)
  }

  let valueStr: string
  let effectiveUnit = unit || ''

  if (valueFormat === 'bytes') {
    const abs = Math.abs(rawValue)
    if (abs >= 1024 ** 4) { valueStr = roundNum(rawValue / 1024 ** 4); effectiveUnit = unit || 'TB' }
    else if (abs >= 1024 ** 3) { valueStr = roundNum(rawValue / 1024 ** 3); effectiveUnit = unit || 'GB' }
    else if (abs >= 1024 ** 2) { valueStr = roundNum(rawValue / 1024 ** 2); effectiveUnit = unit || 'MB' }
    else if (abs >= 1024) { valueStr = roundNum(rawValue / 1024); effectiveUnit = unit || 'KB' }
    else { valueStr = roundNum(rawValue); effectiveUnit = unit || 'B' }
  } else if (valueFormat === 'duration') {
    const total = Math.max(0, Math.floor(rawValue))
    const d = Math.floor(total / 86400)
    const h = Math.floor((total % 86400) / 3600)
    const m = Math.floor((total % 3600) / 60)
    const s = total % 60
    if (d > 0) valueStr = `${d}d ${h}h`
    else if (h > 0) valueStr = `${h}h ${m}m`
    else if (m > 0) valueStr = `${m}m ${s}s`
    else valueStr = `${s}s`
    effectiveUnit = ''
  } else if (valueFormat === 'compact') {
    const abs = Math.abs(rawValue)
    if (abs >= 1e9) valueStr = `${(rawValue / 1e9).toFixed(decimals ?? 1)}B`
    else if (abs >= 1e6) valueStr = `${(rawValue / 1e6).toFixed(decimals ?? 1)}M`
    else if (abs >= 1e3) valueStr = `${(rawValue / 1e3).toFixed(decimals ?? 1)}K`
    else valueStr = roundNum(rawValue)
  } else if (valueFormat === 'percent') {
    valueStr = roundNum(rawValue)
    effectiveUnit = unit || '%'
  } else {
    valueStr = roundNum(rawValue)
  }

  const unitStr = effectiveUnit ? ` ${effectiveUnit}` : ''
  return {
    full: `${prefix}${valueStr}${unitStr}`,
    prefix,
    main: valueStr,
    unit: effectiveUnit,
  }
}

interface MetricValueProps {
  parts: FormattedValueParts
  isLongText: boolean
  className?: string
  color?: string
}

function MetricValue({ parts, isLongText, className, color }: MetricValueProps) {
  if (isLongText || (!parts.prefix && !parts.unit)) {
    return (
      <span className={className} style={{ color }} title={parts.full}>
        {parts.full}
      </span>
    )
  }

  return (
    <span
      className={cn(className, 'relative inline-flex items-baseline max-w-full')}
      style={{ color }}
      title={parts.full}
    >
      <span className="sr-only">{parts.full}</span>
      <span aria-hidden="true" className="inline-flex items-baseline max-w-full min-w-0">
        {parts.prefix && (
          <span className="text-[0.65em] font-medium opacity-75 mr-0.5 shrink-0">{parts.prefix}</span>
        )}
        <span className="truncate">{parts.main}</span>
        {parts.unit && (
          <span
            data-kpi-unit="true"
            className="text-[0.52em] font-medium text-muted-foreground ml-1 shrink-0"
          >
            {parts.unit}
          </span>
        )}
      </span>
    </span>
  )
}

interface TrendBadgeProps {
  direction: string
  value: number
  styleVariant: 'pill' | 'inline'
  className?: string
}

function TrendBadge({ direction, value, styleVariant, className }: TrendBadgeProps) {
  const absVal = Math.abs(value)
  if (styleVariant === 'inline') {
    return (
      <span
        className={cn(
          'inline-flex items-center gap-0.5 text-xs font-medium tabular-nums shrink-0',
          direction === 'up' && indicatorColors.success.text,
          direction === 'down' && indicatorColors.error.text,
          direction === 'neutral' && indicatorColors.neutral.text,
          className,
        )}
      >
        {direction === 'up' && <TrendingUp className="h-3.5 w-3.5" />}
        {direction === 'down' && <TrendingDown className="h-3.5 w-3.5" />}
        {direction === 'neutral' && <Minus className="h-3.5 w-3.5" />}
        <span>{absVal}%</span>
      </span>
    )
  }

  return (
    <span
      className={cn(
        'inline-flex items-center gap-0.5 px-1.5 py-0.5 rounded-full text-[11px] font-medium tabular-nums shrink-0',
        direction === 'up' && cn(indicatorColors.success.bg, indicatorColors.success.text),
        direction === 'down' && cn(indicatorColors.error.bg, indicatorColors.error.text),
        direction === 'neutral' && cn(indicatorColors.neutral.bg, indicatorColors.neutral.text),
        className,
      )}
    >
      {direction === 'up' && <ArrowUpRight className="h-3 w-3" />}
      {direction === 'down' && <ArrowDownRight className="h-3 w-3" />}
      {direction === 'neutral' && <Minus className="h-3 w-3" />}
      <span>{absVal}%</span>
    </span>
  )
}

function buildSmoothSparkPath(values: number[]): {
  linePath: string
  areaPath: string
  lastPt: { x: number; y: number }
} {
  const min = Math.min(...values)
  const max = Math.max(...values)
  const range = max - min || 1
  const pts = values.map((v, idx) => {
    const x = (idx / (values.length - 1)) * 100
    const y = max === min ? 52 : 82 - ((v - min) / range) * 66
    return { x: Number(x.toFixed(2)), y: Number(y.toFixed(2)) }
  })

  let linePath = `M ${pts[0].x} ${pts[0].y}`
  for (let i = 0; i < pts.length - 1; i++) {
    const p0 = pts[i]
    const p1 = pts[i + 1]
    const cx = Number(((p0.x + p1.x) / 2).toFixed(2))
    linePath += ` C ${cx} ${p0.y}, ${cx} ${p1.y}, ${p1.x} ${p1.y}`
  }

  const lastPt = pts[pts.length - 1]
  const areaPath = `${linePath} L ${lastPt.x} 100 L ${pts[0].x} 100 Z`
  return { linePath, areaPath, lastPt }
}

export const ValueCard = memo(function ValueCard({
  dataSource,
  title,
  unit,
  prefix = '',
  icon,
  iconType = 'entity',
  description,
  decimals,
  valueFormat = 'auto',
  warningThreshold,
  dangerThreshold,
  showTrend = false,
  size = 'md',
  variant = 'default',
  iconColor,
  valueColor,
  className,
}: ValueCardProps) {
  const sparkBgId = useId().replace(/:/g, '')
  const trendCache = useTrendCache()
  const { data, loading, error } = useDataSource<unknown>(dataSource, {
    fallback: null,
  })

  const hasData = data !== null && data !== undefined && !(Array.isArray(data) && data.length === 0)
  const showLoading = loading && !hasData
  const hasDataSource = dataSource !== undefined

  const effectiveAggregate = useMemo<TelemetryAggregate>(() => {
    const sources = normalizeDataSource(dataSource)
    return sources.length > 0 ? getEffectiveAggregate(sources[0]) : 'latest'
  }, [dataSource])

  // Strict numeric extraction for threshold coloring — always evaluates the newest point
  const _extractNumericValue = useMemo(() => {
    if (data === null || data === undefined) return null

    if (
      Array.isArray(data) &&
      data.length > 0 &&
      typeof data[0] === 'object' &&
      data[0] !== null &&
      ('timestamp' in (data[0] as object) || 'time' in (data[0] as object))
    ) {
      const timePoints = data
        .map((p: unknown) => {
          const obj = p as Record<string, unknown>
          const num = parseStrictNumber(obj.value ?? obj.v)
          if (num === null) return null
          return { timestamp: Number(obj.timestamp ?? obj.time ?? 0), value: num }
        })
        .filter((tp): tp is { timestamp: number; value: number } => tp !== null)

      if (timePoints.length > 0) {
        const aggregated = aggregateData(timePoints, effectiveAggregate)
        if (aggregated !== null && Number.isFinite(aggregated)) return aggregated
      }
    }

    const latestScalar = unwrapTelemetryValue(data)
    return parseStrictNumber(latestScalar)
  }, [data, effectiveAggregate])

  // Calculate trend using strict numeric parsing only
  const { trendDirection, trendValue, hasValidTrend } = useMemo(() => {
    if (!showTrend) {
      return { trendDirection: null, trendValue: 0, hasValidTrend: false }
    }

    const cacheKey = getTrendCacheKey(dataSource)
    if (!cacheKey) {
      return { trendDirection: null, trendValue: 0, hasValidTrend: false }
    }

    const extractStrict = (item: unknown): number | null => parseStrictNumber(unwrapTelemetryValue(item))

    let currentVal: number | null = null
    let previousVal: number | null = null

    if (Array.isArray(data) && data.length >= 1) {
      currentVal = extractStrict(data[data.length - 1])

      if (data.length >= 2) {
        for (let i = data.length - 2; i >= 0; i--) {
          const val = extractStrict(data[i])
          if (val !== null && val !== currentVal) {
            previousVal = val
            break
          }
        }
      }

      if (previousVal === null && data.length >= 2) {
        previousVal = extractStrict(data[0])
      }
    }

    const dataHash =
      currentVal !== null && previousVal !== null ? `${currentVal}_${previousVal}` : ''

    const cached = trendCache.getCached(cacheKey, dataHash)
    if (cached) {
      return {
        trendDirection: cached.direction,
        trendValue: cached.value,
        hasValidTrend: cached.direction !== null,
      }
    }

    if (currentVal !== null && previousVal !== null && previousVal !== 0) {
      const percentChange = ((currentVal - previousVal) / Math.abs(previousVal)) * 100
      const direction = percentChange > 0 ? 'up' : percentChange < 0 ? 'down' : 'neutral'
      const value = Math.round(percentChange * 10) / 10

      trendCache.setCached(cacheKey, dataHash, direction, value)

      return { trendDirection: direction, trendValue: value, hasValidTrend: true }
    }

    const lastCached = trendCache.getLastCached(cacheKey)
    if (lastCached && lastCached.direction !== null) {
      return {
        trendDirection: lastCached.direction,
        trendValue: lastCached.value,
        hasValidTrend: true,
      }
    }

    return { trendDirection: null, trendValue: 0, hasValidTrend: false }
  }, [showTrend, data, dataSource, trendCache])

  const { valueParts, isNumericValue, isLongText } = useMemo(() => {
    if (error || data === null || data === undefined || (Array.isArray(data) && data.length === 0)) {
      return {
        valueParts: { full: '-', prefix: '', main: '-', unit: '' },
        isNumericValue: false,
        isLongText: false,
      }
    }

    const rawValue = unwrapTelemetryValue(data)
    if (rawValue === null || rawValue === undefined) {
      return {
        valueParts: { full: '-', prefix: '', main: '-', unit: '' },
        isNumericValue: false,
        isLongText: false,
      }
    }

    const strictNum = parseStrictNumber(rawValue)
    if (strictNum !== null) {
      const parts = formatNumericValue(strictNum, valueFormat, decimals, prefix || '', unit)
      return {
        valueParts: parts,
        isNumericValue: true,
        isLongText: parts.full.length > 14,
      }
    }

    const scalar = formatDisplayScalar(rawValue)
    if (scalar.text === '-') {
      return {
        valueParts: { full: '-', prefix: '', main: '-', unit: '' },
        isNumericValue: false,
        isLongText: false,
      }
    }

    // Never append numeric units to booleans or serialized JSON objects
    const allowAffix = typeof rawValue === 'string' && !scalar.isBoolean
    const effectiveUnit = allowAffix && unit ? unit : ''
    const pref = allowAffix ? prefix || '' : ''
    const unitStr = effectiveUnit ? ` ${effectiveUnit}` : ''
    const out = `${pref}${scalar.text}${unitStr}`
    return {
      valueParts: {
        full: out,
        prefix: pref,
        main: scalar.text,
        unit: effectiveUnit,
      },
      isNumericValue: false,
      isLongText: scalar.isLongText || out.length > 10,
    }
  }, [data, error, prefix, unit, valueFormat, decimals])

  const sparkSeries = useMemo<number[]>(() => {
    if (variant !== 'sparkline-bg' || !Array.isArray(data)) return []
    const nums: number[] = []
    for (const item of data) {
      const n = parseStrictNumber(unwrapTelemetryValue(item))
      if (n !== null) nums.push(n)
    }
    return nums
  }, [variant, data])

  const safeSize: ValueCardSize = size === 'sm' || size === 'md' || size === 'lg' ? size : 'md'
  const sizeConfig = valueCardSize[safeSize]

  const thresholdState = useMemo<'normal' | 'warning' | 'error'>(() => {
    if (_extractNumericValue === null || !Number.isFinite(_extractNumericValue)) return 'normal'
    if (dangerThreshold !== undefined && _extractNumericValue >= dangerThreshold) return 'error'
    if (warningThreshold !== undefined && _extractNumericValue >= warningThreshold) return 'warning'
    return 'normal'
  }, [_extractNumericValue, warningThreshold, dangerThreshold])

  const thresholdAccentColor =
    thresholdState === 'error'
      ? indicatorColors.error.base
      : thresholdState === 'warning'
        ? indicatorColors.warning.base
        : undefined

  const thresholdRingStyle = thresholdAccentColor
    ? { boxShadow: `inset 0 0 0 1px color-mix(in oklch, ${thresholdAccentColor} 28%, transparent)` }
    : undefined

  const finalValueColor =
    valueColor ||
    (thresholdState === 'error'
      ? indicatorColors.error.base
      : thresholdState === 'warning'
        ? indicatorColors.warning.base
        : trendDirection === 'up'
          ? indicatorColors.success.base
          : trendDirection === 'down'
            ? indicatorColors.error.base
            : undefined)

  const accentStrokeColor =
    thresholdAccentColor || valueColor || iconColor || indicatorColors.primary.base

  // Adaptive non-numeric typography so long OCR strings / codes never clip out of cards
  const blockValueTextClass = isLongText
    ? 'text-sm sm:text-base font-medium leading-snug line-clamp-2 break-words max-w-full'
    : cn(indicatorFontWeight.value, 'tracking-tight tabular-nums max-w-full', sizeConfig.valueText)

  const rowValueTextClass = isLongText
    ? 'text-xs sm:text-sm font-medium truncate max-w-full'
    : cn(indicatorFontWeight.value, 'tracking-tight tabular-nums max-w-full', sizeConfig.valueText)

  const showTrendBadge = Boolean(showTrend && hasValidTrend && trendDirection && isNumericValue)

  if (error && hasDataSource) {
    return <ErrorState size={safeSize} className={className} />
  }

  if (showLoading) {
    return <LoadingState size={safeSize} className={className} />
  }

  const thresholdDot = thresholdAccentColor ? (
    <span
      className="w-1.5 h-1.5 rounded-full shrink-0"
      style={{ backgroundColor: thresholdAccentColor }}
      aria-hidden="true"
    />
  ) : null

  // ============================================================================
  // Hero KPI variant — bold centered focal metric with tracked micro-label
  // ============================================================================

  if (variant === 'hero') {
    const heroValueClass = isLongText
      ? 'text-base sm:text-lg font-semibold leading-snug line-clamp-2 break-words max-w-full'
      : cn(
          'font-bold text-foreground tracking-tight tabular-nums leading-none max-w-full',
          safeSize === 'sm' ? 'text-2xl' : 'text-3xl sm:text-4xl',
        )
    return (
      <div
        className={cn(
          dashboardCardBase,
          'flex-col items-center justify-center text-center gap-1.5',
          sizeConfig.padding,
          className,
        )}
        style={thresholdRingStyle}
      >
        {icon && (
          <ValueIcon icon={icon} title={title} iconType={iconType} size={safeSize} iconColor={iconColor} />
        )}
        {title && (
          <div className="inline-flex items-center justify-center gap-1.5 max-w-full min-w-0">
            {thresholdDot}
            <span className="text-[11px] font-medium uppercase tracking-wider text-muted-foreground truncate">
              {title}
            </span>
          </div>
        )}
        <MetricValue
          parts={valueParts}
          isLongText={isLongText}
          className={heroValueClass}
          color={finalValueColor}
        />
        {description && (
          <span className="text-[11px] text-muted-foreground max-w-full truncate">
            {description}
          </span>
        )}
        {showTrendBadge && trendDirection && (
          <TrendBadge direction={trendDirection} value={trendValue ?? 0} styleVariant="pill" className="mt-0.5" />
        )}
      </div>
    )
  }

  // ============================================================================
  // Sparkline-bg variant — crisp upper KPI row + smooth non-overlapping bottom trend
  // ============================================================================

  if (variant === 'sparkline-bg') {
    const lineColor = accentStrokeColor
    const sparkGeo = sparkSeries.length >= 2 ? buildSmoothSparkPath(sparkSeries) : null

    return (
      <div
        className={cn(dashboardCardBase, 'relative flex-col justify-between overflow-hidden', sizeConfig.padding, className)}
        style={thresholdRingStyle}
      >
        {sparkGeo && (
          <svg
            data-sparkline-band="true"
            className="absolute inset-x-0 bottom-0 h-[42%] w-full pointer-events-none"
            viewBox="0 0 100 100"
            preserveAspectRatio="none"
            aria-hidden="true"
          >
            <defs>
              <linearGradient id={`vc-spark-${sparkBgId}`} x1="0" y1="0" x2="0" y2="1">
                <stop offset="0%" stopColor={lineColor} stopOpacity="0.22" />
                <stop offset="100%" stopColor={lineColor} stopOpacity="0.0" />
              </linearGradient>
            </defs>
            <path d={sparkGeo.areaPath} fill={`url(#vc-spark-${sparkBgId})`} />
            <path
              d={sparkGeo.linePath}
              fill="none"
              stroke={lineColor}
              strokeWidth="1.75"
              strokeLinecap="round"
              vectorEffect="non-scaling-stroke"
            />
            <circle cx={sparkGeo.lastPt.x} cy={sparkGeo.lastPt.y} r="2.2" fill={lineColor} />
          </svg>
        )}

        <div className="relative z-10 flex flex-col gap-1.5 w-full min-w-0">
          <div className="flex items-start justify-between gap-2 w-full min-w-0">
            <div className="min-w-0 flex-1">
              {title && (
                <div className="flex items-center gap-1.5 min-w-0">
                  {thresholdDot}
                  <span className={cn(indicatorFontWeight.title, 'text-muted-foreground truncate', sizeConfig.labelText)}>
                    {title}
                  </span>
                </div>
              )}
              {description && (
                <div className="text-[11px] text-muted-foreground truncate mt-0.5">{description}</div>
              )}
            </div>
            {icon && <ValueIcon icon={icon} title={title} iconType={iconType} size={safeSize} iconColor={iconColor} />}
          </div>

          <div className="flex items-baseline justify-between gap-2 w-full min-w-0">
            <MetricValue
              parts={valueParts}
              isLongText={isLongText}
              className={cn(blockValueTextClass, 'text-foreground')}
              color={finalValueColor}
            />
            {showTrendBadge && trendDirection && (
              <TrendBadge direction={trendDirection} value={trendValue ?? 0} styleVariant="pill" />
            )}
          </div>
        </div>
      </div>
    )
  }

  // ============================================================================
  // Minimal variant — pure typographic card surface without icon chrome
  // ============================================================================

  if (variant === 'minimal') {
    const hasFooter = Boolean(description || showTrendBadge)
    return (
      <div
        className={cn(dashboardCardBase, 'flex-col justify-between', sizeConfig.padding, className)}
        style={thresholdRingStyle}
      >
        {title && (
          <div className="flex items-center gap-1.5 min-w-0 w-full">
            {thresholdDot}
            <span className={cn(indicatorFontWeight.title, 'text-muted-foreground truncate', sizeConfig.labelText)}>
              {title}
            </span>
          </div>
        )}

        <div className="my-auto py-0.5 min-w-0 w-full">
          <MetricValue
            parts={valueParts}
            isLongText={isLongText}
            className={cn(blockValueTextClass, 'text-foreground')}
            color={finalValueColor}
          />
        </div>

        {hasFooter && (
          <div className="flex items-center justify-between gap-2 w-full min-w-0">
            {description ? (
              <span className="text-[11px] text-muted-foreground truncate min-w-0">{description}</span>
            ) : (
              <span />
            )}
            {showTrendBadge && trendDirection && (
              <TrendBadge direction={trendDirection} value={trendValue ?? 0} styleVariant="inline" />
            )}
          </div>
        )}
      </div>
    )
  }

  // ============================================================================
  // Vertical variant — centered icon spotlight + metric + muted context
  // ============================================================================

  if (variant === 'vertical') {
    return (
      <div
        className={cn(
          dashboardCardBase,
          'flex-col items-center justify-center text-center gap-1.5',
          sizeConfig.padding,
          className,
        )}
        style={thresholdRingStyle}
      >
        {icon && (
          <ValueIcon
            icon={icon}
            title={title}
            iconType={iconType}
            size={safeSize}
            spotlight
            iconColor={iconColor}
          />
        )}

        <MetricValue
          parts={valueParts}
          isLongText={isLongText}
          className={cn(blockValueTextClass, 'text-foreground justify-center text-center')}
          color={finalValueColor}
        />

        {title && (
          <div className="inline-flex items-center justify-center gap-1.5 max-w-full min-w-0">
            {thresholdDot}
            <span className={cn(indicatorFontWeight.title, 'text-muted-foreground truncate', sizeConfig.labelText)}>
              {title}
            </span>
          </div>
        )}

        {description && (
          <span className="text-[11px] text-muted-foreground max-w-full truncate">
            {description}
          </span>
        )}

        {showTrendBadge && trendDirection && (
          <TrendBadge direction={trendDirection} value={trendValue ?? 0} styleVariant="pill" className="mt-0.5" />
        )}
      </div>
    )
  }

  // ============================================================================
  // Compact variant — dense single-row stat bar
  // ============================================================================

  if (variant === 'compact') {
    return (
      <div
        className={cn(dashboardCardBase, 'flex-row items-center justify-between gap-2.5 px-3 py-2', className)}
        style={thresholdRingStyle}
      >
        <div className="flex items-center gap-2.5 min-w-0 flex-1">
          {icon && (
            <ValueIcon icon={icon} title={title} iconType={iconType} size={safeSize} iconColor={iconColor} />
          )}

          <div className="flex flex-col justify-center gap-0.5 min-w-0 flex-1">
            {title && (
              <div className="flex items-center gap-1.5 min-w-0">
                {thresholdDot}
                <span className={cn(indicatorFontWeight.title, 'text-muted-foreground truncate', sizeConfig.labelText)}>
                  {title}
                </span>
              </div>
            )}
            <MetricValue
              parts={valueParts}
              isLongText={isLongText}
              className={cn(rowValueTextClass, 'text-foreground')}
              color={finalValueColor}
            />
            {description && (
              <span className="text-[11px] text-muted-foreground truncate">{description}</span>
            )}
          </div>
        </div>

        {showTrendBadge && trendDirection && (
          <TrendBadge direction={trendDirection} value={trendValue ?? 0} styleVariant="pill" />
        )}
      </div>
    )
  }

  // ============================================================================
  // Default variant — structured KPI card: header (title + icon) / metric / footer
  // ============================================================================

  const hasDefaultFooter = Boolean(description || showTrendBadge)

  return (
    <div
      className={cn(dashboardCardBase, 'flex-col justify-between', sizeConfig.padding, className)}
      style={thresholdRingStyle}
    >
      <div className="flex items-center justify-between gap-2 w-full min-w-0">
        {title ? (
          <div className="flex items-center gap-1.5 min-w-0 flex-1">
            {thresholdDot}
            <span className={cn(indicatorFontWeight.title, 'text-muted-foreground truncate', sizeConfig.labelText)}>
              {title}
            </span>
          </div>
        ) : (
          <span />
        )}
        <ValueIcon icon={icon} title={title} iconType={iconType} size={safeSize} iconColor={iconColor} />
      </div>

      <div className="my-auto py-0.5 min-w-0 w-full">
        <MetricValue
          parts={valueParts}
          isLongText={isLongText}
          className={cn(rowValueTextClass, 'text-foreground')}
          color={finalValueColor}
        />
      </div>

      {hasDefaultFooter && (
        <div className="flex items-center justify-between gap-2 w-full min-w-0">
          {description ? (
            <span className="text-[11px] text-muted-foreground truncate min-w-0">{description}</span>
          ) : (
            <span />
          )}
          {showTrendBadge && trendDirection && (
            <TrendBadge direction={trendDirection} value={trendValue ?? 0} styleVariant="pill" className="ml-auto" />
          )}
        </div>
      )}
    </div>
  )
})
