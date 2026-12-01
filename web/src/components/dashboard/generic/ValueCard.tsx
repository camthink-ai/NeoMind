/**
 * Value Card Component (Unified Styles)
 *
 * Fills 100% of container using unified dashboard styles.
 * Size prop controls relative scale, not fixed dimensions.
 * Uses raw data values directly.
 */

import { useMemo, useId, memo } from 'react'
import { ArrowUpRight, ArrowDownRight, Minus, Activity, TrendingUp, TrendingDown } from 'lucide-react'
import { cn, getIconForEntity } from '@/lib/utils'
import { indicatorFontWeight, indicatorColors, dashboardCardBase, dashboardCardHorizontal } from '@/design-system'
import { valueCardSize, type ValueCardSize } from '@/design-system/tokens/size'
import { IconDisplay } from '@/components/ui/icon-picker'
import type { DataSourceOrList, TelemetryAggregate } from '@/types/dashboard'
import { normalizeDataSource } from '@/types/dashboard'
import { useDataSource } from '@/hooks/useDataSource'
import { aggregateData, getEffectiveAggregate } from '@/lib/telemetryTransform'
import { ErrorState, LoadingState } from '../shared'
import { useTrendCache } from '../shared/useTrendCache'

// ============================================================================
// Trend cache key helper
// ============================================================================

function getTrendCacheKey(dataSource: DataSourceOrList | undefined): string {
  if (!dataSource) return ''
  if (Array.isArray(dataSource)) return `multi:${dataSource.length}`
  if (typeof dataSource === 'string') return `ref:${dataSource}`
  return JSON.stringify(dataSource)
}

// ============================================================================
// Props
// ============================================================================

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

