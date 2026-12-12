import { useEffect, useState } from 'react'
import { Check } from 'lucide-react'
import { api } from '@/lib/api'
import { cn } from '@/lib/utils'
import { isImageDataSource } from '@/hooks/useDataSource/helpers'
import type { DeviceCurrentStateResponse } from '@/types/device'

export interface DeviceCardFieldSelectorsProps {
  deviceId?: string
  selectedMetrics?: string[]
  quickCommands?: string[]
  onSelectedMetricsChange: (next: string[] | undefined) => void
  onQuickCommandsChange: (next: string[] | undefined) => void
  t: (key: string) => string
}

export function DeviceCardFieldSelectors({
  deviceId,
  selectedMetrics = [],
  quickCommands = [],
  onSelectedMetricsChange,
  onQuickCommandsChange,
  t,
}: DeviceCardFieldSelectorsProps) {
  const [deviceState, setDeviceState] = useState<DeviceCurrentStateResponse | null>(null)

  useEffect(() => {
    setDeviceState(null)
    if (!deviceId) {
      return
    }
    let cancelled = false
    api
      .getDeviceCurrent(deviceId)
      .then((res) => {
        if (!cancelled) setDeviceState(res)
      })
      .catch(() => {
        if (!cancelled) setDeviceState(null)
      })
    return () => {
      cancelled = true
    }
  }, [deviceId])

  if (!deviceId || !deviceState) return null

  const availableMetrics = Object.entries(deviceState.metrics ?? {})
    .filter(([key, def]) => def.data_type !== 'binary' && !isImageDataSource({ field: key }))
    .map(([key, def]) => ({ key, label: def.display_name || key }))

  const availableCommands = (deviceState.commands ?? []).map((cmd) => ({
    name: cmd.name,
    label: cmd.display_name || cmd.name,
  }))

  const toggleItem = (list: string[], item: string, onChange: (next: string[] | undefined) => void) => {
    const exists = list.includes(item)
    const next = exists ? list.filter((x) => x !== item) : [...list, item]
    onChange(next.length > 0 ? next : undefined)
  }

  return (
    <>
      {availableMetrics.length > 0 && (
        <div className="space-y-2 pt-2 border-t border-border">
          <div>
            <div className="text-xs font-medium text-foreground">{t('visualDashboard.pinnedMetrics')}</div>
            <div className="text-[11px] text-muted-foreground">{t('visualDashboard.pinnedMetricsHint')}</div>
          </div>
          <div className="flex flex-wrap gap-1.5">
            {availableMetrics.map((m) => {
              const checked = selectedMetrics.includes(m.key)
              return (
                <button
                  key={m.key}
                  type="button"
                  onClick={() => toggleItem(selectedMetrics, m.key, onSelectedMetricsChange)}
                  className={cn(
                    'inline-flex items-center gap-1 rounded-md border px-2 py-1 text-xs transition-colors',
                    checked
                      ? 'bg-primary-light border-primary text-primary font-medium'
                      : 'bg-background border-border text-muted-foreground hover:text-foreground hover:bg-muted-30'
                  )}
                >
                  {checked && <Check className="h-3 w-3 shrink-0" />}
                  <span className="truncate max-w-[140px]">{m.label}</span>
                </button>
              )
            })}
          </div>
        </div>
      )}

      {availableCommands.length > 0 && (
        <div className="space-y-2 pt-2 border-t border-border">
          <div>
            <div className="text-xs font-medium text-foreground">{t('visualDashboard.pinnedCommands')}</div>
            <div className="text-[11px] text-muted-foreground">{t('visualDashboard.pinnedCommandsHint')}</div>
          </div>
          <div className="flex flex-wrap gap-1.5">
            {availableCommands.map((cmd) => {
              const checked = quickCommands.includes(cmd.name)
              return (
                <button
                  key={cmd.name}
                  type="button"
                  onClick={() => toggleItem(quickCommands, cmd.name, onQuickCommandsChange)}
                  className={cn(
                    'inline-flex items-center gap-1 rounded-md border px-2 py-1 text-xs transition-colors',
                    checked
                      ? 'bg-primary-light border-primary text-primary font-medium'
                      : 'bg-background border-border text-muted-foreground hover:text-foreground hover:bg-muted-30'
                  )}
                >
                  {checked && <Check className="h-3 w-3 shrink-0" />}
                  <span className="truncate max-w-[140px]">{cmd.label}</span>
                </button>
              )
            })}
          </div>
        </div>
      )}
    </>
  )
}
