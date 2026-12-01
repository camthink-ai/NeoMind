/**
 * WidgetCardFrame
 *
 * Shared dashboard widget outer frame supporting unified cardStyle variants
 * ('default' | 'minimal' | 'accent'), optional header strip with icon, title,
 * subtitle, and headerRight slot (e.g. time-window pill / stale indicator).
 */

import type { ReactNode } from 'react'
import { cn } from '@/lib/utils'
import { dashboardCardBase, dashboardComponentSize } from '@/design-system/tokens/size'
import { indicatorFontWeight } from '@/design-system/tokens/indicator'

export type WidgetCardStyle = 'default' | 'minimal' | 'accent'

export interface WidgetCardFrameProps {
  cardStyle?: WidgetCardStyle
  size?: 'sm' | 'md' | 'lg'
  title?: ReactNode
  subtitle?: ReactNode
  icon?: ReactNode
  accentColor?: string
  headerRight?: ReactNode
  className?: string
  children: ReactNode
}

export function WidgetCardFrame({
  cardStyle = 'default',
  size = 'md',
  title,
  subtitle,
  icon,
  accentColor,
  headerRight,
  className,
  children,
}: WidgetCardFrameProps) {
  const sizeConfig = dashboardComponentSize[size]
  const hasHeader = Boolean(title || subtitle || icon || headerRight)

  const frameClass =
    cardStyle === 'minimal'
      ? 'flex flex-col h-full w-full rounded-xl bg-transparent'
      : cn(dashboardCardBase, 'flex flex-col h-full w-full')

  const accentStyle =
    cardStyle === 'accent'
      ? {
          borderTopWidth: '2px',
          borderTopStyle: 'solid' as const,
          borderTopColor: accentColor || 'var(--primary)',
        }
      : undefined

  return (
    <div className={cn(frameClass, sizeConfig.padding, className)} style={accentStyle}>
      {hasHeader && (
        <div className="mb-2.5 flex items-start justify-between gap-2 shrink-0 min-w-0">
          <div className="flex items-center gap-2 min-w-0">
            {icon && <div className="shrink-0 flex items-center">{icon}</div>}
            <div className="min-w-0">
              {title && (
                <div className={cn('truncate', indicatorFontWeight.title, sizeConfig.titleText)}>
                  {title}
                </div>
              )}
              {subtitle && (
                <div className="truncate text-[11px] text-muted-foreground mt-0.5">
                  {subtitle}
                </div>
              )}
            </div>
          </div>
          {headerRight && (
            <div className="shrink-0 flex items-center gap-1.5">{headerRight}</div>
          )}
        </div>
      )}
      {children}
    </div>
  )
}
