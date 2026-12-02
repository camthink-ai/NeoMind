/**
 * KPI Group Card Component
 *
 * Displays multiple metrics in an aligned multi-column KPI grid inside a single card.
 * Automatically resolves human labels, canonical units, duration formatting, and
 * threshold highlights for built-in system metrics.
 */

import { useEffect, useMemo, useRef, useState, memo } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowUpRight, ArrowDownRight } from 'lucide-react'
import { Skeleton } from '@/components/ui/skeleton'
import { cn, getIconForEntity } from '@/lib/utils'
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

export type KpiGroupVariant = 'default' | 'divided' | 'list' | 'icon' | 'featured'

export interface KpiGroupCardProps {
  dataSource?: DataSourceOrList
  title?: string
  items?: KpiItemConfig[]
  columns?: 'auto' | 1 | 2 | 3 | 4
  showTrend?: boolean
  variant?: KpiGroupVariant
  cardStyle?: WidgetCardStyle
  size?: 'sm' | 'md' | 'lg'
  className?: string
}

type KpiSeverity = 'normal' | 'warning' | 'error'

interface KpiCellData {
  label: string
  field?: string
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
    field: 'cpu',
    valueText: '34.2',
    unit: '%',
    colorClass: 'text-foreground',
    severity: 'normal',
    deltaText: '-2.1%',
    deltaPositive: false,
  },
  {
    label: 'Memory',
    field: 'memory',
    valueText: '61.8',
    unit: '%',
    colorClass: 'text-foreground',
    severity: 'normal',
    deltaText: '+1.4%',
    deltaPositive: true,
  },
  {
    label: 'Latency',
    field: 'latency',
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

function getSeverityColor(severity: KpiSeverity): string | undefined {
  if (severity === 'error') return indicatorColors.error.base
  if (severity === 'warning') return indicatorColors.warning.base
  return undefined
}

function renderDeltaPill(cell: KpiCellData) {
  if (!cell.deltaText) return null
  return (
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
  )
}

function renderMetricValue(cell: KpiCellData, scaleClass: string, noDataLabel: string) {
  return (
    <>
      {cell.isEmpty ? (
        <span
          data-metric-placeholder="true"
          aria-label={noDataLabel}
          className="inline-block h-5 w-12 rounded-md bg-muted-50 shrink-0"
        />
      ) : (
        <span
          className={cn(
            cell.isLongText
              ? 'text-xs sm:text-sm font-medium leading-tight truncate'
              : cn(indicatorFontWeight.value, 'tabular-nums tracking-tight truncate', scaleClass),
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
    </>
  )
}

export const KpiGroupCard = memo(function KpiGroupCard({
  dataSource,
  title,
  items = [],
  columns = 'auto',
  showTrend = true,
  variant = 'default',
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
            isLongText: sysFormatted.num === null ? sysFormatted.text.length > 6 : sysFormatted.text.length > 10,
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
        field: field || undefined,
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

  const [bodyEl, setBodyEl] = useState<HTMLDivElement | null>(null)
  const [containerWidth, setContainerWidth] = useState(0)

  useEffect(() => {
    if (!bodyEl) return
    const updateWidth = (raw: number) => {
      const next = Math.round(raw)
      if (next > 0) {
        setContainerWidth((prev) => (prev === next ? prev : next))
      }
    }
    updateWidth(bodyEl.getBoundingClientRect().width)
    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver((entries) => {
      for (const entry of entries) {
        updateWidth(entry.contentRect.width)
      }
    })
    observer.observe(bodyEl)
    return () => observer.disconnect()
  }, [bodyEl])

  const colCount = useMemo(() => {
    if (columns !== 'auto') return Math.max(1, Math.min(4, Number(columns) || 1))
    const count = cells.length
    if (count <= 1) return 1
    if (count === 2) return 2
    if (count === 3 || count === 5 || count === 6) return 3
    return 4
  }, [columns, cells.length])

  const effectiveCols = useMemo(() => {
    if (containerWidth <= 0) return colCount
    const minTileWidth = variant === 'icon' ? (size === 'sm' ? 120 : 144) : 128
    const maxFitting = Math.max(1, Math.floor((containerWidth + 10) / minTileWidth))
    return Math.min(colCount, maxFitting)
  }, [containerWidth, colCount, variant, size])

  const gridColsClass =
    effectiveCols === 1
      ? 'grid-cols-1'
      : effectiveCols === 2
        ? 'grid-cols-2'
        : effectiveCols === 4
          ? 'grid-cols-4'
          : 'grid-cols-3'

  const gridRowsClass = effectiveCols === 1 ? 'auto-rows-min' : 'auto-rows-fr'

  const hasAnyValue = cells.some((c) => !c.isEmpty)
  if (loading && !hasAnyValue && sources.length > 0) {
    return (
      <WidgetCardFrame cardStyle={cardStyle} size={size} title={title} className={className}>
        <div ref={setBodyEl} className="flex flex-col flex-1 min-h-0 min-w-0">
          {variant === 'list' ? (
            <div className="flex flex-col gap-2 flex-1 min-h-0">
              {Array.from({ length: Math.min(sources.length || 3, 8) }).map((_, i) => (
                <Skeleton key={i} className="h-8 w-full rounded-md" />
              ))}
            </div>
          ) : (
            <div
              data-kpi-cols={String(effectiveCols)}
              className={cn('grid gap-2.5 flex-1 min-h-0', gridRowsClass, gridColsClass)}
            >
              {Array.from({ length: Math.min(sources.length || 3, 12) }).map((_, i) => (
                <Skeleton key={i} className="h-full min-h-[56px] w-full rounded-lg" />
              ))}
            </div>
          )}
        </div>
      </WidgetCardFrame>
    )
  }

  if (error && dataSource) {
    return <ErrorState size={size} className={className} />
  }

  const valueScaleClass = CELL_VALUE_SIZE[size] ?? CELL_VALUE_SIZE.md
  const noDataLabel = t('defaultStates.noData')

  const getTileClassAndStyle = (severityColor: string | undefined, tintBg = false) => {
    const cls =
      cardStyle === 'minimal'
        ? 'flex flex-col justify-between pl-3 pr-2 py-1.5 border-l-2 border-border min-w-0'
        : 'flex flex-col justify-between rounded-lg px-3 py-2.5 min-w-0 transition-colors'
    const style =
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
                ? `color-mix(in oklch, ${severityColor} 9%, transparent)`
                : tintBg
                  ? 'color-mix(in oklch, var(--muted) 36%, transparent)'
                  : 'color-mix(in oklch, var(--muted) 42%, transparent)',
            }
    return { cls, style }
  }

  const renderCellBody = () => {
    if (variant === 'list') {
      const rowPadding = size === 'sm' ? 'py-1.5 px-1' : size === 'lg' ? 'py-2.5 px-1.5' : 'py-2 px-1'
      const listValueClass =
        size === 'lg' ? 'text-base sm:text-lg font-semibold leading-none' : 'text-sm sm:text-base font-semibold leading-none'
      return (
        <div
          data-kpi-group-variant="list"
          className="flex flex-col flex-1 min-h-0 overflow-y-auto divide-y divide-border"
        >
          {cells.map((cell, i) => {
            const severityColor = getSeverityColor(cell.severity)
            return (
              <div
                key={`${cell.label}-${i}`}
                data-kpi-cell-style={cardStyle}
                className={cn('flex items-center justify-between gap-3 min-w-0', rowPadding)}
              >
                <div className="flex items-center gap-2 min-w-0 flex-1">
                  {severityColor ? (
                    <span
                      data-kpi-severity={cell.severity}
                      className="w-1.5 h-1.5 rounded-full shrink-0"
                      style={{ backgroundColor: severityColor }}
                      aria-hidden="true"
                    />
                  ) : (
                    <span
                      className="w-1.5 h-1.5 rounded-full bg-muted-foreground opacity-40 shrink-0"
                      aria-hidden="true"
                    />
                  )}
                  <span
                    className="truncate text-xs font-medium text-muted-foreground"
                    title={cell.label}
                  >
                    {cell.label}
                  </span>
                </div>

                <div className="flex items-center gap-2 shrink-0 min-w-0">
                  <div className="flex items-baseline gap-1">
                    {renderMetricValue(cell, listValueClass, noDataLabel)}
                  </div>
                  {renderDeltaPill(cell)}
                </div>
              </div>
            )
          })}
        </div>
      )
    }

    if (variant === 'divided') {
      const isVerticalStack = effectiveCols === 1
      const isSingleRow = !isVerticalStack && cells.length <= effectiveCols
      const containerClass = isVerticalStack
        ? cn('grid gap-0 flex-1 min-h-0 auto-rows-min overflow-y-auto divide-y divide-border', gridColsClass)
        : isSingleRow
          ? cn('grid gap-0 flex-1 min-h-0 overflow-y-auto divide-x divide-border', gridColsClass)
          : cardStyle === 'minimal'
            ? cn('grid gap-x-4 gap-y-2 flex-1 min-h-0 auto-rows-fr overflow-y-auto', gridColsClass)
            : cn('grid gap-px bg-border flex-1 min-h-0 auto-rows-fr overflow-y-auto', gridColsClass)

      const dividedCellClass = isVerticalStack || isSingleRow
        ? 'px-3.5 py-2.5 flex flex-col justify-between min-w-0'
        : cardStyle === 'minimal'
          ? 'border-b border-border pb-2 flex flex-col justify-between min-w-0'
          : 'bg-card px-3.5 py-2.5 flex flex-col justify-between min-w-0'

      return (
        <div
          data-kpi-group-variant="divided"
          data-kpi-cols={String(effectiveCols)}
          className={containerClass}
        >
          {cells.map((cell, i) => {
            const severityColor = getSeverityColor(cell.severity)
            return (
              <div
                key={`${cell.label}-${i}`}
                data-kpi-cell-style={cardStyle}
                className={dividedCellClass}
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
                  {renderDeltaPill(cell)}
                </div>

                <div className="mt-2 flex items-baseline gap-1 min-w-0">
                  {renderMetricValue(cell, valueScaleClass, noDataLabel)}
                </div>
              </div>
            )
          })}
        </div>
      )
    }

    if (variant === 'icon') {
      return (
        <div
          data-kpi-group-variant="icon"
          data-kpi-cols={String(effectiveCols)}
          className={cn('grid gap-2.5 flex-1 min-h-0 overflow-y-auto', gridRowsClass, gridColsClass)}
        >
          {cells.map((cell, i) => {
            const severityColor = getSeverityColor(cell.severity)
            const IconComponent = getIconForEntity(cell.field || cell.label)
            const { cls, style } = getTileClassAndStyle(severityColor, true)
            return (
              <div
                key={`${cell.label}-${i}`}
                data-kpi-cell-style={cardStyle}
                className={cn(cls, 'flex-row items-center gap-3')}
                style={style}
              >
                <div
                  data-kpi-icon="true"
                  data-kpi-icon-tone={severityColor ? cell.severity : 'neutral'}
                  className={cn(
                    'flex items-center justify-center shrink-0 rounded-xl transition-colors',
                    size === 'sm' ? 'w-8 h-8' : size === 'lg' ? 'w-10 h-10' : 'w-9 h-9',
                    !severityColor && (cardStyle === 'minimal' ? 'bg-muted-30 border border-border text-muted-foreground' : 'bg-background border border-border text-muted-foreground'),
                  )}
                  style={
                    severityColor
                      ? {
                          backgroundColor: `color-mix(in oklch, ${severityColor} 13%, transparent)`,
                          boxShadow: `inset 0 0 0 1px color-mix(in oklch, ${severityColor} 24%, transparent)`,
                          color: severityColor,
                        }
                      : undefined
                  }
                >
                  <IconComponent className={size === 'lg' ? 'h-5 w-5' : 'h-4 w-4'} />
                </div>

                <div className="flex-1 min-w-0 flex flex-col justify-between gap-1">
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
                    {renderDeltaPill(cell)}
                  </div>

                  <div className="flex items-baseline gap-1 min-w-0">
                    {renderMetricValue(cell, valueScaleClass, noDataLabel)}
                  </div>
                </div>
              </div>
            )
          })}
        </div>
      )
    }

    if (variant === 'featured') {
      const [primary, ...secondary] = cells
      if (!primary) return null
      const primarySeverityColor = getSeverityColor(primary.severity)
      const primaryTint = primarySeverityColor ?? indicatorColors.primary.base
      const primaryValueScale =
        size === 'lg' ? 'text-3xl sm:text-4xl font-bold leading-none' : 'text-2xl sm:text-3xl font-bold leading-none'
      const stackVertical = secondary.length > 4 || (containerWidth > 0 && containerWidth < 400)
      const secondaryCols = secondary.length <= 1 || (containerWidth > 0 && containerWidth < 260) ? 1 : 2

      return (
        <div
          data-kpi-group-variant="featured"
          data-kpi-cols={String(secondaryCols)}
          className={cn(
            'flex flex-1 min-h-0 gap-2.5 overflow-y-auto',
            stackVertical ? 'flex-col' : 'flex-row',
          )}
        >
          <div
            data-kpi-featured-primary="true"
            data-kpi-cell-style={cardStyle}
            className={cn(
              'flex flex-col justify-between rounded-xl px-4 py-3 min-w-0',
              secondary.length > 0 && !stackVertical && 'w-[42%] shrink-0',
              cardStyle === 'minimal' && 'border-l-2 border-border rounded-l-none',
            )}
            style={
              cardStyle === 'minimal'
                ? primarySeverityColor
                  ? { borderLeftColor: primarySeverityColor }
                  : undefined
                : {
                    backgroundColor: `color-mix(in oklch, ${primaryTint} 7%, transparent)`,
                    backgroundImage: `radial-gradient(circle at 100% 0%, color-mix(in oklch, ${primaryTint} 12%, transparent), transparent 65%)`,
                    boxShadow: `inset 0 0 0 1px color-mix(in oklch, ${primaryTint} 18%, transparent)`,
                  }
            }
          >
            <div className="flex items-center justify-between gap-2 min-w-0">
              <div className="flex items-center gap-1.5 min-w-0">
                {primarySeverityColor && (
                  <span
                    data-kpi-severity={primary.severity}
                    className="w-1.5 h-1.5 rounded-full shrink-0"
                    style={{ backgroundColor: primarySeverityColor }}
                    aria-hidden="true"
                  />
                )}
                <span
                  className="truncate text-xs font-medium text-muted-foreground leading-tight"
                  title={primary.label}
                >
                  {primary.label}
                </span>
              </div>
              {renderDeltaPill(primary)}
            </div>

            <div className="mt-3 flex items-baseline gap-1.5 min-w-0">
              {renderMetricValue(primary, primaryValueScale, noDataLabel)}
            </div>
          </div>

          {secondary.length > 0 && (
            <div
              className={cn(
                'flex-1 min-w-0 grid gap-2',
                secondaryCols === 1 ? 'grid-cols-1 auto-rows-min' : 'grid-cols-2 auto-rows-fr',
              )}
            >
              {secondary.map((cell, idx) => {
                const severityColor = getSeverityColor(cell.severity)
                const { cls, style } = getTileClassAndStyle(severityColor)
                return (
                  <div
                    key={`${cell.label}-${idx + 1}`}
                    data-kpi-cell-style={cardStyle}
                    className={cls}
                    style={style}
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
                      {renderDeltaPill(cell)}
                    </div>

                    <div className="mt-1.5 flex items-baseline gap-1 min-w-0">
                      {renderMetricValue(cell, valueScaleClass, noDataLabel)}
                    </div>
                  </div>
                )
              })}
            </div>
          )}
        </div>
      )
    }

    // Default variant: soft tiles grid
    return (
      <div
        data-kpi-group-variant="default"
        data-kpi-cols={String(effectiveCols)}
        className={cn('grid gap-2.5 flex-1 min-h-0 overflow-y-auto', gridRowsClass, gridColsClass)}
      >
        {cells.map((cell, i) => {
          const severityColor = getSeverityColor(cell.severity)
          const { cls, style } = getTileClassAndStyle(severityColor)

          return (
            <div
              key={`${cell.label}-${i}`}
              data-kpi-cell-style={cardStyle}
              className={cls}
              style={style}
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

                {renderDeltaPill(cell)}
              </div>

              <div className="mt-2 flex items-baseline gap-1 min-w-0">
                {renderMetricValue(cell, valueScaleClass, noDataLabel)}
              </div>
            </div>
          )
        })}
      </div>
    )
  }

  return (
    <WidgetCardFrame
      cardStyle={cardStyle}
      size={size}
      title={title}
      accentColor={indicatorColors.primary.base}
      className={className}
    >
      <div ref={setBodyEl} className="flex flex-col flex-1 min-h-0 min-w-0">
        {renderCellBody()}
      </div>
    </WidgetCardFrame>
  )
})
