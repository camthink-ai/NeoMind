/**
 * Section Header Component
 *
 * Visual divider / section heading widget for organizing dashboards
 * across 'bar', 'divider', and 'banner' styles.
 */

import { memo } from 'react'
import { cn } from '@/lib/utils'
import { IconDisplay } from '@/components/ui/icon-picker'
import { useDataSource } from '@/hooks/useDataSource'
import { latestValueSourceTransform } from '@/hooks/useDataSource/helpers'
import { indicatorFontWeight } from '@/design-system/tokens/indicator'
import { unwrapTelemetryValue, formatDisplayScalar } from '@/lib/safeValueFormat'
import type { DataSourceOrList } from '@/types/dashboard'

export type SectionHeaderVariant = 'bar' | 'divider' | 'banner'

export interface SectionHeaderProps {
  dataSource?: DataSourceOrList
  title?: string
  subtitle?: string
  variant?: SectionHeaderVariant
  icon?: string
  accentColor?: string
  badgeText?: string
  size?: 'sm' | 'md' | 'lg'
  className?: string
}

export const SectionHeader = memo(function SectionHeader({
  dataSource,
  title = 'Section',
  subtitle,
  variant = 'bar',
  icon,
  accentColor = 'var(--primary)',
  badgeText,
  size = 'md',
  className,
}: SectionHeaderProps) {
  const { data } = useDataSource<unknown>(dataSource, {
    sourceTransform: latestValueSourceTransform,
  })

  const liveBadge =
    badgeText ||
    (dataSource && data !== null && data !== undefined && data !== '-'
      ? (() => {
          const scalar = formatDisplayScalar(unwrapTelemetryValue(data))
          return scalar.text === '-' ? undefined : scalar.text
        })()
      : undefined)

  const titleClass =
    size === 'sm' ? 'text-sm' : size === 'lg' ? 'text-lg' : 'text-base'

  const iconEl = icon ? (
    <span className="shrink-0 inline-flex h-4 w-4 items-center justify-center" style={{ color: accentColor }}>
      <IconDisplay name={icon} className="w-4 h-4" />
    </span>
  ) : null

  const badgeEl = liveBadge ? (
    <span
      className="shrink-0 max-w-[40%] truncate rounded-full px-2 py-0.5 text-xs font-medium tabular-nums"
      style={{
        backgroundColor: `color-mix(in oklch, ${accentColor} 14%, transparent)`,
        color: accentColor,
      }}
      title={liveBadge}
    >
      {liveBadge}
    </span>
  ) : null

  if (variant === 'divider') {
    return (
      <div className={cn('h-full w-full flex items-center gap-3 px-2', className)}>
        <div className="flex items-center gap-2 min-w-0 max-w-[70%]">
          {iconEl}
          <div className="min-w-0">
            <div className={cn(indicatorFontWeight.title, 'truncate text-foreground', titleClass)}>
              {title}
            </div>
            {subtitle && (
              <div className="truncate text-xs text-muted-foreground">{subtitle}</div>
            )}
          </div>
        </div>
        <div className="flex-1 border-t border-border" />
        {badgeEl}
      </div>
    )
  }

  if (variant === 'banner') {
    return (
      <div
        className={cn(
          'h-full w-full rounded-xl border px-4 py-2 flex items-center justify-between gap-3',
          className
        )}
        style={{
          backgroundColor: `color-mix(in oklch, ${accentColor} 9%, transparent)`,
          borderColor: `color-mix(in oklch, ${accentColor} 28%, var(--border))`,
        }}
      >
        <div className="flex items-center gap-2.5 min-w-0">
          {iconEl}
          <div className="min-w-0">
            <div className={cn(indicatorFontWeight.title, 'truncate text-foreground', titleClass)}>
              {title}
            </div>
            {subtitle && (
              <div className="truncate text-xs text-muted-foreground">{subtitle}</div>
            )}
          </div>
        </div>
        {badgeEl}
      </div>
    )
  }

  // 'bar' (default)
  return (
    <div className={cn('h-full w-full flex items-center justify-between gap-3 px-2', className)}>
      <div className="flex items-center gap-2.5 min-w-0">
        <span
          className="h-5 w-1 shrink-0 rounded-full"
          style={{ backgroundColor: accentColor }}
        />
        {iconEl}
        <div className="min-w-0">
          <div className={cn(indicatorFontWeight.title, 'truncate text-foreground', titleClass)}>
            {title}
          </div>
          {subtitle && (
            <div className="truncate text-xs text-muted-foreground">{subtitle}</div>
          )}
        </div>
      </div>
      {badgeEl}
    </div>
  )
})
