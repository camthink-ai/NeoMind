/**
 * WidgetCardFrame
 *
 * Shared dashboard widget outer frame supporting unified cardStyle variants
 * ('default' | 'minimal' | 'accent'), optional header strip with icon, title,
 * subtitle, and headerRight slot (e.g. time-window pill / stale indicator).
 */

import type { CSSProperties, ReactNode } from 'react'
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
  style?: CSSProperties
  children: ReactNode
}

const FRAME_PADDING: Record<'sm' | 'md' | 'lg', string> = {
  sm: 'p-2.5',
  md: 'p-3',
  lg: 'p-4',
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
  style,
  children,
}: WidgetCardFrameProps) {
  const sizeConfig = dashboardComponentSize[size]
  const hasHeader = Boolean(title || subtitle || icon || headerRight)

  const frameClass =
    cardStyle === 'minimal'
      ? 'flex flex-col h-full w-full overflow-hidden rounded-lg bg-card'
      : cn(dashboardCardBase, 'flex flex-col h-full w-full')

  const mergedStyle: CSSProperties | undefined =
    cardStyle === 'accent' && accentColor
      ? {
          boxShadow: `inset 0 0 0 1px color-mix(in oklch, ${accentColor} 22%, transparent)`,
          ...style,
        }
      : style

  return (
    <div
      className={cn(frameClass, FRAME_PADDING[size] ?? sizeConfig.padding, className)}
      style={mergedStyle}
    >
      {hasHeader && (
        <div
          data-widget-header="true"
          className={cn(
            size === 'sm' ? 'mb-2' : 'mb-3',
            'flex items-center justify-between gap-2 shrink-0 min-w-0',
          )}
        >
          <div className="flex items-center gap-1.5 min-w-0">
            {icon && <div className="shrink-0 flex items-center">{icon}</div>}
            <div className="min-w-0">
              {title && (
                <div className={cn('truncate leading-tight text-[13px]', indicatorFontWeight.title)}>
                  {title}
                </div>
              )}
              {subtitle && (
                <div className="truncate text-[11px] text-muted-foreground mt-0.5 leading-tight">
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
