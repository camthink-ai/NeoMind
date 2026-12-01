import { useState } from "react"
import { useTranslation } from "react-i18next"
import { Button } from "@/components/ui/button"
import { Badge } from "@/components/ui/badge"
import { UnifiedFormDialog } from "@/components/dialog/UnifiedFormDialog"
import { ParameterForm } from "@/components/devices/ParameterForm"
import { seedCommandDefaults } from "@/components/devices/seedCommandDefaults"
import {
  prepareCommandParams,
  validateCommandParams,
} from "@/components/devices/commandParams"
import { CommandDeliveryLadderPanel } from "@/components/devices/CommandDeliveryLadderPanel"
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
  DialogDescription,
} from "@/components/ui/dialog"
import { ResponsiveTable, type TableColumn, EmptyState, Pagination } from "@/components/shared"
import { DeviceStatusBadge } from "@/components/shared/DeviceStatusBadge"
import { ChevronLeft, Send, Clock, Zap, Sparkles, Settings, Info, ChevronRight, X, Image as ImageIcon, Database, Download } from "lucide-react"
import { toast } from "@/components/ui/use-toast"
import { formatTimestamp } from "@/lib/utils/format"
import { useServerUrl } from "@/lib/server-url"
import { resolveTelemetryPageTotal } from "@/lib/api/telemetry"
import type { Device, DeviceType, CommandDefinition, TelemetryDataResponse, DeviceCurrentStateResponse } from "@/types"
import { isBase64Image, getImageDataUrl } from "./utils"
import { cn } from "@/lib/utils"
import { textMini } from "@/design-system/tokens/typography"
import { useIsMobile } from "@/hooks/useMobile"
import type { TFunction } from "i18next"

/** Map adapter_id to a localized broker display name.
 *  Avoids rendering backend-hardcoded Chinese (`内置MQTT`/`外部MQTT`) directly. */
function formatBrokerName(t: TFunction, device: Device): string {
  const aid = device.adapter_id
  if (aid === "internal-mqtt" || !aid) {
    return t('devices:detailPage.brokerInternalMqtt', { defaultValue: 'Internal MQTT' })
  }
  if (aid.startsWith("external-mqtt")) {
    return t('devices:detailPage.brokerExternalMqtt', { defaultValue: 'External MQTT ({{id}})', id: aid })
  }
  // Real plugin — show id as-is (plugin metadata is the source of truth)
  return aid
}

// Pagination constants
const PAGE_SIZE = 10

interface DeviceDetailProps {
  device: Device | null
  deviceType: DeviceType | null
  deviceCurrentState: DeviceCurrentStateResponse | null
  telemetryData: TelemetryDataResponse | null
  telemetryLoading: boolean
  selectedMetric: string | null
  onBack: () => void
  onRefresh: () => void
  onMetricClick: (
    metricName: string,
    offset?: number,
    limit?: number,
    cursor?: number | null,
  ) => Promise<void>
  onMetricBack: () => void
  /**
   * Returns a delivery result when the backend accepted the send, or false.
   * Truthy ≠ device ACK — inspect `delivery` for the ladder.
   */
  onSendCommand: (
    commandName: string,
    params: Record<string, unknown>,
  ) => Promise<import('@/lib/commandDeliveryLadder').SendCommandDeliveryResult | false>
}

function renderMetricValue(
  value: unknown,
  onImageClick?: (src: string) => void,
  truncate = true,
  maxLength = 50,
  t?: TFunction
): React.ReactNode {
  if (value === null || value === undefined) return <span className="text-muted-foreground">-</span>
  // Note: This is a helper function that will receive t through props when needed in i18n context
  // For now, we'll use the component's i18n context by moving this inside the component
  if (typeof value === "boolean") {
    return (
      <span className={value ? "text-success" : "text-error"}>
        {value ? (t?.("common:yes") ?? "Yes") : (t?.("common:no") ?? "No")}
      </span>
    )
  }
  if (typeof value === "number") return <span className="font-semibold tabular-nums">{parseFloat(value.toFixed(2))}</span>
  if (typeof value === "string" && isBase64Image(value)) {
    const imgSrc = getImageDataUrl(value) ?? value
    return (
      <div
        className="cursor-pointer hover:opacity-80 transition-opacity"
        onClick={(e) => {
          e.stopPropagation() // Prevent opening history dialog
          onImageClick?.(imgSrc)
        }}
      >
        <img src={imgSrc} alt="metric" className="h-16 w-16 object-cover rounded-lg" />
      </div>
    )
  }
  if (typeof value === "string") {
    if (truncate && value.length > maxLength) {
      return value.slice(0, maxLength) + "..."
    }
    return value
  }
  if (typeof value === "object" && value !== null) {
    if (Array.isArray(value)) {
      // Show array elements with better formatting
      if (value.length === 0) return <span className="text-muted-foreground text-xs">[]</span>
      // For arrays of objects or complex types, show count and preview
      const hasObjects = value.some(v => typeof v === 'object' && v !== null)
      if (hasObjects || value.length > 5) {
        return (
          <span className="text-xs font-mono" title={JSON.stringify(value, null, 2)}>
            <span className="text-muted-foreground">Array[{value.length}]</span>
            {value.length > 0 && (
              <span className="ml-1 text-muted-foreground">
                {typeof value[0] === 'object' ? '{...}' : String(value[0])}
                {value.length > 1 && ', ...'}
              </span>
            )}
          </span>
        )
      }
      // For small arrays of primitives, show all elements
      const elements = value.map((v, i) => {
        if (typeof v === 'string') {
          return <span key={i} className="text-info">"{v}"</span>
        }
        if (typeof v === 'number') {
          return <span key={i} className="text-warning">{v}</span>
        }
        if (typeof v === 'boolean') {
          return <span key={i} className={v ? "text-success" : "text-error"}>{String(v)}</span>
        }
        return <span key={i} className="text-muted-foreground">{String(v)}</span>
      })
      return (
        <span className="text-xs font-mono">
          <span className="text-muted-foreground">[</span>
          {elements.map((el, i) => (
            <span key={i}>{i > 0 && <span className="text-muted-foreground">, </span>}{el}</span>
          ))}
          <span className="text-muted-foreground">]</span>
        </span>
      )
    }
    // For objects, show as formatted JSON with truncation
    const str = JSON.stringify(value, null, 2)
    if (truncate && str.length > maxLength) {
      return (
        <span className="text-xs font-mono text-muted-foreground" title={str}>
          {str.slice(0, maxLength)}...
        </span>
      )
    }
    return <span className="text-xs font-mono text-muted-foreground">{str}</span>
  }
  return String(value)
}

