/**
 * Status Table Component
 *
 * High-density operational table with two modes:
 * - 'metrics': monitors multi-source indicators with inline sparklines, units & threshold tones
 * - 'devices': displays fleet devices with DeviceStatusBadge, search, and offline filter
 */

import { useState, useMemo, useCallback, memo } from 'react'
import { useTranslation } from 'react-i18next'
import { Search } from 'lucide-react'
import { cn } from '@/lib/utils'
import { formatRelativeTime } from '@/lib/utils/format'
import { useStore } from '@/store'
import { useDataSource } from '@/hooks/useDataSource'
import { toTelemetrySource } from '@/lib/chartTelemetry'
import { getSeriesName as resolveSeriesName, getDeviceName, getPropertyDisplayName } from '@/lib/chartDisplay'
import { formatSystemMetricValue, getSystemMetricMeta } from '@/lib/systemMetricMeta'
import { DeviceStatusBadge } from '@/components/shared/DeviceStatusBadge'
import { Skeleton } from '@/components/ui/skeleton'
import { Input } from '@/components/ui/input'
import { getUnifiedField, type DataSource, type DataSourceOrList, normalizeDataSource } from '@/types/dashboard'
import { EmptyState, ErrorState, WidgetCardFrame, type WidgetCardStyle } from '../shared'

export interface StatusTableProps {
  dataSource?: DataSourceOrList
  title?: string
  tableMode?: 'metrics' | 'devices'
  showSparkline?: boolean
  warningThreshold?: number
  dangerThreshold?: number
  cardStyle?: WidgetCardStyle
  size?: 'sm' | 'md' | 'lg'
  className?: string
}

interface MetricRow {
  id: string
  name: string
  sourceLabel: string
  valueText: string
  unit?: string
  numeric: number | null
  sparkPoints: number[]
  warnThreshold?: number
  dangerThreshold?: number
}

function extractSeriesPoints(
  raw: unknown,
  metricField?: string,
  isSystem?: boolean,
): { valueText: string; unit?: string; numeric: number | null; sparkPoints: number[] } {
  const formatVal = (val: unknown) => {
    if (isSystem && metricField && getSystemMetricMeta(metricField)) {
      return formatSystemMetricValue(metricField, val)
    }
    if (val === null || val === undefined || val === '-') {
      return { text: '--', unit: undefined, num: null }
    }
    if (typeof val === 'number' && Number.isFinite(val)) {
      return { text: Number.isInteger(val) ? String(val) : val.toFixed(1), unit: undefined, num: val }
    }
    if (typeof val === 'string' && /^-?\d+(\.\d+)?$/.test(val.trim())) {
      const n = Number(val)
      return { text: Number.isInteger(n) ? String(n) : n.toFixed(1), unit: undefined, num: n }
    }
    return { text: String(val), unit: undefined, num: null }
  }

  if (raw === null || raw === undefined || raw === '-') {
    return { valueText: '--', unit: undefined, numeric: null, sparkPoints: [] }
  }
  if (Array.isArray(raw) && raw.length > 0) {
    const nums = raw
      .map((item) => {
        if (typeof item === 'number') return item
        if (typeof item === 'object' && item !== null && 'value' in item) {
          return Number((item as { value: unknown }).value)
        }
        return Number(item)
      })
      .filter((n) => Number.isFinite(n))
    if (nums.length > 0) {
      const last = nums[nums.length - 1]
      const formatted = formatVal(last)
      return {
        valueText: formatted.text,
        unit: formatted.unit,
        numeric: formatted.num,
        sparkPoints: nums.slice(-18),
      }
    }
    const last = raw[raw.length - 1]
    const lastVal = typeof last === 'object' && last !== null && 'value' in last ? (last as { value: unknown }).value : last
    const formatted = formatVal(lastVal)
    return { valueText: formatted.text, unit: formatted.unit, numeric: formatted.num, sparkPoints: [] }
  }
  if (typeof raw === 'object' && raw !== null && 'value' in raw) {
    return extractSeriesPoints((raw as { value: unknown }).value, metricField, isSystem)
  }
  const formatted = formatVal(raw)
  return { valueText: formatted.text, unit: formatted.unit, numeric: formatted.num, sparkPoints: [] }
}

