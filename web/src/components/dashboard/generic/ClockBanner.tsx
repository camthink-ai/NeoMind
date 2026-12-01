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
import { dashboardCardBase } from '@/design-system/tokens/size'
import type { WidgetCardStyle } from '../shared'

export interface ClockBannerProps {
  title?: string
  subtitle?: string
  hourFormat?: '24h' | '12h'
  showSeconds?: boolean
  showDate?: boolean
  showSystemSummary?: boolean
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
  const activeAlerts = alerts.filter((a) => !a.acknowledged).length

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

  const frameClass =
    cardStyle === 'minimal'
      ? 'flex items-center justify-between gap-3 h-full w-full rounded-xl bg-transparent px-2 py-1 overflow-hidden'
      : cn(
          dashboardCardBase,
          'flex-row items-center justify-between gap-3 px-3.5 py-1.5',
        )

  const accentStyle =
    cardStyle === 'accent'
      ? {
          borderTopWidth: '2px',
          borderTopStyle: 'solid' as const,
          borderTopColor: 'var(--primary)',
        }
      : undefined

  return (
    <div className={cn(frameClass, className)} style={accentStyle}>
      <div className="flex items-center gap-2.5 min-w-0 flex-1">
        <div
          className="relative flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-primary"
          style={{ backgroundColor: 'color-mix(in oklch, var(--primary) 12%, transparent)' }}
        >
          <ClockIcon className="h-3.5 w-3.5" />
          <span
            aria-hidden="true"
            className="absolute -right-0.5 -top-0.5 h-2 w-2 rounded-full bg-success ring-2 ring-card"
          />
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

      {showSystemSummary && (totalDevices > 0 || activeAlerts > 0) && (
        <div className="flex items-center gap-1.5 shrink-0">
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
      )}
    </div>
  )
})
