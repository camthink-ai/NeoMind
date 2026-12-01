/**
 * Device Card Component
 *
 * All-in-one IoT device monitoring card showing device name, 4-state DeviceStatusBadge,
 * last-seen timestamp, key telemetry metrics grid, and optional quick command triggers.
 */

import { useState, useEffect, useMemo, useCallback, memo } from 'react'
import { useTranslation } from 'react-i18next'
import { Loader2, Play } from 'lucide-react'
import { cn } from '@/lib/utils'
import { findDevice } from '@/lib/deviceUtils'
import { formatRelativeTime } from '@/lib/utils/format'
import { api } from '@/lib/api'
import { useToast } from '@/hooks/use-toast'
import { useStore } from '@/store'
import { DeviceStatusBadge } from '@/components/shared/DeviceStatusBadge'
import { useShareMode } from '@/components/dashboard/ShareModeContext'
import { extractValueFromData } from '@/hooks/useDataSource/helpers'
import { parseStrictNumber, unwrapTelemetryValue, formatDisplayScalar } from '@/lib/safeValueFormat'
import { Button } from '@/components/ui/button'
import { indicatorFontWeight } from '@/design-system/tokens/indicator'
import type { DataSourceOrList } from '@/types/dashboard'
import { getSourceId } from '@/types/dashboard'
import type { DeviceCurrentStateResponse } from '@/types/device'
import { EmptyState, WidgetCardFrame, type WidgetCardStyle } from '../shared'

export interface DeviceCardProps {
  dataSource?: DataSourceOrList
  deviceId?: string
  title?: string
  selectedMetrics?: string[]
  quickCommands?: string[]
  showLastSeen?: boolean
  editMode?: boolean
  cardStyle?: WidgetCardStyle
  size?: 'sm' | 'md' | 'lg'
  className?: string
}

function isRenderableMetricValue(val: unknown): boolean {
  if (val === null || val === undefined) return false
  if (typeof val === 'string') {
    if (val.startsWith('data:image/') || val.length > 160) return false
  }
  if (typeof val === 'object' && !Array.isArray(val)) return false
  return true
}

function formatMetricVal(val: unknown, unit?: string): string {
  const unwrapped = unwrapTelemetryValue(val)
  if (unwrapped === null || unwrapped === undefined) return '--'
  const num = parseStrictNumber(unwrapped)
  if (num !== null) {
    const text = Number.isInteger(num) ? String(num) : num.toFixed(1)
    return unit ? `${text} ${unit}` : text
  }
  if (typeof unwrapped === 'boolean') {
    return unwrapped ? 'ON' : 'OFF'
  }
  const scalar = formatDisplayScalar(unwrapped)
  if (scalar.text === '-') return '--'
  return typeof unwrapped === 'string' && unit ? `${scalar.text} ${unit}` : scalar.text
}

