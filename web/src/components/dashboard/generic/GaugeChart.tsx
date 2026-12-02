/**
 * Gauge Chart Component
 *
 * Pure SVG responsive gauge supporting 'arc' (240°), 'semi' (180°), and 'ring' (360°) styles
 * with clean card surface, strict numeric parsing, threshold coloring, and optional needle.
 */

import { useMemo, memo } from 'react'
import { Skeleton } from '@/components/ui/skeleton'
import { cn } from '@/lib/utils'
import { useDataSource } from '@/hooks/useDataSource'
import { latestValueSourceTransform } from '@/hooks/useDataSource/helpers'
import { indicatorColors, indicatorFontWeight } from '@/design-system/tokens/indicator'
import { parseStrictNumber, unwrapTelemetryValue } from '@/lib/safeValueFormat'
import type { DataSourceOrList } from '@/types/dashboard'
import { ErrorState, WidgetCardFrame, type WidgetCardStyle } from '../shared'

export type GaugeVariant = 'arc' | 'semi' | 'ring'

export interface GaugeChartProps {
  dataSource?: DataSourceOrList
  value?: number
  min?: number
  max?: number
  unit?: string
  decimals?: number
  title?: string
  variant?: GaugeVariant
  showNeedle?: boolean
  warningThreshold?: number
  dangerThreshold?: number
  color?: string
  cardStyle?: WidgetCardStyle
  size?: 'sm' | 'md' | 'lg'
  className?: string
}

function extractNumeric(raw: unknown): number | null {
  const unwrapped = unwrapTelemetryValue(raw)
  return parseStrictNumber(unwrapped)
}

function polarToCartesian(cx: number, cy: number, r: number, angleDeg: number) {
  const rad = (angleDeg * Math.PI) / 180
  return {
    x: cx + r * Math.cos(rad),
    y: cy + r * Math.sin(rad),
  }
}

function describeArc(cx: number, cy: number, r: number, startAngle: number, endAngle: number): string {
  const start = polarToCartesian(cx, cy, r, endAngle)
  const end = polarToCartesian(cx, cy, r, startAngle)
  const sweep = endAngle - startAngle
  const largeArc = sweep <= 180 ? '0' : '1'
  return `M ${start.x.toFixed(2)} ${start.y.toFixed(2)} A ${r} ${r} 0 ${largeArc} 0 ${end.x.toFixed(2)} ${end.y.toFixed(2)}`
}