function MiniSparklineSvg({ points, stroke }: { points: number[]; stroke: string }) {
  if (points.length < 2) return null
  const w = 60
  const h = 16
  const min = Math.min(...points)
  const max = Math.max(...points)
  const range = max - min || 1
  const coords = points
    .map((p, i) => {
      const x = (i / (points.length - 1)) * w
      const y = h - 2 - ((p - min) / range) * (h - 4)
      return `${x.toFixed(1)},${y.toFixed(1)}`
    })
    .join(' ')

  return (
    <svg width={w} height={h} viewBox={`0 0 ${w} ${h}`} className="shrink-0 overflow-visible">
      <polyline
        fill="none"
        stroke={stroke}
        strokeWidth={1.5}
        strokeLinecap="round"
        strokeLinejoin="round"
        points={coords}
      />
    </svg>
  )
}

export const StatusTable = memo(function StatusTable({
  dataSource,
  title,
  tableMode,
  showSparkline = true,
  warningThreshold,
  dangerThreshold,
  cardStyle = 'default',
  size = 'md',
  className,
}: StatusTableProps) {
  const { t, i18n } = useTranslation('dashboardComponents')
  const [search, setSearch] = useState('')
  const [offlineOnly, setOfflineOnly] = useState(false)

  const sources: DataSource[] = useMemo(() => {
    if (!dataSource) return []
    return normalizeDataSource(dataSource)
  }, [dataSource])

  const effectiveMode = tableMode ?? (sources.length > 0 ? 'metrics' : 'devices')

  const telemetrySourceTransform = useCallback(
    (ds: DataSource): DataSource | undefined => toTelemetrySource(ds, ds.limit ?? 50, ds.timeRange ?? 1),
    [],
  )

  const { data, loading, error } = useDataSource<unknown>(
    effectiveMode === 'metrics' ? dataSource : undefined,
    { preserveMultiple: true, sourceTransform: telemetrySourceTransform },
  )

  const devices = useStore((s) => s.devices)

  const metricRows: MetricRow[] = useMemo(() => {
    if (effectiveMode !== 'metrics' || sources.length === 0) return []
    const rawList = sources.length > 1 && Array.isArray(data) ? data : [data]
    return sources.map((ds, idx) => {
      const isSystem = ds.source === 'system' || ds.type === 'system'
      const field = getUnifiedField(ds)
      const sysMeta = isSystem ? getSystemMetricMeta(field) : undefined
      const parsed = extractSeriesPoints(rawList[idx], field, isSystem)
      return {
        id: `${ds.source ?? ds.type}:${ds.id ?? ds.sourceId ?? idx}:${field ?? idx}`,
        name: resolveSeriesName(ds, idx, {
          getDeviceName: (id) => getDeviceName(id, t),
          getPropertyDisplayName: (prop) => getPropertyDisplayName(prop, t),
          t,
          language: i18n.language,
        }),
        sourceLabel: isSystem ? (ds.id || 'host') : ds.id || ds.sourceId || '-',
        ...parsed,
        warnThreshold: warningThreshold ?? sysMeta?.warningThreshold,
        dangerThreshold: dangerThreshold ?? sysMeta?.dangerThreshold,
      }
    })
  }, [effectiveMode, sources, data, t, i18n.language, warningThreshold, dangerThreshold])

  const filteredDevices = useMemo(() => {
    if (effectiveMode !== 'devices') return []
    const q = search.trim().toLowerCase()
    return devices.filter((d) => {
      if (offlineOnly && d.online) return false
      if (!q) return true
      return (
        d.name.toLowerCase().includes(q) ||
        d.id.toLowerCase().includes(q) ||
        (d.device_type || '').toLowerCase().includes(q)
      )
    })
  }, [effectiveMode, devices, search, offlineOnly])

  if (effectiveMode === 'metrics' && loading && !data && sources.length > 0) {
    return (
      <WidgetCardFrame cardStyle={cardStyle} size={size} title={title} className={className}>
        <div className="space-y-1.5">
          <Skeleton className="h-6 w-full" />
          <Skeleton className="h-6 w-full" />
          <Skeleton className="h-6 w-full" />
          <Skeleton className="h-6 w-full" />
        </div>
      </WidgetCardFrame>
    )
  }

  if (effectiveMode === 'metrics' && error && dataSource) {
    return <ErrorState size={size} className={className} />
  }

  if (effectiveMode === 'metrics' && sources.length === 0) {
    return (
      <EmptyState
        size={size}
        className={className}
        message={title ? `${title} - ${t('defaultStates.noData')}` : undefined}
      />
    )
  }

  return (
    <WidgetCardFrame
      cardStyle={cardStyle}
      size={size}
      title={title}
      headerRight={
        effectiveMode === 'devices' ? (
          <button
            type="button"
            onClick={() => setOfflineOnly((v) => !v)}
            className={cn(
              'rounded-full border px-2 py-0.5 text-[11px] font-medium transition-colors',
              offlineOnly
                ? 'border-warning bg-warning-light text-warning'
                : 'border-border text-muted-foreground hover:text-foreground',
            )}
          >
            {t('visualDashboard.offlineOnly')}
          </button>
        ) : metricRows.length > 0 ? (
          <span className="text-[11px] font-medium text-muted-foreground tabular-nums">
            {metricRows.length}
          </span>
        ) : undefined
      }
      className={className}
    >
      {effectiveMode === 'devices' && (
        <div className="relative mb-2 shrink-0">
          <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" />
          <Input
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder={t('visualDashboard.searchDevices')}
            className="h-7 pl-8 text-xs"
          />
        </div>
      )}

      <div className="flex-1 min-h-0 overflow-auto">
        {effectiveMode === 'metrics' ? (
          <table className="w-full text-xs border-collapse">
            <thead className="sticky top-0 bg-card z-10">
              <tr className="border-b border-border text-left text-[10px] uppercase tracking-wider text-muted-foreground">
                <th className="py-1 pr-2 font-medium">{t('visualDashboard.tableMetric')}</th>
                <th className="py-1 px-2 font-medium">{t('visualDashboard.tableSource')}</th>
                {showSparkline && <th className="py-1 px-2 font-medium text-right">{t('visualDashboard.tableTrend')}</th>}
                <th className="py-1 pl-2 font-medium text-right">{t('visualDashboard.tableValue')}</th>
              </tr>
            </thead>
            <tbody>
              {metricRows.map((row) => {
                const isDanger =
                  row.dangerThreshold !== undefined && row.numeric !== null && row.numeric >= row.dangerThreshold
                const isWarning =
                  !isDanger && row.warnThreshold !== undefined && row.numeric !== null && row.numeric >= row.warnThreshold
                const valueTone = isDanger ? 'text-error' : isWarning ? 'text-warning' : 'text-foreground'
                const stroke = isDanger ? 'var(--destructive, #ef4444)' : isWarning ? 'var(--warning, #f59e0b)' : 'var(--primary)'
                return (
                  <tr key={row.id} className="border-b border-border/60 last:border-0 hover:bg-muted/35 transition-colors">
                    <td className="py-1 pr-2 font-medium text-foreground truncate max-w-[180px]">{row.name}</td>
                    <td className="py-1 px-2">
                      <span className="inline-flex items-center rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground truncate max-w-[110px]">
                        {row.sourceLabel}
                      </span>
                    </td>
                    {showSparkline && (
                      <td className="py-1 px-2 text-right">
                        <div className="inline-flex justify-end">
                          <MiniSparklineSvg points={row.sparkPoints} stroke={stroke} />
                        </div>
                      </td>
                    )}
                    <td className={cn('py-1 pl-2 text-right font-semibold tabular-nums whitespace-nowrap', valueTone)}>
                      {row.valueText}
                      {row.unit && (
                        <span className="ml-0.5 text-[10px] font-normal text-muted-foreground">
                          {row.unit}
                        </span>
                      )}
                    </td>
                  </tr>
                )
              })}
            </tbody>
          </table>
        ) : filteredDevices.length === 0 ? (
          <div className="py-6 text-center text-xs text-muted-foreground">{t('defaultStates.noData')}</div>
        ) : (
          <table className="w-full text-xs border-collapse">
            <thead className="sticky top-0 bg-card z-10">
              <tr className="border-b border-border text-left text-[10px] uppercase tracking-wider text-muted-foreground">
                <th className="py-1 pr-2 font-medium">{t('visualDashboard.tableDevice')}</th>
                <th className="py-1 px-2 font-medium">{t('visualDashboard.tableStatus')}</th>
                <th className="py-1 pl-2 font-medium text-right">{t('visualDashboard.lastSeen')}</th>
              </tr>
            </thead>
            <tbody>
              {filteredDevices.map((d) => (
                <tr key={d.id} className="border-b border-border/60 last:border-0 hover:bg-muted/35 transition-colors">
                  <td className="py-1 pr-2 min-w-0">
                    <div className="font-medium text-foreground truncate max-w-[160px]">{d.name}</div>
                    {d.device_type && (
                      <div className="text-[10px] text-muted-foreground truncate max-w-[160px]">{d.device_type}</div>
                    )}
                  </td>
                  <td className="py-1 px-2">
                    <DeviceStatusBadge device={d} />
                  </td>
                  <td className="py-1 pl-2 text-right text-[11px] text-muted-foreground whitespace-nowrap tabular-nums">
                    {d.last_seen ? formatRelativeTime(d.last_seen) : '-'}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
    </WidgetCardFrame>
  )
})
