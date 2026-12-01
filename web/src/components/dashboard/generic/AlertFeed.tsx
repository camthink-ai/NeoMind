/**
 * Alert Feed Component
 *
 * Displays live operational alerts & rule messages from /api/messages,
 * subscribes to real-time WS events, supports active-only / severity filtering,
 * and allows acknowledging messages when interactive permissions permit.
 */

import { useState, useEffect, useCallback, useMemo, memo } from 'react'
import { useTranslation } from 'react-i18next'
import { Bell, Check } from 'lucide-react'
import { cn } from '@/lib/utils'
import { api } from '@/lib/api'
import { formatRelativeTime } from '@/lib/utils/format'
import { useEvents } from '@/hooks/useEvents'
import { useShareMode } from '@/components/dashboard/ShareModeContext'
import { Button } from '@/components/ui/button'
import { Skeleton } from '@/components/ui/skeleton'
import type { NotificationMessage } from '@/types/message'
import { WidgetCardFrame, type WidgetCardStyle } from '../shared'

export interface AlertFeedProps {
  title?: string
  maxItems?: number
  severityFilter?: 'all' | 'info' | 'warning' | 'critical' | 'emergency'
  deviceId?: string
  activeOnly?: boolean
  cardStyle?: WidgetCardStyle
  size?: 'sm' | 'md' | 'lg'
  className?: string
}

function getSeverityBadgeClass(severity: string): string {
  switch (severity) {
    case 'emergency':
    case 'critical':
      return 'badge-error'
    case 'warning':
      return 'badge-warning'
    default:
      return 'badge-info'
  }
}

export const AlertFeed = memo(function AlertFeed({
  title,
  maxItems = 10,
  severityFilter = 'all',
  deviceId,
  activeOnly: defaultActiveOnly = true,
  cardStyle = 'default',
  size = 'md',
  className,
}: AlertFeedProps) {
  const { t } = useTranslation('dashboardComponents')
  const { isShared, allowInteractive } = useShareMode()
  const isReadOnly = isShared && !allowInteractive

  const [messages, setMessages] = useState<NotificationMessage[]>([])
  const [loading, setLoading] = useState(true)
  const [activeOnly, setActiveOnly] = useState(defaultActiveOnly)

  useEffect(() => {
    setActiveOnly(defaultActiveOnly)
  }, [defaultActiveOnly])

  const loadMessages = useCallback(async () => {
    try {
      const res = await api.getMessages()
      setMessages(res.messages ?? [])
    } catch {
      // Non-fatal in snapshots/offline view
    } finally {
      setLoading(false)
    }
  }, [])

  useEffect(() => {
    void loadMessages()
  }, [loadMessages])

  useEvents({
    eventTypes: ['MessageCreated', 'AlertCreated', 'AlertAcknowledged', 'RuleTriggered'],
    enabled: !isShared,
    onEvent: () => {
      void loadMessages()
    },
  })

  const filtered = useMemo(() => {
    return messages
      .filter((msg) => {
        if (activeOnly && msg.status !== 'active') return false
        if (severityFilter !== 'all' && msg.severity !== severityFilter) return false
        if (
          deviceId &&
          msg.source !== deviceId &&
          msg.metadata?.device_id !== deviceId
        ) return false
        return true
      })
      .slice(0, maxItems)
  }, [messages, activeOnly, severityFilter, deviceId, maxItems])

  const handleAcknowledge = useCallback(
    async (id: string) => {
      if (isReadOnly) return
      setMessages((prev) =>
        prev.map((m) => (m.id === id ? { ...m, status: 'acknowledged' } : m))
      )
      try {
        await api.acknowledgeMessage(id)
      } catch {
        void loadMessages()
      }
    },
    [isReadOnly, loadMessages]
  )

  return (
    <WidgetCardFrame
      cardStyle={cardStyle}
      size={size}
      title={title}
      icon={<Bell className="h-4 w-4 text-primary" />}
      headerRight={
        <button
          type="button"
          onClick={() => setActiveOnly((v) => !v)}
          className={cn(
            'rounded-full border px-2 py-0.5 text-[11px] font-medium transition-colors',
            activeOnly
              ? 'border-primary text-primary'
              : 'border-border text-muted-foreground hover:text-foreground'
          )}
          style={activeOnly ? { backgroundColor: 'color-mix(in oklch, var(--primary) 10%, transparent)' } : undefined}
        >
          {t('visualDashboard.activeOnly')}
        </button>
      }
      className={className}
    >
      <div className="flex-1 min-h-0 overflow-auto space-y-2">
        {loading ? (
          <div className="space-y-2">
            <Skeleton className="h-12 w-full rounded-lg" />
            <Skeleton className="h-12 w-full rounded-lg" />
          </div>
        ) : filtered.length === 0 ? (
          <div className="h-full flex items-center justify-center py-6 text-xs text-muted-foreground">
            {t('visualDashboard.noAlerts')}
          </div>
        ) : (
          filtered.map((msg) => (
            <div
              key={msg.id}
              className="flex items-start justify-between gap-2.5 rounded-lg border border-border px-3 py-2"
              style={{ backgroundColor: 'color-mix(in oklch, var(--muted) 24%, transparent)' }}
            >
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-1.5 flex-wrap">
                  <span
                    className={cn(
                      'inline-flex items-center rounded px-1.5 py-0.5 text-[10px] font-semibold uppercase',
                      getSeverityBadgeClass(msg.severity)
                    )}
                  >
                    {msg.severity}
                  </span>
                  <span className="text-xs font-medium text-foreground truncate">
                    {msg.title}
                  </span>
                  <span className="ml-auto text-[10px] text-muted-foreground tabular-nums whitespace-nowrap">
                    {msg.timestamp ? formatRelativeTime(msg.timestamp) : ''}
                  </span>
                </div>
                {msg.message && (
                  <p className="mt-1 text-xs text-muted-foreground line-clamp-2 break-words">
                    {msg.message}
                  </p>
                )}
              </div>

              {msg.status === 'active' && !isReadOnly && (
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  className="h-6 w-6 shrink-0"
                  aria-label={t('visualDashboard.acknowledge')}
                  onClick={() => {
                    void handleAcknowledge(msg.id)
                  }}
                >
                  <Check className="h-3.5 w-3.5" />
                </Button>
              )}
            </div>
          ))
        )}
      </div>
    </WidgetCardFrame>
  )
})
