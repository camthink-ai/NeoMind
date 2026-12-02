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
import { findDevice } from '@/lib/deviceUtils'
import { formatRelativeTime } from '@/lib/utils/format'
import { useStore } from '@/store'
import { useDataSource } from '@/hooks/useDataSource'
import { toTelemetrySource } from '@/lib/chartTelemetry'
import { getSeriesName as resolveSeriesName, getDeviceName, getPropertyDisplayName } from '@/lib/chartDisplay'
import { formatSystemMetricValue, getSystemMetricMeta } from '@/lib/systemMetricMeta'
import { parseStrictNumber, unwrapTelemetryValue, formatDisplayScalar } from '@/lib/safeValueFormat'
import { DeviceStatusBadge } from '@/components/shared/DeviceStatusBadge'
import { Skeleton } from '@/components/ui/skeleton'
import { Input } from '@/components/ui/input'
import { getSourceId, getUnifiedField, type DataSource, type DataSourceOrList, normalizeDataSource } from '@/types/dashboard'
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
  sourceTooltip: string
  valueText: string
  unit?: string
  numeric: number | null
  sparkPoints: number[]
  warnThreshold?: number
  dangerThreshold?: number
  isEmpty?: boolean
}

function extractSeriesPoints(
  raw: unknown,
  metricField?: string,
  isSystem?: boolean,
): { valueText: string; unit?: string; numeric: number | null; sparkPoints: number[]; isEmpty: boolean } {
  const formatVal = (val: unknown) => {
    const unwrapped = unwrapTelemetryValue(val)
    if (isSystem && metricField && getSystemMetricMeta(metricField)) {
      const res = formatSystemMetricValue(metricField, unwrapped)
      return {
        text: res.text === '--' ? '' : res.text,
        unit: res.unit,
        num: res.num,
        isEmpty: res.text === '--',
      }
    }
    const num = parseStrictNumber(unwrapped)
    if (num !== null) {
      return { text: Number.isInteger(num) ? String(num) : num.toFixed(1), unit: undefined, num, isEmpty: false }
    }
    const scalar = formatDisplayScalar(unwrapped)
    const isEmpty = scalar.text === '-' || scalar.text === '--'
    return { text: isEmpty ? '' : scalar.text, unit: undefined, num: null, isEmpty }
  }

  if (raw === null || raw === undefined || raw === '-') {
    return { valueText: '', unit: undefined, numeric: null, sparkPoints: [], isEmpty: true }
  }
  if (Array.isArray(raw) && raw.length > 0) {
    const latestFormatted = formatVal(raw[raw.length - 1])
    const nums = raw
      .map((item) => parseStrictNumber(unwrapTelemetryValue(item)))
      .filter((n): n is number => n !== null)
    // Only plot numeric sparkline if the latest reading itself is numeric;
    // mixed trailing strings (e.g. "OFFLINE") or booleans render verbatim cleanly.
    if (latestFormatted.num !== null && nums.length > 0) {
      return {
        valueText: latestFormatted.text,
        unit: latestFormatted.unit,
        numeric: latestFormatted.num,
        sparkPoints: nums.slice(-18),
        isEmpty: latestFormatted.isEmpty,
      }
    }
    return {
      valueText: latestFormatted.text,
      unit: latestFormatted.unit,
      numeric: null,
      sparkPoints: [],
      isEmpty: latestFormatted.isEmpty,
    }
  }
  const formatted = formatVal(raw)
  return {
    valueText: formatted.text,
    unit: formatted.unit,
    numeric: formatted.num,
    sparkPoints: [],
    isEmpty: formatted.isEmpty,
  }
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
    (ds: DataSource): DataSource | undefined =>
      toTelemetrySource(ds, ds.limit ?? 50, ds.timeRange ?? 1, { preserveLatest: true }),
    [],
  )

  const { data, loading, error } = useDataSource<unknown>(
    effectiveMode === 'metrics' ? dataSource : undefined,
    { preserveMultiple: true, sourceTransform: telemetrySourceTransform },
  )

  const rawDevices = useStore((s) => s.devices)
  const rawDeviceTypes = useStore((s) => s.deviceTypes)
  const rawExtensions = useStore((s) => s.extensions)
  const rawExtensionDataSources = useStore((s) => s.extensionDataSources)

  const devices = useMemo(() => rawDevices ?? [], [rawDevices])
  const deviceTypes = useMemo(() => rawDeviceTypes ?? [], [rawDeviceTypes])
  const extensions = useMemo(() => rawExtensions ?? [], [rawExtensions])
  const extensionDataSources = useMemo(() => rawExtensionDataSources ?? [], [rawExtensionDataSources])

  const metricRows: MetricRow[] = useMemo(() => {
    if (effectiveMode !== 'metrics' || sources.length === 0) return []
    const rawList = sources.length > 1 && Array.isArray(data) ? data : [data]
    const isZh = i18n.language?.toLowerCase().startsWith('zh')
    return sources.map((ds, idx) => {
      const isSystem = ds.source === 'system' || ds.type === 'system'
      const isExtension =
        ds.source === 'extension' || ds.type === 'extension' || ds.type === 'extension-metric'
      const isDevice =
        ds.source === 'device' ||
        ds.type === 'telemetry' ||
        ds.type === 'metric' ||
        ds.type === 'device' ||
        ds.type === 'device-info'

      const field = getUnifiedField(ds)
      const sysMeta = isSystem ? getSystemMetricMeta(field) : undefined
      const parsed = extractSeriesPoints(rawList[idx], field, isSystem)

      const resolveFallbackName = () =>
        resolveSeriesName(ds, idx, {
          getDeviceName: (id) => getDeviceName(id, t),
          getPropertyDisplayName: (prop) => getPropertyDisplayName(prop, t),
          t,
          language: i18n.language,
        })

      let name: string
      let sourceLabel: string
      let sourceTooltip: string
      let resolvedUnit = parsed.unit

      if (isSystem) {
        const scope = ds.id || ds.sourceId || sysMeta?.scope || 'host'
        sourceLabel =
          scope === 'neomind' ? 'NeoMind' : scope === 'host' ? (isZh ? '宿主机' : 'Host') : scope
        sourceTooltip = sourceLabel
        name = resolveFallbackName()
      } else if (isExtension) {
        const extId = ds.extensionId || ds.id || ds.sourceId || ''
        const ext = extId ? extensions.find((e) => e.id === extId) : undefined
        const extMetricKey = ds.extensionMetric || field || ''
        const shortMetric = extMetricKey.includes(':') ? extMetricKey.split(':').pop()! : extMetricKey
        const extDsMatch = extensionDataSources.find(
          (ed) =>
            ed.extension_id === extId &&
            (ed.field === extMetricKey || ed.id === extMetricKey || ed.field === shortMetric),
        )
        sourceLabel = ds.extensionDisplayName || ext?.name || extId || '-'
        sourceTooltip = extId && sourceLabel !== extId ? `${sourceLabel} (${extId})` : sourceLabel
        name =
          extDsMatch?.display_name ||
          (shortMetric ? getPropertyDisplayName(shortMetric, t) : resolveFallbackName())
        resolvedUnit = resolvedUnit ?? (extDsMatch?.unit || undefined)
      } else if (isDevice) {
        const devId = getSourceId(ds) || ds.id || ds.sourceId || ''
        const device = devId ? findDevice(devices, devId) : undefined
        const devType = device
          ? deviceTypes.find((dt) => dt.device_type === device.device_type)
          : undefined
        const metricDef = field ? devType?.metrics?.find((m) => m.name === field) : undefined
        sourceLabel = device?.name || devId || '-'
        sourceTooltip = devId && sourceLabel !== devId ? `${sourceLabel} (${devId})` : sourceLabel
        name =
          metricDef?.display_name ||
          (field ? getPropertyDisplayName(field, t) : resolveFallbackName())
        resolvedUnit = resolvedUnit ?? (metricDef?.unit || undefined)
      } else {
        const rawAny = ds as unknown as Record<string, unknown>
        const rawId = String(
          rawAny.transformId || rawAny.agentId || getSourceId(ds) || ds.id || ds.sourceId || '',
        )
        const cleanId = rawId.startsWith('transform:') ? rawId.slice('transform:'.length) : rawId
        const customName =
          (typeof rawAny.transformName === 'string' && rawAny.transformName) ||
          (typeof rawAny.agentName === 'string' && rawAny.agentName) ||
          (typeof rawAny.displayName === 'string' && rawAny.displayName) ||
          ''
        sourceLabel = customName || cleanId || '-'
        sourceTooltip = cleanId && sourceLabel !== cleanId ? `${sourceLabel} (${cleanId})` : sourceLabel
        name = field ? getPropertyDisplayName(field, t) : resolveFallbackName()
      }

      return {
        id: `${ds.source ?? ds.type}:${ds.id ?? ds.sourceId ?? idx}:${field ?? idx}`,
        name,
        sourceLabel,
        sourceTooltip,
        ...parsed,
        unit: resolvedUnit,
        warnThreshold: warningThreshold ?? sysMeta?.warningThreshold,
        dangerThreshold: dangerThreshold ?? sysMeta?.dangerThreshold,
      }
    })
  }, [
    effectiveMode,
    sources,
    data,
    devices,
    deviceTypes,
    extensions,
    extensionDataSources,
    t,
    i18n.language,
    warningThreshold,
    dangerThreshold,
  ])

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
            <thead className="sticky top-0 bg-card backdrop-blur-sm z-10">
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
                  <tr key={row.id} className="border-b border-border last:border-0 hover:bg-muted-30 transition-colors">
                    <td className="py-1 pr-2 font-medium text-foreground truncate max-w-[180px]" title={row.name}>{row.name}</td>
                    <td className="py-1 px-2">
                      <span
                        data-status-source="true"
                        title={row.sourceTooltip}
                        className="inline-flex items-center rounded-md bg-muted-50 px-1.5 py-0.5 text-[11px] font-medium text-muted-foreground truncate max-w-[140px]"
                      >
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
                    <td
                      className={cn('py-1 pl-2 text-right font-semibold tabular-nums whitespace-nowrap max-w-[160px] truncate', valueTone)}
                      title={row.isEmpty ? t('defaultStates.noData') : row.unit ? `${row.valueText} ${row.unit}` : row.valueText}
                    >
                      {row.isEmpty ? (
                        <span
                          data-metric-placeholder="true"
                          aria-label={t('defaultStates.noData')}
                          className="inline-block h-3.5 w-10 rounded bg-muted-50 align-middle"
                        />
                      ) : (
                        <>
                          {row.valueText}
                          {row.unit && (
                            <span className="ml-0.5 text-[10px] font-normal text-muted-foreground">
                              {row.unit}
                            </span>
                          )}
                        </>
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
            <thead className="sticky top-0 bg-card backdrop-blur-sm z-10">
              <tr className="border-b border-border text-left text-[10px] uppercase tracking-wider text-muted-foreground">
                <th className="py-1 pr-2 font-medium">{t('visualDashboard.tableDevice')}</th>
                <th className="py-1 px-2 font-medium">{t('visualDashboard.tableStatus')}</th>
                <th className="py-1 pl-2 font-medium text-right">{t('visualDashboard.lastSeen')}</th>
              </tr>
            </thead>
            <tbody>
              {filteredDevices.map((d) => (
                <tr key={d.id} className="border-b border-border last:border-0 hover:bg-muted-30 transition-colors">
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
