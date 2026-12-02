/**
 * KPI Group Card Component
 *
 * Displays multiple metrics in an aligned multi-column KPI grid inside a single card.
 * Automatically resolves human labels, canonical units, duration formatting, and
 * threshold highlights for built-in system metrics.
 */

import { useMemo, useRef, memo } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowUpRight, ArrowDownRight } from 'lucide-react'
import { Skeleton } from '@/components/ui/skeleton'
import { cn } from '@/lib/utils'
import { createStableKey } from '@/lib/stable-key'
import { useDataSource } from '@/hooks/useDataSource'
import { latestValueSourceTransform } from '@/hooks/useDataSource/helpers'
import { indicatorColors, indicatorFontWeight } from '@/design-system/tokens/indicator'
import { getSeriesName as resolveSeriesName, getDeviceName, getPropertyDisplayName } from '@/lib/chartDisplay'
import { formatSystemMetricValue, getSystemMetricMeta } from '@/lib/systemMetricMeta'
import { parseStrictNumber, unwrapTelemetryValue, formatDisplayScalar } from '@/lib/safeValueFormat'
import { getUnifiedField, type DataSource, type DataSourceOrList, normalizeDataSource } from '@/types/dashboard'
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

type KpiSeverity = 'normal' | 'warning' | 'error'

interface KpiCellData {
  label: string
  valueText: string
  unit?: string
  colorClass?: string
  severity: KpiSeverity
  deltaText?: string
  deltaPositive?: boolean
  isLongText?: boolean
  isEmpty?: boolean
}

const PREVIEW_ITEMS: KpiCellData[] = [
  {
    label: 'CPU',
    valueText: '34.2',
    unit: '%',
    colorClass: 'text-foreground',
    severity: 'normal',
    deltaText: '-2.1%',
    deltaPositive: false,
  },
  {
    label: 'Memory',
    valueText: '61.8',
    unit: '%',
    colorClass: 'text-foreground',
    severity: 'normal',
    deltaText: '+1.4%',
    deltaPositive: true,
  },
  {
    label: 'Latency',
    valueText: '18',
    unit: 'ms',
    colorClass: 'text-success',
    severity: 'normal',
    deltaText: '-3.2%',
    deltaPositive: false,
  },
]

const CELL_VALUE_SIZE: Record<'sm' | 'md' | 'lg', string> = {
  sm: 'text-base sm:text-lg leading-none',
  md: 'text-xl sm:text-2xl leading-none',
  lg: 'text-2xl sm:text-3xl font-bold leading-none',
}

function extractLatestAndPrev(raw: unknown): { current: unknown; prev: number | null } {
  if (Array.isArray(raw) && raw.length > 0) {
    const current = unwrapTelemetryValue(raw[raw.length - 1])
    const prevVal = raw.length >= 2 ? parseStrictNumber(unwrapTelemetryValue(raw[raw.length - 2])) : null
    return { current, prev: prevVal }
  }
  return { current: unwrapTelemetryValue(raw), prev: null }
}

