import { useCallback, useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useErrorHandler } from '@/hooks/useErrorHandler'
import { showErrorToast } from '@/lib/error-messages'
import {
  ArrowLeft,
  ChevronRight,
  Plus,
  RefreshCw,
  Server,
  Edit,
  Trash2,
  TestTube,
  Webhook,
  Radio,
  Copy,
  Check,
  Cpu,
  type LucideIcon,
  Loader2,
  AlertTriangle,
  KeyRound,
  Settings,
} from 'lucide-react'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { DialogContentBody } from '@/components/ui/dialog'
import {
  AlertDialog,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from '@/components/ui/alert-dialog'
import { EmptyState, LoadingState } from '@/components/shared'
import { cn } from '@/lib/utils'
import { api } from '@/lib/api'
import { useServerUrl } from '@/lib/server-url'
import {
  UniversalPluginConfigDialog,
  type PluginInstance,
  type UnifiedPluginType,
} from '@/components/plugins/UniversalPluginConfigDialog'
import { EmbeddedBrokerConfigDialog } from './EmbeddedBrokerConfigDialog'
import type { PluginConfigSchema, AdapterType, MqttStatus, ExternalBroker, Device } from '@/types'
import { useToast } from '@/hooks/use-toast'
import { ADAPTER_TYPES } from '@/constants/deviceAdapters'
import { copyToClipboard } from '@/lib/clipboard'
import { settingsSectionTitle } from '@/pages/settings/SettingsRow'

// Icon mapping for adapter types
const ICON_MAP: Record<string, LucideIcon> = {
  Server,
  Webhook,
  Radio,
  Cpu,
}

type View = 'list' | 'detail'
type ExternalBrokerItem = ExternalBroker & { host?: string }

// Config schemas for each adapter type
const getAdapterSchema = (adapterType: string): PluginConfigSchema => {
  switch (adapterType) {
    case 'mqtt':
      return {
        type: 'object',
        properties: {
          broker: {
            type: 'string',
            description: 'Broker address',
            format: 'hostname',
          },
          port: {
            type: 'number',
            description: 'Broker port',
            default: 1883,
            minimum: 1,
            maximum: 65535,
          },
          username: {
            type: 'string',
            description: 'Username for authentication',
          },
          password: {
            type: 'string',
            description: 'Password for authentication',
            secret: true,
          },
          tls: {
            type: 'boolean',
            description: 'Use TLS/SSL',
            default: false,
          },
          ca_cert: {
            type: 'string',
            description: 'CA certificate for TLS verification (PEM format). Required for self-signed certificates.',
            format: 'multiline',
          },
          client_cert: {
            type: 'string',
            description: 'Client certificate for mTLS authentication (PEM format).',
            format: 'multiline',
          },
          client_key: {
            type: 'string',
            description: 'Client private key for mTLS authentication (PEM format).',
            secret: true,
            format: 'multiline',
          },
          client_id: {
            type: 'string',
            description: 'Custom MQTT client ID. Leave empty to auto-generate.',
          },
          subscribe_topics: {
            type: 'array',
            description: 'Extra custom topics to subscribe (one per line). System topics (device/+/+/uplink, device/+/+/downlink) are always auto-subscribed. Wildcards: + matches single level, # matches all levels (must be last).',
            default: ['device/#'],
          },
          device_id_field: {
            type: 'string',
            format: 'multiline',
            description: 'Payload fields used as the device identity when auto-discovery cannot uniquely identify a device from the topic (e.g. a gateway forwarding many devices on one topic). One field name per line, tried in order. Leave empty to auto-detect common fields (device_id, sn, mac, ...).',
          },
        },
        required: ['broker'],
        ui_hints: {
          field_order: ['broker', 'port', 'username', 'password', 'client_id', 'tls', 'ca_cert', 'client_cert', 'client_key', 'subscribe_topics', 'device_id_field'],
          display_names: {
            broker: 'Broker Address',
            port: 'Port',
            username: 'Username',
            password: 'Password',
            tls: 'Use TLS',
            ca_cert: 'CA Certificate',
            client_cert: 'Client Certificate',
            client_key: 'Client Private Key',
            client_id: 'Client ID',
            subscribe_topics: 'Subscribe Topics',
            device_id_field: 'Device ID Field (payload)',
          },
          placeholders: {
            ca_cert: '-----BEGIN CERTIFICATE-----\n...\n-----END CERTIFICATE-----',
            client_cert: '-----BEGIN CERTIFICATE-----\n...\n-----END CERTIFICATE-----',
            client_key: '-----BEGIN PRIVATE KEY-----\n...\n-----END PRIVATE KEY-----',
            client_id: 'Auto-generated if empty',
            device_id_field: 'device_id\nsn\nmac',
          },
          help_texts: {
            ca_cert: 'Required for self-signed or private CA certificates. Leave empty for public CAs.',
            client_cert: 'Required for mutual TLS (mTLS) authentication.',
            client_key: 'Required for mutual TLS (mTLS) authentication.',
            client_id: 'Unique identifier for this MQTT connection. Auto-generated if not specified.',
            subscribe_topics: 'System auto-subscribes: device/+/+/uplink, device/+/+/downlink. Add extra custom topics here.',
            device_id_field: 'For gateways that forward many devices on one topic: these payload fields carry each device\'s unique id. One field name per line, tried in order. Leave empty to auto-detect common fields (device_id, sn, mac, ...).',
          },
          visibility_rules: [
            {
              field: 'tls',
              condition: 'equals',
              value: true,
              then_show: ['ca_cert', 'client_cert', 'client_key'],
            },
          ],
          // External brokers cannot detect device MQTT transport status
          // (NeoMind is not the broker owner). Show a notice so users
          // understand the 4-state model degrades to 3-state here.
          notice: {
            i18nKey: 'plugins:mqttExternalBrokerNotice',
          },
        },
      }
    case 'webhook':
      return {
        type: 'object',
        properties: {
          webhook_url: {
            type: 'string',
            description: 'Webhook URL for devices',
          },
        },
        required: [],
        ui_hints: {
          field_order: ['webhook_url'],
          display_names: {
            webhook_url: 'Webhook URL',
          },
        },
      }
    default:
      return {
        type: 'object',
        properties: {},
        required: [],
        ui_hints: {},
      }
  }
}

/**
 * Convert AdapterType from API to UnifiedPluginType
 */
function toUnifiedPluginType(type: AdapterType): UnifiedPluginType {
  const schema = getAdapterSchema(type.id)

  return {
    id: type.id,
    type: 'device_adapter',
    name: type.name,
    description: type.description,
    icon: type.icon,
    color: type.icon_bg,
    config_schema: schema,
    can_add_multiple: type.can_add_multiple,
    builtin: type.builtin,
  }
}

/** Token display with masked value and copy button */
function WebhookTokenDisplay({ token }: { token?: string }) {
  const { t } = useTranslation(['devices'])
  const { toast } = useToast()
  const [copied, setCopied] = useState(false)

  if (!token) {
    return (
      <div className="flex items-center gap-2 text-xs text-muted-foreground">
        <KeyRound className="h-3 w-3 shrink-0" />
        <span>{t('devices:add.webhookTokenNone')}</span>
      </div>
    )
  }

  return (
    <div className="flex items-center gap-2 min-w-0">
      <KeyRound className="h-3 w-3 text-muted-foreground shrink-0" />
      <code className="text-xs font-mono flex-1 min-w-0 truncate rounded border border-border bg-muted px-2 py-0.5 text-foreground">
        {token.slice(0, 8)}{'•'.repeat(8)}{token.slice(-4)}
      </code>
      <Button
        type="button"
        variant="ghost"
        size="icon"
        className="h-7 w-7 shrink-0 sm:h-7 sm:w-7"
        onClick={async () => {
          await copyToClipboard(token)
          setCopied(true)
          toast({ title: t('devices:add.webhookTokenCopied') })
          setTimeout(() => setCopied(false), 2000)
        }}
      >
        {copied ? <Check className="h-3.5 w-3.5 text-success" /> : <Copy className="h-3.5 w-3.5" />}
      </Button>
    </div>
  )
}

export function UnifiedDeviceConnectionsTab() {
  const { t } = useTranslation(['plugins', 'devices', 'common', 'settings'])
  const { handleError } = useErrorHandler()
  const handleErrorRef = useRef(handleError)
  handleErrorRef.current = handleError
  const { toast } = useToast()
  const serverUrl = useServerUrl()
  const [view, setView] = useState<View>('list')
  const [loading, setLoading] = useState(true)

  // Use hardcoded adapter types instead of fetching from API
  const adapterTypes = ADAPTER_TYPES

  // Data states
  const [mqttStatus, setMqttStatus] = useState<MqttStatus | null>(null)
  const [externalBrokers, setExternalBrokers] = useState<ExternalBrokerItem[]>([])
  const [devices, setDevices] = useState<Device[]>([])
  const [webhookUrlCopied, setWebhookUrlCopied] = useState(false)

  // Config dialog state
  const [configDialogOpen, setConfigDialogOpen] = useState(false)
  const [editingInstance, setEditingInstance] = useState<PluginInstance | null>(null)
  const [testResults, setTestResults] = useState<Record<string, { success: boolean; message: string }>>({})
  const [testingId, setTestingId] = useState<string | null>(null)
  const [brokerConfigDialogOpen, setBrokerConfigDialogOpen] = useState(false)

  // Delete confirmation dialog state
  const [deleteDialogOpen, setDeleteDialogOpen] = useState(false)
  const [instanceToDelete, setInstanceToDelete] = useState<PluginInstance | null>(null)
  const [deleting, setDeleting] = useState(false)

  const [selectedType, setSelectedType] = useState<UnifiedPluginType | null>(null)

  const loadData = useCallback(async () => {
    setLoading(true)
    try {
      const [mqttResult, brokersResult, devicesResult] = await Promise.allSettled([
        api.getMqttStatus(),
        api.getBrokers(),
        api.getDevices(),
      ])

      if (mqttResult.status === 'fulfilled') {
        setMqttStatus(mqttResult.value.status)
      }

      if (brokersResult.status === 'fulfilled') {
        setExternalBrokers(brokersResult.value.brokers || [])
      }

      if (devicesResult.status === 'fulfilled') {
        setDevices(devicesResult.value.devices || [])
      }
    } catch (error) {
      handleErrorRef.current(error, { operation: 'Load device connections data', showToast: false })
      setMqttStatus(null)
      setExternalBrokers([])
      setDevices([])
    } finally {
      setLoading(false)
    }
  }, [])

  // Load connection data on mount
  useEffect(() => {
    loadData()
  }, [loadData])

  const getDeviceCount = (type: string) => {
    if (type === 'mqtt') {
      return devices.filter((d) =>
        !d.plugin_id ||
        d.plugin_id === 'internal-mqtt' ||
        d.plugin_id === 'builtin' ||
        externalBrokers.some((b) => b.id === d.plugin_id),
      ).length
    }
    if (type === 'webhook') {
      return devices.filter((d) => d.adapter_type === 'webhook').length
    }
    return 0
  }

  const getConnectionStatus = (type: string) => {
    if (type === 'mqtt') {
      return (mqttStatus?.connected || false) || externalBrokers.some((b) => b.connected)
    }
    if (type === 'webhook') {
      return getDeviceCount(type) > 0
    }
    return false
  }

  const getAdapterDescription = (type: AdapterType) => {
    if (type.id === 'mqtt') return t('settings:connections.mqttDesc')
    if (type.id === 'webhook') return t('settings:connections.webhookDesc')
    return type.description
  }

  const getWebhookUrl = () => {
    // Use canonical serverUrl (LAN IP in Tauri, window.location.origin in browser)
    return `${serverUrl}/api/devices/{device_id}/webhook`
  }

  const copyWebhookUrl = async () => {
    const url = getWebhookUrl()
    await copyToClipboard(url)
    setWebhookUrlCopied(true)
    toast({
      title: t('settings:connections.urlCopied'),
      description: t('settings:connections.urlCopiedDesc'),
    })
    setTimeout(() => setWebhookUrlCopied(false), 2000)
  }

  // Handle type selection
  const handleTypeSelect = (typeKey: string) => {
    const adapterType = adapterTypes.find(at => at.id === typeKey)
    if (adapterType) {
      setSelectedType(toUnifiedPluginType(adapterType))
      setView('detail')
    }
  }

  // Handle create
  const handleCreate = async (name: string, config: Record<string, unknown>) => {
    const type = selectedType!

    if (type.id === 'mqtt') {
      const getOptionalString = (value: unknown): string | undefined => {
        if (value === undefined || value === null || value === '') return undefined
        return String(value)
      }

      const data: Parameters<typeof api.createBroker>[0] = {
        name,
        broker: String(config.broker ?? ''),
        port: Number(config.port || 1883),
        username: getOptionalString(config.username),
        password: getOptionalString(config.password),
        tls: Boolean(config.tls),
        ca_cert: getOptionalString(config.ca_cert),
        client_cert: getOptionalString(config.client_cert),
        client_key: getOptionalString(config.client_key),
        client_id: getOptionalString(config.client_id),
        enabled: true,
        subscribe_topics: config.subscribe_topics as string[] | undefined,
      }
      await api.createBroker(data)
    }

    return name
  }

  // Handle update
  const handleUpdate = async (id: string, config: Record<string, unknown>) => {
    const type = selectedType!

    if (type.id === 'mqtt') {
      const broker = externalBrokers.find((b) => b.id === id)
      if (!broker) throw new Error('Broker not found')

      const getOptionalString = (value: unknown): string | undefined => {
        if (value === undefined || value === null || value === '') return undefined
        return String(value)
      }

      const name = broker.name || (config.name as string)

      await api.updateBroker(id, {
        name,
        broker: config.broker as string,
        port: config.port as number,
        tls: config.tls as boolean,
        username: getOptionalString(config.username),
        password: getOptionalString(config.password),
        ca_cert: getOptionalString(config.ca_cert),
        client_cert: getOptionalString(config.client_cert),
        client_key: getOptionalString(config.client_key),
        client_id: getOptionalString(config.client_id),
        enabled: broker.enabled,
        subscribe_topics: config.subscribe_topics as string[] | undefined,
      })
    } else {
      throw new Error('Editing not supported for this adapter type')
    }
  }

  // Handle delete - show confirmation dialog directly using targetInstance or broker lookup
  const handleDelete = async (id: string, targetInstance?: PluginInstance) => {
    const broker = externalBrokers.find((b) => b.id === id)
    const instance =
      targetInstance ??
      (editingInstance?.id === id ? editingInstance : null) ??
      (broker ? brokerToInstance(broker) : null)

    if (!instance) return

    setInstanceToDelete(instance)
    setDeleteDialogOpen(true)
  }

  // Confirm delete action
  const confirmDelete = async () => {
    if (!instanceToDelete) return

    setDeleting(true)
    try {
      if (instanceToDelete.plugin_type === 'mqtt') {
        await api.deleteBroker(instanceToDelete.id)
      } else {
        throw new Error('Cannot delete built-in adapter')
      }

      toast({
        title: t('common:success', { defaultValue: 'Success' }),
        description: t('plugins:deleteSuccess', { defaultValue: 'Broker deleted successfully' }),
      })

      setDeleteDialogOpen(false)
      setInstanceToDelete(null)
      await loadData()
    } catch (error) {
      handleError(error, { operation: 'Delete broker', showToast: true })
      showErrorToast(toast, error, t('common:failed', { defaultValue: 'Failed' }))
    } finally {
      setDeleting(false)
    }
  }

  // Handle test
  const handleTest = async (id: string) => {
    const isExternalBroker = id !== 'builtin' && externalBrokers.some((b) => b.id === id)

    if (isExternalBroker || editingInstance?.plugin_type === 'mqtt') {
      try {
        const result = await api.testBroker(id)
        return {
          success: true,
          message: result.message || 'Connection successful',
        }
      } catch (err) {
        return {
          success: false,
          message: err instanceof Error ? err.message : 'Connection failed',
        }
      }
    }

    return {
      success: true,
      message: 'Test not supported for this adapter type',
    }
  }

  if (loading) {
    return <LoadingState variant="page" text={t('common:loading')} />
  }

  if (adapterTypes.length === 0) {
    return (
      <EmptyState
        icon="device"
        title={t('plugins:noAdapters')}
        description={t('plugins:noAdaptersDesc')}
        action={{ label: t('common:retry'), onClick: loadData, icon: <Loader2 className="h-4 w-4" /> }}
      />
    )
  }

  // ========== LIST VIEW ==========
  if (view === 'list') {
    return (
      <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-2 pb-8">
        {adapterTypes.map((type) => {
          const isActive = getConnectionStatus(type.id)
          const deviceCount = getDeviceCount(type.id)
          const IconComponent = ICON_MAP[type.icon] || Server
          const statusLabel =
            type.id === 'webhook'
              ? t('settings:connections.ready')
              : isActive
                ? t('plugins:llm.running')
                : t('plugins:llm.notConfigured')

          return (
            <div
              key={type.id}
              role="button"
              tabIndex={0}
              onClick={() => handleTypeSelect(type.id)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' || e.key === ' ') {
                  e.preventDefault()
                  handleTypeSelect(type.id)
                }
              }}
              className="flex flex-col justify-between rounded-xl border border-border bg-card transition-colors hover:bg-muted-30 cursor-pointer"
            >
              <div className="p-4">
                <div className="flex items-start gap-3">
                  <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-lg border border-border bg-muted text-muted-foreground">
                    <IconComponent className="h-4 w-4" />
                  </div>
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center justify-between gap-2">
                      <span className="truncate text-sm font-medium text-foreground">
                        {type.name}
                      </span>
                      <span className="inline-flex shrink-0 items-center gap-1.5 text-xs text-muted-foreground">
                        <span
                          className={cn(
                            'h-1.5 w-1.5 rounded-full',
                            isActive ? 'bg-success' : 'bg-muted-foreground',
                          )}
                        />
                        <span>{statusLabel}</span>
                      </span>
                    </div>
                    <p className="mt-1 line-clamp-2 text-xs leading-relaxed text-muted-foreground">
                      {getAdapterDescription(type)}
                    </p>
                  </div>
                </div>
              </div>

              <div className="flex h-11 items-center justify-between gap-2 border-t border-border px-4">
                <span className="truncate text-xs text-muted-foreground">
                  {deviceCount > 0
                    ? t('settings:connections.devicesCount', { count: deviceCount })
                    : t('settings:connections.noDevicesYet')}
                </span>
                <span className="inline-flex shrink-0 items-center gap-1 text-xs font-medium text-foreground">
                  <span>
                    {type.id === 'mqtt'
                      ? t('settings:connections.manage')
                      : t('settings:connections.viewGuide')}
                  </span>
                  <ChevronRight className="h-3.5 w-3.5 text-muted-foreground" />
                </span>
              </div>
            </div>
          )
        })}
      </div>
    )
  }

  // ========== DETAIL VIEW ==========
  if (view === 'detail' && selectedType) {
    const adapterType = adapterTypes.find(at => at.id === selectedType.id) || adapterTypes[0]

    // Webhook detail view
    if (selectedType.id === 'webhook') {
      const IconComponent = ICON_MAP[adapterType?.icon || 'Webhook'] || Webhook
      const webhookDevices = devices.filter((d) => d.adapter_type === 'webhook')

      return (
        <div className="space-y-6 pb-8">
          {/* Compact header */}
          <div className="space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <button
                type="button"
                onClick={() => setView('list')}
                className="inline-flex items-center gap-1.5 text-xs font-medium text-muted-foreground transition-colors hover:text-foreground"
              >
                <ArrowLeft className="h-3.5 w-3.5" />
                <span>{t('plugins:llm.back')}</span>
              </button>

              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={loadData}
              >
                <RefreshCw className="mr-1.5 h-3.5 w-3.5" />
                <span>{t('settings:connections.refresh')}</span>
              </Button>
            </div>

            <div className="flex items-center gap-3">
              <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-lg border border-border bg-muted text-muted-foreground">
                <IconComponent className="h-4 w-4" />
              </div>
              <div className="min-w-0 flex-1">
                <h3 className="text-base font-semibold text-foreground">
                  {adapterType?.name}
                </h3>
                <p className="mt-0.5 text-xs text-muted-foreground">
                  {adapterType ? getAdapterDescription(adapterType) : ''}
                </p>
              </div>
            </div>
          </div>

          {/* Section 1: Endpoint & Payload */}
          <section>
            <h3 className={settingsSectionTitle}>{t('settings:connections.endpointTitle')}</h3>
            <p className="mb-3 -mt-1.5 text-xs text-muted-foreground">
              {t('settings:connections.endpointDesc')}
            </p>

            <div className="rounded-xl border border-border bg-card p-5 space-y-5">
              {/* Webhook URL */}
              <div className="space-y-1.5">
                <Label className="text-xs font-medium text-foreground">
                  {t('settings:connections.webhookUrl')}
                </Label>
                <div className="flex gap-2 items-center">
                  <Input
                    readOnly
                    value={getWebhookUrl()}
                    className="font-mono text-xs min-w-0"
                  />
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    onClick={copyWebhookUrl}
                    aria-label={t('common:copy', { defaultValue: 'Copy' })}
                    className="shrink-0"
                  >
                    {webhookUrlCopied ? <Check className="h-4 w-4 text-success" /> : <Copy className="h-4 w-4" />}
                  </Button>
                </div>
                <p className="text-xs text-muted-foreground">
                  {t('settings:connections.replaceDeviceIdHint', { placeholder: '{device_id}' })}
                </p>
              </div>

              {/* Request & Response Formats */}
              <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
                <div className="space-y-1.5 min-w-0">
                  <Label className="text-xs font-medium text-foreground">
                    {t('settings:connections.requestFormat')}
                  </Label>
                  <div className="rounded-lg border border-border bg-muted p-3 overflow-x-auto">
                    <pre className="font-mono text-xs leading-relaxed text-foreground whitespace-pre">
{`POST ${getWebhookUrl()}

{
  "timestamp": 1234567890,
  "quality": 1.0,
  "data": {
    "temperature": 23.5,
    "humidity": 65
  }
}`}
                    </pre>
                  </div>
                </div>

                <div className="space-y-1.5 min-w-0">
                  <Label className="text-xs font-medium text-foreground">
                    {t('settings:connections.responseFormat')}
                  </Label>
                  <div className="rounded-lg border border-border bg-muted p-3 overflow-x-auto">
                    <pre className="font-mono text-xs leading-relaxed text-foreground whitespace-pre">
{`{
  "success": true,
  "device_id": "sensor01",
  "metrics_received": 2,
  "timestamp": 1234567890
}`}
                    </pre>
                  </div>
                </div>
              </div>

              {/* Authentication guide */}
              <div className="space-y-1.5">
                <Label className="text-xs font-medium text-foreground">
                  {t('devices:add.webhookAuthHeader')}
                </Label>
                <p className="text-xs text-muted-foreground">{t('devices:add.webhookAuthDesc')}</p>
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 pt-1">
                  <div className="rounded-lg border border-border bg-muted p-3 space-y-1 min-w-0">
                    <div className="text-[11px] font-medium text-muted-foreground">
                      {t('settings:connections.authHeader')}
                    </div>
                    <pre className="font-mono text-xs text-foreground overflow-x-auto">
                      Authorization: Bearer {'<token>'}
                    </pre>
                  </div>
                  <div className="rounded-lg border border-border bg-muted p-3 space-y-1 min-w-0">
                    <div className="text-[11px] font-medium text-muted-foreground">
                      {t('settings:connections.queryParam')}
                    </div>
                    <pre className="font-mono text-xs text-foreground overflow-x-auto">
                      ?token={'<token>'}
                    </pre>
                  </div>
                </div>
              </div>
            </div>
          </section>

          {/* Section 2: Devices Using Webhook */}
          <section>
            <h3 className={settingsSectionTitle}>
              {t('settings:connections.devicesUsingWebhook', { count: webhookDevices.length })}
            </h3>

            <div className="rounded-xl border border-border bg-card divide-y divide-border">
              {webhookDevices.length === 0 ? (
                <div className="px-4 py-6 text-center text-xs text-muted-foreground">
                  {t('settings:connections.noWebhookDevices')}
                </div>
              ) : (
                webhookDevices.map((device) => {
                  const token = (device.config?.webhook_token || device.connection_config?.webhook_token) as string | undefined
                  return (
                    <div key={device.id} className="px-4 py-3.5 sm:px-5 space-y-2.5">
                      <div className="flex items-center justify-between gap-3">
                        <div className="min-w-0 flex-1">
                          <div className="text-sm font-medium text-foreground truncate">
                            {device.name || device.id}
                          </div>
                          <div className="mt-0.5 text-xs text-muted-foreground font-mono truncate">
                            {getWebhookUrl().replace('{device_id}', device.id)}
                          </div>
                        </div>
                        <span className="inline-flex shrink-0 items-center gap-1.5 rounded border border-border bg-muted px-2 py-0.5 text-[11px] text-muted-foreground">
                          <span
                            className={cn(
                              'h-1.5 w-1.5 rounded-full',
                              device.online ? 'bg-success' : 'bg-muted-foreground',
                            )}
                          />
                          <span>
                            {device.online
                              ? t('settings:connections.online')
                              : t('settings:connections.offline')}
                          </span>
                        </span>
                      </div>
                      <WebhookTokenDisplay token={token} />
                    </div>
                  )
                })
              )}
            </div>
          </section>
        </div>
      )
    }

    // MQTT detail view
    let pluginInstances: PluginInstance[] = []

    if (selectedType.id === 'mqtt') {
      pluginInstances = []

      if (mqttStatus?.connected || mqttStatus !== null) {
        pluginInstances.push({
          id: 'builtin',
          name: t('devices:mqtt.builtinMqtt.name'),
          plugin_type: 'mqtt',
          enabled: true,
          running: mqttStatus?.connected || false,
          isBuiltin: true,
          config: {
            listen_address: mqttStatus?.listen_address,
            listen_port: mqttStatus?.listen_port,
          } as Record<string, unknown>,
          status: {
            connected: mqttStatus?.connected || false,
          },
        })
      }

      pluginInstances.push(...externalBrokers.map(brokerToInstance))
    }

    const IconComponent = ICON_MAP[adapterType?.icon || 'Server'] || Server

    return (
      <div className="space-y-6 pb-8">
        {/* Compact navigation & identity header */}
        <div className="space-y-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <button
              type="button"
              onClick={() => setView('list')}
              className="inline-flex items-center gap-1.5 text-xs font-medium text-muted-foreground transition-colors hover:text-foreground"
            >
              <ArrowLeft className="h-3.5 w-3.5" />
              <span>{t('plugins:llm.back')}</span>
            </button>

            <div className="flex items-center gap-2">
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={loadData}
              >
                <RefreshCw className="mr-1.5 h-3.5 w-3.5" />
                <span>{t('settings:connections.refresh')}</span>
              </Button>
              {selectedType.can_add_multiple && (
                <Button
                  type="button"
                  size="sm"
                  onClick={() => {
                    setEditingInstance(null)
                    setConfigDialogOpen(true)
                  }}
                >
                  <Plus className="mr-1.5 h-3.5 w-3.5" />
                  <span>{t('devices:connections.addConnection')}</span>
                </Button>
              )}
            </div>
          </div>

          <div className="flex items-center gap-3">
            <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-lg border border-border bg-muted text-muted-foreground">
              <IconComponent className="h-4 w-4" />
            </div>
            <div className="min-w-0 flex-1">
              <h3 className="text-base font-semibold text-foreground">
                {adapterType?.name}
              </h3>
              <p className="mt-0.5 text-xs text-muted-foreground">
                {adapterType ? getAdapterDescription(adapterType) : ''}
              </p>
            </div>
          </div>
        </div>

        {/* Brokers List Section */}
        <section>
          <h3 className={settingsSectionTitle}>{t('settings:connections.brokersTitle')}</h3>
          <p className="mb-3 -mt-1.5 text-xs text-muted-foreground">
            {t('settings:connections.brokersDesc')}
          </p>

          <div className="rounded-xl border border-border bg-card divide-y divide-border">
            {pluginInstances.length === 0 ? (
              <div className="py-10 px-4">
                {selectedType.id === 'mqtt' ? (
                  <EmptyState
                    icon="device"
                    title={t('plugins:llm.noInstanceYet', { name: adapterType?.name })}
                    description={t('plugins:llm.configureToStart', { name: adapterType?.name })}
                    action={{
                      label: t('devices:connections.addConnection'),
                      icon: <Plus className="h-4 w-4" />,
                      onClick: () => {
                        setEditingInstance(null)
                        setConfigDialogOpen(true)
                      },
                    }}
                  />
                ) : (
                  <EmptyState
                    title={t('plugins:llm.noInstanceYet', { name: adapterType?.name })}
                    description={t('plugins:llm.configureToStart', { name: adapterType?.name })}
                  />
                )}
              </div>
            ) : (
              pluginInstances.map((instance) => {
                const testResult = testResults[instance.id]
                const isMqtt = instance.plugin_type === 'mqtt'
                const isBuiltin = Boolean(instance.isBuiltin)
                const statusLabel = instance.running
                  ? t('plugins:llm.running')
                  : instance.enabled
                    ? t('plugins:enabled')
                    : t('settings:connections.offline')

                return (
                  <div key={instance.id} className="px-4 py-3.5 sm:px-5 space-y-2.5">
                    <div className="flex items-center justify-between gap-3">
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-2 min-w-0">
                          <span className="truncate text-sm font-medium text-foreground">
                            {instance.name}
                          </span>
                          {isBuiltin && (
                            <span className="rounded border border-border bg-muted px-1.5 py-0.5 text-[11px] leading-none text-muted-foreground shrink-0">
                              {t('devices:onboarding.builtin')}
                            </span>
                          )}
                          <span className="inline-flex shrink-0 items-center gap-1.5 rounded border border-border bg-muted px-1.5 py-0.5 text-[11px] leading-none text-foreground">
                            <span
                              className={cn(
                                'h-1.5 w-1.5 rounded-full',
                                instance.running ? 'bg-success' : 'bg-muted-foreground',
                              )}
                            />
                            <span>{statusLabel}</span>
                          </span>
                        </div>
                        <div className="mt-1 font-mono text-xs text-muted-foreground truncate">
                          {isMqtt && isBuiltin
                            ? `${mqttStatus?.server_ip || 'localhost'}:${mqttStatus?.listen_port || 1883}`
                            : `${instance.config?.broker}:${instance.config?.port}`}
                        </div>
                      </div>

                      <div className="flex items-center gap-1 shrink-0">
                        {isMqtt && isBuiltin && (
                          <Button
                            type="button"
                            variant="ghost"
                            size="icon"
                            className="h-8 w-8 sm:h-8 sm:w-8"
                            onClick={(e) => {
                              e.stopPropagation()
                              setBrokerConfigDialogOpen(true)
                            }}
                            aria-label={t('settings:broker.settings')}
                            title={t('settings:broker.settings')}
                          >
                            <Settings className="h-4 w-4" />
                          </Button>
                        )}
                        {isMqtt && !isBuiltin && (
                          <>
                            <Button
                              type="button"
                              variant="ghost"
                              size="icon"
                              className="h-8 w-8 sm:h-8 sm:w-8"
                              disabled={testingId === instance.id}
                              onClick={async () => {
                                setTestingId(instance.id)
                                try {
                                  const result = await handleTest(instance.id)
                                  setTestResults((prev) => ({
                                    ...prev,
                                    [instance.id]: result,
                                  }))
                                } finally {
                                  setTestingId(null)
                                }
                              }}
                              aria-label={t('plugins:testConnection')}
                              title={t('plugins:testConnection')}
                            >
                              {testingId === instance.id ? (
                                <Loader2 className="h-4 w-4 animate-spin" />
                              ) : (
                                <TestTube className="h-4 w-4" />
                              )}
                            </Button>
                            <Button
                              type="button"
                              variant="ghost"
                              size="icon"
                              className="h-8 w-8 sm:h-8 sm:w-8"
                              onClick={() => {
                                setEditingInstance(instance)
                                setConfigDialogOpen(true)
                              }}
                              aria-label={t('plugins:edit')}
                              title={t('plugins:edit')}
                            >
                              <Edit className="h-4 w-4" />
                            </Button>
                          </>
                        )}
                        {!isBuiltin && (
                          <Button
                            type="button"
                            variant="ghost"
                            size="icon"
                            className="h-8 w-8 sm:h-8 sm:w-8 text-error hover:bg-error-light hover:text-error"
                            onClick={() => handleDelete(instance.id, instance)}
                            aria-label={t('plugins:delete')}
                            title={t('plugins:delete')}
                          >
                            <Trash2 className="h-4 w-4" />
                          </Button>
                        )}
                      </div>
                    </div>

                    {testResult && (
                      <div
                        className={cn(
                          'rounded-lg border px-3 py-2 text-xs break-words',
                          testResult.success
                            ? 'border-border bg-muted text-foreground'
                            : 'border-error-light bg-error-light text-error',
                        )}
                      >
                        {testResult.message}
                      </div>
                    )}
                    {instance.status?.error && (
                      <div className="rounded-lg border border-error-light bg-error-light px-3 py-2 text-xs text-error break-words">
                        {instance.status.error}
                      </div>
                    )}
                  </div>
                )
              })
            )}
          </div>
        </section>

        {/* Unified Config Dialog */}
        <UniversalPluginConfigDialog
          open={configDialogOpen}
          onOpenChange={(open) => {
            setConfigDialogOpen(open)
            if (!open) {
              setEditingInstance(null)
              setTestResults({})
            }
          }}
          pluginType={selectedType}
          instances={pluginInstances}
          editingInstance={editingInstance}
          onCreate={handleCreate}
          onUpdate={handleUpdate}
          onDelete={handleDelete}
          onTest={handleTest}
          onRefresh={loadData}
          testResults={testResults}
          setTestResults={setTestResults}
        />

        {/* Embedded Broker Config Dialog */}
        <EmbeddedBrokerConfigDialog
          open={brokerConfigDialogOpen}
          onOpenChange={setBrokerConfigDialogOpen}
          onConfigSaved={loadData}
        />

        {/* Delete Confirmation Dialog */}
        <AlertDialog open={deleteDialogOpen} onOpenChange={setDeleteDialogOpen}>
          <AlertDialogContent className="sm:max-w-md z-[200]">
            <AlertDialogHeader>
              <AlertDialogTitle className="flex items-center gap-2">
                <AlertTriangle className="h-5 w-5 text-error" />
                {t('plugins:deleteConfirmTitle', { defaultValue: 'Delete Broker?' })}
              </AlertDialogTitle>
              <AlertDialogDescription>
                {t('plugins:deleteConfirmDesc', {
                  defaultValue: 'Are you sure you want to delete "{{name}}"? This action cannot be undone.',
                  name: instanceToDelete?.name || '',
                })}
              </AlertDialogDescription>
            </AlertDialogHeader>

            <DialogContentBody className="px-4 pt-6 pb-4 sm:px-6">
              <p className="text-sm text-muted-foreground">
                {t('plugins:deleteWarning', { defaultValue: 'This action cannot be undone.' })}
              </p>
            </DialogContentBody>
            <AlertDialogFooter>
              <Button
                variant="outline"
                onClick={() => setDeleteDialogOpen(false)}
                disabled={deleting}
              >
                {t('common:cancel', { defaultValue: 'Cancel' })}
              </Button>
              <Button
                variant="destructive"
                onClick={confirmDelete}
                disabled={deleting}
              >
                {deleting ? (
                  <>
                    <Loader2 className="h-4 w-4 mr-2 animate-spin" />
                    {t('common:deleting', { defaultValue: 'Deleting...' })}
                  </>
                ) : (
                  t('plugins:delete', { defaultValue: 'Delete' })
                )}
              </Button>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      </div>
    )
  }

  return null
}

/**
 * Convert external broker to PluginInstance
 */
function brokerToInstance(broker: ExternalBrokerItem): PluginInstance {
  return {
    id: broker.id,
    name: broker.name,
    plugin_type: 'mqtt',
    enabled: broker.enabled ?? true,
    running: broker.connected ?? false,
    config: {
      broker: String(broker.host || broker.broker || ''),
      port: Number(broker.port || 1883),
      username: broker.username || '',
      password: broker.password || '',
      tls: broker.tls || false,
      ca_cert: broker.ca_cert || '',
      client_cert: broker.client_cert || '',
      client_key: broker.client_key || '',
      client_id: broker.client_id || '',
      subscribe_topics: broker.subscribe_topics || ['#'],
    } as Record<string, unknown>,
    status: {
      connected: broker.connected ?? false,
      error: broker.last_error,
    },
  }
}
