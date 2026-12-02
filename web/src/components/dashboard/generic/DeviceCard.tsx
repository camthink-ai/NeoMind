/**
 * Device Card Component
 *
 * All-in-one IoT device monitoring card showing device name, 4-state DeviceStatusBadge,
 * automatic media-first stage (image/video when present) paired with key scalar metrics,
 * last-seen timestamp, and a scalable 2-tier command bar (2 pinned quick actions +
 * searchable overflow palette with ParameterForm support).
 */

import { useState, useEffect, useMemo, useCallback, memo } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import {
  Activity,
  Camera,
  Download,
  Loader2,
  Maximize2,
  Play,
  Search,
  SlidersHorizontal,
  Terminal,
  Video,
  X,
  ZoomIn,
  ZoomOut,
} from 'lucide-react'
import { cn } from '@/lib/utils'
import { getPortalRoot } from '@/lib/portal'
import { findDevice } from '@/lib/deviceUtils'
import { formatRelativeTime } from '@/lib/utils/format'
import { api } from '@/lib/api'
import { useToast } from '@/hooks/use-toast'
import { useStore } from '@/store'
import { DeviceStatusBadge } from '@/components/shared/DeviceStatusBadge'
import { useShareMode } from '@/components/dashboard/ShareModeContext'
import {
  extractValueFromData,
  isImageDataSource,
  normalizeImageValue,
} from '@/hooks/useDataSource/helpers'
import { parseStrictNumber, unwrapTelemetryValue, formatDisplayScalar } from '@/lib/safeValueFormat'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import { UnifiedFormDialog } from '@/components/dialog/UnifiedFormDialog'
import { ParameterForm } from '@/components/devices/ParameterForm'
import { seedCommandDefaults } from '@/components/devices/seedCommandDefaults'
import {
  prepareCommandParams,
  validateCommandParams,
} from '@/components/devices/commandParams'
import { indicatorFontWeight } from '@/design-system/tokens/indicator'
import type { DataSourceOrList } from '@/types/dashboard'
import { getSourceId } from '@/types/dashboard'
import type {
  DeviceCurrentStateResponse,
  ParameterDefinition,
  ParameterGroup,
} from '@/types/device'
import { EmptyState, WidgetCardFrame, type WidgetCardStyle } from '../shared'

export interface DeviceCardProps {
  dataSource?: DataSourceOrList
  deviceId?: string
  title?: string
  selectedMetrics?: string[]
  quickCommands?: string[]
  showLastSeen?: boolean
  showMedia?: boolean
  editMode?: boolean
  cardStyle?: WidgetCardStyle
  size?: 'sm' | 'md' | 'lg'
  className?: string
}

interface MediaItem {
  kind: 'video' | 'image'
  key: string
  label: string
  src: string
}

interface MetricRow {
  key: string
  label: string
  value: string
  isBoolean?: boolean
  boolVal?: boolean
  isEmpty?: boolean
}

interface ResolvedDeviceCommand {
  name: string
  label: string
  description?: string
  parameters: ParameterDefinition[]
  parameterGroups: ParameterGroup[]
  hasParams: boolean
  hasRequiredParams: boolean
}

