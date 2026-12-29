/**
 * Clock Banner Component
 *
 * Compact single-row live clock, date, title, and system fleet health strip.
 * Engineered to fit comfortably inside `h=1` (60px) dashboard banner rows
 * without vertical overflow or clipping.
 */

import { useState, useEffect, memo } from 'react'
import { useTranslation } from 'react-i18next'
import { Clock as ClockIcon, Cpu, Bell } from 'lucide-react'
import { cn } from '@/lib/utils'
import { useStore } from '@/store'
import { isUnreadAlert } from '@/store/selectors/alertSelectors'
import { dashboardCardBase } from '@/design-system/tokens/size'
import type { WidgetCardStyle } from '../shared'

export type ClockBannerVariant = 'default' | 'centered' | 'split' | 'minimal'

export interface ClockBannerProps {
  title?: string
  subtitle?: string
  hourFormat?: '24h' | '12h'
  showSeconds?: boolean
  showDate?: boolean
  showSystemSummary?: boolean
  variant?: ClockBannerVariant
  cardStyle?: WidgetCardStyle
  size?: 'sm' | 'md' | 'lg'
  className?: string
}

export const ClockBanner = memo(function ClockBanner({
  title,
  subtitle,
  hourFormat = '24h',
  showSeconds = true,
  showDate = true,
  showSystemSummary = true,
  variant = 'default',
  cardStyle = 'default',
  size = 'md',
  className,
}: ClockBannerProps) {
  const { t, i18n } = useTranslation('dashboardComponents')
  const [now, setNow] = useState(() => new Date())

  useEffect(() => {
    const intervalMs = showSeconds ? 1000 : 15_000
    const id = window.setInterval(() => setNow(new Date()), intervalMs)
    return () => window.clearInterval(id)
  }, [showSeconds])

  const devices = useStore((s) => s.devices)
  const alerts = useStore((s) => s.alerts)

  const onlineDevices = devices.filter((d) => d.online).length
  const totalDevices = devices.length
  const activeAlerts = alerts.filter(isUnreadAlert).length

  const timeString = now.toLocaleTimeString(i18n.language || undefined, {
    hour12: hourFormat === '12h',
    hour: '2-digit',
    minute: '2-digit',
    ...(showSeconds ? { second: '2-digit' } : {}),
  })

  const dateString = showDate
    ? now.toLocaleDateString(i18n.language || undefined, {
        year: 'numeric',
        month: 'short',
        day: 'numeric',
        weekday: 'short',
      })
    : null

  const timeTextClass =
    size === 'sm' ? 'text-base sm:text-lg' : size === 'lg' ? 'text-xl sm:text-2xl' : 'text-lg sm:text-xl'
  const heroTimeTextClass =
    size === 'sm' ? 'text-xl sm:text-2xl' : size === 'lg' ? 'text-3xl sm:text-4xl' : 'text-2xl sm:text-3xl'

  const frameClass =
    cardStyle === 'minimal' || variant === 'minimal'
      ? 'flex h-full w-full rounded-lg bg-card px-3.5 py-1.5 overflow-hidden'
      : cn(
          dashboardCardBase,
          'px-3.5 py-1.5',
        )

  const accentStyle =
    cardStyle === 'accent'
      ? { boxShadow: 'inset 0 0 0 1px color-mix(in oklch, var(--primary) 22%, transparent)' }
      : undefined

  const renderSummaryPills = (compact = false) => {
    if (!showSystemSummary || (totalDevices === 0 && activeAlerts === 0)) return null
    return (
      <div className={cn('flex items-center gap-1.5 shrink-0', compact && 'justify-center')}>
        {totalDevices > 0 && (
          <div
            className="inline-flex items-center gap-1 rounded-full border border-border h-6 px-2.5 text-[11px] font-medium tabular-nums whitespace-nowrap"
            style={{ backgroundColor: 'color-mix(in oklch, var(--muted) 40%, transparent)' }}
          >
            <Cpu className="h-3 w-3 text-success shrink-0" />
            <span>
              {onlineDevices}/{totalDevices} {t('visualDashboard.onlineDevices')}
            </span>
          </div>
        )}
        {activeAlerts > 0 && (
          <div
            className="inline-flex items-center gap-1 rounded-full border border-border h-6 px-2.5 text-[11px] font-medium tabular-nums text-warning whitespace-nowrap"
            style={{ backgroundColor: 'color-mix(in oklch, var(--warning) 12%, transparent)' }}
          >
            <Bell className="h-3 w-3 shrink-0" />
            <span>
              {activeAlerts} {t('visualDashboard.activeAlerts')}
            </span>
          </div>
        )}
      </div>
    )
  }

  // Variant 1: Centered Hero — large centered clock + context + summary pills
  if (variant === 'centered') {
    return (
      <div
        data-clock-variant="centered"
        className={cn(frameClass, 'flex-col items-center justify-center text-center gap-1.5 px-4 py-3', className)}
        style={accentStyle}
      >
        <div className="flex items-center justify-center gap-2 min-w-0 max-w-full">
          <span
            className={cn(
              'font-bold tracking-tight tabular-nums text-foreground leading-none whitespace-nowrap',
              heroTimeTextClass,
            )}
          >
            {timeString}
          </span>
        </div>

        {(dateString || title || subtitle) && (
          <div className="flex flex-wrap items-center justify-center gap-x-2 gap-y-0.5 text-xs text-muted-foreground max-w-full min-w-0">
            {dateString && <span className="font-medium whitespace-nowrap">{dateString}</span>}
            {dateString && (title || subtitle) && <span aria-hidden="true">·</span>}
            {title && <span className="font-medium text-foreground truncate max-w-[180px]">{title}</span>}
            {title && subtitle && <span aria-hidden="true">·</span>}
            {subtitle && <span className="truncate max-w-[200px]">{subtitle}</span>}
          </div>
        )}

        {renderSummaryPills(true)}
      </div>
    )
  }

  // Variant 2: Split Header — title & fleet context left, bold digital clock & date right
  if (variant === 'split') {
    return (
      <div
        data-clock-variant="split"
        className={cn(frameClass, 'flex-row items-center justify-between gap-3', className)}
        style={accentStyle}
      >
        <div className="flex items-center gap-2.5 min-w-0 flex-1">
          <div
            className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-primary"
            style={{ backgroundColor: 'color-mix(in oklch, var(--primary) 12%, transparent)' }}
          >
            <ClockIcon className="h-3.5 w-3.5" />
          </div>

          <div className="min-w-0 flex flex-col justify-center">
            {(title || subtitle) ? (
              <div className="flex items-center gap-1.5 min-w-0">
                {title && <span className="text-xs sm:text-sm font-semibold text-foreground truncate">{title}</span>}
                {title && subtitle && <span className="text-xs text-muted-foreground hidden sm:inline" aria-hidden="true">·</span>}
                {subtitle && <span className="text-xs text-muted-foreground truncate hidden sm:inline">{subtitle}</span>}
              </div>
            ) : null}
            {showSystemSummary && (totalDevices > 0 || activeAlerts > 0) && (
              <div className="hidden sm:flex items-center gap-2 text-[11px] text-muted-foreground tabular-nums">
                {totalDevices > 0 && (
                  <span className="inline-flex items-center gap-1 whitespace-nowrap">
                    <span className="w-1.5 h-1.5 rounded-full bg-success shrink-0" aria-hidden="true" />
                    {onlineDevices}/{totalDevices} {t('visualDashboard.onlineDevices')}
                  </span>
                )}
                {activeAlerts > 0 && (
                  <span className="inline-flex items-center gap-1 text-warning whitespace-nowrap">
                    <span className="w-1.5 h-1.5 rounded-full bg-warning shrink-0" aria-hidden="true" />
                    {activeAlerts} {t('visualDashboard.activeAlerts')}
                  </span>
                )}
              </div>
            )}
          </div>
        </div>

        <div className="flex items-baseline sm:items-end sm:flex-col justify-end gap-2 sm:gap-0.5 shrink-0 text-right">
          <span
            className={cn(
              'font-semibold tracking-tight tabular-nums text-foreground leading-none whitespace-nowrap',
              timeTextClass,
            )}
          >
            {timeString}
          </span>
          {dateString && (
            <span className="text-[11px] font-medium text-muted-foreground whitespace-nowrap leading-none">
              {dateString}
            </span>
          )}
        </div>
      </div>
    )
  }

  // Variant 3: Minimal Pure Digital — typographic clock without pill boxes or icon tile
  if (variant === 'minimal') {
    return (
      <div
        data-clock-variant="minimal"
        className={cn(frameClass, 'flex-row items-center justify-between gap-3', className)}
        style={accentStyle}
      >
        <div className="flex items-baseline gap-2.5 min-w-0 flex-1">
          <span
            className={cn(
              'font-semibold tracking-tight tabular-nums text-foreground leading-none whitespace-nowrap',
              timeTextClass,
            )}
          >
            {timeString}
          </span>
          {dateString && (
            <span className="text-xs text-muted-foreground whitespace-nowrap hidden sm:inline truncate">
              {dateString}
            </span>
          )}
          {(title || subtitle) && (
            <div className="hidden md:flex items-center gap-1.5 min-w-0 truncate text-xs text-muted-foreground">
              <span aria-hidden="true">·</span>
              {title && <span className="font-medium text-foreground truncate">{title}</span>}
              {title && subtitle && <span aria-hidden="true">·</span>}
              {subtitle && <span className="truncate">{subtitle}</span>}
            </div>
          )}
        </div>

        {showSystemSummary && (totalDevices > 0 || activeAlerts > 0) && (
          <div className="flex items-center gap-2.5 text-[11px] font-medium text-muted-foreground tabular-nums shrink-0 whitespace-nowrap">
            {totalDevices > 0 && (
              <span className="inline-flex items-center gap-1">
                <span className="w-1.5 h-1.5 rounded-full bg-success shrink-0" aria-hidden="true" />
                {onlineDevices}/{totalDevices} {t('visualDashboard.onlineDevices')}
              </span>
            )}
            {activeAlerts > 0 && (
              <span className="inline-flex items-center gap-1 text-warning">
                <span className="w-1.5 h-1.5 rounded-full bg-warning shrink-0" aria-hidden="true" />
                {activeAlerts} {t('visualDashboard.activeAlerts')}
              </span>
            )}
          </div>
        )}
      </div>
    )
  }

  // Default variant: Status Strip
  return (
    <div
      data-clock-variant="default"
      className={cn(frameClass, 'flex-row items-center justify-between gap-3', className)}
      style={accentStyle}
    >
      <div className="flex items-center gap-2.5 min-w-0 flex-1">
        <div
          className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-primary"
          style={{ backgroundColor: 'color-mix(in oklch, var(--primary) 12%, transparent)' }}
        >
          <ClockIcon className="h-3.5 w-3.5" />
        </div>

        <span
          className={cn(
            'font-semibold tracking-tight tabular-nums text-foreground leading-none whitespace-nowrap',
            timeTextClass,
          )}
        >
          {timeString}
        </span>

        {dateString && (
          <>
            <span className="h-3.5 w-px bg-border shrink-0 hidden sm:inline-block" aria-hidden="true" />
            <span className="text-xs font-medium text-muted-foreground whitespace-nowrap hidden sm:inline truncate">
              {dateString}
            </span>
          </>
        )}

        {(title || subtitle) && (
          <>
            <span className="h-3.5 w-px bg-border shrink-0 hidden md:inline-block" aria-hidden="true" />
            <div className="hidden md:flex items-center gap-1.5 min-w-0 truncate text-xs text-muted-foreground">
              {title && <span className="font-medium text-foreground truncate">{title}</span>}
              {title && subtitle && <span aria-hidden="true">·</span>}
              {subtitle && <span className="truncate">{subtitle}</span>}
            </div>
          </>
        )}
      </div>

      {renderSummaryPills(false)}
    </div>
  )
})
