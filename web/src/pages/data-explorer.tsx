import { useEffect, useState, useMemo, useCallback, useRef } from 'react'
import { useTranslation } from 'react-i18next'
import { PageLayout } from '@/components/layout/PageLayout'
import { useStore } from '@/store'
import { Card } from '@/components/ui/card'
import { ResponsiveTable, type TableColumn, Pagination, EmptyState, EmptyStateCard, SearchInput } from '@/components/shared'
import { PageTabsBar, PageTabsContent } from '@/components/shared/PageTabs'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { debounce } from '@/lib/utils/async'
import {
  FullScreenDialog,
  FullScreenDialogHeader,
  FullScreenDialogContent,
  FullScreenDialogMain,
} from '@/components/automation/dialog/FullScreenDialog'
import {
  ResponsiveContainer,
  AreaChart,
  Area,
  XAxis,
  YAxis,
  CartesianGrid,
  Tooltip,
} from 'recharts'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import { Database, Cpu, Puzzle, Workflow, Brain, History, Loader2, Eye, Download, Clock, Copy, Check, Send, Plus, AlertTriangle, RefreshCw } from 'lucide-react'
import { api } from '@/lib/api'
import { isBase64Image, getImageDataUrl } from '@/pages/devices/utils'
import { cn } from '@/lib/utils'
import type { UnifiedDataSourceInfo } from '@/types'
import { useIsMobile } from '@/hooks/useMobile'
import { useEvents } from '@/hooks/useEvents'
import { textNano, textMini } from "@/design-system/tokens/typography"
import { ExportDataDialog } from '@/components/data/ExportDataDialog'
import { formatTimestamp } from '@/lib/utils/format'
import { PushTargetsTab } from '@/components/datapush/PushTargetsTab'
import { copyToClipboard } from '@/lib/clipboard'

type TabValue = 'data' | 'push'

function SourceTypeBadge({ type }: { type: string }) {
  const colorMap: Record<string, string> = {
    device: 'bg-info-light text-info border-info',
    extension: 'bg-accent-purple-light text-accent-purple border-accent-purple-light',
    transform: 'bg-warning-light text-warning border-warning',
    ai: 'bg-accent-emerald-light text-accent-emerald border-accent-emerald-light',
  }
  const iconMap: Record<string, React.ComponentType<{ className?: string }>> = {
    device: Cpu, extension: Puzzle, transform: Workflow, ai: Brain,
  }
  const Icon = iconMap[type] || Database
  return (
    <Badge variant="outline" className={`${textMini} px-1.5 py-0 h-6 gap-1 ${colorMap[type] || ''}`}>
      <Icon className="h-4 w-4" />
      {type}
    </Badge>
  )
}

function toEpochMs(timestamp: number): number {
  return timestamp >= 1e8 && timestamp < 1e11 ? timestamp * 1000 : timestamp
}

function formatTime(timestamp?: number): string {
  if (!timestamp) return '-'
  const ms = toEpochMs(timestamp)
  const d = new Date(ms)
  const now = new Date()
  const isToday = d.toDateString() === now.toDateString()
  const pad = (n: number) => String(n).padStart(2, '0')
  const time = `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`
  if (isToday) return time
  return `${d.getMonth() + 1}/${d.getDate()} ${time}`
}