// ============================================================================
// Icon Renderer (Responsive)
// ============================================================================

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

  // Emoji fallback - use fixed font-size to prevent scaling
  if (icon && iconType === 'emoji') {
    const emojiSize = size === 'sm' ? '1.125rem' : size === 'md' ? '1.25rem' : '1.5rem'
    return <span className={cn('opacity-80 shrink-0', className)} style={{ fontSize: emojiSize }}>{icon}</span>
  }

  // Get SVG icon
  const getIcon = () => {
    if (!icon && title) return getIconForEntity(title)
    if (icon) return getIconForEntity(icon)
    return Activity
  }

  const IconComponent = getIcon()

  // Convert hex to rgba for background opacity
  const hexToRgba = (hex: string, alpha: number) => {
    const cleanHex = hex.replace('#', '')
    const r = parseInt(cleanHex.substring(0, 2), 16)
    const g = parseInt(cleanHex.substring(2, 4), 16)
    const b = parseInt(cleanHex.substring(4, 6), 16)
    return `rgba(${r}, ${g}, ${b}, ${alpha})`
  }

  // Use custom icon color or default primary color
  const iconBgColor = iconColor ? hexToRgba(iconColor, 0.15) : undefined
  const iconTextColor = iconColor || undefined

  // Get icon size in pixels for fixed sizing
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
        className
      )}
      style={{
        backgroundColor: iconBgColor,
        color: iconTextColor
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

// ============================================================================
// Main Component
// ============================================================================

function formatCardValue(
  rawValue: unknown,
  valueFormat: ValueCardFormat,
  decimals?: number,
  prefix: string = '',
  unit?: string,
): string {
  if (typeof rawValue !== 'number' || !Number.isFinite(rawValue)) {
    const unitStr = unit ? ` ${unit}` : ''
    return `${prefix}${String(rawValue)}${unitStr}`
  }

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

  // Treat empty arrays as "no data" — the pipeline uses [] for empty fetches.
  const hasData = data !== null && data !== undefined && !(Array.isArray(data) && data.length === 0)
  const showLoading = loading && !hasData

  // Check if dataSource is configured
  const hasDataSource = dataSource !== undefined

  // Get effective aggregate from dataSource (after resolveDataSource normalization)
  const effectiveAggregate = useMemo<TelemetryAggregate>(() => {
    const sources = normalizeDataSource(dataSource)
    return sources.length > 0 ? getEffectiveAggregate(sources[0]) : 'latest'
  }, [dataSource])

  // Extract numeric value from data for calculations
  const _extractNumericValue = useMemo(() => {
    if (data === null || data === undefined) return null

    // When data is an array of raw telemetry points with timestamps,
    // apply aggregateExt before extracting the value
    if (Array.isArray(data) && data.length > 0 && typeof data[0] === 'object' && data[0] !== null && 'timestamp' in (data[0] as object)) {
      const timePoints = data.map((p: unknown) => {
        const obj = p as Record<string, unknown>
        return { timestamp: (obj.timestamp ?? obj.time ?? 0) as number, value: (obj.value ?? obj.v ?? 0) as number }
      })
      const aggregated = aggregateData(timePoints, effectiveAggregate)
      if (aggregated !== null) return aggregated
    }

    let rawValue: unknown = data
    if (Array.isArray(data) && data.length > 0) {
      rawValue = data[0]
    }

    if (typeof rawValue === 'object' && rawValue !== null) {
      const obj = rawValue as Record<string, unknown>
      const extractedValue = obj.value ?? obj.v ?? obj.avg ?? obj.min ?? obj.max ?? obj.result
      if (extractedValue !== undefined) {
        rawValue = extractedValue
      }
    }

    if (typeof rawValue === 'number') return rawValue
    if (typeof rawValue === 'string') {
      const parsed = parseFloat(rawValue)
      if (!isNaN(parsed)) return parsed
    }
    return null
  }, [data, effectiveAggregate])

  // Calculate trend using module-level cache (like useDataSource does)
  const { trendDirection, trendValue, hasValidTrend } = useMemo(() => {
    if (!showTrend) {
      return { trendDirection: null, trendValue: 0, hasValidTrend: false }
    }

    // Get cache key for this dataSource (independent of data reference)
    const cacheKey = getTrendCacheKey(dataSource)
    if (!cacheKey) {
      return { trendDirection: null, trendValue: 0, hasValidTrend: false }
    }

    // Extract value helper (inline for useMemo)
    const extractValue = (item: unknown): number | null => {
      if (typeof item === 'number') return item
      if (typeof item === 'object' && item !== null) {
        const obj = item as Record<string, unknown>
        const val = obj.value ?? obj.v ?? obj.avg ?? obj.min ?? obj.max ?? obj.result
        if (typeof val === 'number') return val
      }
      if (typeof item === 'string') {
        const parsed = parseFloat(item)
        if (!isNaN(parsed)) return parsed
      }
      return null
    }

    // Extract values from data array
    let currentVal: number | null = null
    let previousVal: number | null = null

    if (Array.isArray(data) && data.length >= 1) {
      // Data is sorted ascending (oldest first), so last element is latest
      currentVal = extractValue(data[data.length - 1])

      // Find a different value for comparison (skip identical adjacent values)
      if (data.length >= 2) {
        for (let i = data.length - 2; i >= 0; i--) {
          const val = extractValue(data[i])
          if (val !== null && val !== currentVal) {
            previousVal = val
            break
          }
        }
      }

      // If all values are the same, use the first element as previous
      if (previousVal === null && data.length >= 2) {
        previousVal = extractValue(data[0])
      }
    }

    // Create data hash from current+previous values for cache
    const dataHash = (currentVal !== null && previousVal !== null)
      ? `${currentVal}_${previousVal}`
      : ''

    // First, try to get cached trend with matching dataHash
    const cached = trendCache.getCached(cacheKey, dataHash)
    if (cached) {
      return {
        trendDirection: cached.direction,
        trendValue: cached.value,
        hasValidTrend: cached.direction !== null
      }
    }

    // If we have valid data, calculate and cache new trend
    if (currentVal !== null && previousVal !== null && previousVal !== 0) {
      const percentChange = ((currentVal - previousVal) / Math.abs(previousVal)) * 100
      const direction = percentChange > 0 ? 'up' : percentChange < 0 ? 'down' : 'neutral'
      const value = Math.round(percentChange * 10) / 10

      // Store in cache
      trendCache.setCached(cacheKey, dataHash, direction, value)

      return { trendDirection: direction, trendValue: value, hasValidTrend: true }
    }

    // Data is insufficient right now, try to return last cached trend for this dataSource
    const lastCached = trendCache.getLastCached(cacheKey)
    if (lastCached && lastCached.direction !== null) {
      return {
        trendDirection: lastCached.direction,
        trendValue: lastCached.value,
        hasValidTrend: true
      }
    }

    // No valid data and no cache
    return { trendDirection: null, trendValue: 0, hasValidTrend: false }
  }, [showTrend, data, dataSource])

  // Format the value with unit and prefix - uses raw data
  // For arrays, use the first value (API returns data DESCENDING, so first is latest)
  // For objects, extract the 'value' property (handles both {value} and {time, value} formats)
  const formattedValue = useMemo(() => {
    if (error || data === null || data === undefined || (Array.isArray(data) && data.length === 0)) {
      return '-'
    }

    // If data is an array, get the last value (latest)
    // Pipeline sorts telemetry data ascending (oldest first), so last element is newest
    let rawValue: unknown = data
    if (Array.isArray(data) && data.length > 0) {
      rawValue = data[data.length - 1]
    }

    // If rawValue is an object, extract the value from various possible formats
    // Handles: { value: ... }, { time, value }, { v: ... }, telemetry point objects
    if (typeof rawValue === 'object' && rawValue !== null) {
      // Try common value property names
      const obj = rawValue as Record<string, unknown>
      const extractedValue = obj.value ?? obj.v ?? obj.avg ?? obj.min ?? obj.max ?? obj.result
      if (extractedValue !== undefined) {
        rawValue = extractedValue
      }
    }

    // Handle null/undefined after extraction
    if (rawValue === null || rawValue === undefined) {
      return '-'
    }

    // Convert to string and add prefix/unit
    // Raw floats render compactly — an unformatted ratio like
    // 0.0596160888671875 reads as noise on a metric card. Tiny magnitudes
    // keep two significant digits instead of collapsing to "0"; exact
    // integers and short decimals pass through unchanged.
    const numericParsed = typeof rawValue === 'number' && Number.isFinite(rawValue)
      ? rawValue
      : (typeof rawValue === 'string' && rawValue.trim() !== '' && Number.isFinite(Number(rawValue))
          ? Number(rawValue)
          : null)
    const valInput = numericParsed !== null ? numericParsed : rawValue
    return formatCardValue(valInput, valueFormat, decimals, prefix || '', unit)
  }, [data, error, prefix, unit, valueFormat, decimals])

  // Extract series values for optional sparkline-bg variant
  const sparkSeries = useMemo<number[]>(() => {
    if (variant !== 'sparkline-bg' || !Array.isArray(data)) return []
    const nums: number[] = []
    for (const item of data) {
      if (typeof item === 'number' && Number.isFinite(item)) {
        nums.push(item)
      } else if (typeof item === 'object' && item !== null) {
        const v = (item as Record<string, unknown>).value ?? (item as Record<string, unknown>).v
        const n = typeof v === 'number' ? v : Number(v)
        if (Number.isFinite(n)) nums.push(n)
      }
    }
    return nums
  }, [variant, data])

  // Get size config with fallback - only 'sm', 'md', 'lg' are valid
  const safeSize: ValueCardSize = (size === 'sm' || size === 'md' || size === 'lg') ? size : 'md'
  const sizeConfig = valueCardSize[safeSize]

  const thresholdState = useMemo<'normal' | 'warning' | 'error'>(() => {
    if (_extractNumericValue === null || !Number.isFinite(_extractNumericValue)) return 'normal'
    if (dangerThreshold !== undefined && _extractNumericValue >= dangerThreshold) return 'error'
    if (warningThreshold !== undefined && _extractNumericValue >= warningThreshold) return 'warning'
    return 'normal'
  }, [_extractNumericValue, warningThreshold, dangerThreshold])

  // Color styling for value text - explicit valueColor > threshold semantics > trend colors
  const finalValueColor = valueColor || (
    thresholdState === 'error' ? indicatorColors.error.base :
    thresholdState === 'warning' ? indicatorColors.warning.base :
    trendDirection === 'up' ? indicatorColors.success.text :
    trendDirection === 'down' ? indicatorColors.error.text :
    undefined
  )

  const accentStrokeColor = thresholdState === 'error'
    ? indicatorColors.error.base
    : thresholdState === 'warning'
      ? indicatorColors.warning.base
      : (valueColor || iconColor || indicatorColors.primary.base)

  // Unified error state for all variants
  if (error && hasDataSource) {
    return <ErrorState size={safeSize} className={className} />
  }

  if (showLoading) {
    return <LoadingState size={safeSize} className={className} />
  }

  // ============================================================================
  // Hero KPI variant
  // ============================================================================

  if (variant === 'hero') {
    return (
      <div
        className={cn(
          dashboardCardBase,
          'relative overflow-hidden flex-col items-center justify-center text-center',
          sizeConfig.padding,
          className
        )}
        style={{
          borderTopWidth: '2px',
          borderTopColor: accentStrokeColor,
          backgroundImage: `radial-gradient(circle at 50% 0%, color-mix(in oklch, ${accentStrokeColor} 10%, transparent), transparent 65%)`,
        }}
      >
        {title && (
          <span className={cn(indicatorFontWeight.title, 'text-muted-foreground max-w-full truncate', sizeConfig.labelText)}>
            {title}
          </span>
        )}
        <span
          className={cn(indicatorFontWeight.value, 'text-foreground tracking-tight tabular-nums mt-1 text-2xl sm:text-3xl')}
          style={{ color: finalValueColor }}
        >
          {formattedValue}
        </span>
        {description && (
          <span className="text-xs text-muted-foreground max-w-full truncate mt-1">
            {description}
          </span>
        )}
        {showTrend && hasValidTrend && trendDirection && (
          <div className={cn(
            'flex items-center gap-1 mt-2 px-2 py-0.5 rounded-full text-xs',
            trendDirection === 'up' && cn(indicatorColors.success.bg, indicatorColors.success.text),
            trendDirection === 'down' && cn(indicatorColors.error.bg, indicatorColors.error.text),
            trendDirection === 'neutral' && cn(indicatorColors.neutral.bg, indicatorColors.neutral.text)
          )}>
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
      <div className={cn(dashboardCardBase, 'relative overflow-hidden flex-col justify-between', sizeConfig.padding, className)}>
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
        <div className="relative z-10 flex items-center justify-between gap-2 w-full">
          <div className="min-w-0">
            {title && (
              <div className={cn(indicatorFontWeight.title, 'text-muted-foreground truncate', sizeConfig.labelText)}>
                {title}
              </div>
            )}
            {description && (
              <div className="text-[11px] text-muted-foreground/80 truncate">{description}</div>
            )}
          </div>
          {icon && <ValueIcon icon={icon} title={title} iconType={iconType} size={safeSize} iconColor={iconColor} />}
        </div>
        <div className="relative z-10 flex items-baseline justify-between gap-2 mt-1 w-full">
          <span className={cn(indicatorFontWeight.value, 'text-foreground tracking-tight tabular-nums', sizeConfig.valueText)} style={{ color: finalValueColor }}>
            {formattedValue}
          </span>
          {showTrend && hasValidTrend && trendDirection && (
            <span className={cn(
              'inline-flex items-center gap-0.5 text-xs tabular-nums',
              trendDirection === 'up' && indicatorColors.success.text,
              trendDirection === 'down' && indicatorColors.error.text,
              trendDirection === 'neutral' && indicatorColors.neutral.text
            )}>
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
  // Minimal variant - just value with optional label
  // ============================================================================

  if (variant === 'minimal') {
    return (
      <div className={cn('flex flex-col justify-center w-full h-full', sizeConfig.padding, className)}>
        {title && (
          <span className={cn(indicatorFontWeight.title, 'text-muted-foreground mb-1', sizeConfig.labelText)}>{title}</span>
        )}
        <span className={cn(indicatorFontWeight.value, 'text-foreground tracking-tight tabular-nums', sizeConfig.valueText)} style={{ color: finalValueColor }}>
          {formattedValue}
        </span>
        {description && (
          <span className="text-xs text-muted-foreground truncate mt-0.5">{description}</span>
        )}
        {showTrend && hasValidTrend && trendDirection && (
          <div className={cn(
            'flex items-center gap-1 mt-1',
            trendDirection === 'up' && indicatorColors.success.text,
            trendDirection === 'down' && indicatorColors.error.text,
            trendDirection === 'neutral' && indicatorColors.neutral.text
          )}>
            {trendDirection === 'up' && <TrendingUp className={cn('h-4 w-4')} />}
            {trendDirection === 'down' && <TrendingDown className={cn('h-4 w-4')} />}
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
      <div className={cn(
        dashboardCardBase,
        'flex-col items-center justify-center',
        sizeConfig.padding,
        className
      )}>
        {/* Icon */}
        {icon && (
          <div className={cn('mb-3', sizeConfig.contentGap)}>
            <ValueIcon icon={icon} title={title} iconType={iconType} size={safeSize} iconColor={iconColor} />
          </div>
        )}

        {/* Value */}
        <span className={cn(indicatorFontWeight.value, 'text-foreground tracking-tight tabular-nums text-center', sizeConfig.valueText)} style={{ color: finalValueColor }}>
          {formattedValue}
        </span>

        {/* Label */}
        {title && (
          <span className={cn(indicatorFontWeight.title, 'text-muted-foreground text-center max-w-full truncate mt-1', sizeConfig.labelText)}>
            {title}
          </span>
        )}
        {description && (
          <span className="text-xs text-muted-foreground/80 text-center max-w-full truncate mt-0.5">
            {description}
          </span>
        )}

        {/* Trend */}
        {showTrend && hasValidTrend && trendDirection && (
          <div className={cn(
            'flex items-center gap-1 mt-2 px-2 py-1 rounded-full',
            trendDirection === 'up' && cn(indicatorColors.success.bg, indicatorColors.success.text),
            trendDirection === 'down' && cn(indicatorColors.error.bg, indicatorColors.error.text),
            trendDirection === 'neutral' && cn(indicatorColors.neutral.bg, indicatorColors.neutral.text)
          )}>
            {trendDirection === 'up' && <ArrowUpRight className="h-4 w-4" />}
            {trendDirection === 'down' && <ArrowDownRight className="h-4 w-4" />}
            {trendDirection === 'neutral' && <Minus className="h-4 w-4" />}
            <span className={cn(indicatorFontWeight.meta, 'text-xs', sizeConfig.labelText)}>
              {Math.abs(trendValue ?? 0)}%
            </span>
          </div>
        )}
      </div>
    )
  }

  // ============================================================================
  // Compact variant - icon + value in single row
  // ============================================================================

  if (variant === 'compact') {
    return (
      <div className={cn(dashboardCardBase, 'flex-row items-center gap-3', sizeConfig.padding, className)}>
        {/* Icon */}
        {icon && <ValueIcon icon={icon} title={title} iconType={iconType} size={safeSize} iconColor={iconColor} />}

        {/* Content */}
        <div className="flex flex-col min-w-0 flex-1">
          {title && (
            <span className={cn(indicatorFontWeight.title, 'text-muted-foreground truncate', sizeConfig.labelText)}>{title}</span>
          )}
          <div className="flex items-baseline gap-1">
            <span className={cn(indicatorFontWeight.value, 'text-foreground tabular-nums', sizeConfig.valueText)} style={{ color: finalValueColor }}>
              {formattedValue}
            </span>
          </div>
        </div>

        {/* Trend indicator */}
        {showTrend && hasValidTrend && trendDirection && (
          <div className={cn(
            'flex items-center gap-1 px-2 py-1 rounded-full shrink-0',
            trendDirection === 'up' && cn(indicatorColors.success.bg, indicatorColors.success.text),
            trendDirection === 'down' && cn(indicatorColors.error.bg, indicatorColors.error.text),
          )}>
            {trendDirection === 'up' && <ArrowUpRight className="h-4 w-4" />}
            {trendDirection === 'down' && <ArrowDownRight className="h-4 w-4" />}
            <span className={cn(indicatorFontWeight.meta, 'text-xs tabular-nums')}>{Math.abs(trendValue ?? 0)}%</span>
          </div>
        )}
      </div>
    )
  }

  // ============================================================================
  // Default variant - horizontal with icon section (LED-style layout)
  // ============================================================================

  return (
    <div className={cn(dashboardCardHorizontal, sizeConfig.padding, className)}>
      {/* Content wrapper with fixed left margin */}
      <div className="flex items-center ml-2.5">
        {/* Icon section - fixed size */}
        <div className={cn('flex items-center justify-center shrink-0', sizeConfig.iconContainer)}>
          <ValueIcon icon={icon} title={title} iconType={iconType} size={safeSize} iconColor={iconColor} />
        </div>

        {/* Content section - left-aligned like LEDIndicator */}
        <div className="flex flex-col min-w-0 flex-1 ml-2.5">
          {/* Title - primary text */}
          {title && (
            <span className={cn(indicatorFontWeight.title, 'text-foreground truncate', sizeConfig.titleText)}>
              {title}
            </span>
          )}

          {/* Value - secondary text */}
          <span className={cn(indicatorFontWeight.value, 'tabular-nums', sizeConfig.labelText)} style={{ color: finalValueColor }}>
            {formattedValue}
          </span>
          {description && (
            <span className="text-[11px] text-muted-foreground truncate">
              {description}
            </span>
          )}
        </div>

        {/* Optional trend indicator on the right */}
        {showTrend && hasValidTrend && trendDirection && (
          <div className={cn(
            'flex items-center gap-1 px-2 py-0.5 rounded-full text-xs font-medium shrink-0',
            trendDirection === 'up' && cn(indicatorColors.success.bg, indicatorColors.success.text),
            trendDirection === 'down' && cn(indicatorColors.error.bg, indicatorColors.error.text),
            trendDirection === 'neutral' && cn(indicatorColors.neutral.bg, indicatorColors.neutral.text)
          )}>
            {trendDirection === 'up' && <ArrowUpRight className="h-4 w-4" />}
            {trendDirection === 'down' && <ArrowDownRight className="h-4 w-4" />}
            {trendDirection === 'neutral' && <Minus className="h-4 w-4" />}
            <span>{Math.abs(trendValue ?? 0)}%</span>
          </div>
        )}
      </div>
    </div>
  )
})