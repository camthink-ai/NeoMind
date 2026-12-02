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
  className?: string
  iconColor?: string
}

function ValueIcon({ icon, title, iconType = 'entity', size, className, iconColor }: ValueIconProps) {
  const config = valueCardSize[size]

  if (icon && iconType === 'emoji') {
    const emojiSize = size === 'sm' ? '1.125rem' : size === 'md' ? '1.25rem' : '1.5rem'
    return <span className={cn('opacity-80 shrink-0', className)} style={{ fontSize: emojiSize }}>{icon}</span>
  }

  const getIcon = () => {
    if (icon) return getDynamicIcon(icon) ?? getIconForEntity(icon)
    if (title) return getIconForEntity(title)
    return Activity
  }

  const IconComponent = getIcon()

  const hexToRgba = (hex: string, alpha: number) => {
    const cleanHex = hex.replace('#', '')
    const r = parseInt(cleanHex.substring(0, 2), 16)
    const g = parseInt(cleanHex.substring(2, 4), 16)
    const b = parseInt(cleanHex.substring(4, 6), 16)
    return `rgba(${r}, ${g}, ${b}, ${alpha})`
  }

  const iconBgColor = iconColor ? hexToRgba(iconColor, 0.15) : undefined
  const iconTextColor = iconColor || undefined

  const getIconSize = () => {
    switch (size) {
      case 'sm': return 14
      case 'md': return 16
      case 'lg': return 20
      default: return 16
    }
  }

  const iconPx = getIconSize()

  return (
    <div
      className={cn(
        'flex items-center justify-center rounded-lg shrink-0',
        'bg-muted text-primary',
        config.iconContainer,
        className,
      )}
      style={{
        backgroundColor: iconBgColor,
        color: iconTextColor,
      }}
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
          className={cn('shrink-0')}
          width={iconPx}
          height={iconPx}
          strokeWidth={2}
        />
      )}
    </div>
  )
}