function _formatDateTime(timestamp: number): string {
  const ms = timestamp < 1e12 ? timestamp * 1000 : timestamp
  const d = new Date(ms)
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`
}

export function DataExplorerPage() {
  const { t } = useTranslation(['common', 'data'])
  const isMobile = useIsMobile()
  const { setPushTargetDialogOpen } = useStore()

  // Tab state
  const [activeTab, setActiveTab] = useState<TabValue>('data')

  // Server-side paginated state
  const [pageData, setPageData] = useState<UnifiedDataSourceInfo[]>([])
  const [totalCount, setTotalCount] = useState(0)
  const [sourceOptions, setSourceOptions] = useState<[string, string][]>([])
  const [loading, setLoading] = useState(true)

  // Mobile: track loaded page count for cumulative append
  const [_mobileLoadedPages, setMobileLoadedPages] = useState(1)

  // Filters
  const [search, setSearch] = useState('')
  const [pushSearch, setPushSearch] = useState('')
  const [selectedSourceName, setSelectedSourceName] = useState<string>('__all__')
  const [page, setPage] = useState(1)
  const pageSize = 10

  // Debounced search value
  const [debouncedSearch, setDebouncedSearch] = useState('')
  const _searchTimerRef = useRef<ReturnType<typeof setTimeout>>()
  const updateSearch = useMemo(() => debounce(setDebouncedSearch, 300), [])

  // Detail dialog
  const [selectedSource, setSelectedSource] = useState<UnifiedDataSourceInfo | null>(null)
  const [exportSource, setExportSource] = useState<UnifiedDataSourceInfo | null>(null)
  const [historyRange, setHistoryRange] = useState<string>('1h')
  // Chart rides a separate query from the table: the chart always wants the
  // NEWEST N points regardless of pagination, while the table pages through
  // the full range server-side (offset + total_count).
  const [chartData, setChartData] = useState<Array<{ timestamp: number; value: unknown; quality: number | null }>>([])
  const [chartTotal, setChartTotal] = useState<number | null>(null)
  const CHART_POINT_CAP = 500
  const [tableData, setTableData] = useState<Array<{ timestamp: number; value: unknown; quality: number | null }>>([])
  const [tableTotal, setTableTotal] = useState(0)
  // Range aggregates for the side pane — numeric metrics only, same gate as
  // the trend chart; string/bool/image types get no min/max/avg block.
  const [rangeStats, setRangeStats] = useState<{ min: number | null; max: number | null; avg: number | null } | null>(null)
  const [historyLoading, setHistoryLoading] = useState(false)
  // Distinguishes "query failed" from "genuinely no data" — collapsing the two
  // made an unreachable backend look identical to an empty series.
  const [historyError, setHistoryError] = useState(false)
  const [historyRetryTick, setHistoryRetryTick] = useState(0)
  const [historyPage, setHistoryPage] = useState(1)
  const historyPageSize = 10
  const lastFetchKeyRef = useRef('')
  const [copiedValue, setCopiedValue] = useState(false)

  // Abort controller for cancelling in-flight requests on unmount
  const abortRef = useRef<AbortController | null>(null)

  // Fetch page from server
  const fetchDataSources = useCallback(async () => {
    // Abort previous in-flight request
    abortRef.current?.abort()
    const controller = new AbortController()
    abortRef.current = controller

    setLoading(true)
    try {
      const params: Record<string, string | number> = {
        offset: (page - 1) * pageSize,
        limit: pageSize,
      }
      if (selectedSourceName !== '__all__') params.source = selectedSourceName
      if (debouncedSearch.trim()) params.search = debouncedSearch.trim()

      const res = await api.listUnifiedDataSources(params, controller.signal)
      if (controller.signal.aborted) return
      const newData = res?.data || []
      if (isMobile && page > 1) {
        // Mobile: accumulate data for infinite scroll
        setPageData(prev => {
          // Deduplicate by id
          const existingIds = new Set(prev.map(d => d.id))
          const unique = newData.filter((d: UnifiedDataSourceInfo) => !existingIds.has(d.id))
          return [...prev, ...unique]
        })
      } else {
        setPageData(newData)
      }
      setMobileLoadedPages(page)
      setTotalCount(res?.total || 0)
      setSourceOptions(res?.source_options || [])
    } catch (err) {
      if (controller.signal.aborted) return
      console.error('[DataExplorer] Failed to fetch data sources:', err)
    } finally {
      if (!controller.signal.aborted) setLoading(false)
    }
  }, [page, selectedSourceName, debouncedSearch, pageSize, isMobile])

  // Fetch on mount and when filters/page change
  useEffect(() => {
    fetchDataSources()
    return () => { abortRef.current?.abort() }
  }, [fetchDataSources])

  // Reset page when filters change
  useEffect(() => {
    setPage(1)
    setMobileLoadedPages(1)
  }, [debouncedSearch, selectedSourceName])

  // Debounce search input
  useEffect(() => {
    updateSearch(search)
  }, [search, updateSearch])

  // Refresh on device events (debounced to avoid burst refetches).
  // Clear the pending timer on unmount — otherwise it fires a fetch and
  // sets state on a gone page.
  const eventFetchRef = useRef<ReturnType<typeof setTimeout>>()
  useEvents({
    enabled: true,
    category: 'device',
    onEvent: () => {
      clearTimeout(eventFetchRef.current)
      eventFetchRef.current = setTimeout(fetchDataSources, 1000)
    },
  })
  useEffect(() => () => clearTimeout(eventFetchRef.current), [])

  // Range aggregates for the side pane — parallel streaming folds on the
  // backend, cheap; skipped entirely for non-numeric metrics.
  useEffect(() => {
    const numeric = selectedSource?.data_type === 'integer' || selectedSource?.data_type === 'float'
    if (!selectedSource || !numeric) {
      setRangeStats(null)
      return
    }
    const rangeSeconds: Record<string, number> = {
      '1h': 3600, '6h': 21600, '24h': 86400, '7d': 604800,
    }
    const now = Math.floor(Date.now() / 1000)
    const start = now - (rangeSeconds[historyRange] || 3600)
    const parts = selectedSource.id.split(':')
    if (parts.length < 3) return
    const source = `${parts[0]}:${parts[1]}`
    const metric = parts.slice(2).join(':')
    let stale = false
    Promise.all([
      api.aggregateTelemetry(source, metric, start, now, 'min'),
      api.aggregateTelemetry(source, metric, start, now, 'max'),
      api.aggregateTelemetry(source, metric, start, now, 'avg'),
    ]).then(([min, max, avg]) => {
      if (stale) return
      setRangeStats({ min: min?.value ?? null, max: max?.value ?? null, avg: avg?.value ?? null })
    }).catch(() => {
      if (!stale) setRangeStats(null)
    })
    return () => { stale = true }
  }, [selectedSource, historyRange, historyRetryTick])

  // Chart query — the NEWEST CHART_POINT_CAP points; independent of table
  // pagination (flipping pages must not refetch the chart).
  useEffect(() => {
    if (!selectedSource) { setChartData([]); setChartTotal(null); return }
    const rangeSeconds: Record<string, number> = {
      '1h': 3600, '6h': 21600, '24h': 86400, '7d': 604800,
    }
    const now = Math.floor(Date.now() / 1000)
    const start = now - (rangeSeconds[historyRange] || 3600)
    const parts = selectedSource.id.split(':')
    if (parts.length < 3) return
    const source = `${parts[0]}:${parts[1]}`
    const metric = parts.slice(2).join(':')
    let stale = false
    api.queryTelemetry(source, metric, start, now, CHART_POINT_CAP).then(res => {
      if (stale) return
      setChartData((res?.data || []).map(p => ({ timestamp: p.timestamp, value: p.value, quality: p.quality })))
      setChartTotal(typeof res?.total_count === 'number' ? res.total_count : null)
    }).catch(() => { if (!stale) { setChartData([]); setChartTotal(null) } })
    return () => { stale = true }
  }, [selectedSource, historyRange, historyRetryTick])

  // Table query — one server-paged window (offset = (page-1) * pageSize).
  useEffect(() => {
    if (!selectedSource) {
      setTableData([])
      setTableTotal(0)
      setHistoryLoading(false)
      setHistoryPage(1)
      return
    }
    const rangeSeconds: Record<string, number> = {
      '1h': 3600, '6h': 21600, '24h': 86400, '7d': 604800,
    }
    const now = Math.floor(Date.now() / 1000)
    const start = now - (rangeSeconds[historyRange] || 3600)
    const parts = selectedSource.id.split(':')
    if (parts.length < 3) return
    const source = `${parts[0]}:${parts[1]}`
    const metric = parts.slice(2).join(':')
    let stale = false
    setHistoryLoading(true)
    setHistoryError(false)
    // Range/source/retry changes reset to page 1 — detected via a ref so the
    // reset itself re-runs this effect exactly once with the settled page.
    const fetchKey = `${selectedSource.id}|${historyRange}|${historyRetryTick}`
    if (lastFetchKeyRef.current !== fetchKey) {
      lastFetchKeyRef.current = fetchKey
      if (historyPage !== 1) {
        setHistoryPage(1)
        return
      }
    }
    api.queryTelemetry(source, metric, start, now, historyPageSize, false, (historyPage - 1) * historyPageSize).then(res => {
      if (stale) return
      setTableData((res?.data || []).map(p => ({ timestamp: p.timestamp, value: p.value, quality: p.quality })))
      setTableTotal(typeof res?.total_count === 'number' ? res.total_count : (res?.data || []).length)
    }).catch(err => {
      if (stale) return
      console.error('[DataExplorer] Failed to fetch history:', err)
      setTableData([])
      setTableTotal(0)
      setHistoryError(true)
    }).finally(() => {
      if (!stale) setHistoryLoading(false)
    })
    return () => { stale = true }
  }, [selectedSource, historyRange, historyRetryTick, historyPage])

  const tabs = useMemo(() => [
    { value: 'data', label: t('data:tabs.all', 'Data'), icon: <Database className="h-4 w-4" /> },
    { value: 'push', label: t('data:tabs.push', 'Data Push'), icon: <Send className="h-4 w-4" /> },
  ], [t])

  const columns: TableColumn[] = [
    { key: 'source_display_name', label: t('data:columns.source', 'Source'), width: '18%' },
    { key: 'field_display_name', label: t('data:columns.field', 'Field'), width: '16%' },
    { key: 'unit', label: t('data:unit', 'Unit'), width: '8%' },
    { key: 'source_type', label: t('data:columns.type', 'Type'), width: '10%' },
    { key: 'data_type', label: t('data:columns.dataType', 'Data Type'), width: '10%' },
    { key: 'last_update', label: t('data:columns.updated', 'Updated'), width: '12%' },
    { key: 'actions', label: '', width: '8%' },
  ]

  const renderCell = (columnKey: string, rowData: Record<string, unknown>) => {
    const source = rowData as unknown as UnifiedDataSourceInfo
    switch (columnKey) {
      case 'source_display_name':
        return (
          <span className="block min-w-0 truncate text-sm font-medium text-foreground" title={source.source_display_name}>
            {source.source_display_name}
          </span>
        )
      case 'field_display_name':
        return (
          <span className="block min-w-0 truncate text-sm font-medium" title={source.field_display_name}>
            {source.field_display_name}
          </span>
        )
      case 'unit':
        return (
          <span className="text-xs text-muted-foreground">{source.unit || '-'}</span>
        )
      case 'source_type':
        return <SourceTypeBadge type={source.source_type} />
      case 'data_type':
        return <Badge variant="secondary" className={textNano}>{source.data_type}</Badge>
      case 'last_update':
        return <span className="text-xs text-muted-foreground">{formatTime(source.last_update)}</span>
      case 'actions':
        return (
          <div className="flex items-center gap-1">
            <Button
              variant="ghost"
              size="sm"
              className="h-7 px-2 sm:h-7"
              onClick={(e) => { e.stopPropagation(); setSelectedSource(source) }}
            >
              <Eye className="h-4 w-4" />
            </Button>
            <Button
              variant="ghost"
              size="sm"
              className="h-7 px-2 sm:h-7"
              onClick={(e) => { e.stopPropagation(); setExportSource(source) }}
            >
              <Download className="h-4 w-4" />
            </Button>
          </div>
        )
      default:
        return String(rowData[columnKey] ?? '')
    }
  }

  // Whether search is pending (user typed but debounce hasn't fired yet)
  const isSearchPending = search !== debouncedSearch

  const dataTable = (
    isMobile ? (
      <div className="min-w-0 space-y-2">
        {pageData.length === 0 && loading && (
          [0, 1, 2].map((i) => (
            <Card key={i} className="overflow-hidden rounded-2xl border-border bg-card shadow-none">
              <div className="px-3 py-2.5 animate-pulse space-y-2">
                <div className="flex items-center gap-2.5">
                  <div className="h-5 w-14 rounded-full bg-muted" />
                  <div className="h-4 w-40 rounded bg-muted" />
                </div>
                <div className="h-3 w-52 rounded bg-muted" />
              </div>
            </Card>
          ))
        )}
        {pageData.length === 0 && !loading ? (
          <EmptyStateCard>
            <EmptyState
              title={search ? t('data:noResults', 'No data sources match your search') : t('data:noSources', 'No data sources available')}
              description={search ? undefined : t('data:noSourcesDesc', 'Data sources will appear here once devices are connected or extensions are registered')}
            />
          </EmptyStateCard>
        ) : pageData.map((source) => (
          <Card
            key={source.id}
            className={cn(
              "cursor-pointer overflow-hidden rounded-2xl border border-border bg-card shadow-none transition-colors active:bg-muted",
            )}
            onClick={() => setSelectedSource(source)}
          >
            <div className="min-w-0 px-3 py-2.5">
              {/* Row 1: type + field/source + actions */}
              <div className="flex min-w-0 items-center gap-2.5">
                <div className="shrink-0">
                  <SourceTypeBadge type={source.source_type} />
                </div>
                <div className="min-w-0 flex-1">
                  <div className="truncate text-sm font-medium" title={source.field_display_name}>
                    {source.field_display_name}
                  </div>
                  {source.source_display_name && (
                    <div className="truncate text-xs text-muted-foreground" title={source.source_display_name}>
                      {source.source_display_name}
                    </div>
                  )}
                </div>
                <div className="flex shrink-0 items-center gap-1">
                  <Button
                    variant="ghost"
                    size="sm"
                    className="h-7 px-2 sm:h-7"
                    onClick={(e) => { e.stopPropagation(); setSelectedSource(source) }}
                  >
                    <Eye className="h-4 w-4" />
                  </Button>
                  <Button
                    variant="ghost"
                    size="sm"
                    className="h-7 px-2 sm:h-7"
                    onClick={(e) => { e.stopPropagation(); setExportSource(source) }}
                  >
                    <Download className="h-4 w-4" />
                  </Button>
                </div>
              </div>
              {/* Row 2: ID + data type + time (empty values stay hidden) */}
              <div className="mt-1.5 flex min-w-0 items-center gap-1.5">
                <code
                  className={cn(textMini, "min-w-0 flex-1 truncate font-mono text-muted-foreground")}
                  title={source.id}
                >
                  {source.id}
                </code>
                {source.data_type && (
                  <span className={cn(textMini, "shrink-0 text-muted-foreground")}>{source.data_type}</span>
                )}
                {formatTime(source.last_update) !== '-' && (
                  <span className={cn(textMini, "shrink-0 text-muted-foreground")}>{formatTime(source.last_update)}</span>
                )}
              </div>
            </div>
          </Card>
        ))}
      </div>
    ) : (
    <ResponsiveTable
      columns={columns}
      data={pageData as unknown as Record<string, unknown>[]}
      renderCell={renderCell}
      rowKey={(row) => (row as unknown as UnifiedDataSourceInfo).id}
      onRowClick={(row) => setSelectedSource(row as unknown as UnifiedDataSourceInfo)}
      loading={loading}
      flexHeight
      className={isSearchPending ? 'opacity-60 transition-opacity duration-normal' : undefined}
      emptyState={
        <EmptyState
          title={search ? t('data:noResults', 'No data sources match your search') : t('data:noSources', 'No data sources available')}
          description={search ? undefined : t('data:noSourcesDesc', 'Data sources will appear here once devices are connected or extensions are registered')}
        />
      }
    />
    )
  )

  const sourceFilter = sourceOptions.length > 1 ? (
    <Select value={selectedSourceName} onValueChange={setSelectedSourceName}>
      <SelectTrigger className="h-10 w-32 shrink-0 text-sm md:h-9 md:w-[200px]">
        <SelectValue placeholder={t('data:filterSource', 'Filter source...')} />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value="__all__">{t('data:allSources', 'All Sources')}</SelectItem>
        {sourceOptions.map(([name, displayName]) => (
          <SelectItem key={name} value={name}>{displayName}</SelectItem>
        ))}
      </SelectContent>
    </Select>
  ) : null

  const formatHistoryValue = (val: unknown): string => {
    if (val === null || val === undefined) return '-'
    if (typeof val === 'object') return JSON.stringify(val)
    return String(val)
  }

  return (
    <>
      <PageLayout
        title={t('data:title', 'Data Explorer')}
        hideFooterOnMobile
        headerContent={
          <PageTabsBar
            tabs={tabs}
            activeTab={activeTab}
            onTabChange={(v) => setActiveTab(v as TabValue)}
            actions={
              activeTab === 'push'
                ? [{
                    label: t('common:dataPush.create', 'Create Target'),
                    icon: <Plus className="h-4 w-4" />,
                    variant: 'outline' as const,
                    onClick: () => setPushTargetDialogOpen(true),
                  }]
                : []
            }
            actionsExtra={
              activeTab === 'data' ? (
                <div className="flex w-full min-w-0 items-center gap-2">
                  {sourceFilter}
                  <SearchInput
                    placeholder={t('data:search', 'Search data sources...')}
                    value={search}
                    onChange={setSearch}
                    pending={isSearchPending}
                    aria-label={t('data:search', 'Search data sources...')}
                    className="min-w-0 flex-1 md:w-[240px] md:flex-none"
                    // No autofocus on mobile: the input lifts into the sticky
                    // page header, so it would pop the keyboard over the list.
                    autoFocus={!isMobile}
                  />
                </div>
              ) : activeTab === 'push' ? (
                <SearchInput
                  value={pushSearch}
                  onChange={setPushSearch}
                  placeholder={t('common:dataPush.searchTargets', 'Search push targets...')}
                  aria-label={t('common:dataPush.searchTargets', 'Search push targets...')}
                  className="min-w-0 flex-1 md:w-[240px] md:flex-none"
                />
              ) : undefined
            }
          />
        }
        footer={
          activeTab === 'data' && totalCount > pageSize ? (
            <Pagination
              total={totalCount}
              pageSize={pageSize}
              currentPage={page}
              onPageChange={setPage}
              isLoading={loading}
            />
          ) : undefined
        }
      >
        <PageTabsContent value="data" activeTab={activeTab}>
          {dataTable}
        </PageTabsContent>
        <PageTabsContent value="push" activeTab={activeTab}>
          <PushTargetsTab searchQuery={pushSearch} />
        </PageTabsContent>
      </PageLayout>

      <FullScreenDialog
        open={!!selectedSource}
        onOpenChange={(open) => !open && setSelectedSource(null)}
      >
        <FullScreenDialogHeader
          icon={<Database className="h-5 w-5" />}
          iconBg="bg-info-light"
          iconColor="text-info"
          title={selectedSource?.field_display_name || ''}
          onClose={() => setSelectedSource(null)}
        />
        <FullScreenDialogContent>
          {selectedSource && (() => {
            // Value rendering is shared by the desktop side pane and the
            // mobile top strip — one definition, two mounts.
            const renderValue = () => (
              (() => {
            const v = selectedSource.current_value
            if (v === undefined || v === null) {
              return <span className="text-sm text-muted-foreground">{t('data:noData', 'No current data')}</span>
            }
            // Image base64
            if (typeof v === 'string' && isBase64Image(v)) {
              return <img src={getImageDataUrl(v) ?? undefined} alt="metric" className="max-h-32 rounded-lg object-contain" />
            }
            // Object/JSON: clamp to 5 lines + copy full value
            if (typeof v === 'object') {
              const jsonText = JSON.stringify(v, null, 2)
              const overflows = jsonText.split('\n').length > 5
              return (
                <div className="space-y-1">
                  <div className="flex items-start gap-2">
                    <pre className={cn(
                      "flex-1 min-w-0 font-mono text-sm whitespace-pre-wrap break-all",
                      overflows && "line-clamp-5"
                    )}>
                      {jsonText}
                    </pre>
                    {overflows && (
                      <button
                        type="button"
                        onClick={async () => {
                          try { await copyToClipboard(jsonText); setCopiedValue(true); setTimeout(() => setCopiedValue(false), 2000) } catch { /* clipboard unavailable */ }
                        }}
                        className="shrink-0 mt-0.5 text-muted-foreground hover:text-foreground"
                        title={t('common:copy', 'Copy')}
                      >
                        {copiedValue ? <Check className="h-3.5 w-3.5 text-success" /> : <Copy className="h-3.5 w-3.5" />}
                      </button>
                    )}
                  </div>
                </div>
              )
            }
            // String scalar: short → prominent, long/base64 → clamped code block + copy
            const str = String(v)
            const isLong = str.length > 80 || str.includes('\n')
            if (isLong) {
              const overflows = str.length > 200 || str.split('\n').length > 3
              return (
                <div className="space-y-1">
                  <div className="flex items-start gap-2">
                    <pre className={cn(
                      "flex-1 min-w-0 font-mono text-sm whitespace-pre-wrap break-all",
                      overflows && "line-clamp-3"
                    )}>
                      {str}
                    </pre>
                    {overflows && (
                      <button
                        type="button"
                        onClick={async () => {
                          try { await copyToClipboard(str); setCopiedValue(true); setTimeout(() => setCopiedValue(false), 2000) } catch { /* clipboard unavailable */ }
                        }}
                        className="shrink-0 mt-0.5 text-muted-foreground hover:text-foreground"
                        title={t('common:copy', 'Copy')}
                      >
                        {copiedValue ? <Check className="h-3.5 w-3.5 text-success" /> : <Copy className="h-3.5 w-3.5" />}
                      </button>
                    )}
                  </div>
                </div>
              )
            }
            // Short scalar: prominent display
            return (
              <div className="flex items-baseline gap-2 flex-wrap">
                <span className="font-mono text-2xl md:text-3xl font-semibold break-all">{str}</span>
                {selectedSource.unit && (
                  <span className="font-mono text-sm text-muted-foreground">{selectedSource.unit}</span>
                )}
              </div>
            )
              })()
            )
            const renderMeta = (compact: boolean) => (
              <div className={cn('flex flex-wrap items-center gap-x-2.5 gap-y-1 text-muted-foreground', compact ? 'text-xs mt-2' : 'text-xs')}>
                {selectedSource.data_type && (
                  <span className="rounded border border-border bg-card px-1.5 py-0.5 font-mono text-[11px] text-foreground">
                    {selectedSource.data_type}
                  </span>
                )}
                <span className="inline-flex items-center gap-1 tabular-nums">
                  <Clock className="h-3.5 w-3.5 shrink-0" />
                  {formatTime(selectedSource.last_update)}
                </span>
                {selectedSource.description && (
                  <span className="basis-full text-muted-foreground truncate" title={selectedSource.description}>
                    {selectedSource.description}
                  </span>
                )}
              </div>
            )
            const renderRangeStats = () => {
              if (!rangeStats || (rangeStats.min === null && rangeStats.max === null && rangeStats.avg === null)) {
                return null
              }
              const fmt = (v: number | null) => {
                if (v === null) return '—'
                const r = Math.round(v * 100) / 100
                return `${r}${selectedSource.unit ? ' ' + selectedSource.unit : ''}`
              }
              const cell = (label: string, v: number | null) => (
                <div key={label} className="min-w-0 rounded-xl border border-border bg-card px-3 py-2.5">
                  <p className="text-[11px] text-muted-foreground">{label}</p>
                  <p className="mt-0.5 truncate font-mono text-sm font-semibold tabular-nums text-foreground" title={fmt(v)}>
                    {fmt(v)}
                  </p>
                </div>
              )
              return (
                <div className="grid grid-cols-3 gap-2">
                  {cell(t('data:stats.min', 'Min'), rangeStats.min)}
                  {cell(t('data:stats.max', 'Max'), rangeStats.max)}
                  {cell(t('data:stats.avg', 'Avg'), rangeStats.avg)}
                </div>
              )
            }
            const rangeButtons: Array<{ value: string; label: string }> = [
              { value: '1h', label: t('data:range.1h', '1h') },
              { value: '6h', label: t('data:range.6h', '6h') },
              { value: '24h', label: t('data:range.24h', '24h') },
              { value: '7d', label: t('data:range.7d', '7d') },
            ]
            return (
              <>
                {/* Desktop side pane — subtle tinted rail anchoring current state & stats */}
                <aside className="hidden md:flex w-80 shrink-0 flex-col gap-4 border-r border-border bg-muted-20 p-5 overflow-y-auto">
                  {/* Source Identity Card */}
                  <div className="rounded-xl border border-border bg-card p-3.5 space-y-1.5">
                    <div className="flex items-center justify-between gap-2">
                      <span className="truncate text-sm font-medium text-foreground" title={selectedSource.source_display_name}>
                        {selectedSource.source_display_name}
                      </span>
                      <span className="shrink-0 rounded-md border border-border bg-muted-20 px-1.5 py-0.5 text-[11px] font-medium text-muted-foreground">
                        {selectedSource.source_type}
                      </span>
                    </div>
                    {selectedSource.field && (
                      <code className="block truncate font-mono text-xs text-muted-foreground" title={selectedSource.field}>
                        {selectedSource.field}
                      </code>
                    )}
                  </div>

                  {/* Current Value Card */}
                  <div className="rounded-xl border border-border bg-card p-4 space-y-2.5">
                    <p className="text-[11px] font-semibold uppercase tracking-wider text-muted-foreground">
                      {t('data:currentValue', 'Current Value')}
                    </p>
                    <div className="min-w-0">{renderValue()}</div>
                    <div className="border-t border-glass-border pt-2.5">
                      {renderMeta(false)}
                    </div>
                  </div>

                  {renderRangeStats()}
                </aside>

                <FullScreenDialogMain className="bg-background p-4 md:p-6">
                  {/* Mobile: value + stats strip above history */}
                  <div className="md:hidden mb-4 space-y-3">
                    <div className="rounded-xl border border-border bg-card p-4">
                      <div className="mb-2 flex items-center justify-between gap-2 text-xs text-muted-foreground">
                        <span className="truncate font-medium text-foreground">{selectedSource.source_display_name}</span>
                        <span className="shrink-0 rounded border border-border bg-muted-20 px-1.5 py-0.5 font-mono text-[11px]">
                          {selectedSource.source_type}
                        </span>
                      </div>
                      {renderValue()}
                      {renderMeta(true)}
                    </div>
                    {renderRangeStats()}
                  </div>
                  <div className="max-w-5xl mx-auto">
                {/* Tier 2: History (main body) */}
                <div>
                  <div className="flex flex-wrap items-center justify-between gap-2 mb-3.5">
                    <div className="flex items-center gap-2 text-sm font-semibold text-foreground">
                      <History className="h-4 w-4 text-muted-foreground" strokeWidth={1.75} />
                      <span>{t('data:history', 'History')}</span>
                      {tableTotal > 0 && (
                        <span className="rounded-full border border-border bg-muted-20 px-2 py-0.5 text-[11px] font-medium tabular-nums text-muted-foreground">
                          {tableTotal}
                        </span>
                      )}
                    </div>
                    <div
                      role="tablist"
                      aria-label={t('data:history', 'History')}
                      className="inline-flex items-center gap-0.5 rounded-lg border border-border bg-muted-20 p-0.5"
                    >
                      {rangeButtons.map((btn) => {
                        const active = historyRange === btn.value
                        return (
                          <button
                            key={btn.value}
                            type="button"
                            role="tab"
                            aria-selected={active}
                            onClick={() => setHistoryRange(btn.value)}
                            className={cn(
                              "h-7 min-h-0 rounded-md px-2.5 text-xs font-medium transition-colors",
                              active
                                ? "border border-border bg-card text-foreground shadow-xs"
                                : "border border-transparent text-muted-foreground hover:text-foreground"
                            )}
                          >
                            {btn.label}
                          </button>
                        )
                      })}
                    </div>
                  </div>

                  {(() => {
                    // Numeric metrics get a trend chart first — the raw table
                    // below stays for exact values. Theming follows the
                    // dashboard chart conventions (muted grid/axis, no axis
                    // lines) so the two surfaces read as one system.
                    const numeric = (selectedSource.data_type === 'integer' || selectedSource.data_type === 'float')
                    const points = numeric
                      ? chartData
                          .map(p => ({ ts: toEpochMs(p.timestamp), v: typeof p.value === 'number' ? p.value : Number(p.value) }))
                          .filter(p => Number.isFinite(p.v))
                          .sort((a, b) => a.ts - b.ts)
                      : []
                    const chartTruncated = chartTotal !== null && chartTotal > chartData.length
                    if (!historyLoading && !historyError && points.length >= 2) {
                      const labelFmt = (ts: number) => {
                        // Telemetry timestamps are unix seconds; the ×1000
                        // heuristic matches formatTimestamp in this file.
                        const d = new Date(ts < 1e12 ? ts * 1000 : ts)
                        const hm = `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`
                        return historyRange === '7d' || historyRange === '24h'
                          ? `${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')} ${hm}`
                          : hm
                      }
                      return (
                        <div className="rounded-xl border border-border bg-card p-4 mb-4">
                          {chartTruncated && (
                            <p className="text-xs text-muted-foreground mb-2">
                              {t('data:chartTruncated', 'Showing the latest {{count}} points', { count: chartData.length })}
                            </p>
                          )}
                          <ResponsiveContainer width="100%" height={280}>
                            <AreaChart data={points} margin={{ top: 4, right: 8, bottom: 0, left: 0 }}>
                              <defs>
                                <linearGradient id="historyAreaGrad" x1="0" y1="0" x2="0" y2="1">
                                  <stop offset="0%" stopColor="var(--primary)" stopOpacity={0.25} />
                                  <stop offset="100%" stopColor="var(--primary)" stopOpacity={0.02} />
                                </linearGradient>
                              </defs>
                              <CartesianGrid vertical={false} strokeDasharray="4 4" className="stroke-muted" />
                              <XAxis
                                dataKey="ts"
                                type="number"
                                domain={['dataMin', 'dataMax']}
                                scale="time"
                                tickFormatter={labelFmt}
                                axisLine={false}
                                tickLine={false}
                                tickMargin={8}
                                tick={{ fill: 'var(--muted-foreground)', fontSize: 10 }}
                                interval="preserveStartEnd"
                                minTickGap={40}
                              />
                              <YAxis
                                axisLine={false}
                                tickLine={false}
                                tickMargin={8}
                                width={40}
                                tick={{ fill: 'var(--muted-foreground)', fontSize: 10 }}
                                domain={['auto', 'auto']}
                              />
                              <Tooltip
                                contentStyle={{
                                  backgroundColor: 'var(--popover)',
                                  border: '1px solid var(--border)',
                                  borderRadius: 8,
                                  fontSize: 12,
                                  color: 'var(--foreground)',
                                }}
                                labelFormatter={(ts) => formatTimestamp(Number(ts))}
                                formatter={(value) => [`${value}${selectedSource.unit ? ' ' + selectedSource.unit : ''}`, selectedSource.field_display_name || '']}
                              />
                              <Area
                                type="monotone"
                                dataKey="v"
                                stroke="var(--primary)"
                                strokeWidth={2}
                                fill="url(#historyAreaGrad)"
                                connectNulls
                                isAnimationActive={false}
                                dot={points.length <= 20}
                              />
                            </AreaChart>
                          </ResponsiveContainer>
                        </div>
                      )
                    }
                    return null
                  })()}

                  {historyLoading ? (
                    <div className="flex items-center justify-center h-32 text-muted-foreground">
                      <Loader2 className="h-4 w-4 animate-spin mr-2" />
                      <span className="text-xs">{t('common:loading', 'Loading...')}</span>
                    </div>
                  ) : tableData.length > 0 ? (() => {
                    // Hide the Quality column when no row has a non-null value — it's
                    // usually empty in practice and wastes horizontal space.
                    const hasQuality = tableData.some(p => p.quality !== null)
                    const columns: TableColumn[] = [
                      { key: 'timestamp', label: t('data:timestamp', 'Timestamp'), width: '180px' },
                      { key: 'value', label: t('data:value', 'Value') },
                      ...(hasQuality ? [{ key: 'quality', label: t('data:quality', 'Quality'), width: '80px', align: 'right' as const }] : []),
                    ]
                    // The server already returns this page's window in ASC order
                    // (newest-first pagination with offset) — reverse for display
                    // so page 1 leads with the newest records.
                    const pagedHistoryData = [...tableData].sort((a, b) => toEpochMs(b.timestamp) - toEpochMs(a.timestamp))
                    return (
                      <>
                      <ResponsiveTable
                        columns={columns}
                        data={pagedHistoryData as unknown as Record<string, unknown>[]}
                        rowKey={(row) => String((row as { timestamp: number }).timestamp)}
                        renderCell={(columnKey, rowData) => {
                          const point = rowData as { timestamp: number; value: unknown; quality: number | null }
                          switch (columnKey) {
                            case 'timestamp':
                              return (
                                <span className="font-mono text-xs text-muted-foreground whitespace-nowrap">
                                  {formatTimestamp(point.timestamp)}
                                </span>
                              )
                            case 'value':
                              if (typeof point.value === 'string' && isBase64Image(point.value)) {
                                return (
                                  <img
                                    src={getImageDataUrl(point.value) ?? undefined}
                                    alt="metric"
                                    className="h-10 w-10 object-cover rounded shrink-0"
                                  />
                                )
                              }
                              return (
                                <span
                                  className="font-mono text-xs truncate min-w-0"
                                  title={formatHistoryValue(point.value)}
                                >
                                  {formatHistoryValue(point.value)}
                                </span>
                              )
                            case 'quality':
                              return (
                                <span className="font-mono text-xs text-muted-foreground text-right">
                                  {point.quality !== null ? (point.quality * 100).toFixed(0) + '%' : '—'}
                                </span>
                              )
                            default:
                              return null
                          }
                        }}
                      />
                      {tableTotal > historyPageSize && (
                        <div className="mt-3 flex justify-center">
                          <Pagination
                            total={tableTotal}
                            pageSize={historyPageSize}
                            currentPage={historyPage}
                            onPageChange={setHistoryPage}
                            isLoading={historyLoading}
                            hideOnMobile={false}
                          />
                        </div>
                      )}
                      </>
                    )
                  })() : historyError ? (
                    <div className="flex flex-col items-center justify-center py-12 text-muted-foreground">
                      <AlertTriangle className="h-8 w-8 mb-2 text-warning" />
                      <p className="text-xs">{t('data:historyLoadFailed', 'Failed to load historical data')}</p>
                      <Button
                        variant="outline"
                        size="sm"
                        className="mt-3"
                        onClick={() => setHistoryRetryTick(t => t + 1)}
                      >
                        <RefreshCw className="h-4 w-4 mr-1" />
                        {t('data:retry', 'Retry')}
                      </Button>
                    </div>
                  ) : (
                    <div className="flex flex-col items-center justify-center py-8 rounded-xl border border-dashed text-muted-foreground">
                      <History className="h-6 w-6 mb-2 opacity-30" />
                      <p className="text-xs">{t('data:noHistory', 'No historical data available for this period')}</p>
                    </div>
                  )}
                </div>
                  </div>
                </FullScreenDialogMain>
              </>
            )
          })()}
        </FullScreenDialogContent>
      </FullScreenDialog>

      <ExportDataDialog
        open={!!exportSource}
        onOpenChange={(open) => !open && setExportSource(null)}
        source={exportSource}
      />
    </>
  )
}
