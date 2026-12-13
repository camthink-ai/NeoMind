/**
 * PushTargetsTab - Data Push targets displayed with ResponsiveTable.
 * Follows the project design system patterns.
 */

import { useEffect, useState, useCallback } from 'react'
import { useStore } from '@/store'
import { useDataVersion } from '@/hooks/useDataVersion'
import { useTranslation } from 'react-i18next'
import { useIsMobile } from '@/hooks/useMobile'
import { ResponsiveTable, type TableColumn, type TableRowAction, EmptyState, Pagination } from '@/components/shared'
import { Play, Square, FlaskConical, FileText, Pencil, Trash2, Loader2, Globe, Radio } from 'lucide-react'
import { Badge } from '@/components/ui/badge'
import { textMini } from '@/design-system/tokens/typography'
import { cn } from '@/lib/utils'
import { notifySuccess, notifyError } from '@/lib/notify'
import { confirm } from '@/components/ui/use-confirm'
import type { PushTarget } from '@/types'
import { DeliveryHistoryPanel } from './DeliveryHistoryPanel'
import { PushTargetDialog } from './PushTargetDialog'

const PAGE_SIZE = 10

export function PushTargetsTab({ searchQuery = '' }: { searchQuery?: string } = {}) {
  const { t } = useTranslation()
  const isMobile = useIsMobile()
  const isAdmin = useStore((s) => s.user?.role === 'admin')
  const {
    pushTargets,
    pushTargetsLoading,
    fetchPushTargets,
    deletePushTarget,
    startPushTarget,
    stopPushTarget,
    testPushTarget,
    setEditingPushTarget,
    setPushTargetDialogOpen: _setPushTargetDialogOpen,
  } = useStore()

  const [logsTargetId, setLogsTargetId] = useState<string | null>(null)
  const [testingId, setTestingId] = useState<string | null>(null)
  const [togglingId, setTogglingId] = useState<string | null>(null)
  const [page, setPage] = useState(1)

  const dataVersion = useDataVersion('data-push')
  useEffect(() => {
    fetchPushTargets()
  }, [fetchPushTargets, dataVersion])

  const handleToggle = useCallback(async (target: PushTarget) => {
    if (togglingId === target.id) return
    setTogglingId(target.id)
    try {
      if (target.enabled) {
        // Stop interrupts the downstream data stream — confirm before executing.
        // Start is harmless and runs immediately (no confirm, asymmetric by design).
        const ok = await confirm({
          title: t('common:dataPush.confirmStop', 'Stop this push target?'),
          description: target.name,
          confirmText: t('common:dataPush.stop', 'Stop'),
          cancelText: t('common:cancel', 'Cancel'),
          variant: 'default',
        })
        if (!ok) return
        const success = await stopPushTarget(target.id)
        if (success) {
          notifySuccess(t('common:dataPush.stopped', 'Stopped'), target.name)
        } else {
          notifyError(t('common:dataPush.stopFailed', 'Stop failed'), target.name)
        }
      } else {
        const success = await startPushTarget(target.id)
        if (success) {
          notifySuccess(t('common:dataPush.started', 'Started'), target.name)
        } else {
          notifyError(t('common:dataPush.startFailed', 'Start failed'), target.name)
        }
      }
    } finally {
      setTogglingId((curr) => (curr === target.id ? null : curr))
    }
  }, [togglingId, startPushTarget, stopPushTarget, t])

  const handleTest = useCallback(async (id: string, name: string) => {
    setTestingId(id)
    try {
      const result = await testPushTarget(id)
      if (result && result.status === 'success') {
        notifySuccess(
          t('common:dataPush.testSuccess', 'Test Successful'),
          t('common:dataPush.testSuccessDesc', { defaultValue: '{{name}} responded successfully', name })
        )
      } else {
        const errorDesc = result?.error
          ? `${name}: ${result.error}`
          : t('common:dataPush.testFailedDesc', { defaultValue: '{{name}} test returned no response', name })
        notifyError(
          t('common:dataPush.testFailed', 'Test Failed'),
          errorDesc
        )
      }
    } catch {
      notifyError(
        t('common:dataPush.testFailed', 'Test Failed'),
        t('common:dataPush.testFailedDesc', { defaultValue: '{{name}} test returned no response', name })
      )
    } finally {
      setTestingId(null)
    }
  }, [testPushTarget, t])

  const handleDelete = useCallback(async (target: PushTarget) => {
    const confirmed = await confirm({
      title: t('common:dataPush.confirmDelete', 'Delete this push target?'),
      description: target.name,
      confirmText: t('common:dataPush.delete', 'Delete'),
      cancelText: t('common:cancel', 'Cancel'),
      variant: 'destructive',
    })
    if (!confirmed) return
    const ok = await deletePushTarget(target.id)
    if (ok) {
      notifySuccess(t('common:dataPush.deleted', 'Deleted'), target.name)
    }
  }, [deletePushTarget, t])

  const columns: TableColumn[] = [
    { key: 'name', label: t('common:dataPush.name', 'Name'), width: '22%' },
    { key: 'target_type', label: t('common:dataPush.targetType', 'Type'), width: '10%' },
    { key: 'status', label: t('common:dataPush.status', 'Status'), width: '8%' },
    { key: 'schedule', label: t('common:dataPush.schedule', 'Schedule'), width: '15%' },
    { key: 'sources', label: t('common:dataPush.sourcePatterns', 'Sources'), width: '25%' },
    { key: 'updated', label: t('common:dataPush.updated', 'Updated'), width: '12%' },
    { key: 'actions', label: '', width: '8%' },
  ]

  const renderCell = (columnKey: string, target: PushTarget) => {
    switch (columnKey) {
      case 'name':
        return (
          <div className="flex items-center gap-2.5">
            <div className={cn(
              "w-8 h-8 rounded-lg flex items-center justify-center shrink-0",
              target.enabled
                ? "bg-success-light text-success"
                : "bg-muted text-muted-foreground"
            )}>
              {target.target_type === 'webhook'
                ? <Globe className="h-4 w-4" />
                : <Radio className="h-4 w-4" />}
            </div>
            <div className="min-w-0 flex-1">
              <div className="truncate text-sm font-medium" title={target.name}>{target.name}</div>
              <code className={cn(textMini, "block min-w-0 truncate font-mono text-muted-foreground")}>
                {target.id.slice(0, 8)}
              </code>
            </div>
          </div>
        )
      case 'target_type':
        return (
          <Badge variant="outline" className={cn(textMini, "h-6 uppercase")}>
            {target.target_type}
          </Badge>
        )
      case 'status':
        return (
          <div className="flex items-center gap-1.5">
            <div className={cn(
              "h-2 w-2 rounded-full",
              target.enabled ? "bg-success" : "bg-muted-foreground"
            )} />
            <span className={cn(textMini, target.enabled ? "text-success" : "text-muted-foreground")}>
              {target.enabled ? t('common:dataPush.running', 'Running') : t('common:dataPush.stopped', 'Stopped')}
            </span>
          </div>
        )
      case 'schedule':
        return (
          <span className={cn(textMini, "text-muted-foreground")}>
            {target.schedule.type === 'event_driven'
              ? t('common:dataPush.eventDriven', 'Event-driven')
              : t('common:dataPush.interval', { defaultValue: 'Every {{secs}}s', secs: target.schedule.interval_secs })}
          </span>
        )
      case 'sources':
        return (
          <span className={cn(textMini, "text-muted-foreground truncate block max-w-[250px]")}>
            {target.data_filter.source_patterns.length > 0
              ? target.data_filter.source_patterns.join(', ')
              : t('common:dataPush.allSources', 'All sources')}
          </span>
        )
      case 'updated':
        return (
          <span className={cn(textMini, "text-muted-foreground")}>
            {new Date(target.updated_at * 1000).toLocaleDateString()}
          </span>
        )
      default:
        return null
    }
  }

  const actions: TableRowAction<PushTarget>[] = [
    ...(isAdmin
      ? [
          {
            label: t('common:dataPush.start', 'Start'),
            icon: <Play className="h-4 w-4" />,
            show: (row: PushTarget) => !row.enabled,
            disabled: (row: PushTarget) => togglingId === row.id,
            onClick: (target: PushTarget) => handleToggle(target),
          },
          {
            label: t('common:dataPush.stop', 'Stop'),
            icon: <Square className="h-4 w-4" />,
            show: (row: PushTarget) => row.enabled,
            disabled: (row: PushTarget) => togglingId === row.id,
            onClick: (target: PushTarget) => handleToggle(target),
          },
          {
            label: t('common:dataPush.test', 'Test'),
            icon: (row: PushTarget) =>
              testingId === row.id ? <Loader2 className="h-4 w-4 animate-spin" /> : <FlaskConical className="h-4 w-4" />,
            disabled: (row: PushTarget) => testingId === row.id,
            onClick: (target: PushTarget) => handleTest(target.id, target.name),
          },
        ]
      : []),
    {
      label: t('common:dataPush.logs', 'Logs'),
      icon: <FileText className="h-4 w-4" />,
      onClick: (target) => setLogsTargetId(target.id),
    },
    ...(isAdmin
      ? [
          {
            label: t('common:dataPush.edit', 'Edit'),
            icon: <Pencil className="h-4 w-4" />,
            onClick: (target: PushTarget) => setEditingPushTarget(target),
          },
          {
            label: t('common:dataPush.delete', 'Delete'),
            icon: <Trash2 className="h-4 w-4" />,
            variant: 'destructive' as const,
            onClick: (target: PushTarget) => handleDelete(target),
          },
        ]
      : []),
  ]

  // Pagination
  useEffect(() => {
    const maxPage = Math.ceil(pushTargets.length / PAGE_SIZE) || 1
    setPage((prev) => (prev > maxPage ? maxPage : prev))
  }, [pushTargets.length])

  // List search — client-side over the full target array (the table is
  // client-paginated, so the filter sits BEFORE the pagination slice).
  // The input lives in the page tab bar, to the left of the create button.
  const filteredTargets = (() => {
    const q = searchQuery.trim().toLowerCase()
    if (!q) return pushTargets
    return pushTargets.filter((target) => {
      const endpoint = typeof target.config?.endpoint === 'string' ? target.config.endpoint : ''
      const url = typeof target.config?.url === 'string' ? target.config.url : ''
      const broker = typeof target.config?.broker === 'string' ? target.config.broker : ''
      const topic = typeof target.config?.topic === 'string' ? target.config.topic : ''
      const patterns = target.data_filter?.source_patterns?.join(' ') ?? ''
      return [target.name, target.target_type, endpoint, url, broker, topic, patterns]
        .some((field) => field?.toLowerCase().includes(q))
    })
  })()
  useEffect(() => { setPage(1) }, [searchQuery])

  // Mobile infinite scroll: cumulative slice (0 to current page) so previous items stay
  // visible as the user scrolls. Desktop: current-page slice only. Matches automation.tsx.
  const paginatedTargets = isMobile
    ? filteredTargets.slice(0, page * PAGE_SIZE)
    : filteredTargets.slice((page - 1) * PAGE_SIZE, page * PAGE_SIZE)

  return (
    <div className="space-y-4">
      {/* Table */}
      <ResponsiveTable
        columns={columns}
        data={paginatedTargets}
        renderCell={renderCell}
        rowKey={(row: PushTarget) => row.id}
        onRowClick={isAdmin ? (row: PushTarget) => setEditingPushTarget(row) : undefined}
        actions={actions}
        loading={pushTargetsLoading}
        flexHeight
        renderMobileBody={(rowData) => {
          // Tailored mobile body: type + status + updated as one meta row,
          // schedule + source patterns below — not a key-value dump.
          const target = rowData as PushTarget
          return (
            <div className="space-y-2">
              <div className="flex items-center gap-1.5 flex-wrap">
                <Badge variant="outline" className={cn(textMini, "h-6 uppercase")}>
                  {target.target_type}
                </Badge>
                <span className={cn("flex items-center gap-1.5", textMini, target.enabled ? "text-success" : "text-muted-foreground")}>
                  <span className={cn(
                    "h-2 w-2 rounded-full",
                    target.enabled ? "bg-success" : "bg-muted-foreground"
                  )} />
                  {target.enabled ? t('common:dataPush.running', 'Running') : t('common:dataPush.stopped', 'Stopped')}
                </span>
                <span className={cn(textMini, "text-muted-foreground ml-auto")}>
                  {new Date(target.updated_at * 1000).toLocaleDateString()}
                </span>
              </div>
              <div className="flex min-w-0 items-center gap-1.5">
                <span className={cn(textMini, "shrink-0 text-muted-foreground")}>
                  {target.schedule.type === 'event_driven'
                    ? t('common:dataPush.eventDriven', 'Event-driven')
                    : t('common:dataPush.interval', { defaultValue: 'Every {{secs}}s', secs: target.schedule.interval_secs })}
                </span>
                <span className="shrink-0 text-muted-foreground">·</span>
                <span className={cn(textMini, "min-w-0 flex-1 truncate text-muted-foreground")}>
                  {target.data_filter.source_patterns.length > 0
                    ? target.data_filter.source_patterns.join(', ')
                    : t('common:dataPush.allSources', 'All sources')}
                </span>
              </div>
            </div>
          )
        }}
        emptyState={
          <EmptyState
            title={t('common:dataPush.empty', 'No push targets configured')}
            description={t('common:dataPush.emptyHint', 'Create a push target to forward data to external systems')}
          />
        }
      />

      {/* Pagination */}
      {filteredTargets.length > PAGE_SIZE && (
        <Pagination
          total={filteredTargets.length}
          pageSize={PAGE_SIZE}
          currentPage={page}
          onPageChange={setPage}
        />
      )}

      {/* Delivery History Dialog */}
      <DeliveryHistoryPanel
        targetId={logsTargetId || ''}
        open={!!logsTargetId}
        onOpenChange={(open) => { if (!open) setLogsTargetId(null) }}
      />

      {/* Create/Edit Dialog */}
      {isAdmin && <PushTargetDialog />}
    </div>
  )
}
