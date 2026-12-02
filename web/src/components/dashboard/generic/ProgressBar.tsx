/**
 * Progress Bar Component (Enhanced)
 *
 * Features:
 * - Unified color system with OKLCH colors
 * - Gradient fills for decorative progress bar
 * - Glow effects for active states
 * - Multiple variants (default, icon, circular)
 * - Icon variant with customizable icon, colors, and circular progress
 * - Telemetry data support with DataMapper integration
 */

import { useMemo, useId, memo } from 'react'
import { useTranslation } from 'react-i18next'
import { Skeleton } from '@/components/ui/skeleton'
import { cn } from '@/lib/utils'
import { DataMapper } from '@/lib/dataMapping'
import { parseStrictNumber, unwrapTelemetryValue } from '@/lib/safeValueFormat'
import { useDataSource } from '@/hooks/useDataSource'
import { dashboardComponentSize, dashboardCardBase } from '@/design-system/tokens/size'
import {
  indicatorFontWeight,
  indicatorColors,
  getValueStateColor,
  getValueTextColor,
  getGradientStops,
  type IndicatorState,
} from '@/design-system/tokens/indicator'
import type { DataSourceOrList } from '@/types/dashboard'
import { EmptyState, ErrorState } from '../shared'
import type { SingleValueMappingConfig } from '@/lib/dataMapping'
import { IconDisplay } from '@/components/ui/icon-picker'

export interface ProgressBarProps {
  dataSource?: DataSourceOrList
  value?: number
  max?: number
  title?: string
  size?: 'sm' | 'md' | 'lg'
  color?: string
  warningThreshold?: number
  dangerThreshold?: number
  dataMapping?: SingleValueMappingConfig
  showCard?: boolean
  variant?: 'default' | 'segmented' | 'icon' | 'circular'
  target?: number
  // Icon variant props
  icon?: string
  iconColor?: string
  backgroundColor?: string
  className?: string
}

// Map percentage to indicator state
function getProgressState(percentage: number, warningThreshold: number, dangerThreshold: number): IndicatorState {
  if (percentage >= dangerThreshold) return 'error'
  if (percentage >= warningThreshold) return 'warning'
  return 'success'
}

