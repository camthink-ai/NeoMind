/**
 * KPI Group Card Component
 *
 * Displays 2 to 6 metrics in an aligned multi-column KPI grid inside a single card.
 * Supports single or multi-source bindings (device-metric, system, extension, transform, ai).
 */

import { useMemo, memo } from 'react'
import { useTranslation } from 'react-i18next'
import { Skeleton } from '@/components/ui/skeleton'
import { cn } from '@/lib/utils'
import { useDataSource } from '@/hooks/useDataSource'
import { latestValueSourceTransform } from '@/hooks/useDataSource/helpers'
import { indicatorColors, indicatorFontWeight } from '@/design-system/tokens/indicator'
import { getSeriesName as resolveSeriesName, getDeviceName, getPropertyDisplayName } from '@/lib/chartDisplay'
import type { DataSource, DataSourceOrList } from '@/types/dashboard'
import { normalizeDataSource } from '@/types/dashboard'
import { ErrorState, WidgetCardFrame, type WidgetCardStyle } from '../shared'

export interface KpiItemConfig {
  label?: string
  unit?: string
  decimals?: number
  warningThreshold?: number
  dangerThreshold?: number
}

export interface KpiGroupCardProps {
  dataSource?: DataSourceOrList
  title?: string
  items?: KpiItemConfig[]
  columns?: 'auto' | 2 | 3 | 4
  showTrend?: boolean
  cardStyle?: WidgetCardStyle
  size?: 'sm' | 'md' | 'lg'
  className?: string
}

interface KpiCellData {
  label: string
  valueText: string
  unit?: string
  colorClass?: string
  deltaText?: string
  deltaPositive?: boolean
}

const PREVIEW_ITEMS: KpiCellData[] = [
  { label: 'CPU', valueText: '34.2', unit: '%', colorClass: 'text-foreground' },
  { label: 'Memory', valueText: '61.8', unit: '%', colorClass: 'text-foreground' },
  { label: 'Latency', valueText: '18', unit: 'ms', colorClass: 'text-success' },
]

function extractLatestAndPrev(raw: unknown): { current: unknown; prev: number | null } {
  if (Array.isArray(raw) && raw.length > 0) {
    const last = raw[raw.length - 1]
    const prevRaw = raw.length >= 2 ? raw[raw.length - 2] : undefined
    const currVal =
      typeof last === 'object' && last !== null && 'value' in last
        ? (last as { value: unknown }).value
        : last
    const prevVal =
      typeof prevRaw === 'object' && prevRaw !== null && 'value' in prevRaw
        ? Number((prevRaw as { value: unknown }).value)
        : Number(prevRaw)
    return {
      current: currVal,
      prev: Number.isFinite(prevVal) ? prevVal : null,
    }
  }
  if (typeof raw === 'object' && raw !== null && 'value' in raw) {
    return { current: (raw as { value: unknown }).value, prev: null }
  }
  return { current: raw, prev: null }
}

function formatKpiNumber(val: unknown, decimals?: number): { text: string; num: number | null } {
  if (val === null || val === undefined || val === '-') return { text: '--', num: null }
  const num = typeof val === 'number' ? val : typeof val === 'string' && /^-?\d+(\.\d+)?$/.test(val.trim()) ? Number(val) : NaN
  if (!Number.isFinite(num)) return { text: String(val), num: null }
  const formatted =
    decimals !== undefined
      ? num.toFixed(decimals)
      : Number.isInteger(num)
        ? String(num)
        : num.toFixed(1)
  return { text: formatted, num }
}