function formatKpiScalar(
  val: unknown,
  decimals?: number,
): { text: string; num: number | null; isLongText: boolean; isEmpty: boolean } {
  const num = parseStrictNumber(val)
  if (num !== null) {
    const formatted =
      decimals !== undefined
        ? num.toFixed(decimals)
        : Number.isInteger(num)
          ? String(num)
          : num.toFixed(1)
    return { text: formatted, num, isLongText: formatted.length > 10, isEmpty: false }
  }
  const scalar = formatDisplayScalar(val)
  const isEmpty = scalar.text === '-'
  return {
    text: isEmpty ? '' : scalar.text,
    num: null,
    isLongText: scalar.isLongText,
    isEmpty,
  }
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
  const { t, i18n } = useTranslation('dashboardComponents')

  const sources: DataSource[] = useMemo(() => {
    if (!dataSource) return []
    return normalizeDataSource(dataSource)
  }, [dataSource])

  const sourcesKey = useMemo(() => createStableKey(sources), [sources])
  const lastValidRef = useRef<{ key: string; cells: Record<number, KpiCellData> }>({ key: '', cells: {} })

  const { data, loading, error } = useDataSource<unknown>(dataSource, {
    preserveMultiple: true,
    sourceTransform: latestValueSourceTransform,
  })

  const cells: KpiCellData[] = useMemo(() => {
    if (lastValidRef.current.key !== sourcesKey) {
      lastValidRef.current = { key: sourcesKey, cells: {} }
    }
    if (sources.length === 0) return PREVIEW_ITEMS

    const rawList = sources.length > 1 && Array.isArray(data) ? data : [data]
    return sources.map((ds, idx) => {
      const itemCfg = items[idx] ?? {}
      const label =
        itemCfg.label ||
        resolveSeriesName(ds, idx, {
          getDeviceName: (id) => getDeviceName(id, t),
          getPropertyDisplayName: (prop) => getPropertyDisplayName(prop, t),
          t,
          language: i18n.language,
        })
      const { current, prev } = extractLatestAndPrev(rawList[idx])
      const field = getUnifiedField(ds)
      const isSystem = ds.source === 'system' || ds.type === 'system'
      const sysMeta = isSystem ? getSystemMetricMeta(field) : undefined

      const sysFormatted = sysMeta ? formatSystemMetricValue(field, current, itemCfg.decimals) : null
      const formatted = sysFormatted
        ? {
            text: sysFormatted.text,
            num: sysFormatted.num,
            isLongText: sysFormatted.text.length > 10,
            isEmpty: sysFormatted.text === '--',
          }
        : formatKpiScalar(current, itemCfg.decimals)
      const text = formatted.isEmpty ? '' : formatted.text
      const num = formatted.num
      const effectiveUnit: string | undefined =
        itemCfg.unit ?? (sysFormatted ? sysFormatted.unit : undefined)

      const warnThresh = itemCfg.warningThreshold ?? sysMeta?.warningThreshold
      const dangerThresh = itemCfg.dangerThreshold ?? sysMeta?.dangerThreshold

      let colorClass = 'text-foreground'
      let severity: KpiSeverity = 'normal'
      if (num !== null) {
        if (dangerThresh !== undefined && num >= dangerThresh) {
          colorClass = 'text-error'
          severity = 'error'
        } else if (warnThresh !== undefined && num >= warnThresh) {
          colorClass = 'text-warning'
          severity = 'warning'
        }
      }

      let deltaText: string | undefined
      let deltaPositive: boolean | undefined
      if (showTrend && sysMeta?.kind !== 'duration' && num !== null && prev !== null && prev !== 0) {
        const pct = ((num - prev) / Math.abs(prev)) * 100
        if (Math.abs(pct) >= 0.1) {
          deltaPositive = pct > 0
          deltaText = `${pct > 0 ? '+' : ''}${pct.toFixed(1)}%`
        }
      }

      const nextCell: KpiCellData = {
        label,
        valueText: text,
        unit: effectiveUnit,
        colorClass,
        severity,
        deltaText,
        deltaPositive,
        isLongText: formatted.isLongText,
        isEmpty: formatted.isEmpty,
      }

      if (!nextCell.isEmpty) {
        lastValidRef.current.cells[idx] = nextCell
        return nextCell
      }

      const cachedCell = lastValidRef.current.cells[idx]
      if (cachedCell) {
        return { ...cachedCell, label }
      }

      return nextCell
    })
  }, [sources, sourcesKey, data, items, showTrend, t, i18n.language])

  const colCount = useMemo(() => {
    if (columns !== 'auto') return Number(columns)
    const count = cells.length
    if (count <= 2) return 2
    if (count === 3 || count === 5 || count === 6) return 3
    return 4
  }, [columns, cells.length])

  const gridColsClass =
    colCount === 2 ? 'grid-cols-2' : colCount === 4 ? 'grid-cols-2 sm:grid-cols-4' : 'grid-cols-2 sm:grid-cols-3'

  const hasAnyValue = cells.some((c) => !c.isEmpty)
  if (loading && !hasAnyValue && sources.length > 0) {
    return (
      <WidgetCardFrame cardStyle={cardStyle} size={size} title={title} className={className}>
        <div className={cn('grid gap-2.5 flex-1 min-h-0 auto-rows-fr', gridColsClass)}>
          {Array.from({ length: Math.min(sources.length || 3, 12) }).map((_, i) => (
            <Skeleton key={i} className="h-full min-h-[56px] w-full rounded-lg" />
          ))}
        </div>
      </WidgetCardFrame>
    )
  }

  if (error && dataSource) {
    return <ErrorState size={size} className={className} />
  }

  const valueScaleClass = CELL_VALUE_SIZE[size] ?? CELL_VALUE_SIZE.md

  return (
    <WidgetCardFrame
      cardStyle={cardStyle}
      size={size}
      title={title}
      accentColor={indicatorColors.primary.base}
      className={className}
    >
      <div className={cn('grid gap-2.5 flex-1 min-h-0 auto-rows-fr overflow-y-auto', gridColsClass)}>
        {cells.map((cell, i) => {
          const severityColor =
            cell.severity === 'error'
              ? indicatorColors.error.base
              : cell.severity === 'warning'
                ? indicatorColors.warning.base
                : undefined

          const cellClass =
            cardStyle === 'minimal'
              ? 'flex flex-col justify-between pl-3 pr-2 py-1.5 border-l-2 border-border min-w-0'
              : 'flex flex-col justify-between rounded-lg px-3 py-2.5 min-w-0 transition-colors'

          const cellStyle =
            cardStyle === 'minimal'
              ? severityColor
                ? { borderLeftColor: severityColor }
                : undefined
              : cardStyle === 'accent'
                ? (() => {
                    const tint = severityColor ?? indicatorColors.primary.base
                    return {
                      backgroundColor: `color-mix(in oklch, ${tint} 7%, transparent)`,
                      boxShadow: `inset 0 0 0 1px color-mix(in oklch, ${tint} 18%, transparent)`,
                    }
                  })()
                : {
                    backgroundColor: severityColor
                      ? `color-mix(in oklch, ${severityColor} ${cell.severity === 'error' ? '8%' : '9%'}, transparent)`
                      : 'color-mix(in oklch, var(--muted) 42%, transparent)',
                  }

          return (
            <div
              key={`${cell.label}-${i}`}
              data-kpi-cell-style={cardStyle}
              className={cellClass}
              style={cellStyle}
            >
              <div className="flex items-center justify-between gap-1.5 min-w-0">
                <div className="flex items-center gap-1.5 min-w-0">
                  {severityColor && (
                    <span
                      data-kpi-severity={cell.severity}
                      className="w-1.5 h-1.5 rounded-full shrink-0"
                      style={{ backgroundColor: severityColor }}
                      aria-hidden="true"
                    />
                  )}
                  <span
                    className="truncate text-[11px] font-medium text-muted-foreground leading-tight"
                    title={cell.label}
                  >
                    {cell.label}
                  </span>
                </div>

                {cell.deltaText && (
                  <span
                    data-kpi-delta="true"
                    className={cn(
                      'inline-flex items-center gap-0.5 px-1.5 py-0.5 rounded-full text-[10px] font-semibold tabular-nums shrink-0 leading-none',
                      cell.deltaPositive ? 'bg-success-light text-success' : 'bg-error-light text-error',
                    )}
                  >
                    {cell.deltaPositive ? (
                      <ArrowUpRight className="w-2.5 h-2.5" />
                    ) : (
                      <ArrowDownRight className="w-2.5 h-2.5" />
                    )}
                    {cell.deltaText}
                  </span>
                )}
              </div>

              <div className="mt-2 flex items-baseline gap-1 min-w-0">
                {cell.isEmpty ? (
                  <span
                    data-metric-placeholder="true"
                    aria-label={t('defaultStates.noData')}
                    className="inline-block h-5 w-12 rounded-md bg-muted-50 shrink-0"
                  />
                ) : (
                  <span
                    className={cn(
                      cell.isLongText
                        ? 'text-xs sm:text-sm font-medium leading-tight truncate'
                        : cn(indicatorFontWeight.value, 'tabular-nums tracking-tight truncate', valueScaleClass),
                      cell.colorClass,
                    )}
                    title={cell.valueText}
                  >
                    {cell.valueText}
                  </span>
                )}
                {cell.unit && (
                  <span className="text-xs font-medium text-muted-foreground shrink-0 leading-none">
                    {cell.unit}
                  </span>
                )}
              </div>
            </div>
          )
        })}
      </div>
    </WidgetCardFrame>
  )
})