export const DeviceCard = memo(function DeviceCard({
  dataSource,
  deviceId: propDeviceId,
  title,
  selectedMetrics,
  quickCommands,
  showLastSeen = true,
  editMode = false,
  cardStyle = 'default',
  size = 'md',
  className,
}: DeviceCardProps) {
  const { t } = useTranslation('dashboardComponents')
  const { toast } = useToast()
  const { isShared, allowInteractive } = useShareMode()
  const isReadOnly = isShared && !allowInteractive

  const targetDeviceId = useMemo(() => {
    if (propDeviceId) return propDeviceId
    const primary = Array.isArray(dataSource) ? dataSource[0] : dataSource
    if (!primary || typeof primary === 'string') return undefined
    return getSourceId(primary) || primary.id || primary.sourceId
  }, [propDeviceId, dataSource])

  const devices = useStore((s) => s.devices)
  const deviceTelemetry = useStore((s) => s.deviceTelemetry)

  const storeDevice = useMemo(
    () => (targetDeviceId ? findDevice(devices, targetDeviceId) : undefined),
    [devices, targetDeviceId]
  )

  const [currentState, setCurrentState] = useState<DeviceCurrentStateResponse | null>(null)
  const [sendingCmd, setSendingCmd] = useState<string | null>(null)

  useEffect(() => {
    if (!targetDeviceId) {
      setCurrentState(null)
      return
    }
    let cancelled = false
    api
      .getDeviceCurrent(targetDeviceId)
      .then((res) => {
        if (!cancelled) setCurrentState(res)
      })
      .catch(() => {
        // Fallback smoothly to store telemetry + device snapshot
      })
    return () => {
      cancelled = true
    }
  }, [targetDeviceId])

  const liveValues = useMemo<Record<string, unknown>>(() => {
    if (!targetDeviceId) return {}
    return (
      deviceTelemetry[targetDeviceId] ||
      storeDevice?.current_values ||
      {}
    )
  }, [targetDeviceId, deviceTelemetry, storeDevice])

  const metricRows = useMemo(() => {
    const entries: Array<{ key: string; label: string; value: string }> = []
    const metricDefs = currentState?.metrics ?? {}

    if (selectedMetrics && selectedMetrics.length > 0) {
      for (const key of selectedMetrics.slice(0, 6)) {
        const def = metricDefs[key]
        const liveRaw = extractValueFromData(liveValues, key)
        const raw = liveRaw !== undefined ? liveRaw : def?.value
        entries.push({
          key,
          label: def?.display_name || key,
          value: formatMetricVal(raw, def?.unit),
        })
      }
      return entries
    }

    const seen = new Set<string>()
    for (const [key, def] of Object.entries(metricDefs)) {
      if (def.data_type === 'binary') continue
      const liveRaw = extractValueFromData(liveValues, key)
      const raw = liveRaw !== undefined ? liveRaw : def.value
      if (!isRenderableMetricValue(raw)) continue
      seen.add(key)
      entries.push({
        key,
        label: def.display_name || key,
        value: formatMetricVal(raw, def.unit),
      })
      if (entries.length >= 6) return entries
    }

    for (const [key, raw] of Object.entries(liveValues)) {
      if (seen.has(key) || !isRenderableMetricValue(raw)) continue
      entries.push({
        key,
        label: key,
        value: formatMetricVal(raw),
      })
      if (entries.length >= 6) break
    }
    return entries
  }, [currentState, liveValues, selectedMetrics])

  const commandsToRender = useMemo(() => {
    const defs = currentState?.commands ?? []
    if (quickCommands && quickCommands.length > 0) {
      return quickCommands.map((name) => {
        const def = defs.find((c) => c.name === name)
        return { name, label: def?.display_name || name }
      })
    }
    return defs
      .filter((c) => !c.parameters?.some((p) => p.required))
      .slice(0, 2)
      .map((c) => ({ name: c.name, label: c.display_name || c.name }))
  }, [currentState?.commands, quickCommands])

  const handleRunCommand = useCallback(
    async (cmdName: string) => {
      if (!targetDeviceId || editMode || isReadOnly || sendingCmd) return
      setSendingCmd(cmdName)
      try {
        const res = await api.sendCommand(targetDeviceId, cmdName, {})
        toast({
          title: t('commandButton.commandSent'),
          description: res.delivery_note || t('commandButton.commandSentDesc'),
        })
      } catch (err) {
        toast({
          title: t('commandButton.commandFailed'),
          description: err instanceof Error ? err.message : undefined,
          variant: 'destructive',
        })
      } finally {
        setSendingCmd(null)
      }
    },
    [targetDeviceId, editMode, isReadOnly, sendingCmd, t, toast]
  )

  if (!targetDeviceId) {
    return (
      <EmptyState
        size={size}
        className={className}
        message={title || t('visualDashboard.deviceCardNoDevice')}
      />
    )
  }

  const deviceName = title || storeDevice?.name || currentState?.device?.name || targetDeviceId
  const statusTarget = storeDevice ?? (currentState?.device
    ? {
        online: currentState.device.online,
        last_seen: currentState.device.last_seen,
      }
    : { online: false, last_seen: '' })
  const lastSeenRaw = storeDevice?.last_seen ?? currentState?.device?.last_seen

  return (
    <WidgetCardFrame
      cardStyle={cardStyle}
      size={size}
      title={deviceName}
      headerRight={<DeviceStatusBadge device={statusTarget} className="text-[11px] px-1.5 py-0.5" />}
      className={className}
    >
      <div className="flex-1 min-h-0 flex flex-col justify-between gap-2">
        {metricRows.length === 0 ? (
          <div className="flex-1 flex items-center justify-center text-xs text-muted-foreground">
            {t('defaultStates.noData')}
          </div>
        ) : (
          <div className="flex-1 min-h-0 overflow-y-auto pr-0.5">
            <div className={cn('grid gap-1.5', metricRows.length === 1 ? 'grid-cols-1' : 'grid-cols-2')}>
              {metricRows.map((m) => (
                <div
                  key={m.key}
                  className="rounded-md border border-border px-2.5 py-1.5 min-w-0"
                  style={{ backgroundColor: 'color-mix(in oklch, var(--muted) 22%, transparent)' }}
                >
                  <div className="truncate text-[11px] text-muted-foreground" title={m.label}>{m.label}</div>
                  <div
                    className={cn(indicatorFontWeight.value, 'truncate text-sm tabular-nums text-foreground')}
                    title={m.value}
                  >
                    {m.value}
                  </div>
                </div>
              ))}
            </div>
          </div>
        )}

        {(commandsToRender.length > 0 || (showLastSeen && lastSeenRaw)) && (
          <div className="flex items-center justify-between gap-2 pt-1.5 border-t border-border shrink-0">
            {commandsToRender.length > 0 && (
              <div className="flex flex-wrap items-center gap-1.5 min-w-0">
                {commandsToRender.map((cmd) => (
                  <Button
                    key={cmd.name}
                    type="button"
                    variant="outline"
                    size="sm"
                    disabled={editMode || isReadOnly || sendingCmd !== null}
                    onClick={() => {
                      void handleRunCommand(cmd.name)
                    }}
                    className="h-7 px-2.5 text-xs gap-1"
                    title={isReadOnly ? t('sharedDashboard.readOnly') : undefined}
                  >
                    {sendingCmd === cmd.name ? (
                      <Loader2 className="h-3 w-3 animate-spin" />
                    ) : (
                      <Play className="h-3 w-3" />
                    )}
                    <span className="truncate max-w-[120px]">{cmd.label}</span>
                  </Button>
                ))}
              </div>
            )}
            {showLastSeen && lastSeenRaw && (
              <span
                className="ml-auto text-[10px] text-muted-foreground opacity-80 tabular-nums truncate"
                title={`${t('visualDashboard.lastSeen')}: ${formatRelativeTime(lastSeenRaw)}`}
              >
                {formatRelativeTime(lastSeenRaw)}
              </span>
            )}
          </div>
        )}
      </div>
    </WidgetCardFrame>
  )
})