export function DeviceDetail({
  device,
  deviceType,
  deviceCurrentState,
  telemetryData,
  telemetryLoading,
  selectedMetric,
  onBack,
  onRefresh: _onRefresh,
  onMetricClick,
  onMetricBack,
  onSendCommand,
}: DeviceDetailProps) {
  const { t } = useTranslation(['common', 'devices'])
  const isMobile = useIsMobile()
  const serverUrl = useServerUrl()
  const [metricHistoryOpen, setMetricHistoryOpen] = useState(false)
  const [imagePreviewOpen, setImagePreviewOpen] = useState(false)
  const [previewImageSrc, setPreviewImageSrc] = useState<string | null>(null)
  const [commandDialogOpen, setCommandDialogOpen] = useState(false)
  const [selectedCommandDef, setSelectedCommandDef] = useState<CommandDefinition | null>(null)
  const [dialogParams, setDialogParams] = useState<Record<string, unknown>>({})
  const [commandExecuting, setCommandExecuting] = useState(false)
  const [commandResult, setCommandResult] = useState<{
    success: boolean
    delivery?: import('@/lib/commandDeliveryLadder').SendCommandDeliveryResult
    error?: string
  } | null>(null)

  // Pagination state
  const [currentPage, setCurrentPage] = useState(1)

  // Use commands from unified response or fallback to deviceType
  const commands = deviceCurrentState?.commands || deviceType?.commands || []
  const templateMetrics = deviceType?.metrics || []

  // Build all metrics from unified response (template + virtual + runtime auto-extracted)
  const metricsMap = deviceCurrentState?.metrics || {}

  // Template metrics first (curated display_name/unit/data_type), then every
  // non-template metric the device has actually reported. Runtime auto-extracted
  // metrics have is_virtual=false — filtering on is_virtual hides the only
  // metrics with live values whenever a type's template doesn't match the
  // device's real payload (all template cards render "-").
  const templateMetricNames = new Set(templateMetrics.map((m) => m.name))
  const metricDefinitions = [
    ...templateMetrics,
    ...Object.entries(metricsMap)
      .filter(([name]) => !templateMetricNames.has(name))
      .map(([name, v]) => ({
        name,
        display_name: v.display_name || name,
        data_type: v.data_type as 'float' | 'integer' | 'string' | 'boolean' | 'binary' | 'array',
        unit: v.unit,
      })),
  ]

  const handleCommandClick = (cmd: CommandDefinition) => {
    setSelectedCommandDef(cmd)
    setCommandResult(null)
    setDialogParams(seedCommandDefaults(cmd.parameters))
    setCommandDialogOpen(true)
  }

  const handleSendCommand = async () => {
    if (!selectedCommandDef) return

    const validated = validateCommandParams(
      selectedCommandDef.parameters,
      dialogParams,
    )
    if (!validated.ok) {
      setCommandResult({
        success: false,
        error: validated.errors.map((e) => e.message).join('\n'),
      })
      return
    }

    const payload = prepareCommandParams(
      selectedCommandDef.parameters,
      dialogParams,
    )

    setCommandExecuting(true)
    setCommandResult(null)
    try {
      const result = await onSendCommand(selectedCommandDef.name, payload)
      if (result) {
        setCommandResult({ success: true, delivery: result })
      } else {
        setCommandResult({
          success: false,
          error: t('devices:sendCommandFailed', {
            defaultValue: 'Failed to send command',
          }),
        })
      }
    } catch (e) {
      setCommandResult({
        success: false,
        error: e instanceof Error ? e.message : String(e),
      })
    } finally {
      setCommandExecuting(false)
    }
  }

  const handleCommandDialogClose = (open: boolean) => {
    setCommandDialogOpen(open)
    if (!open) {
      setCommandResult(null)
      setSelectedCommandDef(null)
    }
  }

  const handleMetricCardClick = async (key: string) => {
    // Reset pagination when opening a new metric
    setCurrentPage(1)
    // Open dialog immediately for instant visual feedback
    setMetricHistoryOpen(true)
    // Fetch data in background — dialog shows loading skeleton via telemetryLoading
    await onMetricClick(key, 0, PAGE_SIZE)
  }

  const getMetricDisplayName = (metricName: string): string => {
    // First check unified response
    if (metricsMap[metricName]?.display_name) {
      return metricsMap[metricName].display_name
    }
    // Fallback to template
    const metricDef = deviceType?.metrics?.find(m => m.name === metricName)
    if (metricDef) return metricDef.display_name || metricName
    if (metricName.includes('.')) {
      return metricName.split('.').map(part => {
        const def = deviceType?.metrics?.find(m => m.name === part)
        return def?.display_name || part
      }).join(' / ')
    }
    return metricName
  }

  const isMetricImage = (value: unknown): boolean => {
    if (typeof value === 'string' && isBase64Image(value)) return true
    return false
  }

  const downloadImage = (src: string, timestamp?: string) => {
    try {
      let filename = `${device?.name || 'device'}_${selectedMetric || 'metric'}${timestamp ? '_' + timestamp.replace(/[:\s]/g, '-') : ''}`

      // For /api/images/ URLs: fetch the image file, convert to blob, download
      if (src.startsWith('http') && src.includes('/api/images/')) {
        fetch(src).then(r => r.blob()).then(blob => {
          const ext = blob.type.split('/')[1] === 'jpeg' ? 'jpg' : blob.type.split('/')[1] || 'png'
          const link = document.createElement('a')
          link.href = URL.createObjectURL(blob)
          link.download = `${filename}.${ext}`
          document.body.appendChild(link)
          link.click()
          document.body.removeChild(link)
          URL.revokeObjectURL(link.href)
          toast({ title: t('devices:detailPage.downloadSuccess') })
        }).catch(() => toast({ variant: 'destructive', title: t('devices:detailPage.downloadFailed') }))
        return
      }

      // For base64 data URLs: direct download
      const mimeMatch = src.match(/^data:image\/(\w+);/)
      const ext = mimeMatch?.[1] === 'jpeg' ? 'jpg' : mimeMatch?.[1] || 'png'
      filename += `.${ext}`

      const link = document.createElement('a')
      link.href = src
      link.download = filename
      document.body.appendChild(link)
      link.click()
      document.body.removeChild(link)

      toast({ title: t('devices:detailPage.downloadSuccess') })
    } catch {
      toast({ variant: 'destructive', title: t('devices:detailPage.downloadFailed') })
    }
  }

  if (!device) return null

  // Effective offline timeout: device override > template default > none
  const effectiveTimeout = device.effective_offline_timeout_secs ?? device.offline_timeout_secs

  // Get current metric data from API response (already paginated)
  const currentMetricData = selectedMetric && telemetryData?.data[selectedMetric]
    ? telemetryData.data[selectedMetric]
    : []
    
  // Pagination info from API response
  const pagination = telemetryData?.pagination
  // Cursor pages report only the points still to come; convert to the
  // whole-window count the pager needs.
  const totalCount =
    resolveTelemetryPageTotal(pagination, currentPage, PAGE_SIZE) ?? currentMetricData.length
  const totalPages = Math.ceil(totalCount / PAGE_SIZE)
  const _hasNextPage = currentPage < totalPages
  const _hasPrevPage = currentPage > 1
  
  // Handle page change
  const handlePageChange = async (newPage: number) => {
    if (!selectedMetric) return
    const offset = (newPage - 1) * PAGE_SIZE
    // Sequential next-page: prefer next_cursor (bounds the scan to the older
    // side and stays stable as new points arrive). Arbitrary jumps still use
    // storage-side offset (fixed — no more empty pages past 100).
    const cursor =
      newPage === currentPage + 1
        ? telemetryData?.pagination?.next_cursor ?? undefined
        : undefined
    setCurrentPage(newPage)
    await onMetricClick(selectedMetric, offset, PAGE_SIZE, cursor)
  }

  // Metric history table columns
  const metricHistoryColumns: TableColumn[] = [
    { key: 'timestamp', label: t('devices:detailPage.timeLabel'), width: '40%' },
    { key: 'value', label: t('devices:detailPage.valueLabel'), width: '60%' },
  ]

  const renderMetricHistoryCell = (columnKey: string, rowData: Record<string, unknown>) => {
    const point = rowData as unknown as { timestamp: number; value: unknown }
    switch (columnKey) {
      case 'timestamp':
        return (
          <span className="text-sm text-muted-foreground">
            {formatTimestamp(point.timestamp)}
          </span>
        )
      case 'value': {
        if (isMetricImage(point.value)) {
          const imgSrc = getImageDataUrl(String(point.value)) ?? String(point.value)
          return (
            <div className="flex items-center gap-2">
              <div
                className="cursor-pointer hover:opacity-80 transition-opacity inline-block"
                onClick={() => {
                  setPreviewImageSrc(imgSrc)
                  setImagePreviewOpen(true)
                }}
              >
                <img src={imgSrc} alt="metric" className="h-12 w-12 object-cover rounded-lg" loading="lazy" />
              </div>
              <Button
                variant="ghost"
                size="icon"
                className="h-8 w-8 shrink-0 sm:h-8 sm:w-8"
                onClick={(e) => {
                  e.stopPropagation()
                  downloadImage(imgSrc, formatTimestamp(point.timestamp))
                }}
                title={t('devices:detailPage.downloadImage')}
              >
                <Download className="h-4 w-4" />
              </Button>
            </div>
          )
        }
        const isComplexValue = typeof point.value === 'object' && point.value !== null
        const isLongString = typeof point.value === 'string' && point.value.length > 100
        if (isComplexValue || isLongString) {
          return (
            <details className="group">
              <summary className="cursor-pointer text-sm text-muted-foreground hover:text-foreground transition-colors list-none flex items-center gap-2">
                <span>{t('devices:detailPage.clickToViewFull')}</span>
                <ChevronRight className="h-4 w-4 transition-transform group-open:rotate-90" />
              </summary>
              <div className="mt-2 p-3 bg-muted-50 rounded-lg max-h-[300px] overflow-auto">
                <pre className="text-xs font-mono whitespace-pre-wrap break-all">
                  {typeof point.value === 'string'
                    ? point.value
                    : JSON.stringify(point.value, null, 2)
                  }
                </pre>
              </div>
            </details>
          )
        }
        return <span className="text-sm">{renderMetricValue(point.value, undefined, false, 50, t)}</span>
      }
      default:
        return null
    }
  }

  return (
    <>
      <div className="flex flex-col flex-1 h-full overflow-hidden bg-background">
        {/* Compact device summary. Mobile safe-area and back navigation live
            in MobilePageHeader above this view; desktop still reserves the
            title-bar inset for the full-bleed detail surface. */}
        <div
          className={cn("relative z-[15] flex shrink-0 items-center justify-between gap-2", isMobile ? "px-4 pb-3 pt-1" : "px-4 py-5 sm:px-6 md:px-8")}
          style={isMobile ? undefined : { paddingTop: "calc(env(safe-area-inset-top, 0px) + var(--titlebar-inset, 0px) + 2.75rem)" }}
        >
          <div className="flex items-center gap-3 min-w-0 flex-1">
            <Button
              variant="outline"
              size="icon"
              onClick={onBack}
              className="rounded-full shrink-0 bg-background hidden md:inline-flex"
            >
              <ChevronLeft className="h-5 w-5" />
            </Button>
            <div className="flex items-center gap-2 sm:gap-3 min-w-0">
              <div className={cn(
                "w-10 h-10 sm:w-12 sm:h-12 rounded-xl flex items-center justify-center shrink-0",
                device.status === 'online'
                  ? "bg-success-light text-success"
                  : "bg-muted text-muted-foreground"
              )}>
                <Zap className={cn(
                  "h-5 w-5 sm:h-6 sm:w-6",
                  device.status === 'online' ? "text-success" : "text-muted-foreground"
                )} />
              </div>
              <div className="min-w-0">
                {!isMobile && <h1 className="truncate text-xl font-semibold">{device.name || device.id}</h1>}
                <p className={cn("truncate text-muted-foreground", isMobile ? "text-xs" : "mt-0.5 text-sm")}>
                  {device.device_type}
                </p>
                {isMobile && (
                  <p className="mt-0.5 truncate font-mono text-mini text-muted-foreground">
                    {device.device_id || device.id}
                  </p>
                )}
              </div>
            </div>
          </div>
          <div className="flex items-center gap-1.5 sm:gap-2 shrink-0">
            <DeviceStatusBadge device={device} className="px-2 sm:px-3 py-1 sm:py-1.5 text-xs sm:text-sm" />
          </div>
        </div>

        {/* Content */}
        <div className={cn("flex-1 overflow-auto", isMobile ? "px-4 pb-[calc(6rem+env(safe-area-inset-bottom,0px))]" : "px-6 pb-6")}>
          <div className="max-w-6xl mx-auto space-y-5">

            {/* Device Info Card */}
            <div className={cn("rounded-lg", isMobile ? "py-2" : "border border-border bg-card p-6 shadow-sm")}>
              <div className="flex items-center gap-2 mb-3 sm:mb-4">
                <Info className="h-5 w-5 text-muted-foreground" />
                <h2 className="font-semibold">{t('devices:detailPage.deviceInfo')}</h2>
              </div>
              <div className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)] md:grid-cols-4 gap-3 sm:gap-4">
                <div className="space-y-1">
                  <p className="text-xs text-muted-foreground">{t('devices:detailPage.connectionMethod')}</p>
                  <Badge variant="secondary" className="text-xs">{device.adapter_type || 'mqtt'}</Badge>
                </div>
                <div className="space-y-1">
                  <p className="text-xs text-muted-foreground">{t('devices:detailPage.deviceTypeLabel')}</p>
                  <p className="text-sm font-medium">{device.device_type || '-'}</p>
                </div>
                <div className="space-y-1">
                  <p className="text-xs text-muted-foreground">{t('devices:detailPage.lastOnlineLabel')}</p>
                  <p className="text-sm font-medium">
                    {device.last_seen ? formatTimestamp(new Date(device.last_seen).getTime() / 1000) : '-'}
                  </p>
                </div>
                <div className="space-y-1">
                  <p className="text-xs text-muted-foreground">{t('devices:detailPage.deviceId', { defaultValue: 'Device ID' })}</p>
                  <code className="text-xs font-mono text-muted-foreground break-all">{device.device_id || device.id}</code>
                </div>

                {/* Row 2: transport + offline timeout + counts */}
                {device.transport_connected !== undefined && (
                  <div className="space-y-1">
                    <p className="text-xs text-muted-foreground">{t('devices:detailPage.transportState', { defaultValue: 'Transport' })}</p>
                    <p className="text-sm font-medium">
                      {device.transport_connected
                        ? t('devices:detailPage.transportConnected', { defaultValue: 'Connected' })
                        : t('devices:detailPage.transportDisconnected', { defaultValue: 'Disconnected' })}
                    </p>
                  </div>
                )}
                {effectiveTimeout !== undefined && (
                  <div className="space-y-1">
                    <p className="text-xs text-muted-foreground">{t('devices:detailPage.offlineTimeout', { defaultValue: 'Offline Timeout' })}</p>
                    <p className="text-sm font-medium">
                      {device.offline_timeout_secs
                        ? `${device.offline_timeout_secs}s (${t('devices:detailPage.timeoutOverride', { defaultValue: 'override' })})`
                        : `${effectiveTimeout}s (${t('devices:detailPage.timeoutDefault', { defaultValue: 'default' })})`}
                    </p>
                  </div>
                )}
                <div className="space-y-1">
                  <p className="text-xs text-muted-foreground">{t('devices:headers.metrics', { defaultValue: 'Metrics' })}</p>
                  <p className="text-sm font-medium tabular-nums">{device.metric_count ?? metricDefinitions.length ?? '-'}</p>
                </div>
                <div className="space-y-1">
                  <p className="text-xs text-muted-foreground">{t('devices:headers.commands', { defaultValue: 'Commands' })}</p>
                  <p className="text-sm font-medium tabular-nums">{device.command_count ?? commands.length ?? '-'}</p>
                </div>

                {/* Row 3: plugin / broker association */}
                {(device.plugin_name || device.adapter_id) && (
                  <div className="space-y-1">
                    <p className="text-xs text-muted-foreground">{t('devices:detailPage.association', { defaultValue: 'Associated Broker' })}</p>
                    <p className="text-sm font-medium truncate">{formatBrokerName(t, device)}</p>
                  </div>
                )}

                {/* Row 4: topics */}
                {device.connection_config?.telemetry_topic && (
                  <div className="space-y-1">
                    <p className="text-xs text-muted-foreground">{t('devices:detailPage.telemetryTopicLabel')}</p>
                    <p className="text-sm font-mono text-muted-foreground truncate">
                      {device.connection_config.telemetry_topic}
                    </p>
                  </div>
                )}
                {device.connection_config?.command_topic && (
                  <div className="space-y-1">
                    <p className="text-xs text-muted-foreground">{t('devices:detailPage.commandTopic', { defaultValue: 'Command Topic' })}</p>
                    <p className="text-sm font-mono text-muted-foreground truncate">
                      {device.connection_config.command_topic}
                    </p>
                  </div>
                )}
                {device.adapter_type === 'webhook' && (() => {
                  const webhookUrl = `${serverUrl}/api/devices/${device.device_id}/webhook`
                  const token = (device.config?.webhook_token || device.connection_config?.webhook_token) as string | undefined
                  return (
                    <>
                      <div className="space-y-1">
                        <p className="text-xs text-muted-foreground">Webhook URL</p>
                        <p className="text-xs font-mono text-muted-foreground break-all">{webhookUrl}</p>
                      </div>
                      <div className="space-y-1">
                        <p className="text-xs text-muted-foreground">{t('devices:add.webhookToken')}</p>
                        <p className="text-xs font-mono text-muted-foreground">
                          {token ? `${token.slice(0, 8)}${'•'.repeat(8)}${token.slice(-4)}` : t('devices:add.webhookTokenNone')}
                        </p>
                      </div>
                    </>
                  )
                })()}
              </div>
            </div>

            {/* Raw Data Section - for Simple Mode devices */}
            {deviceType?.mode === 'simple' && (
              <div className={cn("bg-card border border-border rounded-lg shadow-sm", isMobile ? "p-4" : "p-6")}>
                <div className="flex items-center gap-2 mb-3 sm:mb-4">
                  <Database className="h-5 w-5 text-muted-foreground" />
                  <h2 className="font-semibold">{t('devices:detailPage.rawDataTitle')}</h2>
                  <Badge variant="outline" className="text-xs">Raw Mode</Badge>
                </div>
                <div className="bg-muted-50 rounded-lg p-4 overflow-x-auto">
                  <pre className="text-xs font-mono text-muted-foreground break-all whitespace-pre-wrap">
                    {device?.current_values?._raw ? (
                      typeof device.current_values._raw === 'string'
                        ? device.current_values._raw
                        : JSON.stringify(device.current_values._raw, null, 2)
                    ) : (
                      <span className="text-muted-foreground">{t('devices:detailPage.noData')}</span>
                    )}
                  </pre>
                </div>
                <p className="text-xs text-muted-foreground mt-2">
                  {t('devices:detailPage.rawDataDescription')}
                </p>
              </div>
            )}

            {/* Metrics Grid */}
            {metricDefinitions.length > 0 && (
              <div>
                <div className="flex items-center gap-2 mb-4">
                  <Settings className="h-5 w-5 text-muted-foreground" />
                  <h2 className="font-semibold">{t('devices:detailPage.realtimeMetrics')}</h2>
                  <span className="text-xs text-muted-foreground">({metricDefinitions.length})</span>
                  {Object.values(metricsMap).filter(m => m.is_virtual).length > 0 && (
                    <Badge variant="secondary" className="text-xs ml-2">
                      {Object.values(metricsMap).filter(m => m.is_virtual).length} {t('devices:detailPage.virtualMetrics')}
                    </Badge>
                  )}
                </div>
                <div className={cn("grid gap-3 sm:gap-4", isMobile ? "grid-cols-1" : "grid-cols-1 sm:grid-cols-2 lg:grid-cols-3")}>
                  {metricDefinitions.map((metricDef) => {
                    // Get value from unified response (deviceCurrentState.metrics)
                    // This is the single source of truth for all metric values
                    let value = metricsMap[metricDef.name]?.value

                    // Fallback to device.current_values for real-time updates
                    if (value === undefined) {
                      const currentValue = device?.current_values?.[metricDef.name]
                      if (currentValue !== undefined) {
                        value = currentValue as string | number | boolean | unknown[] | null
                      }
                    }

                    const metricMeta = metricsMap[metricDef.name]
                    const isVirtual = metricMeta?.is_virtual || false
                    const isAiMetric = metricMeta?.source === 'ai'
                    const aiTooltip = metricMeta?.source_agent_name
                      ? t('devices:detailPage.aiSourceTooltip').replace('{{name}}', metricMeta.source_agent_name)
                      : t('devices:detailPage.aiMetric')
                    const hasImage = isMetricImage(value)
                    return (
                      <button
                        key={metricDef.name}
                        onClick={() => handleMetricCardClick(metricDef.name)}
                        className={cn(
                          "group rounded-xl border text-left transition-all duration-normal hover:border-border-hover hover:shadow-sm",
                          isMobile ? "p-3.5 active:scale-[0.99]" : "p-5",
                          isVirtual
                            ? "border-dashed border-border bg-muted-20"
                            : "border-border bg-card"
                        )}
                      >
                        <div className="flex items-start justify-between">
                          <div className="flex-1 min-w-0">
                            <div className="flex items-center gap-2 mb-1">
                              <p className="text-sm text-muted-foreground truncate">
                                {metricDef.display_name || metricDef.name}
                              </p>
                              {isAiMetric ? (
                                <span
                                  title={aiTooltip}
                                  className="inline-flex shrink-0 items-center gap-0.5 rounded-md bg-primary-light px-1.5 py-0.5 text-[10px] font-medium text-primary"
                                >
                                  <Sparkles className="h-2.5 w-2.5" />
                                  {t('devices:detailPage.aiMetric')}
                                </span>
                              ) : isVirtual ? (
                                <span className="inline-flex shrink-0 items-center rounded-md border border-border bg-card px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground">
                                  {t('devices:detailPage.virtual')}
                                </span>
                              ) : null}
                            </div>
                            <div className="text-sm break-all leading-relaxed overflow-hidden line-clamp-3 flex items-baseline gap-1.5 flex-wrap" title={typeof value === 'string' ? value : JSON.stringify(value)}>
                              <span>
                                {renderMetricValue(value, (src) => {
                                  setPreviewImageSrc(src)
                                  setImagePreviewOpen(true)
                                }, true, 40, t)}
                              </span>
                              {metricDef.unit && metricDef.unit !== '-' && value !== null && value !== undefined && (
                                <span className="text-xs text-muted-foreground shrink-0">{metricDef.unit}</span>
                              )}
                            </div>
                          </div>
                          {isAiMetric ? (
                            <Sparkles className="h-4 w-4 text-primary transition-colors shrink-0 ml-2" strokeWidth={1.75} />
                          ) : isVirtual ? (
                            <Zap className="h-4 w-4 text-muted-foreground group-hover:text-foreground transition-colors shrink-0 ml-2" strokeWidth={1.75} />
                          ) : hasImage ? (
                            <ImageIcon className="h-4 w-4 text-muted-foreground group-hover:text-foreground transition-colors shrink-0 ml-2" strokeWidth={1.75} />
                          ) : (
                            <ChevronRight className="h-4 w-4 text-muted-foreground group-hover:text-foreground transition-colors shrink-0 ml-2" strokeWidth={1.75} />
                          )}
                        </div>
                      </button>
                    )
                  })}
                </div>
              </div>
            )}

            {/* Commands Section */}
            {commands.length > 0 && (
              <div>
                <div className="flex items-center gap-2 mb-4">
                  <Send className="h-5 w-5 text-muted-foreground" />
                  <h2 className="font-semibold">{t('devices:detailPage.commandControl')}</h2>
                  <span className="text-xs text-muted-foreground">({commands.length})</span>
                </div>
                <div className={cn("grid gap-3 sm:gap-4", isMobile ? "grid-cols-1" : "grid-cols-1 sm:grid-cols-2 lg:grid-cols-3")}>
                  {commands.map((cmd) => (
                    <button
                      key={cmd.name}
                      onClick={() => handleCommandClick(cmd)}
                      className={cn(
                        "group bg-card rounded-lg text-left transition-all duration-normal hover:shadow-md border border-border hover:border-border",
                        isMobile ? "p-3 active:scale-[0.99]" : "p-6 hover:scale-[1.02]"
                      )}
                    >
                      <div className="flex items-start justify-between mb-3">
                        <div className="flex-1 min-w-0">
                          <p className="font-medium truncate">{cmd.display_name || cmd.name}</p>
                          <p className="text-xs text-muted-foreground font-mono mt-1 truncate">{cmd.name}</p>
                        </div>
                        <div className="w-10 h-10 rounded-xl bg-muted flex items-center justify-center group-hover:bg-muted-50 transition-colors">
                          <Send className="h-5 w-5 text-primary" />
                        </div>
                      </div>
                      {cmd.parameters && cmd.parameters.length > 0 && (
                        <div className="flex flex-wrap gap-1.5">
                          {cmd.parameters.slice(0, 3).map((p) => (
                            <Badge key={p.name} variant="outline" className="text-xs">
                              {p.display_name || p.name}
                            </Badge>
                          ))}
                          {cmd.parameters.length > 3 && (
                            <Badge variant="outline" className="text-xs">
                              +{cmd.parameters.length - 3}
                            </Badge>
                          )}
                        </div>
                      )}
                    </button>
                  ))}
                </div>
              </div>
            )}

          </div>
        </div>
      </div>

      {/* Metric History Dialog — compact centered modal with pinned stats & pagination */}
      <UnifiedFormDialog
        open={metricHistoryOpen}
        onOpenChange={(open) => {
          setMetricHistoryOpen(open)
          if (!open) onMetricBack()
        }}
        title={selectedMetric ? getMetricDisplayName(selectedMetric) : t('devices:detailPage.metricHistory')}
        icon={<Clock className="h-4 w-4 text-foreground shrink-0" strokeWidth={1.75} />}
        width="2xl"
        className="sm:h-[78vh]"
        contentClassName="p-0 flex flex-col min-h-0 overflow-hidden"
        hideFooter={totalCount <= PAGE_SIZE}
        footer={
          totalCount > PAGE_SIZE ? (
            <div className="flex w-full items-center justify-between gap-3">
              <span className="hidden sm:inline text-xs text-muted-foreground tabular-nums">
                {t('common:totalRecords', { count: totalCount, defaultValue: `${totalCount} records` })}
              </span>
              <div className="flex-1 sm:flex-none flex justify-center sm:justify-end">
                <Pagination
                  total={totalCount}
                  pageSize={PAGE_SIZE}
                  currentPage={currentPage}
                  onPageChange={handlePageChange}
                  hideOnMobile={false}
                />
              </div>
            </div>
          ) : undefined
        }
      >
        {(() => {
          const numericValues = currentMetricData
            .map((row) => (typeof row.value === 'number' ? row.value : Number(row.value)))
            .filter((n) => Number.isFinite(n))
          const latestVal = currentMetricData[0]?.value
          const hasStats = numericValues.length > 0
          const minVal = hasStats ? Math.min(...numericValues) : null
          const maxVal = hasStats ? Math.max(...numericValues) : null
          const avgVal = hasStats
            ? numericValues.reduce((a, b) => a + b, 0) / numericValues.length
            : null
          const fmtNum = (n: number | null) =>
            n === null ? '—' : Number.isInteger(n) ? String(n) : Number(n.toFixed(2)).toString()

          return (
            <div className="flex flex-1 min-h-0 flex-col">
              {/* Pinned summary strip */}
              {currentMetricData.length > 0 && (
                <div className="shrink-0 border-b border-glass-border bg-muted-20 px-4 py-3 sm:px-6">
                  <div className={cn("grid gap-2", hasStats ? "grid-cols-2 sm:grid-cols-4" : "grid-cols-2")}>
                    <div className="rounded-lg border border-border bg-card px-3 py-2">
                      <div className={cn(textMini, "text-muted-foreground")}>{t('common:latest', { defaultValue: 'Latest' })}</div>
                      <div className="mt-0.5 truncate text-sm font-semibold tabular-nums text-foreground">
                        {latestVal === undefined || latestVal === null ? '—' : String(latestVal)}
                      </div>
                    </div>
                    {hasStats && (
                      <>
                        <div className="rounded-lg border border-border bg-card px-3 py-2">
                          <div className={cn(textMini, "text-muted-foreground")}>{t('common:average', { defaultValue: 'Avg' })}</div>
                          <div className="mt-0.5 truncate text-sm font-semibold tabular-nums text-foreground">{fmtNum(avgVal)}</div>
                        </div>
                        <div className="rounded-lg border border-border bg-card px-3 py-2">
                          <div className={cn(textMini, "text-muted-foreground")}>{t('common:min', { defaultValue: 'Min' })}</div>
                          <div className="mt-0.5 truncate text-sm font-semibold tabular-nums text-foreground">{fmtNum(minVal)}</div>
                        </div>
                        <div className="rounded-lg border border-border bg-card px-3 py-2">
                          <div className={cn(textMini, "text-muted-foreground")}>{t('common:max', { defaultValue: 'Max' })}</div>
                          <div className="mt-0.5 truncate text-sm font-semibold tabular-nums text-foreground">{fmtNum(maxVal)}</div>
                        </div>
                      </>
                    )}
                    {!hasStats && (
                      <div className="rounded-lg border border-border bg-card px-3 py-2">
                        <div className={cn(textMini, "text-muted-foreground")}>{t('common:total', { defaultValue: 'Records' })}</div>
                        <div className="mt-0.5 truncate text-sm font-semibold tabular-nums text-foreground">{totalCount}</div>
                      </div>
                    )}
                  </div>
                </div>
              )}

              {/* Independently scrollable history table */}
              <div className="flex-1 min-h-0 overflow-y-auto px-4 py-3 sm:px-6">
                <ResponsiveTable
                  columns={metricHistoryColumns}
                  data={currentMetricData as unknown as Record<string, unknown>[]}
                  renderCell={renderMetricHistoryCell}
                  rowKey={(row) => String((row as { timestamp: number }).timestamp)}
                  loading={telemetryLoading}
                  flexHeight={false}
                  emptyState={
                    <EmptyState
                      title={t('devices:detailPage.noHistoryData')}
                    />
                  }
                />
              </div>
            </div>
          )
        })()}
      </UnifiedFormDialog>

      {/* Image Preview Dialog */}
      <Dialog open={imagePreviewOpen} onOpenChange={setImagePreviewOpen}>
        <DialogContent className="sm:max-w-4xl p-0 sm:p-0 overflow-hidden z-[110]">
          <DialogHeader className="sr-only">
            <DialogTitle>{t('devices:detailPage.preview')}</DialogTitle>
            <DialogDescription>{t('devices:detailPage.imagePreview')}</DialogDescription>
          </DialogHeader>
          <div className="absolute right-4 top-4 flex items-center gap-2 z-10">
            {previewImageSrc && (
              <button
                type="button"
                onClick={() => downloadImage(previewImageSrc)}
                className="inline-flex h-9 w-9 items-center justify-center rounded-full bg-overlay-medium text-white transition-colors hover:bg-overlay-heavy"
                title={t('devices:detailPage.downloadImage')}
              >
                <Download className="h-5 w-5" />
              </button>
            )}
            <button
              type="button"
              onClick={() => setImagePreviewOpen(false)}
              className="inline-flex h-9 w-9 items-center justify-center rounded-full bg-overlay-medium text-white transition-colors hover:bg-overlay-heavy"
            >
              <X className="h-5 w-5" />
            </button>
          </div>
          {previewImageSrc && (
            <div className="flex items-center justify-center min-h-[300px]">
              <img src={previewImageSrc} alt={t('devices:detailPage.preview')} className="max-w-full max-h-[70vh] object-contain" />
            </div>
          )}
        </DialogContent>
      </Dialog>

      {/* Command Dialog */}
      {selectedCommandDef && (
        <UnifiedFormDialog
          open={commandDialogOpen}
          onOpenChange={handleCommandDialogClose}
          title={selectedCommandDef.display_name || selectedCommandDef.name}
          icon={<Send className="h-5 w-5" />}
          width="md"
          isSubmitting={commandExecuting}
          onSubmit={handleSendCommand}
          submitLabel={commandExecuting
            ? t('devices:command.dialog.executing', { defaultValue: 'Sending...' })
            : t('devices:command.dialog.sendCommand')}
          submitDisabled={commandExecuting}
        >
          {(!selectedCommandDef.parameters || selectedCommandDef.parameters.length === 0) ? (
            // Zero-parameter command: an empty form would read as a broken
            // dialog — present it as a deliberate "direct command" state
            // instead (icon + what happens on send).
            <div className="flex flex-col items-center gap-3 py-6 text-center" data-testid="command-no-parameters">
              <div className="flex h-12 w-12 items-center justify-center rounded-full bg-muted">
                <Zap className="h-6 w-6 text-muted-foreground" aria-hidden="true" />
              </div>
              <div className="space-y-1">
                <p className="text-sm font-medium text-foreground">
                  {t('devices:command.dialog.noParametersTitle', { defaultValue: 'Direct command' })}
                </p>
                <p className="mx-auto max-w-[260px] text-xs leading-relaxed text-muted-foreground">
                  {t('devices:command.dialog.noParametersHint', {
                    defaultValue: 'This command takes no parameters — it will execute immediately when you send.',
                  })}
                </p>
              </div>
            </div>
          ) : (
            <ParameterForm
              parameters={selectedCommandDef.parameters}
              groups={selectedCommandDef.parameter_groups}
              values={dialogParams}
              onChange={(name, value) => setDialogParams((p) => ({ ...p, [name]: value }))}
              hideDefault={false}
              variant={isMobile ? 'compact' : 'default'}
              grouped={(selectedCommandDef.parameter_groups?.length ?? 0) > 0}
            />
          )}

          {/* Delivery ladder — dispatch ≠ device ACK / physical effect */}
          {commandResult?.success && commandResult.delivery && (
            <CommandDeliveryLadderPanel result={commandResult.delivery} />
          )}
          {commandResult && !commandResult.success && (
            <div className="rounded-lg border border-error bg-error-light p-3 text-xs font-mono overflow-auto max-h-48 text-error">
              <pre className="whitespace-pre-wrap break-words">
                {commandResult.error}
              </pre>
            </div>
          )}
        </UnifiedFormDialog>
      )}
    </>
  )
}
