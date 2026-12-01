/**
 * Clock Banner Component
 *
 * Live clock and date banner with optional system & device fleet summary pills.
 * Lightweight SVG/DOM rendering designed for both desktop walls and static/e-ink snapshots.
 */

import { useState, useEffect, memo } from 'react'
import { useTranslation } from 'react-i18next'
import { Clock as ClockIcon, Cpu, Bell } from 'lucide-react'
import { cn } from '@/lib/utils'
import { useStore } from '@/store'
import { WidgetCardFrame, type WidgetCardStyle } from '../shared'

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
    size === 'sm' ? 'text-xl' : size === 'lg' ? 'text-3xl' : 'text-2xl'

  return (
    <WidgetCardFrame cardStyle={cardStyle} size={size} className={className}>
      <div className="flex flex-wrap items-center justify-between gap-3 h-full min-h-0">
        <div className="flex items-center gap-3 min-w-0">
          <div
            className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg text-primary"
            style={{ backgroundColor: 'color-mix(in oklch, var(--primary) 12%, transparent)' }}
          >
            <ClockIcon className="h-4 w-4" />
          </div>
          <div className="min-w-0">
            <div className="flex items-baseline gap-2.5 flex-wrap">
              <span className={cn('font-semibold tracking-tight tabular-nums text-foreground', timeTextClass)}>
                {timeString}
              </span>
              {dateString && (
                <span className="text-xs font-medium text-muted-foreground whitespace-nowrap">
                  {dateString}
                </span>
              )}
            </div>
            {(title || subtitle) && (
              <div className="flex items-center gap-1.5 truncate text-xs text-muted-foreground mt-0.5">
                {title && <span className="font-medium text-foreground truncate">{title}</span>}
                {title && subtitle && <span aria-hidden="true">·</span>}
                {subtitle && <span className="truncate">{subtitle}</span>}
              </div>
            )}
          </div>
        </div>

        {showSystemSummary && (totalDevices > 0 || activeAlerts > 0) && (
          <div className="flex items-center gap-2 shrink-0">
            {totalDevices > 0 && (
              <div
                className="inline-flex items-center gap-1.5 rounded-full border border-border px-2.5 py-1 text-xs font-medium tabular-nums"
                style={{ backgroundColor: 'color-mix(in oklch, var(--muted) 40%, transparent)' }}
              >
                <Cpu className="h-3.5 w-3.5 text-success" />
                <span>
                  {onlineDevices}/{totalDevices} {t('visualDashboard.onlineDevices')}
                </span>
              </div>
            )}
            {activeAlerts > 0 && (
              <div
                className="inline-flex items-center gap-1.5 rounded-full border border-border px-2.5 py-1 text-xs font-medium tabular-nums text-warning"
                style={{ backgroundColor: 'color-mix(in oklch, var(--warning) 12%, transparent)' }}
              >
                <Bell className="h-3.5 w-3.5" />
                <span>
                  {activeAlerts} {t('visualDashboard.activeAlerts')}
                </span>
              </div>
            )}
          </div>
        )}
      </div>
    </WidgetCardFrame>
  )
})
