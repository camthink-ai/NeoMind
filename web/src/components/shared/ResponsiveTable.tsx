/**
 * ResponsiveTable Component
 *
 * Desktop: Shows a standard table layout
 * Mobile: Shows cards with better readability
 */

import { isValidElement, type ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { Card } from '@/components/ui/card'
import { IconButton } from '@/components/ui/button'
import { tableHeadClass, tableCellClass, tableRowClass } from '@/components/ui/table-styles'
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from '@/components/ui/dropdown-menu'
import { MoreVertical } from 'lucide-react'
import { Skeleton } from '@/components/ui/skeleton'
import { EmptyStateCompact } from '@/components/shared/EmptyState'
import { cn } from '@/lib/utils'
import { textMini } from "@/design-system/tokens/typography"

export interface TableColumn {
  key: string
  label: string | ReactNode
  /** CSS width (e.g. 28%, 180px) or legacy Tailwind sizing classes. */
  width?: string
  align?: 'left' | 'center' | 'right'
  className?: string
}

export interface TableRowAction<T = Record<string, unknown>> {
  label: string
  icon?: ReactNode | ((rowData: T) => ReactNode)
  onClick: (rowData: T) => void
  variant?: 'default' | 'destructive'
  disabled?: boolean | ((rowData: T) => boolean)
  show?: (rowData: T) => boolean
}

export interface ResponsiveTableProps<T = Record<string, unknown>> {
  columns: TableColumn[]
  data: T[]
  renderCell: (columnKey: string, rowData: T) => ReactNode
  rowKey: (rowData: T) => string
  actions?: TableRowAction<T>[]
  onRowClick?: (rowData: T) => void
  className?: string
  loading?: boolean
  emptyState?: ReactNode
  getRowClassName?: (rowData: T) => string
  /** Enable sticky header for table */
  stickyHeader?: boolean
  /** Max height for table body scrolling (e.g., '400px', 'calc(100vh-200px)') */
  maxHeight?: string
  /** Use flex mode to fill parent container height (disables maxHeight) */
  flexHeight?: boolean
  /** Custom mobile card body renderer. When provided, replaces the default
   *  key-value list rendering for mobile cards. The card header (first
   *  column + actions menu) and outer Card chrome remain unchanged.
   *  Use this when the default key-value layout produces asymmetric or
   *  truncated content (e.g., multi-line cells, centered badges, mixed
   *  cell shapes in one row). */
  renderMobileBody?: (rowData: T) => ReactNode
  /** Extra content rendered in the top-right of the mobile card header.
   *  Occupies the same slot as the actions menu (and is hidden if actions
   *  are present). Useful for surfacing a status badge or chevron when
   *  the table has no row actions but the right side of the header would
   *  otherwise be empty. */
  renderMobileHeaderExtra?: (rowData: T) => ReactNode
}

// Keep existing Tailwind widths while accepting the CSS values used by page columns.
function columnWidth(width?: string) {
  const isCssWidth = width && /^(?:\d|\.|calc\(|clamp\(|min\(|max\(|var\(|auto$|fit-content$|max-content$|min-content$)/.test(width)
  return isCssWidth ? { style: { width } } : { className: width }
}

/**
 * Render column label as ReactNode
 */
function renderColumnLabel(label: string | ReactNode): ReactNode {
  return label
}

function resolveActionIcon<T>(action: TableRowAction<T>, rowData: T): ReactNode {
  return typeof action.icon === 'function' ? action.icon(rowData) : action.icon
}

function resolveActionDisabled<T>(action: TableRowAction<T>, rowData: T): boolean | undefined {
  return typeof action.disabled === 'function' ? action.disabled(rowData) : action.disabled
}

/**
 * Responsive table component
 * Desktop: Standard table
 * Mobile: Card layout
 */
export function ResponsiveTable<T extends object>({
  columns,
  data,
  renderCell,
  rowKey,
  actions,
  onRowClick,
  className,
  loading,
  emptyState,
  getRowClassName,
  stickyHeader = true,
  maxHeight: _maxHeight = 'calc(100vh - 280px)',
  flexHeight: _flexHeight = false,
  renderMobileBody,
  renderMobileHeaderExtra,
}: ResponsiveTableProps<T>) {
  const { t } = useTranslation('common')
  // Show empty state only on mobile when no data
  const _showEmptyState = data.length === 0 && !loading

  // Default empty state — uses shared EmptyStateCompact for consistency
  const defaultEmpty = (
    <EmptyStateCompact
      title={t('noData', { defaultValue: 'No data available' })}
    />
  )

  if (loading) {
    const skeletonRows = 7
    const skeletonWidths = ['w-3/4', 'w-1/2', 'w-2/3', 'w-3/5', 'w-2/5']
    return (
      <>
        {/* Desktop skeleton — wrapper scrolls internally when the table
            outgrows it (min-w-full keeps the table filling the container) */}
        <div className="hidden md:block w-full overflow-x-auto rounded-xl border border-border bg-card">
          <table className={cn("min-w-full caption-bottom text-sm tabular-nums", className)}>
            <thead className="bg-card [&_tr]:border-b [&_tr]:border-glass-border">
              <tr>
                {columns.map((column) => (
                  <th
                    key={column.key}
                    scope="col"
                    style={columnWidth(column.width).style}
                    className={cn(
                      tableHeadClass,
                      column.align === 'center' && 'text-center',
                      column.align === 'right' && 'text-right',
                      !column.align && 'text-left',
                      columnWidth(column.width).className
                    )}
                  >
                    {renderColumnLabel(column.label)}
                  </th>
                ))}
                {actions && actions.length > 0 && (
                  <th className="w-14 bg-card last:pr-5"></th>
                )}
              </tr>
            </thead>
            <tbody className="[&_tr:last-child]:border-0">
              {Array.from({ length: skeletonRows }).map((_, i) => (
                <tr key={i} className="border-b border-glass-border">
                  {columns.map((column, colIdx) => (
                    <td key={column.key} className={tableCellClass}>
                      <div className={cn(
                        "flex min-h-8 items-center",
                        column.align === 'center' && 'justify-center',
                        column.align === 'right' && 'justify-end',
                      )}>
                        <Skeleton className={cn("h-4", skeletonWidths[(i + colIdx) % skeletonWidths.length])} />
                      </div>
                    </td>
                  ))}
                  {actions && actions.length > 0 && (
                    <td className={cn(tableCellClass, "text-right")}>
                      <div className="flex justify-end">
                        <Skeleton className="h-4 w-5 rounded" />
                      </div>
                    </td>
                  )}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        {/* Mobile skeleton */}
        <div className="space-y-2 md:hidden">
          {Array.from({ length: 4 }).map((_, i) => (
            <div key={i} className="rounded-2xl border border-border bg-card px-4 py-3.5">
              <div>
                <Skeleton className="h-4 w-1/3" />
              </div>
              <div className="mt-3 space-y-2">
                {columns.slice(1).map((column) => (
                  <div key={column.key} className="flex items-center justify-between gap-3">
                    <Skeleton className="h-3 w-24 shrink-0" />
                    <Skeleton className="h-4 flex-1 max-w-[60%]" />
                  </div>
                ))}
              </div>
            </div>
          ))}
        </div>
      </>
    )
  }

  return (
    <>
      {/* Desktop Table - w-full wrapper scrolls internally (overflow-x-auto)
          when the table outgrows it; min-w-full keeps the table filling the
          container width so it adapts to window resizes */}
      <div className="hidden md:block w-full overflow-x-auto rounded-xl border border-border bg-card">
        <table className={cn("min-w-full caption-bottom text-sm tabular-nums", className)}>
          <thead className={cn(
            "bg-card [&_tr]:border-b [&_tr]:border-glass-border",
            stickyHeader && "sticky top-0 z-10"
          )}>
            <tr>
              {columns.map((column) => (
                <th
                  key={column.key}
                  scope="col"
                  style={columnWidth(column.width).style}
                  className={cn(
                    tableHeadClass,
                    column.align === 'center' && 'text-center',
                    column.align === 'right' && 'text-right',
                    !column.align && 'text-left',
                    columnWidth(column.width).className
                  )}
                >
                  {renderColumnLabel(column.label)}
                </th>
              ))}
              {actions && actions.length > 0 && (
                <th className="w-14 bg-card last:pr-5"></th>
              )}
            </tr>
          </thead>
          <tbody className="[&_tr:last-child]:border-0">
            {data.length === 0 ? (
              <tr>
                <td colSpan={columns.length + (actions && actions.length > 0 ? 1 : 0)} className="px-4 py-12">
                  <div className="flex flex-col items-center justify-center text-center">
                    {emptyState || defaultEmpty}
                  </div>
                </td>
              </tr>
            ) : (
              data.map((rowData) => {
                const rowClass = getRowClassName?.(rowData)
                const visibleActions = actions?.filter(a => a.show?.(rowData) !== false)

                return (
                  <tr
                    key={rowKey(rowData)}
                    className={cn(
                      tableRowClass,
                      onRowClick && 'cursor-pointer',
                      rowClass
                    )}
                    onClick={() => onRowClick?.(rowData)}
                  >
                    {columns.map((column) => (
                      <td
                        key={column.key}
                        className={cn(
                          tableCellClass,
                          column.align === 'center' && 'text-center',
                          column.align === 'right' && 'text-right',
                          !column.align && 'text-left',
                          column.className
                        )}
                      >
                        <div className={cn(
                          "flex items-center min-h-[32px]",
                          column.align === 'center' && 'justify-center',
                          column.align === 'right' && 'justify-end',
                          (!column.align || column.align === 'left') && 'justify-start',
                        )}>
                          {renderCell(column.key, rowData)}
                        </div>
                      </td>
                    ))}
                    {actions && actions.length > 0 && (
                      <td className={cn(tableCellClass, "text-right")} onClick={(e) => e.stopPropagation()}>
                        {!!visibleActions?.length && <DropdownMenu>
                          <DropdownMenuTrigger asChild>
                            <IconButton
                              size="sm"
                              aria-label={t('actions', { defaultValue: 'Actions' })}
                              className="opacity-50 transition-opacity group-hover/row:opacity-100 focus-visible:opacity-100 data-[state=open]:opacity-100"
                              onClick={(e) => e.stopPropagation()}
                            >
                              <MoreVertical className="h-4 w-4" />
                            </IconButton>
                          </DropdownMenuTrigger>
                          <DropdownMenuContent align="end" className="w-[160px]">
                            {visibleActions.map((action, idx) => {
                              const icon = resolveActionIcon(action, rowData)
                              return (
                                <DropdownMenuItem
                                  key={idx}
                                  onClick={(e) => {
                                    e.stopPropagation()
                                    action.onClick(rowData)
                                  }}
                                  className={cn(
                                    "gap-2",
                                    action.variant === 'destructive' && 'text-error focus:text-error'
                                  )}
                                  disabled={resolveActionDisabled(action, rowData)}
                                >
                                  {icon && <span className="h-4 w-4 shrink-0">{icon}</span>}
                                  <span>{action.label}</span>
                                </DropdownMenuItem>
                              )
                            })}
                          </DropdownMenuContent>
                        </DropdownMenu>}
                      </td>
                    )}
                  </tr>
                )
              })
            )}
          </tbody>
        </table>
      </div>

      {/* Mobile card list — every record owns a clear surface, with one
          consistent radius, border and vertical rhythm across pages. */}
      <div className="space-y-2 md:hidden">
        {data.length === 0 ? (
          <div className="py-8">
              {emptyState || defaultEmpty}
          </div>
        ) : (
          data.map((rowData) => {
            const rowClass = getRowClassName?.(rowData)
            const visibleActions = actions?.filter(a => a.show?.(rowData) !== false)

            return (
              <div
                key={rowKey(rowData)}
                role={onRowClick ? "button" : undefined}
                tabIndex={onRowClick ? 0 : undefined}
                className={cn(
                  'animate-fade-in-up rounded-2xl border border-border bg-card px-4 py-3.5 transition-colors',
                  onRowClick && 'cursor-pointer active:bg-muted',
                  rowClass
                )}
                onClick={() => onRowClick?.(rowData)}
                onKeyDown={(e) => {
                  if (!onRowClick || (e.key !== 'Enter' && e.key !== ' ')) return
                  e.preventDefault()
                  onRowClick(rowData)
                }}
              >
                {/* Card Header - First column as title. Flat single-surface
                    card: no banded header strip — the grey band read as
                    admin-table chrome and isn't part of the app's card
                    language (AgentCard & co. are single-surface). */}
                <div>
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2 min-w-0 flex-1 overflow-hidden">
                      <div className="min-w-0 flex-1 truncate">
                        {renderCell(columns[0].key, rowData)}
                      </div>
                    </div>
                    {visibleActions?.length === 1 ? (
                      <IconButton
                        size="sm"
                        className={cn(
                          "shrink-0 hover:bg-muted",
                          visibleActions[0].variant === 'destructive' && "text-error"
                        )}
                        onClick={(e) => {
                          e.stopPropagation()
                          visibleActions[0].onClick(rowData)
                        }}
                        disabled={resolveActionDisabled(visibleActions[0], rowData)}
                        aria-label={visibleActions[0].label}
                        title={visibleActions[0].label}
                      >
                        {resolveActionIcon(visibleActions[0], rowData)}
                      </IconButton>
                    ) : visibleActions && visibleActions.length > 1 ? (
                      <DropdownMenu>
                        <DropdownMenuTrigger asChild>
                          <IconButton
                            size="sm"
                            className="shrink-0 hover:bg-muted"
                            onClick={(e) => e.stopPropagation()}
                            aria-label={t('actions', { defaultValue: 'Actions' })}
                          >
                            <MoreVertical className="h-4 w-4" />
                          </IconButton>
                        </DropdownMenuTrigger>
                        <DropdownMenuContent align="end" className="w-[160px]">
                          {visibleActions.map((action, idx) => {
                            const icon = resolveActionIcon(action, rowData)
                            return (
                              <DropdownMenuItem
                                key={idx}
                                onClick={(e) => {
                                  e.stopPropagation()
                                  action.onClick(rowData)
                                }}
                                className={cn(
                                  "gap-2",
                                  action.variant === 'destructive' && 'text-error focus:text-error'
                                )}
                                disabled={resolveActionDisabled(action, rowData)}
                              >
                                {icon && <span className="h-4 w-4 shrink-0">{icon}</span>}
                                <span>{action.label}</span>
                              </DropdownMenuItem>
                            )
                          })}
                        </DropdownMenuContent>
                      </DropdownMenu>
                    ) : renderMobileHeaderExtra ? (
                      <div className="shrink-0">
                        {renderMobileHeaderExtra(rowData)}
                      </div>
                    ) : null}
                  </div>
                </div>

                {/* Card Body - Other columns as key-value pairs, OR a custom
                    layout when renderMobileBody is provided. The default
                    key-value list breaks for tables that mix multi-line
                    cells, centered badges, or asymmetric value shapes —
                    callers can pass renderMobileBody to swap in a tailored
                    layout without losing the shared Card chrome, header,
                    and actions menu. */}
                <div className="pt-1.5">
                  {renderMobileBody ? (
                    renderMobileBody(rowData)
                  ) : (
                    <div className="space-y-1.5">
                      {columns.slice(1).map((column) => {
                        const cellContent = renderCell(column.key, rowData)
                        // Skip if content is empty
                        if (!cellContent || (isValidElement<{ children?: unknown }>(cellContent) && cellContent.props.children === '')) {
                          return null
                        }

                        return (
                          <div key={column.key} className="flex items-start gap-2 py-0.5 min-w-0">
                            <span className={cn(textMini, "text-muted-foreground shrink-0 w-20 pt-0.5 font-medium truncate")}>
                              {typeof column.label === 'string' ? column.label : column.key}
                            </span>
                            <div className="text-sm flex-1 text-left min-w-0 overflow-hidden">
                              <div className="truncate">
                                {cellContent}
                              </div>
                            </div>
                          </div>
                        )
                      })}
                    </div>
                  )}
                </div>
              </div>
            )
          })
        )}
      </div>
    </>
  )
}

/**
 * Convenience component for simple card layout on mobile
 */
export interface MobileCardProps {
  title: ReactNode
  subtitle?: ReactNode
  icon?: ReactNode
  actions?: ReactNode
  children: ReactNode
  className?: string
  onClick?: () => void
}

export function MobileCard({ title, subtitle, icon, actions, children, className, onClick }: MobileCardProps) {
  return (
    <Card className={cn('overflow-hidden border-border rounded-lg shadow-sm', onClick && 'cursor-pointer active:scale-[0.99] transition-all', className)}>
      {/* Card Header */}
      <div className="bg-muted px-3 py-2.5 border-b border-border rounded-t-lg">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 min-w-0 flex-1 overflow-hidden">
            {icon && <div className="shrink-0">{icon}</div>}
            <div className="min-w-0 flex-1">
              <div className="font-medium text-sm truncate">{title}</div>
              {subtitle && <div className="text-xs text-muted-foreground truncate">{subtitle}</div>}
            </div>
          </div>
          {actions && <div className="shrink-0">{actions}</div>}
        </div>
      </div>

      {/* Card Body */}
      <div className="p-3">
        {children}
      </div>
    </Card>
  )
}