export const KpiGroupCard = memo(function KpiGroupCard({
  dataSource,
  title,
  items = [],
  columns = 'auto',
  showTrend = true,
  cardStyle = 'default',
  size = 'md',
  className,
}: KpiGroupCardProps) {
  const { t } = useTranslation('dashboardComponents')

  const sources: DataSource[] = useMemo(() => {
    if (!dataSource) return []
    return normalizeDataSource(dataSource)
  }, [dataSource])

  const { data, loading, error } = useDataSource<unknown>(dataSource, {
    preserveMultiple: true,
    sourceTransform: latestValueSourceTransform,
  })

  const cells: KpiCellData[] = useMemo(() => {
    if (sources.length === 0) return PREVIEW_ITEMS

    const rawList = sources.length > 1 && Array.isArray(data) ? data : [data]
    return sources.slice(0, 6).map((ds, idx) => {
      const itemCfg = items[idx] ?? {}
      const label =
        itemCfg.label ||
        resolveSeriesName(ds, idx, {
          getDeviceName: (id) => getDeviceName(id, t),
          getPropertyDisplayName: (prop) => getPropertyDisplayName(prop, t),
          t,
        })
      const { current, prev } = extractLatestAndPrev(rawList[idx])
      const { text, num } = formatKpiNumber(current, itemCfg.decimals)

      let colorClass = 'text-foreground'
      if (num !== null) {
        if (itemCfg.dangerThreshold !== undefined && num >= itemCfg.dangerThreshold) {
          colorClass = 'text-error'
        } else if (itemCfg.warningThreshold !== undefined && num >= itemCfg.warningThreshold) {
          colorClass = 'text-warning'
        }
      }

      let deltaText: string | undefined
      let deltaPositive: boolean | undefined
      if (showTrend && num !== null && prev !== null && prev !== 0) {
        const pct = ((num - prev) / Math.abs(prev)) * 100
        if (Math.abs(pct) >= 0.1) {
          deltaPositive = pct > 0
          deltaText = `${pct > 0 ? '+' : ''}${pct.toFixed(1)}%`
        }
      }

      return {
        label,
        valueText: text,
        unit: itemCfg.unit,
        colorClass,
        deltaText,
        deltaPositive,
      }
    })
  }, [sources, data, items, showTrend, t])

  const colCount = useMemo(() => {
    if (columns !== 'auto') return Number(columns)
    const count = cells.length
    if (count <= 2) return 2
    if (count === 4) return 4
    return 3
  }, [columns, cells.length])

  const gridColsClass =
    colCount === 2 ? 'grid-cols-2' : colCount === 4 ? 'grid-cols-2 sm:grid-cols-4' : 'grid-cols-2 sm:grid-cols-3'

  if (loading && !data && sources.length > 0) {
    return (
      <WidgetCardFrame cardStyle={cardStyle} size={size} title={title} className={className}>
        <div className={cn('grid gap-2.5 flex-1 min-h-0', gridColsClass)}>
          {Array.from({ length: Math.min(sources.length || 3, 6) }).map((_, i) => (
            <Skeleton key={i} className="h-12 w-full rounded-lg" />
          ))}
        </div>
      </WidgetCardFrame>
    )
  }

  if (error && dataSource) {
    return <ErrorState size={size} className={className} />
  }

  return (
    <WidgetCardFrame
      cardStyle={cardStyle}
      size={size}
      title={title}
      accentColor={indicatorColors.primary.base}
      className={className}
    >
      <div className={cn('grid gap-2.5 flex-1 min-h-0 items-center', gridColsClass)}>
        {cells.map((cell, i) => (
          <div
            key={`${cell.label}-${i}`}
            className="flex flex-col justify-center rounded-lg border border-border px-3 py-2 min-w-0"
            style={{ backgroundColor: 'color-mix(in oklch, var(--muted) 30%, transparent)' }}
          >
            <span className="truncate text-[11px] font-medium text-muted-foreground">
              {cell.label}
            </span>
            <div className="mt-0.5 flex items-baseline gap-1 min-w-0">
              <span className={cn(indicatorFontWeight.value, 'tabular-nums text-lg leading-tight truncate', cell.colorClass)}>
                {cell.valueText}
              </span>
              {cell.unit && (
                <span className="text-[11px] text-muted-foreground shrink-0">{cell.unit}</span>
              )}
              {cell.deltaText && (
                <span
                  className={cn(
                    'ml-auto text-[10px] font-medium tabular-nums shrink-0',
                    cell.deltaPositive ? 'text-success' : 'text-error'
                  )}
                >
                  {cell.deltaText}
                </span>
              )}
            </div>
          </div>
        ))}
      </div>
    </WidgetCardFrame>
  )
})