function formatNumericValue(
  rawValue: number,
  valueFormat: ValueCardFormat,
  decimals?: number,
  prefix: string = '',
  unit?: string,
): string {
  const roundNum = (n: number) => {
    if (decimals !== undefined) return n.toFixed(decimals)
    const abs = Math.abs(n)
    return String(abs !== 0 && abs < 0.01 ? Number(n.toPrecision(2)) : Math.round(n * 100) / 100)
  }

  let valueStr: string
  let effectiveUnit = unit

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
  return `${prefix}${valueStr}${unitStr}`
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

  const { formattedValue, isNumericValue, isLongText } = useMemo(() => {
    if (error || data === null || data === undefined || (Array.isArray(data) && data.length === 0)) {
      return { formattedValue: '-', isNumericValue: false, isLongText: false }
    }

    const rawValue = unwrapTelemetryValue(data)
    if (rawValue === null || rawValue === undefined) {
      return { formattedValue: '-', isNumericValue: false, isLongText: false }
    }

    const strictNum = parseStrictNumber(rawValue)
    if (strictNum !== null) {
      const formatted = formatNumericValue(strictNum, valueFormat, decimals, prefix || '', unit)
      return {
        formattedValue: formatted,
        isNumericValue: true,
        isLongText: formatted.length > 14,
      }
    }

    const scalar = formatDisplayScalar(rawValue)
    if (scalar.text === '-') {
      return { formattedValue: '-', isNumericValue: false, isLongText: false }
    }

    // Never append numeric units to booleans or serialized JSON objects
    const allowAffix = typeof rawValue === 'string' && !scalar.isBoolean
    const unitStr = allowAffix && unit ? ` ${unit}` : ''
    const pref = allowAffix ? prefix || '' : ''
    const out = `${pref}${scalar.text}${unitStr}`
    return {
      formattedValue: out,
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
    thresholdState === 'error'
      ? indicatorColors.error.base
      : thresholdState === 'warning'
        ? indicatorColors.warning.base
        : valueColor || iconColor || indicatorColors.primary.base

  // Adaptive non-numeric typography so long OCR strings / codes never clip out of cards
  const blockValueTextClass = isLongText
    ? 'text-sm sm:text-base font-medium leading-snug line-clamp-2 break-words max-w-full'
    : cn(indicatorFontWeight.value, 'tabular-nums truncate max-w-full', sizeConfig.valueText)

  const rowValueTextClass = isLongText
    ? 'text-xs sm:text-sm font-medium truncate max-w-full'
    : cn(indicatorFontWeight.value, 'tabular-nums truncate max-w-full', sizeConfig.valueText)

  if (error && hasDataSource) {
    return <ErrorState size={safeSize} className={className} />
  }

  if (showLoading) {
    return <LoadingState size={safeSize} className={className} />
  }

  // ============================================================================
  // Hero KPI variant (clean surface — no top stripe or radial wash)
  // ============================================================================

  if (variant === 'hero') {
    const heroValueClass = isLongText
      ? 'text-base sm:text-lg font-semibold leading-snug line-clamp-2 break-words max-w-full mt-1'
      : cn(
          indicatorFontWeight.value,
          'text-foreground tracking-tight tabular-nums mt-1 text-2xl sm:text-3xl max-w-full truncate',
        )
    return (
      <div
        className={cn(
          dashboardCardBase,
          'flex-col items-center justify-center text-center',
          sizeConfig.padding,
          className,
        )}
      >
        {title && (
          <span className={cn(indicatorFontWeight.title, 'text-muted-foreground max-w-full truncate', sizeConfig.labelText)}>
            {title}
          </span>
        )}
        <span
          className={heroValueClass}
          style={{ color: finalValueColor }}
          title={formattedValue}
        >
          {formattedValue}
        </span>
        {description && (
          <span className="text-xs text-muted-foreground max-w-full truncate mt-0.5">
            {description}
          </span>
        )}
        {showTrend && hasValidTrend && trendDirection && isNumericValue && (
          <div
            className={cn(
              'flex items-center gap-1 mt-1.5 px-2 py-0.5 rounded-full text-xs shrink-0',
              trendDirection === 'up' && cn(indicatorColors.success.bg, indicatorColors.success.text),
              trendDirection === 'down' && cn(indicatorColors.error.bg, indicatorColors.error.text),
              trendDirection === 'neutral' && cn(indicatorColors.neutral.bg, indicatorColors.neutral.text),
            )}
          >
            {trendDirection === 'up' && <ArrowUpRight className="h-3.5 w-3.5" />}
            {trendDirection === 'down' && <ArrowDownRight className="h-3.5 w-3.5" />}
            {trendDirection === 'neutral' && <Minus className="h-3.5 w-3.5" />}
            <span className="tabular-nums">{Math.abs(trendValue ?? 0)}%</span>
          </div>
        )}
      </div>
    )
  }

  // ============================================================================
  // Sparkline-bg variant
  // ============================================================================

  if (variant === 'sparkline-bg') {
    const lineColor = accentStrokeColor
    let pathD = ''
    let areaD = ''
    if (sparkSeries.length >= 2) {
      const min = Math.min(...sparkSeries)
      const max = Math.max(...sparkSeries)
      const range = max - min || 1
      const pts = sparkSeries.map((v, idx) => {
        const x = (idx / (sparkSeries.length - 1)) * 100
        const y = max === min ? 55 : 88 - ((v - min) / range) * 55
        return { x, y }
      })
      pathD = pts.map((p, idx) => `${idx === 0 ? 'M' : 'L'} ${p.x} ${p.y}`).join(' ')
      areaD = `${pathD} L 100 100 L 0 100 Z`
    }

    return (
      <div className={cn(dashboardCardBase, 'relative flex-col justify-between', sizeConfig.padding, className)}>
        {sparkSeries.length >= 2 && (
          <svg
            className="absolute inset-0 w-full h-full pointer-events-none opacity-40"
            viewBox="0 0 100 100"
            preserveAspectRatio="none"
            aria-hidden="true"
          >
            <defs>
              <linearGradient id={`vc-spark-${sparkBgId}`} x1="0" y1="0" x2="0" y2="1">
                <stop offset="0%" stopColor={lineColor} stopOpacity="0.28" />
                <stop offset="100%" stopColor={lineColor} stopOpacity="0.02" />
              </linearGradient>
            </defs>
            <path d={areaD} fill={`url(#vc-spark-${sparkBgId})`} />
            <path d={pathD} fill="none" stroke={lineColor} strokeWidth="1.5" vectorEffect="non-scaling-stroke" />
          </svg>
        )}
        <div className="relative z-10 flex items-center justify-between gap-2 w-full min-w-0">
          <div className="min-w-0 flex-1">
            {title && (
              <div className={cn(indicatorFontWeight.title, 'text-muted-foreground truncate', sizeConfig.labelText)}>
                {title}
              </div>
            )}
            {description && (
              <div className="text-[11px] text-muted-foreground opacity-80 truncate">{description}</div>
            )}
          </div>
          {icon && <ValueIcon icon={icon} title={title} iconType={iconType} size={safeSize} iconColor={iconColor} />}
        </div>
        <div className="relative z-10 flex items-baseline justify-between gap-2 mt-1 w-full min-w-0">
          <span
            className={cn(blockValueTextClass, 'text-foreground tracking-tight')}
            style={{ color: finalValueColor }}
            title={formattedValue}
          >
            {formattedValue}
          </span>
          {showTrend && hasValidTrend && trendDirection && isNumericValue && (
            <span
              className={cn(
                'inline-flex items-center gap-0.5 text-xs tabular-nums shrink-0',
                trendDirection === 'up' && indicatorColors.success.text,
                trendDirection === 'down' && indicatorColors.error.text,
                trendDirection === 'neutral' && indicatorColors.neutral.text,
              )}
            >
              {trendDirection === 'up' && <TrendingUp className="h-3.5 w-3.5" />}
              {trendDirection === 'down' && <TrendingDown className="h-3.5 w-3.5" />}
              {Math.abs(trendValue ?? 0)}%
            </span>
          )}
        </div>
      </div>
    )
  }

  // ============================================================================
  // Minimal variant — retains crisp card surface (`dashboardCardBase`) without icon chrome
  // ============================================================================

  if (variant === 'minimal') {
    return (
      <div className={cn(dashboardCardBase, 'justify-center', sizeConfig.padding, className)}>
        {title && (
          <span className={cn(indicatorFontWeight.title, 'text-muted-foreground mb-0.5 truncate max-w-full', sizeConfig.labelText)}>
            {title}
          </span>
        )}
        <span
          className={cn(blockValueTextClass, 'text-foreground tracking-tight')}
          style={{ color: finalValueColor }}
          title={formattedValue}
        >
          {formattedValue}
        </span>
        {description && (
          <span className="text-xs text-muted-foreground truncate mt-0.5 max-w-full">{description}</span>
        )}
        {showTrend && hasValidTrend && trendDirection && isNumericValue && (
          <div
            className={cn(
              'flex items-center gap-1 mt-1 shrink-0',
              trendDirection === 'up' && indicatorColors.success.text,
              trendDirection === 'down' && indicatorColors.error.text,
              trendDirection === 'neutral' && indicatorColors.neutral.text,
            )}
          >
            {trendDirection === 'up' && <TrendingUp className="h-4 w-4" />}
            {trendDirection === 'down' && <TrendingDown className="h-4 w-4" />}
            <span className={cn(indicatorFontWeight.meta, 'text-xs', sizeConfig.labelText)}>
              {Math.abs(trendValue ?? 0)}%
            </span>
          </div>
        )}
      </div>
    )
  }

  // ============================================================================
  // Vertical variant
  // ============================================================================

  if (variant === 'vertical') {
    return (
      <div className={cn(dashboardCardBase, 'flex-col items-center justify-center', sizeConfig.padding, className)}>
        {icon && (
          <div className="mb-1.5 shrink-0">
            <ValueIcon icon={icon} title={title} iconType={iconType} size={safeSize} iconColor={iconColor} />
          </div>
        )}

        <span
          className={cn(blockValueTextClass, 'text-foreground tracking-tight text-center')}
          style={{ color: finalValueColor }}
          title={formattedValue}
        >
          {formattedValue}
        </span>

        {title && (
          <span className={cn(indicatorFontWeight.title, 'text-muted-foreground text-center max-w-full truncate mt-0.5', sizeConfig.labelText)}>
            {title}
          </span>
        )}
        {description && (
          <span className="text-[11px] text-muted-foreground opacity-80 text-center max-w-full truncate mt-0.5">
            {description}
          </span>
        )}

        {showTrend && hasValidTrend && trendDirection && isNumericValue && (
          <div
            className={cn(
              'flex items-center gap-1 mt-1.5 px-2 py-0.5 rounded-full shrink-0',
              trendDirection === 'up' && cn(indicatorColors.success.bg, indicatorColors.success.text),
              trendDirection === 'down' && cn(indicatorColors.error.bg, indicatorColors.error.text),
              trendDirection === 'neutral' && cn(indicatorColors.neutral.bg, indicatorColors.neutral.text),
            )}
          >
            {trendDirection === 'up' && <ArrowUpRight className="h-3.5 w-3.5" />}
            {trendDirection === 'down' && <ArrowDownRight className="h-3.5 w-3.5" />}
            {trendDirection === 'neutral' && <Minus className="h-3.5 w-3.5" />}
            <span className={cn(indicatorFontWeight.meta, 'text-xs', sizeConfig.labelText)}>
              {Math.abs(trendValue ?? 0)}%
            </span>
          </div>
        )}
      </div>
    )
  }

  // ============================================================================
  // Compact variant — icon + label + value in single row
  // ============================================================================

  if (variant === 'compact') {
    return (
      <div className={cn(dashboardCardBase, 'flex-row items-center gap-3', sizeConfig.padding, className)}>
        {icon && <ValueIcon icon={icon} title={title} iconType={iconType} size={safeSize} iconColor={iconColor} />}

        <div className="flex flex-col min-w-0 flex-1">
          {title && (
            <span className={cn(indicatorFontWeight.title, 'text-muted-foreground truncate', sizeConfig.labelText)}>
              {title}
            </span>
          )}
          <span
            className={cn(rowValueTextClass, 'text-foreground')}
            style={{ color: finalValueColor }}
            title={formattedValue}
          >
            {formattedValue}
          </span>
        </div>

        {showTrend && hasValidTrend && trendDirection && isNumericValue && (
          <div
            className={cn(
              'flex items-center gap-1 px-2 py-0.5 rounded-full shrink-0',
              trendDirection === 'up' && cn(indicatorColors.success.bg, indicatorColors.success.text),
              trendDirection === 'down' && cn(indicatorColors.error.bg, indicatorColors.error.text),
            )}
          >
            {trendDirection === 'up' && <ArrowUpRight className="h-3.5 w-3.5" />}
            {trendDirection === 'down' && <ArrowDownRight className="h-3.5 w-3.5" />}
            <span className={cn(indicatorFontWeight.meta, 'text-xs tabular-nums')}>{Math.abs(trendValue ?? 0)}%</span>
          </div>
        )}
      </div>
    )
  }

  // ============================================================================
  // Default variant — clean horizontal layout with consistent card surface & hierarchy
  // ============================================================================

  return (
    <div className={cn(dashboardCardBase, 'flex-row items-center', sizeConfig.padding, className)}>
      <div className="flex items-center gap-2.5 w-full min-w-0">
        <div className={cn('flex items-center justify-center shrink-0', sizeConfig.iconContainer)}>
          <ValueIcon icon={icon} title={title} iconType={iconType} size={safeSize} iconColor={iconColor} />
        </div>

        <div className="flex flex-col min-w-0 flex-1">
          {title && (
            <span className={cn(indicatorFontWeight.title, 'text-muted-foreground truncate', sizeConfig.labelText)}>
              {title}
            </span>
          )}
          <span
            className={cn(rowValueTextClass, 'text-foreground leading-tight')}
            style={{ color: finalValueColor }}
            title={formattedValue}
          >
            {formattedValue}
          </span>
          {description && (
            <span className="text-[11px] text-muted-foreground truncate">{description}</span>
          )}
        </div>

        {showTrend && hasValidTrend && trendDirection && isNumericValue && (
          <div
            className={cn(
              'flex items-center gap-1 px-2 py-0.5 rounded-full text-xs font-medium shrink-0',
              trendDirection === 'up' && cn(indicatorColors.success.bg, indicatorColors.success.text),
              trendDirection === 'down' && cn(indicatorColors.error.bg, indicatorColors.error.text),
              trendDirection === 'neutral' && cn(indicatorColors.neutral.bg, indicatorColors.neutral.text),
            )}
          >
            {trendDirection === 'up' && <ArrowUpRight className="h-3.5 w-3.5" />}
            {trendDirection === 'down' && <ArrowDownRight className="h-3.5 w-3.5" />}
            {trendDirection === 'neutral' && <Minus className="h-3.5 w-3.5" />}
            <span>{Math.abs(trendValue ?? 0)}%</span>
          </div>
        )}
      </div>
    </div>
  )
})
