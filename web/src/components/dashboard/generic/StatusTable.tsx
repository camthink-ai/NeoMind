/**
 * Status Table Component
 *
 * Dense operational table with two modes:
 * - 'metrics': monitors multi-source indicators with optional inline sparklines & thresholds
 * - 'devices': displays fleet devices with DeviceStatusBadge, search, and offline filter
 */

import { useState, useMemo, memo } from 'react'
import { useTranslation } from 'react-i18next'
import { Search } from 'lucide-react'
import { cn } from '@/lib/utils'
import { formatRelativeTime } from '@/lib/utils/format'
import { useStore } from '@/store'
import { useDataSource } from '@/hooks/useDataSource'
import { getSeriesName as resolveSeriesName, getDeviceName, getPropertyDisplayName } from '@/lib/chartDisplay'
import { DeviceStatusBadge } from '@/components/shared/DeviceStatusBadge'
import { Skeleton } from '@/components/ui/skeleton'
import { Input } from '@/components/ui/input'
import type { DataSource, DataSourceOrList } from '@/types/dashboard'
import { normalizeDataSource } from '@/types/dashboard'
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
  numeric: number | null
  sparkPoints: number[]
}

function extractSeriesPoints(raw: unknown): { valueText: string; numeric: number | null; sparkPoints: number[] } {
  if (raw === null || raw === undefined || raw === '-') {
    return { valueText: '--', numeric: null, sparkPoints: [] }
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
      return {
        valueText: Number.isInteger(last) ? String(last) : last.toFixed(1),
        numeric: last,
        sparkPoints: nums.slice(-16),
      }
    }
    const last = raw[raw.length - 1]
    const lastVal = typeof last === 'object' && last !== null && 'value' in last ? (last as { value: unknown }).value : last
    return { valueText: String(lastVal ?? '--'), numeric: null, sparkPoints: [] }
  }
  if (typeof raw === 'object' && raw !== null && 'value' in raw) {
    return extractSeriesPoints((raw as { value: unknown }).value)
  }
  if (typeof raw === 'number' && Number.isFinite(raw)) {
    return { valueText: Number.isInteger(raw) ? String(raw) : raw.toFixed(1), numeric: raw, sparkPoints: [] }
  }
  if (typeof raw === 'string' && /^-?\d+(\.\d+)?$/.test(raw.trim())) {
    const n = Number(raw)
    return { valueText: Number.isInteger(n) ? String(n) : n.toFixed(1), numeric: n, sparkPoints: [] }
  }
  return { valueText: String(raw), numeric: null, sparkPoints: [] }
}

function MiniSparklineSvg({ points, stroke }: { points: number[]; stroke: string }) {
  if (points.length < 2) return null
  const w = 52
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
      <polyline fill="none" stroke={stroke} strokeWidth={1.5} strokeLinecap="round" strokeLinejoin="round" points={coords} />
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
  const { t } = useTranslation('dashboardComponents')
  const [search, setSearch] = useState('')
  const [offlineOnly, setOfflineOnly] = useState(false)

  const sources: DataSource[] = useMemo(() => {
    if (!dataSource) return []
    return normalizeDataSource(dataSource)
  }, [dataSource])

  const effectiveMode = tableMode ?? (sources.length > 0 ? 'metrics' : 'devices')

  const { data, loading, error } = useDataSource<unknown>(
    effectiveMode === 'metrics' ? dataSource : undefined,
    { preserveMultiple: true }
  )

  const devices = useStore((s) => s.devices)

  const metricRows: MetricRow[] = useMemo(() => {
    if (effectiveMode !== 'metrics' || sources.length === 0) return []
    const rawList = sources.length > 1 && Array.isArray(data) ? data : [data]
    return sources.map((ds, idx) => {
      const parsed = extractSeriesPoints(rawList[idx])
      return {
        id: `${ds.source ?? ds.type}:${ds.id ?? ds.sourceId ?? idx}:${ds.field ?? ds.metricId ?? idx}`,
        name: resolveSeriesName(ds, idx, {
          getDeviceName: (id) => getDeviceName(id, t),
          getPropertyDisplayName: (prop) => getPropertyDisplayName(prop, t),
          t,
        }),
        sourceLabel: ds.source === 'system' ? `system:${ds.id || 'host'}` : ds.id || ds.sourceId || '-',
        ...parsed,
      }
    })
  }, [effectiveMode, sources, data, t])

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
        <div className="space-y-2">
          <Skeleton className="h-7 w-full" />
          <Skeleton className="h-7 w-full" />
          <Skeleton className="h-7 w-full" />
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
                : 'border-border text-muted-foreground hover:text-foreground'
            )}
          >
            {t('visualDashboard.offlineOnly')}
          </button>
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
            <thead>
              <tr className="border-b border-border text-left text-[11px] text-muted-foreground">
                <th className="py-1.5 pr-2 font-medium">{t('visualDashboard.tableMetric')}</th>
                <th className="py-1.5 px-2 font-medium">{t('visualDashboard.tableSource')}</th>
                {showSparkline && <th className="py-1.5 px-2 font-medium text-right">{t('visualDashboard.tableTrend')}</th>}
                <th className="py-1.5 pl-2 font-medium text-right">{t('visualDashboard.tableValue')}</th>
              </tr>
            </thead>
            <tbody>
              {metricRows.map((row) => {
                const isDanger =
                  dangerThreshold !== undefined && row.numeric !== null && row.numeric >= dangerThreshold
                const isWarning =
                  !isDanger && warningThreshold !== undefined && row.numeric !== null && row.numeric >= warningThreshold
                const valueTone = isDanger ? 'text-error' : isWarning ? 'text-warning' : 'text-foreground'
                const stroke = isDanger ? 'var(--destructive, #ef4444)' : isWarning ? 'var(--warning, #f59e0b)' : 'var(--primary)'
                return (
                  <tr key={row.id} className="border-b border-border last:border-0">
                    <td className="py-1.5 pr-2 font-medium text-foreground truncate max-w-[140px]">{row.name}</td>
                    <td className="py-1.5 px-2 font-mono text-[11px] text-muted-foreground truncate max-w-[120px]">{row.sourceLabel}</td>
                    {showSparkline && (
                      <td className="py-1.5 px-2 text-right">
                        <div className="inline-flex justify-end">
                          <MiniSparklineSvg points={row.sparkPoints} stroke={stroke} />
                        </div>
                      </td>
                    )}
                    <td className={cn('py-1.5 pl-2 text-right font-semibold tabular-nums', valueTone)}>
                      {row.valueText}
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
            <thead>
              <tr className="border-b border-border text-left text-[11px] text-muted-foreground">
                <th className="py-1.5 pr-2 font-medium">{t('visualDashboard.tableDevice')}</th>
                <th className="py-1.5 px-2 font-medium">{t('visualDashboard.tableStatus')}</th>
                <th className="py-1.5 pl-2 font-medium text-right">{t('visualDashboard.lastSeen')}</th>
              </tr>
            </thead>
            <tbody>
              {filteredDevices.map((d) => (
                <tr key={d.id} className="border-b border-border last:border-0">
                  <td className="py-1.5 pr-2 min-w-0">
                    <div className="font-medium text-foreground truncate max-w-[140px]">{d.name}</div>
                    {d.device_type && (
                      <div className="text-[10px] text-muted-foreground truncate max-w-[140px]">{d.device_type}</div>
                    )}
                  </td>
                  <td className="py-1.5 px-2">
                    <DeviceStatusBadge device={d} />
                  </td>
                  <td className="py-1.5 pl-2 text-right text-[11px] text-muted-foreground whitespace-nowrap tabular-nums">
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