export const ProgressBar = memo(function ProgressBar({
  dataSource,
  value: propValue,
  max = 100,
  title,
  size = 'md',
  color,
  warningThreshold,
  dangerThreshold,
  dataMapping,
  showCard = true,
  variant = 'default',
  target,
  icon,
  iconColor,
  backgroundColor: _backgroundColor,
  className,
}: ProgressBarProps) {
  const { t } = useTranslation('dashboardComponents')
  const stableId = useId()
  // Check if dataSource is configured
  const hasDataSource = dataSource !== undefined

  // Fetch data - may be telemetry array or single value
  const { data, loading, error } = useDataSource<unknown>(dataSource, {
    fallback: propValue ?? 0,
  })

  // Prevent loading flash: only show skeleton when loading AND no data exists yet
  // Treat empty arrays as "no data" — the pipeline uses [] for empty fetches
  const hasData = data !== null && data !== undefined && !(Array.isArray(data) && data.length === 0)
  const showLoading = loading && !hasData

  // Extract value strictly so non-numeric strings (e.g. "2026-12-01") never render 100% red
  const value = useMemo(() => {
    if (error) return propValue ?? 0
    if (!hasDataSource) return propValue ?? 0
    if (dataMapping?.valueField || (dataMapping?.aggregate && dataMapping.aggregate !== 'none')) {
      return DataMapper.extractValue(data, dataMapping)
    }
    return parseStrictNumber(unwrapTelemetryValue(data)) ?? 0
  }, [data, error, hasDataSource, propValue, dataMapping])

  const percentage = Math.min(100, Math.max(0, max > 0 ? (value / max) * 100 : 0))

  const sizeConfig = dashboardComponentSize[size]
  const barHeight = size === 'sm' ? 'h-1.5' : size === 'md' ? 'h-2' : 'h-2.5'

  // Derive thresholds from dataMapping if not explicitly provided
  // dataMapping.thresholds.warning corresponds to warningThreshold
  // dataMapping.thresholds.error corresponds to dangerThreshold
  const effectiveWarningThreshold = warningThreshold ?? dataMapping?.thresholds?.warning?.value ?? 70
  const effectiveDangerThreshold = dangerThreshold ?? dataMapping?.thresholds?.error?.value ?? 90

  // Use unified color and gradient system
  const state = getProgressState(percentage, effectiveWarningThreshold, effectiveDangerThreshold)
  const progressColor = getValueStateColor(value, max, effectiveWarningThreshold, effectiveDangerThreshold, color)
  const textColor = getValueTextColor(value, max, effectiveWarningThreshold, effectiveDangerThreshold)
  const _colorConfig = indicatorColors[state]

  // Unified error state for all variants (only when dataSource is configured)
  if (error && hasDataSource) {
    return <ErrorState size={size} className={className} />
  }

  // Unified empty state for all variants (only when dataSource is configured but no value)
  if (!loading && !error && hasDataSource && (data === null || data === undefined || (Array.isArray(data) && data.length === 0))) {
    return <EmptyState size={size} className={className} message={title ? `${title} - ${t('defaultStates.noData')}` : undefined} />
  }

  // ============================================================================
  // Icon variant - icon with fill effect based on percentage
  // ============================================================================

  if (variant === 'icon') {
    const uniqueId = `icon-${stableId}`

    // Get fill color based on state
    const fillColor = iconColor || progressColor
    // Tokens hold full oklch() colors — `hsl(var(...) / a)` is invalid and
    // silently drops. color-mix is the project-wide way to add alpha to a token.
    const emptyColor = 'color-mix(in oklch, var(--muted-foreground) 30%, transparent)'

    // Active state for glow effect
    const isActive = state !== 'neutral'

    // Glow effect based on state
    const getGlowStyle = (): string | undefined => {
      if (!isActive) return undefined
      if (percentage >= effectiveDangerThreshold) return `0 0 12px ${fillColor}`
      if (percentage >= effectiveWarningThreshold) return `0 0 8px color-mix(in oklch, ${fillColor} 65%, transparent)`
      return undefined
    }

    const glowStyle = getGlowStyle()

    const content = (
      <div className="flex flex-col w-full h-full min-h-0">
        {title && (
          <div className={cn('truncate shrink-0 mb-2.5', indicatorFontWeight.title, sizeConfig.labelText)} title={title}>
            {title}
          </div>
        )}

        {/* Centered icon with percentage below */}
        <div className="flex-1 min-h-0 flex flex-col items-center justify-center gap-1.5">
          {/* Icon with fill effect */}
          <div className="relative shrink-0 flex items-center justify-center">
            <svg viewBox="0 0 24 24" className="w-10 h-10 sm:w-12 sm:h-12 max-h-16">
              <defs>
                {/* Mask for fill effect - white fills from bottom based on percentage */}
                <mask id={`fill-mask-${uniqueId}`}>
                  <rect x="0" y="0" width="24" height="24" fill="black" />
                  <rect
                    x="0"
                    y={24 - (24 * percentage / 100)}
                    width="24"
                    height={24 * percentage / 100}
                    fill="white"
                  />
                </mask>

                {/* Gradient for the filled portion */}
                <linearGradient id={`fill-gradient-${uniqueId}`} x1="0%" y1="0%" x2="100%" y2="100%">
                  {getGradientStops(state, color).map((stop, i) => (
                    <stop key={i} offset={stop.offset} stopColor={stop.color} stopOpacity={stop.opacity} />
                  ))}
                </linearGradient>
              </defs>

              {/* Background icon (empty state - always gray) */}
              <g style={{ color: emptyColor }}>
                <foreignObject x="2" y="2" width="20" height="20">
                  <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'center', width: '100%', height: '100%' }}>
                    <IconDisplay name={icon || 'Circle'} className="w-5 h-5" />
                  </div>
                </foreignObject>
              </g>

              {/* Foreground icon (filled state - masked by percentage) */}
              <g mask={`url(#fill-mask-${uniqueId})`} style={{ color: fillColor }}>
                <foreignObject x="2" y="2" width="20" height="20">
                  <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'center', width: '100%', height: '100%' }}>
                    <IconDisplay name={icon || 'Circle'} className="w-5 h-5" />
                  </div>
                </foreignObject>
              </g>
            </svg>

            {/* Glow effect */}
            {glowStyle && (
              <div
                className="absolute inset-0 rounded-full pointer-events-none"
                style={{ boxShadow: glowStyle }}
              />
            )}
          </div>

          {/* Percentage text below icon */}
          {!showLoading && (
            <span className={cn(
              indicatorFontWeight.value,
              'tabular-nums text-xs',
              sizeConfig.valueText
            )} style={{ color: progressColor }}>
              {Math.round(percentage)}%
            </span>
          )}
        </div>
      </div>
    )

    if (showCard) {
      return (
        <div className={cn(dashboardCardBase, sizeConfig.padding, className)}>
          {content}
        </div>
      )
    }

    return <div className={cn('w-full', sizeConfig.padding, className)}>{content}</div>
  }

  // ============================================================================
  // Circular variant with glow effect
  // ============================================================================

  if (variant === 'circular') {
    const radius = 32
    const strokeWidth = 3.5
    const circumference = 2 * Math.PI * (radius - strokeWidth / 2)
    const offset = circumference - (percentage / 100) * circumference
    const gradientId = `circular-gradient-${stableId}`

    const content = (
      <div className="flex flex-col w-full h-full min-h-0">
        {title && (
          <div className={cn('truncate shrink-0 mb-2.5', indicatorFontWeight.title, sizeConfig.labelText)} title={title}>
            {title}
          </div>
        )}

        {/* Centered circular progress */}
        <div className="flex-1 min-h-0 flex items-center justify-center">
          <div className="relative">
            <svg className="transform -rotate-90 w-16 h-16 sm:w-20 sm:h-20 max-h-24" viewBox={`0 0 ${radius * 2} ${radius * 2}`}>
            <defs>
              <linearGradient id={gradientId} x1="0%" y1="0%" x2="100%" y2="100%">
                {getGradientStops(state, color).map((stop, i) => (
                  <stop key={i} offset={stop.offset} stopColor={stop.color} stopOpacity={stop.opacity + 0.5} />
                ))}
              </linearGradient>
              <filter id={`glow-${gradientId}`} x="-50%" y="-50%" width="200%" height="200%">
                <feGaussianBlur stdDeviation="2" result="coloredBlur" />
                <feMerge>
                  <feMergeNode in="coloredBlur" />
                  <feMergeNode in="SourceGraphic" />
                </feMerge>
              </filter>
            </defs>
            {/* Background track */}
            <circle
              cx={radius}
              cy={radius}
              r={radius - strokeWidth / 2}
              fill="none"
              style={{ stroke: 'color-mix(in oklch, var(--muted) 30%, transparent)' }}
              strokeWidth={strokeWidth}
            />
            {/* Progress with gradient and glow */}
            <circle
              cx={radius}
              cy={radius}
              r={radius - strokeWidth / 2}
              fill="none"
              stroke={`url(#${gradientId})`}
              strokeWidth={strokeWidth}
              strokeDasharray={circumference}
              strokeDashoffset={offset}
              strokeLinecap="round"
              className="transition-all duration-500 ease-out"
              filter={`url(#glow-${gradientId})`}
            />
          </svg>
          <div className="absolute inset-0 flex items-center justify-center">
            <span className={cn(indicatorFontWeight.value, 'text-foreground tabular-nums', sizeConfig.valueText)}>
              {Math.round(percentage)}%
            </span>
          </div>
        {/* Centered circular progress */}
          </div>
        </div>
      </div>
    )

    if (showCard) {
      return (
        <div className={cn(dashboardCardBase, sizeConfig.padding, className)}>
          {content}
        </div>
      )
    }

    return <div className={cn('w-full', sizeConfig.padding, className)}>{content}</div>
  }

  const targetPercent = target !== undefined && max > 0 ? Math.min(100, Math.max(0, (target / max) * 100)) : null
  const barCardPadding =
    size === 'sm' ? 'px-3 py-1.5' : size === 'lg' ? 'px-4 py-2.5' : 'px-3.5 py-2'

  // ============================================================================
  // Segmented variant - crisp 20-segment precision micro-bar meter
  // ============================================================================

  if (variant === 'segmented') {
    const segments = 20
    const exactActive = (percentage / 100) * segments
    const roundedVal = Math.round(value * 10) / 10
    const segBarHeight = size === 'sm' ? 'h-2' : size === 'md' ? 'h-2.5' : 'h-3'
    const emptyTrackColor = 'color-mix(in oklch, var(--foreground) 8%, transparent)'

    const segContent = (
      <div className="flex flex-col w-full min-h-0 gap-2">
        <div className="flex items-center justify-between gap-2">
          {title ? (
            <span className={cn(indicatorFontWeight.title, 'text-muted-foreground truncate text-xs leading-none', sizeConfig.labelText)} title={title}>
              {title}
            </span>
          ) : (
            <span />
          )}
          {showLoading ? (
            <Skeleton className="h-3.5 w-12 shrink-0 rounded" />
          ) : max === 100 ? (
            <span className={cn('text-sm font-semibold tabular-nums shrink-0 leading-none', textColor)}>
              {Number.isInteger(roundedVal) ? `${roundedVal}%` : `${roundedVal.toFixed(1)}%`}
            </span>
          ) : (
            <span className={cn('text-sm font-semibold tabular-nums shrink-0 leading-none', textColor)}>
              {roundedVal}/{max}{' '}
              <span className="text-[11px] font-medium text-muted-foreground">
                ({Math.round(percentage)}%)
              </span>
            </span>
          )}
        </div>
        <div
          data-progress-segmented="true"
          className="relative flex items-center gap-[2px] w-full"
        >
          {Array.from({ length: segments }, (_, i) => {
            const full = i + 1 <= exactActive
            const partial = !full && i < exactActive
            const partialPct = partial ? Math.max(8, Math.round((exactActive - i) * 100)) : 0
            const dimOpacity = 0.78 + 0.22 * (i / Math.max(1, segments - 1))

            if (partial) {
              return (
                <div
                  key={i}
                  data-segment-state="partial"
                  className={cn('flex-1 rounded-[2px] overflow-hidden', segBarHeight)}
                  style={{ backgroundColor: emptyTrackColor }}
                >
                  <div
                    className="h-full transition-all duration-300"
                    style={{
                      width: `${partialPct}%`,
                      backgroundColor: progressColor,
                      opacity: dimOpacity,
                    }}
                  />
                </div>
              )
            }

            return (
              <div
                key={i}
                data-segment-state={full ? 'filled' : 'empty'}
                className={cn('flex-1 rounded-[2px] transition-colors duration-300', segBarHeight)}
                style={{
                  backgroundColor: full ? progressColor : emptyTrackColor,
                  opacity: full ? dimOpacity : 1,
                }}
              />
            )
          })}
          {targetPercent !== null && (
            <div
              className="absolute -top-0.5 -bottom-0.5 w-[1.5px] bg-foreground opacity-55 rounded-full pointer-events-none"
              style={{ left: `${targetPercent}%` }}
              title={String(target)}
            />
          )}
        </div>
      </div>
    )
    if (showCard) {
      return <div className={cn(dashboardCardBase, 'flex flex-col items-stretch justify-center', barCardPadding, className)}>{segContent}</div>
    }
    return <div className={cn('w-full h-full flex flex-col items-stretch justify-center', barCardPadding, className)}>{segContent}</div>
  }

  // ============================================================================
  // Default variant - Sparkline-style card layout with gradient
  // ============================================================================

  const content = (
    <div className="flex flex-col w-full min-h-0 gap-2">
      {/* Header: label (left) + percentage (right) */}
      <div className="flex items-center justify-between gap-2">
        {title && (
          <span className={cn(indicatorFontWeight.title, 'text-muted-foreground truncate text-xs leading-none', sizeConfig.labelText)} title={title}>
            {title}
          </span>
        )}
        {showLoading ? (
          <Skeleton className={cn('h-3 w-7 shrink-0 rounded')} />
        ) : (
          <span className={cn(
            indicatorFontWeight.value,
            'tabular-nums text-xs leading-none shrink-0',
            textColor
          )}>
            {Math.round(percentage)}%
          </span>
        )}
      </div>

      {/* Progress bar with gradient fill */}
      <div className="flex items-center">
        {showLoading ? (
          <div className={cn('w-full rounded-full bg-muted-30 overflow-hidden', barHeight)}>
            <Skeleton className={cn('h-full w-full rounded-full', barHeight)} />
          </div>
        ) : (
          <div className={cn('w-full rounded-full bg-muted-30 overflow-visible relative', barHeight)}>
            <div
              className={cn(
                'h-full rounded-full transition-all duration-500 ease-out',
                percentage >= effectiveDangerThreshold && 'animate-pulse'
              )}
              style={{
                width: `${percentage}%`,
                backgroundColor: progressColor,
              }}
            />
            {targetPercent !== null && (
              <div
                className="absolute -top-0.5 -bottom-0.5 w-0.5 bg-foreground opacity-70 rounded-full"
                style={{ left: `${targetPercent}%` }}
                title={String(target)}
              />
            )}
          </div>
        )}
      </div>
    </div>
  )

  if (showCard) {
    return (
      <div className={cn(dashboardCardBase, 'flex flex-col items-stretch justify-center', barCardPadding, className)}>
        {content}
      </div>
    )
  }

  return <div className={cn('w-full h-full flex flex-col items-stretch justify-center', barCardPadding, className)}>{content}</div>
})