export const GaugeChart = memo(function GaugeChart({
  dataSource,
  value: propValue,
  min = 0,
  max = 100,
  unit = '',
  decimals,
  title,
  variant = 'arc',
  showNeedle = false,
  warningThreshold,
  dangerThreshold,
  color,
  cardStyle = 'default',
  size = 'md',
  className,
}: GaugeChartProps) {
  const { data, loading, error } = useDataSource<unknown>(dataSource, {
    fallback: propValue ?? 64,
    sourceTransform: latestValueSourceTransform,
  })

  const rawNumeric = useMemo(() => {
    if (dataSource) return extractNumeric(data)
    return propValue !== undefined ? propValue : extractNumeric(data) ?? 64
  }, [dataSource, data, propValue])

  const numericValue = rawNumeric ?? 0
  const span = max - min
  const ratio = rawNumeric !== null && span > 0 ? Math.max(0, Math.min(1, (numericValue - min) / span)) : 0
  const pct = ratio * 100

  const activeColor = useMemo(() => {
    if (color) return color
    if (rawNumeric === null && dataSource) return indicatorColors.neutral.base
    if (warningThreshold !== undefined || dangerThreshold !== undefined) {
      if (dangerThreshold !== undefined && numericValue >= dangerThreshold) return indicatorColors.error.base
      if (warningThreshold !== undefined && numericValue >= warningThreshold) return indicatorColors.warning.base
      return indicatorColors.success.base
    }
    if (pct >= 90) return indicatorColors.error.base
    if (pct >= 70) return indicatorColors.warning.base
    return indicatorColors.success.base
  }, [color, rawNumeric, dataSource, warningThreshold, dangerThreshold, numericValue, pct])

  const isEmptyMetric = rawNumeric === null && Boolean(dataSource)

  const formattedValue = useMemo(() => {
    if (isEmptyMetric) return ''
    if (decimals !== undefined) return numericValue.toFixed(decimals)
    return Number.isInteger(numericValue) ? String(numericValue) : numericValue.toFixed(1)
  }, [isEmptyMetric, decimals, numericValue])

  const hasData = rawNumeric !== null || !dataSource
  if (loading && !hasData) {
    return (
      <WidgetCardFrame cardStyle={cardStyle} size={size} title={title} className={className}>
        <div className="flex-1 flex items-center justify-center">
          <Skeleton className="h-24 w-24 rounded-full" />
        </div>
      </WidgetCardFrame>
    )
  }

  if (error && dataSource) {
    return <ErrorState size={size} className={className} />
  }

  const labelLen = formattedValue.length + (unit?.length ?? 0)
  const valueTextSize =
    labelLen > 6
      ? 'text-base sm:text-lg'
      : size === 'sm'
        ? 'text-lg'
        : size === 'lg'
          ? 'text-2xl'
          : 'text-xl sm:text-2xl'

  const renderSvg = () => {
    if (variant === 'ring') {
      const cx = 80
      const cy = 80
      const r = 56
      const strokeWidth = 10
      const circumference = 2 * Math.PI * r
      const offset = circumference * (1 - ratio)
      return (
        <svg viewBox="0 0 160 160" className="w-full h-full max-h-44">
          <circle
            cx={cx}
            cy={cy}
            r={r}
            fill="none"
            stroke="color-mix(in oklch, var(--muted) 70%, transparent)"
            strokeWidth={strokeWidth}
          />
          <circle
            cx={cx}
            cy={cy}
            r={r}
            fill="none"
            stroke={activeColor}
            strokeWidth={strokeWidth}
            strokeDasharray={circumference}
            strokeDashoffset={offset}
            strokeLinecap="round"
            transform={`rotate(-90 ${cx} ${cy})`}
            className="transition-all duration-500 ease-out"
          />
          {isEmptyMetric ? (
            <rect
              data-metric-placeholder="true"
              x={cx - 18}
              y={cy - 5}
              width={36}
              height={10}
              rx={5}
              fill="currentColor"
              className="text-muted-foreground"
              opacity={0.2}
            />
          ) : (
            <text
              x={cx}
              y={cy + 5}
              textAnchor="middle"
              fill="currentColor"
              className={cn(indicatorFontWeight.value, 'tabular-nums fill-foreground', valueTextSize)}
            >
              {formattedValue}
              {unit && (
                <tspan className="text-xs fill-muted-foreground font-normal" dx="2">
                  {unit}
                </tspan>
              )}
            </text>
          )}
        </svg>
      )
    }

    const isSemi = variant === 'semi'
    const startAngle = isSemi ? 180 : 150
    const endAngle = isSemi ? 360 : 390
    const cx = 100
    const cy = isSemi ? (showNeedle ? 78 : 84) : 76
    const r = isSemi ? 64 : 60
    const strokeWidth = 10
    const activeAngle = startAngle + (endAngle - startAngle) * ratio
    const trackPath = describeArc(cx, cy, r, startAngle, endAngle)
    const valuePath = ratio > 0.002 ? describeArc(cx, cy, r, startAngle, activeAngle) : ''
    const needleTip = polarToCartesian(cx, cy, r - 14, activeAngle)
    const labelY = isSemi ? cy + 24 : cy + 56

    return (
      <svg
        viewBox={isSemi ? '0 0 200 120' : '0 0 200 148'}
        className="w-full h-full max-h-44"
      >
        <path
          d={trackPath}
          fill="none"
          stroke="color-mix(in oklch, var(--muted) 75%, transparent)"
          strokeWidth={strokeWidth}
          strokeLinecap="round"
        />
        {valuePath && (
          <path
            d={valuePath}
            fill="none"
            stroke={activeColor}
            strokeWidth={strokeWidth}
            strokeLinecap="round"
            className="transition-all duration-500 ease-out"
          />
        )}
        {showNeedle && (
          <g>
            <line
              x1={cx}
              y1={cy}
              x2={needleTip.x}
              y2={needleTip.y}
              stroke="var(--foreground)"
              strokeWidth={2}
              strokeLinecap="round"
            />
            <circle cx={cx} cy={cy} r={4} fill={activeColor} stroke="var(--background)" strokeWidth={1.5} />
          </g>
        )}
        {(() => {
          const textY = isSemi ? (showNeedle ? cy + 32 : cy - 6) : cy + (showNeedle ? 30 : 6)
          if (isEmptyMetric) {
            return (
              <rect
                data-metric-placeholder="true"
                x={cx - 18}
                y={textY - 9}
                width={36}
                height={10}
                rx={5}
                fill="currentColor"
                className="text-muted-foreground"
                opacity={0.2}
              />
            )
          }
          return (
            <text
              x={cx}
              y={textY}
              textAnchor="middle"
              className={cn(indicatorFontWeight.value, 'tabular-nums fill-foreground', valueTextSize)}
            >
              {formattedValue}
              {unit && (
                <tspan className="text-xs fill-muted-foreground font-normal" dx="2">
                  {unit}
                </tspan>
              )}
            </text>
          )
        })()}
        <text
          x={polarToCartesian(cx, cy, r, startAngle).x}
          y={labelY}
          textAnchor="middle"
          className="text-[10px] fill-muted-foreground tabular-nums"
        >
          {min}
        </text>
        <text
          x={polarToCartesian(cx, cy, r, endAngle).x}
          y={labelY}
          textAnchor="middle"
          className="text-[10px] fill-muted-foreground tabular-nums"
        >
          {max}
        </text>
      </svg>
    )
  }

  return (
    <WidgetCardFrame
      cardStyle={cardStyle}
      size={size}
      title={title}
      accentColor={activeColor}
      className={className}
    >
      <div className="flex-1 min-h-0 flex items-center justify-center">
        {renderSvg()}
      </div>
    </WidgetCardFrame>
  )
})