function isPlayableVideoUrl(raw: unknown, key?: string): boolean {
  if (typeof raw !== 'string') return false
  const trimmed = raw.trim()
  if (!trimmed || /^rtsp:/i.test(trimmed)) return false
  if (!/^(https?:\/\/|\/api\/)/i.test(trimmed)) return false
  const path = trimmed.split(/[?#]/)[0]?.toLowerCase() ?? ''
  if (/\.(mp4|webm|ogg|m3u8)$/.test(path)) return true
  const keyLower = (key ?? '').toLowerCase()
  if ((keyLower.includes('video') || keyLower.includes('stream')) && !/\.(png|jpe?g|webp|gif|bmp)$/.test(path)) {
    return true
  }
  return false
}

function resolveImageSrc(key: string, val: unknown, dataType?: string): string | null {
  const unwrapped = unwrapTelemetryValue(val)
  if (typeof unwrapped !== 'string') return null
  const trimmed = unwrapped.trim()
  if (!trimmed || isPlayableVideoUrl(trimmed, key)) return null

  const path = trimmed.split(/[?#]/)[0]?.toLowerCase() ?? ''
  const looksLikeImage =
    dataType === 'binary' ||
    isImageDataSource({ field: key }) ||
    trimmed.startsWith('data:image/') ||
    trimmed.startsWith('/api/images/') ||
    /\.(png|jpe?g|webp|gif|bmp)$/.test(path) ||
    (trimmed.length > 100 && !trimmed.startsWith('http') && !/\s/.test(trimmed))

  if (!looksLikeImage) return null
  const normalized = normalizeImageValue(trimmed)
  if (typeof normalized !== 'string') return null
  if (/^(data:image\/|https?:\/\/|\/api\/|blob:)/i.test(normalized)) {
    return normalized
  }
  return null
}

function isRenderableScalarValue(key: string, val: unknown, dataType?: string): boolean {
  if (val === null || val === undefined) return false
  if (dataType === 'binary' || isImageDataSource({ field: key })) return false
  const unwrapped = unwrapTelemetryValue(val)
  if (unwrapped === null || unwrapped === undefined) return false
  if (typeof unwrapped === 'string') {
    const trimmed = unwrapped.trim()
    if (!trimmed) return false
    if (trimmed.startsWith('data:image/') || trimmed.startsWith('/api/images/')) return false
    if (isPlayableVideoUrl(trimmed, key)) return false
    if (trimmed.length > 160) return false
  }
  if (typeof unwrapped === 'object' && !Array.isArray(unwrapped)) return false
  return true
}

function formatMetricVal(
  val: unknown,
  unit?: string,
): { text: string; isBoolean?: boolean; boolVal?: boolean; isEmpty?: boolean } {
  const unwrapped = unwrapTelemetryValue(val)
  if (unwrapped === null || unwrapped === undefined) return { text: '', isEmpty: true }
  if (typeof unwrapped === 'boolean') {
    return { text: unwrapped ? 'ON' : 'OFF', isBoolean: true, boolVal: unwrapped }
  }
  const num = parseStrictNumber(unwrapped)
  if (num !== null) {
    const text = Number.isInteger(num) ? String(num) : num.toFixed(1)
    return { text: unit ? `${text} ${unit}` : text }
  }
  const scalar = formatDisplayScalar(unwrapped)
  if (scalar.text === '-') return { text: '', isEmpty: true }
  return { text: typeof unwrapped === 'string' && unit ? `${scalar.text} ${unit}` : scalar.text }
}

export const DeviceCard = memo(function DeviceCard({
  dataSource,
  deviceId: propDeviceId,
  title,
  selectedMetrics,
  quickCommands,
  showLastSeen = true,
  showMedia = true,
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
    const primary = Array.isArray(dataSource) ? dataSource[0] : dataSource
    if (primary && typeof primary !== 'string') {
      const dsId = getSourceId(primary) || primary.id || primary.sourceId
      if (dsId) return dsId
    }
    return propDeviceId
  }, [propDeviceId, dataSource])

  const devices = useStore((s) => s.devices)
  const deviceTypes = useStore((s) => s.deviceTypes)
  const deviceTelemetry = useStore((s) => s.deviceTelemetry)

  const storeDevice = useMemo(
    () => (targetDeviceId ? findDevice(devices, targetDeviceId) : undefined),
    [devices, targetDeviceId]
  )

  const storeDeviceType = useMemo(
    () => (storeDevice ? deviceTypes.find((dt) => dt.device_type === storeDevice.device_type) : undefined),
    [deviceTypes, storeDevice]
  )

  const [fetchedState, setFetchedState] = useState<{
    deviceId: string
    data: DeviceCurrentStateResponse
  } | null>(null)
  const currentState =
    fetchedState && fetchedState.deviceId === targetDeviceId ? fetchedState.data : null

  const [sendingCmd, setSendingCmd] = useState<string | null>(null)
  const [lightboxOpen, setLightboxOpen] = useState(false)
  const [lightboxZoom, setLightboxZoom] = useState(1)
  const [cmdPopoverOpen, setCmdPopoverOpen] = useState(false)
  const [cmdSearch, setCmdSearch] = useState('')
  const [metricsPopoverOpen, setMetricsPopoverOpen] = useState(false)
  const [metricSearch, setMetricSearch] = useState('')
  const [activeParamCommand, setActiveParamCommand] = useState<ResolvedDeviceCommand | null>(null)
  const [commandParams, setCommandParams] = useState<Record<string, unknown>>({})

  useEffect(() => {
    setFetchedState(null)
    setCmdSearch('')
    setMetricSearch('')
    setActiveParamCommand(null)
    setLightboxOpen(false)
    setLightboxZoom(1)
    if (!targetDeviceId) {
      return
    }
    let cancelled = false
    api
      .getDeviceCurrent(targetDeviceId)
      .then((res) => {
        if (!cancelled) setFetchedState({ deviceId: targetDeviceId, data: res })
      })
      .catch(() => {
        if (!cancelled) setFetchedState(null)
      })
    return () => {
      cancelled = true
    }
  }, [targetDeviceId])

  useEffect(() => {
    if (!lightboxOpen) {
      setLightboxZoom(1)
      return
    }
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setLightboxOpen(false)
      }
    }
    window.addEventListener('keydown', handleKeyDown)
    return () => window.removeEventListener('keydown', handleKeyDown)
  }, [lightboxOpen])

  const liveValues = useMemo<Record<string, unknown>>(() => {
    if (!targetDeviceId) return {}
    return (
      deviceTelemetry[targetDeviceId] ||
      storeDevice?.current_values ||
      {}
    )
  }, [targetDeviceId, deviceTelemetry, storeDevice])

  // Detect primary video/image media when showMedia is enabled
  const primaryMedia = useMemo<MediaItem | null>(() => {
    if (!showMedia) return null
    const metricDefs = currentState?.metrics ?? {}
    let firstImage: MediaItem | null = null

    const inspectEntry = (key: string, rawVal: unknown, label: string, dataType?: string): MediaItem | null => {
      const unwrapped = unwrapTelemetryValue(rawVal)
      if (typeof unwrapped === 'string' && isPlayableVideoUrl(unwrapped, key)) {
        return { kind: 'video', key, label, src: unwrapped.trim() }
      }
      if (!firstImage) {
        const imgSrc = resolveImageSrc(key, unwrapped, dataType)
        if (imgSrc) {
          firstImage = { kind: 'image', key, label, src: imgSrc }
        }
      }
      return null
    }

    for (const [key, def] of Object.entries(metricDefs)) {
      const liveRaw = extractValueFromData(liveValues, key)
      const raw = liveRaw !== undefined ? liveRaw : def.value
      const video = inspectEntry(key, raw, def.display_name || key, def.data_type)
      if (video) return video
    }

    for (const [key, raw] of Object.entries(liveValues)) {
      if (key in metricDefs) continue
      const video = inspectEntry(key, raw, key)
      if (video) return video
    }

    return firstImage
  }, [showMedia, currentState?.metrics, liveValues])

  // Collect ALL renderable scalar metrics (used both for the card grid and +N metrics palette)
  const allScalarMetrics = useMemo<MetricRow[]>(() => {
    const entries: MetricRow[] = []
    const metricDefs = currentState?.metrics ?? {}
    const seen = new Set<string>()

    for (const [key, def] of Object.entries(metricDefs)) {
      if (key === primaryMedia?.key) continue
      const liveRaw = extractValueFromData(liveValues, key)
      const raw = liveRaw !== undefined ? liveRaw : def.value
      if (!isRenderableScalarValue(key, raw, def.data_type)) continue
      seen.add(key)
      const formatted = formatMetricVal(raw, def.unit)
      entries.push({
        key,
        label: def.display_name || key,
        value: formatted.text,
        isBoolean: formatted.isBoolean,
        boolVal: formatted.boolVal,
        isEmpty: formatted.isEmpty,
      })
    }

    for (const [key, raw] of Object.entries(liveValues)) {
      if (key === primaryMedia?.key || seen.has(key) || !isRenderableScalarValue(key, raw)) continue
      const formatted = formatMetricVal(raw)
      entries.push({
        key,
        label: key,
        value: formatted.text,
        isBoolean: formatted.isBoolean,
        boolVal: formatted.boolVal,
        isEmpty: formatted.isEmpty,
      })
    }

    return entries
  }, [currentState?.metrics, liveValues, primaryMedia?.key])

  // Visible metrics grid (respects selectedMetrics when valid on this device, otherwise caps to 4 with media / 6 without)
  const metricRows = useMemo<MetricRow[]>(() => {
    if (selectedMetrics && selectedMetrics.length > 0) {
      const metricDefs = currentState?.metrics ?? {}
      const byKey = new Map(allScalarMetrics.map((m) => [m.key, m]))
      const pinned: MetricRow[] = []
      for (const key of selectedMetrics) {
        if (key === primaryMedia?.key) continue
        const existing = byKey.get(key)
        if (existing) {
          pinned.push(existing)
          continue
        }
        const def = metricDefs[key]
        const liveRaw = extractValueFromData(liveValues, key)
        const hasMetricOnDevice = key in metricDefs || liveRaw !== undefined
        if (!hasMetricOnDevice) continue
        const raw = liveRaw !== undefined ? liveRaw : def?.value
        if (raw !== undefined && raw !== null && !isRenderableScalarValue(key, raw, def?.data_type)) continue
        const formatted = formatMetricVal(raw, def?.unit)
        pinned.push({
          key,
          label: def?.display_name || key,
          value: formatted.text,
          isBoolean: formatted.isBoolean,
          boolVal: formatted.boolVal,
          isEmpty: formatted.isEmpty,
        })
      }
      if (pinned.length > 0) return pinned
    }

    return allScalarMetrics.slice(0, primaryMedia ? 4 : 6)
  }, [allScalarMetrics, selectedMetrics, currentState?.metrics, liveValues, primaryMedia])

  const overflowMetricsCount = Math.max(0, allScalarMetrics.length - metricRows.length)

  const filteredPaletteMetrics = useMemo(() => {
    const q = metricSearch.trim().toLowerCase()
    if (!q) return allScalarMetrics
    return allScalarMetrics.filter(
      (m) => m.label.toLowerCase().includes(q) || m.key.toLowerCase().includes(q)
    )
  }, [allScalarMetrics, metricSearch])

  // 2-tier command resolution: max 2 pinned quick actions + overflow command palette
  const allCommands = useMemo<ResolvedDeviceCommand[]>(() => {
    const hasAuthoritativeDefs = currentState !== null || storeDeviceType !== undefined
    const defs = currentState !== null ? (currentState.commands ?? []) : (storeDeviceType?.commands ?? [])
    const toResolved = (name: string): ResolvedDeviceCommand => {
      const def = defs.find((c) => c.name === name)
      const parameters = def?.parameters ?? []
      return {
        name,
        label: def?.display_name || name,
        description: def?.llm_hints,
        parameters,
        parameterGroups: def?.parameter_groups ?? [],
        hasParams: parameters.length > 0,
        hasRequiredParams: parameters.some((p) => p.required),
      }
    }

    if (quickCommands && quickCommands.length > 0) {
      const validNames = new Set(defs.map((c) => c.name))
      const effectivePinned = hasAuthoritativeDefs
        ? quickCommands.filter((name) => validNames.has(name))
        : quickCommands
      const pinnedSet = new Set(effectivePinned)
      const pinned = effectivePinned.map(toResolved)
      const rest = defs
        .filter((c) => !pinnedSet.has(c.name))
        .map((c) => toResolved(c.name))
      return [...pinned, ...rest]
    }

    const direct = defs.filter((c) => !c.parameters?.some((p) => p.required))
    const parameterized = defs.filter((c) => c.parameters?.some((p) => p.required))
    return [...direct, ...parameterized].map((c) => toResolved(c.name))
  }, [currentState, storeDeviceType, quickCommands])

  const primaryCommands = useMemo(() => allCommands.slice(0, 2), [allCommands])
  const overflowCommands = useMemo(() => allCommands.slice(2), [allCommands])

  const filteredPaletteCommands = useMemo(() => {
    const q = cmdSearch.trim().toLowerCase()
    if (!q) return allCommands
    return allCommands.filter(
      (c) =>
        c.label.toLowerCase().includes(q) ||
        c.name.toLowerCase().includes(q) ||
        (c.description && c.description.toLowerCase().includes(q))
    )
  }, [allCommands, cmdSearch])

  const dispatchCommand = useCallback(
    async (cmdName: string, payload: Record<string, unknown>) => {
      if (!targetDeviceId || editMode || isReadOnly || sendingCmd) return false
      setSendingCmd(cmdName)
      try {
        const res = await api.sendCommand(targetDeviceId, cmdName, payload)
        toast({
          title: t('commandButton.commandSent'),
          description: res.delivery_note || t('commandButton.commandSentDesc'),
        })
        return true
      } catch (err) {
        toast({
          title: t('commandButton.commandFailed'),
          description: err instanceof Error ? err.message : undefined,
          variant: 'destructive',
        })
        return false
      } finally {
        setSendingCmd(null)
      }
    },
    [targetDeviceId, editMode, isReadOnly, sendingCmd, t, toast]
  )

  const handleCommandTrigger = useCallback(
    (cmd: ResolvedDeviceCommand) => {
      if (!targetDeviceId || editMode || isReadOnly || sendingCmd) return
      setCmdPopoverOpen(false)
      if (cmd.hasParams) {
        setCommandParams(seedCommandDefaults(cmd.parameters))
        setActiveParamCommand(cmd)
        return
      }
      void dispatchCommand(cmd.name, {})
    },
    [targetDeviceId, editMode, isReadOnly, sendingCmd, dispatchCommand]
  )

  const handleConfirmParamSend = useCallback(async () => {
    if (!activeParamCommand) return
    const validated = validateCommandParams(activeParamCommand.parameters, commandParams)
    if (!validated.ok) {
      toast({
        title: t('commandButton.commandFailed'),
        description: validated.errors.map((e) => e.message).join('\n'),
        variant: 'destructive',
      })
      return
    }
    const payload = prepareCommandParams(activeParamCommand.parameters, commandParams)
    const ok = await dispatchCommand(activeParamCommand.name, payload)
    if (ok) {
      setActiveParamCommand(null)
      setCommandParams({})
    }
  }, [activeParamCommand, commandParams, dispatchCommand, toast, t])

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

  const mediaMetricGridCols =
    metricRows.length <= 1
      ? 'grid-cols-1'
      : metricRows.length === 3
        ? 'grid-cols-3'
        : metricRows.length >= 4
          ? 'grid-cols-2 sm:grid-cols-4'
          : 'grid-cols-2'

  const plainMetricGridCols =
    metricRows.length <= 1
      ? 'grid-cols-1'
      : metricRows.length >= 5
        ? 'grid-cols-2 sm:grid-cols-3'
        : 'grid-cols-2'

  return (
    <WidgetCardFrame
      cardStyle={cardStyle}
      size={size}
      title={deviceName}
      headerRight={<DeviceStatusBadge device={statusTarget} className="text-[11px] px-1.5 py-0.5" />}
      className={className}
    >
      <div className="flex-1 min-h-0 flex flex-col justify-between gap-2">
        {/* Media-first hero stage when image/video stream metric is present */}
        {primaryMedia && (
          <div
            data-device-media-stage
            className="relative flex-1 min-h-[104px] rounded-lg overflow-hidden border border-border bg-muted-30 group cursor-pointer"
            onClick={() => !editMode && setLightboxOpen(true)}
          >
            {primaryMedia.kind === 'video' ? (
              <video
                src={primaryMedia.src}
                muted
                autoPlay
                loop
                playsInline
                className="w-full h-full object-cover"
              />
            ) : (
              <img
                src={primaryMedia.src}
                alt={primaryMedia.label}
                className="w-full h-full object-cover transition-transform duration-300 group-hover:scale-[1.02]"
              />
            )}

            <div
              className="absolute bottom-1.5 left-1.5 inline-flex items-center gap-1 max-w-[75%] rounded-md px-2 py-0.5 text-[10px] font-medium text-foreground border border-border backdrop-blur-sm"
              style={{ backgroundColor: 'color-mix(in oklch, var(--background) 82%, transparent)' }}
            >
              {primaryMedia.kind === 'video' ? (
                <Video className="h-3 w-3 text-primary shrink-0" />
              ) : (
                <Camera className="h-3 w-3 text-primary shrink-0" />
              )}
              <span className="truncate">{primaryMedia.label}</span>
            </div>

            {!editMode && (
              <button
                type="button"
                aria-label={t('visualDashboard.fullscreen')}
                onClick={(e) => {
                  e.stopPropagation()
                  setLightboxOpen(true)
                }}
                className="absolute top-1.5 right-1.5 h-6 w-6 rounded-md inline-flex items-center justify-center border border-border text-foreground opacity-0 group-hover:opacity-100 focus:opacity-100 transition-opacity backdrop-blur-sm"
                style={{ backgroundColor: 'color-mix(in oklch, var(--background) 82%, transparent)' }}
              >
                <Maximize2 className="h-3 w-3" />
              </button>
            )}
          </div>
        )}

        {/* Metrics grid (compact strip below media, or full body without media) */}
        {metricRows.length === 0 ? (
          !primaryMedia && (
            <div className="flex-1 flex items-center justify-center text-xs text-muted-foreground">
              {t('defaultStates.noData')}
            </div>
          )
        ) : (
          <div className={cn(primaryMedia ? 'shrink-0' : 'flex-1 min-h-0 overflow-y-auto pr-0.5')}>
            <div className={cn('grid gap-1.5', primaryMedia ? mediaMetricGridCols : plainMetricGridCols)}>
              {metricRows.map((m) => (
                <div
                  key={m.key}
                  className={cn(
                    'rounded-lg border border-border min-w-0',
                    primaryMedia ? 'px-2 py-1' : 'px-2.5 py-1.5'
                  )}
                  style={{ backgroundColor: 'color-mix(in oklch, var(--muted) 26%, transparent)' }}
                >
                  <div className="truncate text-[11px] text-muted-foreground leading-tight" title={m.label}>
                    {m.label}
                  </div>
                  {m.isEmpty ? (
                    <span
                      data-metric-placeholder="true"
                      className="mt-1 inline-block h-3.5 w-10 rounded bg-muted-50"
                      aria-label={t('defaultStates.noData')}
                    />
                  ) : m.isBoolean ? (
                    <span
                      className={cn(
                        'mt-0.5 inline-flex items-center rounded-md px-1.5 py-0.5 text-[11px] font-semibold',
                        m.boolVal ? 'bg-success-light text-success' : 'bg-muted-50 text-muted-foreground'
                      )}
                    >
                      {m.value}
                    </span>
                  ) : (
                    <div
                      className={cn(
                        indicatorFontWeight.value,
                        'truncate tabular-nums text-foreground',
                        !primaryMedia && metricRows.length === 1 ? 'text-xl mt-0.5' : primaryMedia ? 'text-xs mt-0.5' : 'text-sm mt-0.5'
                      )}
                      title={m.value}
                    >
                      {m.value}
                    </div>
                  )}
                </div>
              ))}
            </div>
          </div>
        )}

        {/* Footer: 2 pinned quick commands + "+N" command palette + "+N" all metrics + last seen */}
        {(allCommands.length > 0 || overflowMetricsCount > 0 || (showLastSeen && lastSeenRaw)) && (
          <div className="flex items-center justify-between gap-2 pt-1.5 border-t border-border shrink-0">
            {(allCommands.length > 0 || overflowMetricsCount > 0) && (
              <div className="flex items-center gap-1.5 min-w-0 flex-1">
                {primaryCommands.map((cmd) => (
                  <Button
                    key={cmd.name}
                    type="button"
                    variant="outline"
                    size="sm"
                    disabled={editMode || isReadOnly || sendingCmd !== null}
                    onClick={() => handleCommandTrigger(cmd)}
                    className="h-7 px-2.5 text-xs gap-1 min-w-0"
                    title={isReadOnly ? t('sharedDashboard.readOnly') : cmd.label}
                  >
                    {sendingCmd === cmd.name ? (
                      <Loader2 className="h-3 w-3 animate-spin shrink-0" />
                    ) : cmd.hasParams ? (
                      <SlidersHorizontal className="h-3 w-3 shrink-0" />
                    ) : (
                      <Play className="h-3 w-3 shrink-0" />
                    )}
                    <span className="truncate max-w-[100px]">{cmd.label}</span>
                  </Button>
                ))}

                {overflowCommands.length > 0 && (
                  <Popover
                    open={cmdPopoverOpen}
                    onOpenChange={(next) => {
                      setCmdPopoverOpen(next)
                      if (!next) setCmdSearch('')
                    }}
                  >
                    <PopoverTrigger asChild>
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        data-device-more-commands
                        disabled={editMode || isReadOnly}
                        className="h-7 px-2 text-xs gap-1 shrink-0 tabular-nums"
                        title={isReadOnly ? t('sharedDashboard.readOnly') : t('visualDashboard.allCommands')}
                      >
                        <Terminal className="h-3 w-3 shrink-0" />
                        <span>+{overflowCommands.length}</span>
                      </Button>
                    </PopoverTrigger>
                    <PopoverContent
                      align="start"
                      className="w-64 p-0 rounded-xl border border-border bg-popover shadow-md overflow-hidden"
                    >
                      <div className="flex items-center justify-between px-3 py-2 border-b border-border bg-muted-20">
                        <span className="text-xs font-semibold text-foreground">
                          {t('visualDashboard.allCommands')}
                        </span>
                        <span className="text-[11px] tabular-nums text-muted-foreground bg-background border border-border px-1.5 py-0.5 rounded-md">
                          {allCommands.length}
                        </span>
                      </div>

                      {allCommands.length > 5 && (
                        <div className="p-2 border-b border-border">
                          <div className="relative">
                            <Search className="absolute left-2.5 top-1/2 -translate-y-1/2 h-3.5 w-3.5 text-muted-foreground" />
                            <Input
                              value={cmdSearch}
                              onChange={(e) => setCmdSearch(e.target.value)}
                              placeholder={t('visualDashboard.searchCommands')}
                              className="h-8 pl-8 text-xs bg-background"
                            />
                          </div>
                        </div>
                      )}

                      <div className="max-h-60 overflow-y-auto p-1.5 space-y-0.5">
                        {filteredPaletteCommands.length === 0 ? (
                          <div className="px-3 py-4 text-center text-xs text-muted-foreground">
                            {t('visualDashboard.noMatchingCommands')}
                          </div>
                        ) : (
                          filteredPaletteCommands.map((cmd) => (
                            <button
                              key={cmd.name}
                              type="button"
                              disabled={sendingCmd !== null}
                              onClick={() => handleCommandTrigger(cmd)}
                              className="w-full flex items-center justify-between gap-2 px-2.5 py-2 rounded-lg text-left hover:bg-muted-30 transition-colors disabled:opacity-50"
                            >
                              <div className="min-w-0 flex-1">
                                <div className="text-xs font-medium text-foreground truncate">
                                  {cmd.label}
                                </div>
                                {cmd.description && (
                                  <div className="text-[11px] text-muted-foreground truncate">
                                    {cmd.description}
                                  </div>
                                )}
                              </div>
                              {cmd.hasParams ? (
                                <span className="inline-flex items-center gap-1 shrink-0 rounded-md bg-muted-50 px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground">
                                  <SlidersHorizontal className="h-2.5 w-2.5" />
                                  {t('visualDashboard.requiresParams')}
                                </span>
                              ) : (
                                <Play className="h-3 w-3 text-muted-foreground shrink-0" />
                              )}
                            </button>
                          ))
                        )}
                      </div>
                    </PopoverContent>
                  </Popover>
                )}

                {overflowMetricsCount > 0 && (
                  <Popover
                    open={metricsPopoverOpen}
                    onOpenChange={(next) => {
                      setMetricsPopoverOpen(next)
                      if (!next) setMetricSearch('')
                    }}
                  >
                    <PopoverTrigger asChild>
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        data-device-more-metrics
                        className="h-7 px-2 text-xs gap-1 shrink-0 tabular-nums"
                        title={t('visualDashboard.allMetrics')}
                      >
                        <Activity className="h-3 w-3 shrink-0" />
                        <span>+{overflowMetricsCount}</span>
                      </Button>
                    </PopoverTrigger>
                    <PopoverContent
                      align="start"
                      className="w-64 p-0 rounded-xl border border-border bg-popover shadow-md overflow-hidden"
                    >
                      <div className="flex items-center justify-between px-3 py-2 border-b border-border bg-muted-20">
                        <span className="text-xs font-semibold text-foreground">
                          {t('visualDashboard.allMetrics')}
                        </span>
                        <span className="text-[11px] tabular-nums text-muted-foreground bg-background border border-border px-1.5 py-0.5 rounded-md">
                          {allScalarMetrics.length}
                        </span>
                      </div>

                      {allScalarMetrics.length > 5 && (
                        <div className="p-2 border-b border-border">
                          <div className="relative">
                            <Search className="absolute left-2.5 top-1/2 -translate-y-1/2 h-3.5 w-3.5 text-muted-foreground" />
                            <Input
                              value={metricSearch}
                              onChange={(e) => setMetricSearch(e.target.value)}
                              placeholder={t('visualDashboard.searchMetrics')}
                              className="h-8 pl-8 text-xs bg-background"
                            />
                          </div>
                        </div>
                      )}

                      <div className="max-h-60 overflow-y-auto p-1.5 space-y-0.5">
                        {filteredPaletteMetrics.length === 0 ? (
                          <div className="px-3 py-4 text-center text-xs text-muted-foreground">
                            {t('visualDashboard.noMatchingMetrics')}
                          </div>
                        ) : (
                          filteredPaletteMetrics.map((m) => (
                            <div
                              key={m.key}
                              className="flex items-center justify-between gap-2 px-2.5 py-1.5 rounded-lg hover:bg-muted-20"
                            >
                              <div className="min-w-0 flex-1">
                                <div className="text-xs font-medium text-foreground truncate" title={m.label}>
                                  {m.label}
                                </div>
                                {m.key !== m.label && (
                                  <div className="text-[10px] font-mono text-muted-foreground truncate">
                                    {m.key}
                                  </div>
                                )}
                              </div>
                              {m.isEmpty ? (
                                <span
                                  data-metric-placeholder="true"
                                  className="inline-block h-3.5 w-10 rounded bg-muted-50 shrink-0"
                                  aria-label={t('defaultStates.noData')}
                                />
                              ) : m.isBoolean ? (
                                <span
                                  className={cn(
                                    'shrink-0 rounded-md px-1.5 py-0.5 text-[11px] font-semibold',
                                    m.boolVal ? 'bg-success-light text-success' : 'bg-muted-50 text-muted-foreground'
                                  )}
                                >
                                  {m.value}
                                </span>
                              ) : (
                                <span className="shrink-0 text-xs font-semibold tabular-nums text-foreground">
                                  {m.value}
                                </span>
                              )}
                            </div>
                          ))
                        )}
                      </div>
                    </PopoverContent>
                  </Popover>
                )}
              </div>
            )}

            {showLastSeen && lastSeenRaw && (
              <span
                className="ml-auto text-[10px] text-muted-foreground opacity-80 tabular-nums shrink-0 truncate"
                title={`${t('visualDashboard.lastSeen')}: ${formatRelativeTime(lastSeenRaw)}`}
              >
                {formatRelativeTime(lastSeenRaw)}
              </span>
            )}
          </div>
        )}
      </div>

      {/* Global media fullscreen lightbox (rendered via portal to escape grid transforms) */}
      {lightboxOpen &&
        primaryMedia &&
        createPortal(
          <div
            data-device-media-lightbox="true"
            className="fixed inset-0 z-[110] bg-black/85 backdrop-blur-sm flex flex-col"
            onClick={() => setLightboxOpen(false)}
          >
            <div
              className="flex items-center justify-between gap-3 px-4 py-3 shrink-0 text-white border-b border-white/10"
              onClick={(e) => e.stopPropagation()}
            >
              <div className="flex items-center gap-2 min-w-0">
                {primaryMedia.kind === 'video' ? (
                  <Video className="h-4 w-4 text-primary shrink-0" />
                ) : (
                  <Camera className="h-4 w-4 text-primary shrink-0" />
                )}
                <span className="text-sm font-medium truncate">
                  {deviceName} · {primaryMedia.label}
                </span>
              </div>

              <div className="flex items-center gap-1.5 shrink-0">
                {primaryMedia.kind === 'image' && (
                  <>
                    <button
                      type="button"
                      aria-label="Zoom out"
                      disabled={lightboxZoom <= 1}
                      onClick={() => setLightboxZoom((z) => Math.max(1, Math.round((z - 0.5) * 10) / 10))}
                      className="h-8 w-8 rounded-lg bg-white/10 hover:bg-white/20 disabled:opacity-40 disabled:cursor-not-allowed inline-flex items-center justify-center transition-colors"
                    >
                      <ZoomOut className="h-4 w-4" />
                    </button>
                    <button
                      type="button"
                      data-lightbox-zoom
                      onClick={() => setLightboxZoom(1)}
                      className="h-8 px-2.5 rounded-lg bg-white/10 hover:bg-white/20 text-xs font-medium tabular-nums inline-flex items-center justify-center transition-colors"
                    >
                      {Math.round(lightboxZoom * 100)}%
                    </button>
                    <button
                      type="button"
                      aria-label="Zoom in"
                      disabled={lightboxZoom >= 3}
                      onClick={() => setLightboxZoom((z) => Math.min(3, Math.round((z + 0.5) * 10) / 10))}
                      className="h-8 w-8 rounded-lg bg-white/10 hover:bg-white/20 disabled:opacity-40 disabled:cursor-not-allowed inline-flex items-center justify-center transition-colors"
                    >
                      <ZoomIn className="h-4 w-4" />
                    </button>
                    <a
                      href={primaryMedia.src}
                      download={`${deviceName || 'device'}-${primaryMedia.key}`}
                      aria-label={t('imageDisplay.download')}
                      className="h-8 w-8 rounded-lg bg-white/10 hover:bg-white/20 inline-flex items-center justify-center transition-colors"
                    >
                      <Download className="h-4 w-4" />
                    </a>
                  </>
                )}
                <button
                  type="button"
                  onClick={() => setLightboxOpen(false)}
                  className="h-8 w-8 rounded-lg bg-white/10 hover:bg-white/20 text-white inline-flex items-center justify-center transition-colors"
                  aria-label={t('common.close')}
                >
                  <X className="h-4 w-4" />
                </button>
              </div>
            </div>

            <div
              className="flex-1 min-h-0 overflow-auto flex p-4"
              onClick={() => setLightboxOpen(false)}
            >
              <div className="m-auto" onClick={(e) => e.stopPropagation()}>
                {primaryMedia.kind === 'video' ? (
                  <video
                    src={primaryMedia.src}
                    controls
                    autoPlay
                    className="max-w-[92vw] max-h-[82vh] rounded-lg object-contain shadow-2xl"
                  />
                ) : (
                  <img
                    src={primaryMedia.src}
                    alt={primaryMedia.label}
                    onClick={() => setLightboxZoom((z) => (z > 1 ? 1 : 2))}
                    className={cn(
                      'rounded-lg shadow-2xl select-none transition-all duration-150',
                      lightboxZoom > 1
                        ? 'cursor-zoom-out max-w-none'
                        : 'max-w-[92vw] max-h-[82vh] object-contain cursor-zoom-in',
                    )}
                    style={
                      lightboxZoom > 1
                        ? { width: `${Math.round(lightboxZoom * 72)}vw`, height: 'auto' }
                        : undefined
                    }
                  />
                )}
              </div>
            </div>
          </div>,
          getPortalRoot(),
        )}

      {/* Parameterized command dialog */}
      <UnifiedFormDialog
        open={activeParamCommand !== null}
        onOpenChange={(next) => {
          if (!next) {
            setActiveParamCommand(null)
            setCommandParams({})
          }
        }}
        title={activeParamCommand?.label || t('commandButton.sendCommand')}
        icon={<Terminal className="h-5 w-5" />}
        width="sm"
        isSubmitting={sendingCmd !== null}
        onSubmit={handleConfirmParamSend}
        submitLabel={sendingCmd !== null ? t('commandButton.sending') : t('commandButton.send')}
      >
        {activeParamCommand && (
          <div className="space-y-4">
            <ParameterForm
              parameters={activeParamCommand.parameters}
              groups={activeParamCommand.parameterGroups}
              values={commandParams}
              onChange={(paramName, val) =>
                setCommandParams((prev) => ({ ...prev, [paramName]: val }))
              }
              hideDefault={false}
              grouped={activeParamCommand.parameterGroups.length > 0}
            />
          </div>
        )}
      </UnifiedFormDialog>
    </WidgetCardFrame>
  )
})
