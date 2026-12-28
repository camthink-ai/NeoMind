import { useState, useEffect, useCallback, ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import {
  Bluetooth, Pencil, Search, RefreshCw, Cpu,
  Wifi, Radio, Puzzle, Plug, Network,
  CheckCircle2, XCircle, Loader2,
  Copy, LucideIcon, KeyRound, Download, Lock, ShieldCheck,
} from 'lucide-react'
import { cn } from '@/lib/utils'
import { textMini } from "@/design-system/tokens/typography"
import { useIsMobile } from '@/hooks/useMobile'

import {
  FullScreenDialog,
  FullScreenDialogHeader,
  FullScreenDialogContent,
  FullScreenDialogMain,
  FullScreenDialogSidebar,
  FullScreenDialogFooter,
} from '@/components/automation/dialog/FullScreenDialog'
import { Button } from '@/components/ui/button'
import { MobileTabStrip } from '@/components/shared/MobileTabStrip'
import { Input } from '@/components/ui/input'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import { FormField } from '@/components/ui/field'
import { FormSection, FormSectionGroup } from '@/components/ui/form-section'
import { BleProvisionTab } from './BleProvisionTab'
import { ApProvisionTab } from './ApProvisionTab'
const EXT_TAB_ICONS: Record<string, typeof Puzzle> = {
  wifi: Wifi, radio: Radio, plug: Plug, network: Network, puzzle: Puzzle,
}
import {
  getExtensionPageDescription,
  getExtensionPageLabel,
  getExtensionPageTitle,
  useExtensionPages,
} from '@/hooks/useExtensionPages'
import { ExtensionPageHost } from '@/components/extensions/ExtensionPageHost'
import { toast } from '@/components/ui/use-toast'
import { api } from '@/lib/api'
import { CT_PROV_SOFTAP_UI_ENABLED, releaseActiveBleSession } from '@/lib/ct-prov'
import { useServerUrl } from '@/lib/server-url'
import { useStore } from '@/store'
import { fetchCache } from '@/lib/utils/async'
import type { DeviceType, AddDeviceRequest, ConnectionConfig, MqttStatus, ExternalBroker } from '@/types'
import { copyToClipboard } from '@/lib/clipboard'

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

interface AddDeviceGlobalDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  deviceTypes: DeviceType[]
  onAdd: (request: AddDeviceRequest) => Promise<boolean>
  adding: boolean
}

type TabValue = 'ble' | 'ap' | 'manual' | 'auto' | string

interface TabItem {
  value: TabValue
  icon: LucideIcon
  labelKey: string
  descKey: string
  label?: string
  description?: string
}

// ---------------------------------------------------------------------------
// Tab definitions
// ---------------------------------------------------------------------------

const TABS: TabItem[] = [
  { value: 'ble', icon: Bluetooth, labelKey: 'devices:ble.tabTitle', descKey: 'devices:ble.tabDesc' },
  // SoftAP tab kept in code; gated off until NM-222 SoftAP scan iteration.
  ...(CT_PROV_SOFTAP_UI_ENABLED
    ? [{ value: 'ap' as const, icon: Wifi, labelKey: 'devices:ap.tabTitle', descKey: 'devices:ap.tabDesc' }]
    : []),
  { value: 'manual', icon: Pencil, labelKey: 'devices:add.title', descKey: 'devices:add.tabDesc' },
  { value: 'auto', icon: Search, labelKey: 'devices:auto.title', descKey: 'devices:auto.tabDesc' },
]

function generateRandomId(): string {
  const chars = 'abcdefghijklmnopqrstuvwxyz0123456789'
  let result = ''
  for (let i = 0; i < 10; i++) {
    result += chars.charAt(Math.floor(Math.random() * chars.length))
  }
  return result
}

function generateWebhookToken(): string {
  const chars = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789'
  let result = 'whk_'
  for (let i = 0; i < 32; i++) {
    result += chars.charAt(Math.floor(Math.random() * chars.length))
  }
  return result
}

// ---------------------------------------------------------------------------
// Main Component
// ---------------------------------------------------------------------------

export function AddDeviceGlobalDialog({
  open,
  onOpenChange,
  deviceTypes,
  onAdd,
  adding,
}: AddDeviceGlobalDialogProps) {
  const { t, i18n } = useTranslation(['common', 'devices'])
  const isMobile = useIsMobile()
  const fetchDevices = useStore((s) => s.fetchDevices)
  const fetchDeviceTypes = useStore((s) => s.fetchDeviceTypes)
  const [activeTab, setActiveTab] = useState<TabValue>('ble')
  // Bumped on intentional dismiss so BLE/SoftAP tabs drop their live sessions.
  const [dismissSignal, setDismissSignal] = useState(0)
  const { pages: extensionPages } = useExtensionPages()
  // Extension-contributed tabs: pages that opt into the add-device dialog
  // via nav_section "add-device" render as a tab hosting their bundle.
  const extensionTabs: TabItem[] = extensionPages
    .filter((pg) => pg.nav_section === 'add-device')
    .map((pg) => {
      const literalLabel = getExtensionPageLabel(pg, i18n.language)
      const literalDesc = getExtensionPageDescription(pg, i18n.language)
      return {
        value: `ext:${pg.extension_id}:${pg.type}`,
        icon: EXT_TAB_ICONS[pg.icon?.toLowerCase() ?? ''] ?? Puzzle,
        labelKey: literalLabel,
        descKey: literalDesc,
        label: literalLabel,
        description: literalDesc,
      }
    })
  const allTabs = [...TABS, ...extensionTabs]

  // Footer content supplied by the active tab
  const [footer, setFooter] = useState<ReactNode>(null)
  const setTabFooter = useCallback((node: ReactNode) => setFooter(node), [])

  const handleOpenChange = useCallback(
    (next: boolean) => {
      if (!next) {
        setDismissSignal((n) => n + 1)
        // Explicit — don't rely only on BleProvisionTab unmount timing.
        releaseActiveBleSession()
      }
      onOpenChange(next)
    },
    [onOpenChange],
  )

  // Ensure device types are loaded when dialog opens
  useEffect(() => {
    if (open) fetchDeviceTypes()
  }, [open, fetchDeviceTypes])

  // Leaving the BLE tab (or closing the dialog) must free the GATT link so the
  // device is not left BUSY while Manual/Auto stay open.
  useEffect(() => {
    if (!open || activeTab !== 'ble') {
      releaseActiveBleSession()
    }
  }, [open, activeTab])

  // Reset footer when switching tabs (old tab unmounts, new tab hasn't set its footer yet)
  useEffect(() => {
    setFooter(null)
  }, [activeTab])

  return (
    <FullScreenDialog open={open} onOpenChange={handleOpenChange}>
      <FullScreenDialogHeader
        icon={<Cpu className="w-5 h-5" />}
        iconBg="bg-info-light"
        iconColor="text-info"
        title={t('devices:addDevice')}
        onClose={() => handleOpenChange(false)}
      />

      <FullScreenDialogContent>
        {/* Sidebar: tab navigation (hidden on mobile) */}
        <FullScreenDialogSidebar>
          <nav className="flex flex-col py-2 gap-0.5 px-2">
            {allTabs.map((tab) => {
              const Icon = tab.icon
              const isActive = activeTab === tab.value
              return (
                <button
                  key={tab.value}
                  type="button"
                  onClick={() => setActiveTab(tab.value)}
                  className={cn(
                    'flex items-center gap-2.5 px-3 py-3 rounded-lg text-sm font-medium transition-all text-left focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring',
                    isActive
                      ? 'bg-card shadow-sm border border-primary-light text-primary'
                      : 'text-muted-foreground hover:text-foreground hover:bg-muted-30 border border-transparent'
                  )}
                >
                  <div className={cn(
                    'w-8 h-8 rounded-lg flex items-center justify-center shrink-0',
                    isActive ? 'bg-primary text-primary-foreground' : 'bg-muted-30'
                  )}>
                    <Icon className="h-4 w-4" />
                  </div>
                  <div className="min-w-0">
                    <span className="truncate block">{tab.label ?? t(tab.labelKey)}</span>
                    <span className={cn(textMini, 'leading-tight block mt-0.5 truncate text-muted-foreground')}>
                      {tab.description ?? t(tab.descKey)}
                    </span>
                  </div>
                </button>
              )
            })}
          </nav>
        </FullScreenDialogSidebar>

        {/* Center column: main + footer stacked vertically */}
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
          {isMobile && (
            <MobileTabStrip
              items={allTabs.map((tab) => ({ value: tab.value, label: tab.label ?? t(tab.labelKey) }))}
              value={activeTab}
              onValueChange={setActiveTab}
              ariaLabel={t('devices:addDevice')}
            />
          )}
          {/* Main scrollable content */}
          {/* BLE/AP own their scroll + sticky step actions; Main must not scroll.
              Center the content column with items-center (more reliable than mx-auto
              alone on a flex-1 child in WKWebView). min-h-0 keeps the flex child
              shrinkable so inner overflow-y-auto can scroll instead of clipping. */}
          <FullScreenDialogMain
            className={cn(
              // Full pane width — Manual/Auto/BLE share the right column.
              // BLE wizard uses a soft max-w-3xl inside; no outer max-w-2xl squeeze.
              'flex flex-col',
              (activeTab === 'ble' || activeTab === 'ap') && 'min-h-0 overflow-hidden',
            )}
          >
            <div
              className={cn(
                'flex w-full flex-1 flex-col',
                isMobile ? 'px-3 py-4' : 'mx-auto max-w-3xl px-5 py-6 md:px-8',
                (activeTab === 'ble' || activeTab === 'ap') && 'min-h-0 max-w-none overflow-hidden py-0 md:py-0',
              )}
            >

              {/* Tab content */}
              {activeTab === 'ble' && open && (
                <div className="flex min-h-0 w-full flex-1 flex-col items-center overflow-hidden">
                  <BleProvisionTab
                    dismissSignal={dismissSignal}
                    onComplete={() => {
                      fetchCache.invalidate('devices')
                      fetchDevices()
                      handleOpenChange(false)
                    }}
                  />
                </div>
              )}

              {CT_PROV_SOFTAP_UI_ENABLED && activeTab === 'ap' && open && (
                <div className="flex min-h-0 w-full flex-1 flex-col items-center overflow-hidden">
                  <ApProvisionTab
                    dismissSignal={dismissSignal}
                    onComplete={() => {
                      fetchCache.invalidate('devices')
                      fetchDevices()
                      handleOpenChange(false)
                    }}
                  />
                </div>
              )}

              {activeTab === 'manual' && open && (
                <ManualAddForm
                  deviceTypes={deviceTypes}
                  onAdd={onAdd}
                  adding={adding}
                  onSuccess={() => handleOpenChange(false)}
                  renderFooter={setTabFooter}
                />
              )}

              {activeTab === 'auto' && open && (
                <AutoDiscoveryTab renderFooter={setTabFooter} />
              )}

              {extensionTabs.length > 0 && open && extensionTabs.some((et) => et.value === activeTab) && (
                (() => {
                  const pg = extensionPages.find(
                    (p2) => `ext:${p2.extension_id}:${p2.type}` === activeTab,
                  )
                  if (!pg) return null
                  return (
                    <div className='flex-1 overflow-auto -mx-4 px-4 md:-mx-6 md:px-6'>
                      <ExtensionPageHost
                        key={activeTab}
                        bundleUrl={pg.bundle_url}
                        exportName={pg.export_name}
                        globalName={pg.global_name}
                        title={getExtensionPageTitle(pg, i18n.language)}
                      />
                    </div>
                  )
                })()
              )}
            </div>
          </FullScreenDialogMain>

          {/* Footer: action buttons from the active tab */}
          {footer && <FullScreenDialogFooter>{footer}</FullScreenDialogFooter>}
        </div>
      </FullScreenDialogContent>
    </FullScreenDialog>
  )
}

// ---------------------------------------------------------------------------
// Shared Tab Page Header & Section Card
// ---------------------------------------------------------------------------

function TabPageHeader({
  icon: Icon,
  title,
  description,
}: {
  icon: LucideIcon
  title: string
  description: string
}) {
  return (
    <div className="flex items-center gap-3.5 border-b border-border pb-4">
      <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-primary-light">
        <Icon className="h-5 w-5 text-primary" />
      </div>
      <div className="min-w-0">
        <h3 className="text-base font-semibold text-foreground">{title}</h3>
        <p className="mt-0.5 text-xs leading-relaxed text-muted-foreground">{description}</p>
      </div>
    </div>
  )
}

// ---------------------------------------------------------------------------
// Auto Discovery Tab — Rich guided experience
// ---------------------------------------------------------------------------

interface StepCardProps {
  step: number
  icon: LucideIcon
  title: string
  description: string
}

function StepCard({ step, icon: Icon, title, description }: StepCardProps) {
  return (
    <div className="flex flex-col gap-2.5 rounded-xl border border-border bg-card p-3.5">
      <div className="flex items-center justify-between gap-2">
        <div className="flex size-7 shrink-0 items-center justify-center rounded-lg bg-primary text-xs font-semibold tabular-nums text-primary-foreground">
          <span className="leading-none">{step}</span>
        </div>
        <Icon className="size-4 shrink-0 text-muted-foreground" aria-hidden />
      </div>
      <div className="min-w-0 space-y-1">
        <h4 className="text-sm font-medium text-foreground">{title}</h4>
        <p className="text-xs leading-relaxed text-muted-foreground">{description}</p>
      </div>
    </div>
  )
}

function AutoDiscoveryTab({ renderFooter }: { renderFooter: (node: ReactNode) => void }) {
  const { t } = useTranslation(['devices', 'common'])
  const isMobile = useIsMobile()
  const serverUrl = useServerUrl()
  const [mqttStatus, setMqttStatus] = useState<MqttStatus | null>(null)
  const [brokers, setBrokers] = useState<ExternalBroker[]>([])
  const [embeddedConfig, setEmbeddedConfig] = useState<{
    auth_enabled: boolean
    tls_enabled: boolean
    tls_ca_path: string | null
    credentials: { username: string; password: string }[]
  } | null>(null)
  const [loading, setLoading] = useState(true)
  const [activeMethod, setActiveMethod] = useState<'mqtt' | 'webhook'>('mqtt')

  useEffect(() => {
    renderFooter(null)
  }, [renderFooter])

  // Fetch MQTT status + full broker details + embedded config
  useEffect(() => {
    Promise.all([
      api.getMqttStatus().catch(() => null),
      api.getBrokers().catch(() => null),
      api.getEmbeddedBrokerConfig().catch(() => null),
    ]).then(([statusRes, brokersRes, embeddedRes]) => {
      setMqttStatus(statusRes?.status ?? null)
      setBrokers(brokersRes?.brokers ?? [])
      if (embeddedRes) {
        setEmbeddedConfig({
          auth_enabled: embeddedRes.auth_enabled,
          tls_enabled: embeddedRes.tls_enabled,
          tls_ca_path: embeddedRes.tls_ca_path,
          credentials: embeddedRes.credentials || [],
        })
      }
    }).finally(() => setLoading(false))
  }, [])

  const brokerRunning = mqttStatus?.connected ?? false
  const serverIp = mqttStatus?.server_ip || serverUrl.replace(/^https?:\/\//, '')
  const brokerPort = mqttStatus?.listen_port ?? 1883
  // Use canonical serverUrl (LAN IP in Tauri, window.location.origin in browser)
  // Don't use serverIp:apiPort as it may not be accessible from external networks
  const webhookBaseUrl = `${serverUrl}/api/devices/{device_id}/webhook`
  const enabledBrokers = brokers.filter(b => b.enabled)

  if (loading) {
    return (
      <div className="min-h-[320px] flex flex-col items-center justify-center gap-3">
        <Loader2 className="h-6 w-6 animate-spin text-primary" />
        <p className="text-sm text-muted-foreground">{t('common:loading')}</p>
      </div>
    )
  }

  return (
    <div className="space-y-6">
      <TabPageHeader
        icon={Search}
        title={t('devices:auto.title')}
        description={t('devices:auto.tabDesc')}
      />

      <FormSectionGroup className="space-y-5">
      {/* How it works — compact 3-column step cards on desktop */}
      <FormSection
        title={t('devices:auto.howItWorks')}
        description={t('devices:auto.howItWorksDesc')}
      >
        <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
          <StepCard
            step={1}
            icon={Radio}
            title={t('devices:auto.step1_title')}
            description={t('devices:auto.step1_desc')}
          />
          <StepCard
            step={2}
            icon={Wifi}
            title={t('devices:auto.step2_title')}
            description={t('devices:auto.step2_desc')}
          />
          <StepCard
            step={3}
            icon={Search}
            title={t('devices:auto.step3_title')}
            description={t('devices:auto.step3_desc')}
          />
        </div>
      </FormSection>

      {/* Connection methods — MQTT & Webhook */}
      <FormSection
        title={t('devices:auto.brokerInfo')}
        description={t('devices:auto.brokerInfoDesc')}
      >
        {/* Method toggle — crisp segmented control with icons */}
        <div className="mb-3 grid grid-cols-2 rounded-xl border border-border bg-muted-30 p-1">
          {([
            { key: 'mqtt' as const, icon: Radio },
            { key: 'webhook' as const, icon: Wifi },
          ]).map(({ key, icon: MethodIcon }) => (
            <button
              key={key}
              type="button"
              onClick={() => setActiveMethod(key)}
              className={cn(
                'flex min-h-10 sm:min-h-0 sm:h-9 items-center justify-center gap-2 rounded-lg px-3 text-sm font-medium transition-all focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring',
                activeMethod === key
                  ? 'bg-card text-foreground shadow-sm ring-1 ring-inset ring-border'
                  : 'text-muted-foreground hover:text-foreground',
              )}
            >
              <MethodIcon className="h-4 w-4 shrink-0" />
              {t(`devices:auto.method${key.charAt(0).toUpperCase() + key.slice(1)}`)}
            </button>
          ))}
        </div>

        {/* MQTT panel — built-in + all external brokers */}
        {activeMethod === 'mqtt' && (
          <div className="space-y-3">
            {/* Built-in broker */}
            <div className="overflow-hidden rounded-xl border border-border bg-card">
              <div className="flex items-center gap-2.5 border-b border-border bg-muted-30 px-4 py-2.5">
                <Radio className="h-4 w-4 shrink-0 text-primary" />
                <span className="truncate text-sm font-medium text-foreground">
                  {t('devices:auto.builtInBroker')}
                </span>
                <span className={cn(
                  'ml-auto inline-flex shrink-0 items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-medium',
                  brokerRunning
                    ? 'bg-success-light text-success'
                    : 'bg-error-light text-error'
                )}>
                  {brokerRunning ? (
                    <CheckCircle2 className="h-3.5 w-3.5" />
                  ) : (
                    <XCircle className="h-3.5 w-3.5" />
                  )}
                  {brokerRunning ? t('devices:auto.brokerRunning') : t('devices:auto.brokerStopped')}
                </span>
              </div>
              <div className="p-4 space-y-3">
                <div className={cn("gap-3", isMobile ? "grid grid-cols-1" : "grid grid-cols-2")}>
                  <div className="space-y-1">
                    <span className="text-xs text-muted-foreground">{t('devices:auto.protocol')}</span>
                    <div className="flex items-center gap-1.5 rounded-lg border border-border bg-muted-30 px-3 py-1.5">
                      <code className="min-w-0 flex-1 break-all font-mono text-sm text-foreground">
                        {embeddedConfig?.tls_enabled ? 'mqtts://' : 'mqtt://'}{serverIp}:{brokerPort}
                      </code>
                      <Button
                        type="button"
                        variant="ghost"
                        size="icon"
                        className="h-7 w-7 shrink-0 sm:h-7 sm:w-7"
                        onClick={() => {
                          copyToClipboard(`${embeddedConfig?.tls_enabled ? 'mqtts://' : 'mqtt://'}${serverIp}:${brokerPort}`)
                          toast({ title: t('common:copied') })
                        }}
                      >
                        <Copy className="h-3.5 w-3.5" />
                      </Button>
                    </div>
                  </div>
                  <div className="space-y-1">
                    <span className="text-xs text-muted-foreground">{t('devices:auto.brokerAddress')}</span>
                    <div className="flex items-center gap-1.5 rounded-lg border border-border bg-muted-30 px-3 py-1.5">
                      <code className="min-w-0 flex-1 break-all font-mono text-sm text-foreground">
                        {serverIp}:{brokerPort}
                      </code>
                      <Button
                        type="button"
                        variant="ghost"
                        size="icon"
                        className="h-7 w-7 shrink-0 sm:h-7 sm:w-7"
                        onClick={() => {
                          copyToClipboard(`${serverIp}:${brokerPort}`)
                          toast({ title: t('common:copied') })
                        }}
                      >
                        <Copy className="h-3.5 w-3.5" />
                      </Button>
                    </div>
                  </div>
                </div>
                {/* TLS & Auth status badges */}
                <div className="flex flex-wrap gap-2">
                  {embeddedConfig?.tls_enabled && (
                    <div className="flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-success-light text-success text-xs font-medium">
                      <Lock className="h-3 w-3" />
                      {t('devices:auto.tlsEnabled')}
                    </div>
                  )}
                  {embeddedConfig?.auth_enabled ? (
                    <div className="flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-warning-light text-warning text-xs font-medium">
                      <ShieldCheck className="h-3 w-3" />
                      {t('devices:auto.authRequired')}
                    </div>
                  ) : (
                    <div className="flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-muted-30 text-muted-foreground text-xs font-medium">
                      {t('devices:auto.authNotRequired')}
                    </div>
                  )}
                </div>
                {/* CA cert download */}
                {embeddedConfig?.tls_enabled && embeddedConfig.tls_ca_path && (
                  <Button
                    variant="outline"
                    size="sm"
                    className="w-full"
                    onClick={async () => {
                      try {
                        await api.downloadMqttCaCert()
                        toast({ title: t('devices:auto.caCertDownloaded') })
                      } catch { /* ignore */ }
                    }}
                  >
                    <Download className="h-4 w-4 mr-2" />
                    {t('devices:auto.caCertDownload')}
                  </Button>
                )}
                {/* Credentials */}
                {embeddedConfig?.auth_enabled && embeddedConfig.credentials.length > 0 && (
                  <div className="space-y-1">
                    <span className="text-xs text-muted-foreground">{t('devices:auto.authInfo')}</span>
                    {embeddedConfig.credentials.map((cred) => (
                      <div key={cred.username} className="flex items-center gap-2 rounded-lg border border-border bg-muted-30 px-3 py-1.5">
                        <code className="min-w-0 flex-1 truncate text-sm font-mono">
                          {cred.username} / {cred.password}
                        </code>
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon"
                          className="shrink-0 h-7 w-7 sm:h-7 sm:w-7"
                          onClick={() => {
                            copyToClipboard(`${cred.username}:${cred.password}`)
                            toast({ title: t('common:copied') })
                          }}
                        >
                          <Copy className="h-3.5 w-3.5" />
                        </Button>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </div>

            {/* External brokers — full details from /api/brokers */}
            {enabledBrokers.map((broker) => (
              <div key={broker.id} className="overflow-hidden rounded-xl border border-border bg-card">
                <div className="flex items-center gap-2.5 border-b border-border bg-muted-30 px-4 py-2.5">
                  <Network className="h-4 w-4 shrink-0 text-primary" />
                  <span className="truncate text-sm font-medium text-foreground">{broker.name}</span>
                  <div className="ml-auto flex shrink-0 items-center gap-1.5">
                    {broker.tls && (
                      <span className="rounded-full bg-success-light px-2 py-0.5 text-xs font-medium text-success">
                        {t('devices:auto.tlsEnabled')}
                      </span>
                    )}
                    <span className="rounded-full bg-background px-2 py-0.5 text-xs text-muted-foreground ring-1 ring-inset ring-border">
                      {t('devices:auto.externalBroker')}
                    </span>
                    <span className={cn(
                      'inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-xs font-medium',
                      broker.connected ? 'bg-success-light text-success' : 'bg-error-light text-error'
                    )}>
                      {broker.connected ? (
                        <CheckCircle2 className="h-3.5 w-3.5" />
                      ) : (
                        <XCircle className="h-3.5 w-3.5" />
                      )}
                    </span>
                  </div>
                </div>
                <div className="p-4 space-y-3">
                  <div className={cn("gap-3", isMobile ? "grid grid-cols-1" : "grid grid-cols-2")}>
                    <div className="space-y-1">
                      <span className="text-xs text-muted-foreground">{t('devices:auto.brokerAddress')}</span>
                      <div className="flex items-center gap-1.5 rounded-lg border border-border bg-muted-30 px-3 py-1.5">
                        <code className="min-w-0 flex-1 break-all font-mono text-sm">
                          {broker.broker}
                        </code>
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon"
                          className="h-7 w-7 shrink-0 sm:h-7 sm:w-7"
                          onClick={() => {
                            copyToClipboard(`${broker.broker}:${broker.port}`)
                            toast({ title: t('common:copied') })
                          }}
                        >
                          <Copy className="h-3.5 w-3.5" />
                        </Button>
                      </div>
                    </div>
                    <div className="space-y-1">
                      <span className="text-xs text-muted-foreground">{t('devices:auto.brokerPort')}</span>
                      <code className="block min-w-0 break-all rounded-lg border border-border bg-muted-30 px-3 py-2 font-mono text-sm">
                        {broker.port}
                      </code>
                    </div>
                  </div>
                  {/* Auth info */}
                  {broker.username && (
                    <div className="space-y-1">
                      <span className="text-xs text-muted-foreground">{t('devices:auto.authInfo')}</span>
                      <div className="flex items-center gap-2 rounded-lg border border-border bg-muted-30 px-3 py-1.5">
                        <code className="min-w-0 flex-1 truncate text-sm font-mono">
                          {broker.username} / ••••••••
                        </code>
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon"
                          className="shrink-0 h-7 w-7 sm:h-7 sm:w-7"
                          onClick={() => {
                            broker.username && copyToClipboard(broker.username)
                            toast({ title: t('common:copied') })
                          }}
                        >
                          <Copy className="h-3.5 w-3.5" />
                        </Button>
                      </div>
                      <span className="text-xs text-muted-foreground">{t('devices:auto.passwordHidden')}</span>
                    </div>
                  )}
                  {/* Subscribe topics */}
                  {broker.subscribe_topics && broker.subscribe_topics.length > 0 && (
                    <div className="space-y-1">
                      <span className="text-xs text-muted-foreground">{t('devices:auto.subscribeTopics')}</span>
                      <div className="space-y-1.5">
                        {broker.subscribe_topics.map((topic, i) => (
                          <div key={i} className="flex items-center gap-2 rounded-lg border border-border bg-muted-30 px-3 py-1.5">
                            <code className="min-w-0 flex-1 break-all text-sm font-mono">
                              {topic}
                            </code>
                            <Button
                              type="button"
                              variant="ghost"
                              size="icon"
                              className="shrink-0 h-7 w-7 sm:h-7 sm:w-7"
                              onClick={() => {
                                copyToClipboard(topic)
                                toast({ title: t('common:copied') })
                              }}
                            >
                              <Copy className="h-3.5 w-3.5" />
                            </Button>
                          </div>
                        ))}
                      </div>
                    </div>
                  )}
                </div>
              </div>
            ))}
          </div>
        )}

        {/* Webhook panel */}
        {activeMethod === 'webhook' && (
          <div className="rounded-xl border border-border bg-card p-4 space-y-3.5">
            <p className="text-xs text-muted-foreground leading-relaxed">
              {t('devices:auto.webhookEndpointDesc')}
            </p>
            <div className="space-y-1">
              <span className="text-xs text-muted-foreground">{t('devices:auto.webhookEndpoint')}</span>
              <div className="flex items-center gap-2 rounded-lg border border-border bg-muted-30 px-3 py-1.5">
                <code className="min-w-0 flex-1 break-all font-mono text-sm">
                  {webhookBaseUrl}
                </code>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  className="h-7 w-7 shrink-0 sm:h-7 sm:w-7"
                  onClick={() => {
                    copyToClipboard(webhookBaseUrl)
                    toast({ title: t('common:copied') })
                  }}
                >
                  <Copy className="h-3.5 w-3.5" />
                </Button>
              </div>
            </div>
            <p className="text-xs text-muted-foreground leading-relaxed">
              {t('devices:auto.webhookUrlHint')}
            </p>
            <div className="space-y-1.5">
              <div className="flex items-center justify-between">
                <span className="text-xs text-muted-foreground">{t('devices:auto.webhookCurlTitle')}</span>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  className="h-7 w-7 shrink-0 sm:h-7 sm:w-7"
                  onClick={() => {
                    const cmd = `curl -X POST ${serverUrl}/api/devices/my-sensor-001/webhook \\\n  -H "Content-Type: application/json" \\\n  -d '{\n    "data": {\n      "temperature": 23.5,\n      "humidity": 65.2\n    }\n  }'`
                    copyToClipboard(cmd)
                    toast({ title: t('devices:auto.webhookCurlCopied') })
                  }}
                >
                  <Copy className="h-3.5 w-3.5" />
                </Button>
              </div>
              <pre className="overflow-x-auto whitespace-pre rounded-lg border border-border bg-muted-30 px-3.5 py-2.5 font-mono text-xs leading-relaxed">{`curl -X POST ${serverUrl}/api/devices/my-sensor-001/webhook \\
  -H "Content-Type: application/json" \\
  -d '{
    "data": {
      "temperature": 23.5,
      "humidity": 65.2
    }
  }'`}</pre>
            </div>
          </div>
        )}
      </FormSection>

      {/* Tips */}
      <FormSection title={t('devices:auto.tips')}>
        <div className="rounded-xl border border-border bg-muted-30 p-4 space-y-2">
          {[1, 2, 3].map((n) => (
            <div key={n} className="flex items-start gap-2.5 text-xs leading-relaxed text-muted-foreground">
              <span className="mt-1.5 h-1.5 w-1.5 shrink-0 rounded-full bg-muted-foreground" aria-hidden />
              <span>{t(`devices:auto.tip${n}`)}</span>
            </div>
          ))}
        </div>
      </FormSection>
      </FormSectionGroup>
    </div>
  )
}

// ---------------------------------------------------------------------------
// Manual Add Form — Improved with adapter type cards
// ---------------------------------------------------------------------------

const ADAPTER_TYPES = [
  { value: 'mqtt' as const, icon: Radio, color: 'text-foreground', bg: 'border border-border bg-muted-30' },
  { value: 'webhook' as const, icon: Wifi, color: 'text-foreground', bg: 'border border-border bg-muted-30' },
]

export function ManualAddForm({
  deviceTypes,
  onAdd,
  adding,
  onSuccess,
  renderFooter,
}: {
  deviceTypes: DeviceType[]
  onAdd: (request: AddDeviceRequest) => Promise<boolean>
  adding: boolean
  onSuccess: () => void
  renderFooter: (node: ReactNode) => void
}) {
  const { t } = useTranslation(['common', 'devices'])
  const isMobile = useIsMobile()
  const serverUrl = useServerUrl()

  const [selectedDeviceType, setSelectedDeviceType] = useState('')
  const [deviceId, setDeviceId] = useState('')
  const [deviceName, setDeviceName] = useState('')
  const [offlineTimeout, setOfflineTimeout] = useState('')
  const [adapterType, setAdapterType] = useState<'mqtt' | 'webhook'>('mqtt')
  const [connectionConfig, setConnectionConfig] = useState<ConnectionConfig>({})
  const [errors, setErrors] = useState<Record<string, string>>({})
  const [serverIp, setServerIp] = useState('')
  const [webhookToken, setWebhookToken] = useState('')

  // Broker connection guide state
  const [selectedBrokerId, setSelectedBrokerId] = useState<string>('embedded')
  const [mqttStatus, setMqttStatus] = useState<MqttStatus | null>(null)
  const [embeddedConfig, setEmbeddedConfig] = useState<{
    listen: string
    port: number
    auth_enabled: boolean
    tls_enabled: boolean
    tls_ca_path: string | null
    credentials: { username: string; password: string }[]
  } | null>(null)
  const [externalBrokers, setExternalBrokers] = useState<ExternalBroker[]>([])

  // Fetch server IP + broker data
  useEffect(() => {
    Promise.all([
      api.getMqttStatus().catch(() => null),
      api.getEmbeddedBrokerConfig().catch(() => null),
      api.getBrokers().catch(() => null),
    ]).then(([statusRes, embeddedRes, brokersRes]) => {
      if (statusRes?.status) {
        setMqttStatus(statusRes.status)
        setServerIp(statusRes.status.server_ip)
      }
      if (embeddedRes) {
        setEmbeddedConfig({
          listen: embeddedRes.listen,
          port: embeddedRes.port,
          auth_enabled: embeddedRes.auth_enabled,
          tls_enabled: embeddedRes.tls_enabled,
          tls_ca_path: embeddedRes.tls_ca_path,
          credentials: embeddedRes.credentials || [],
        })
      }
      const enabled = (brokersRes?.brokers ?? []).filter((b: ExternalBroker) => b.enabled)
      setExternalBrokers(enabled)
    })
  }, [])

  useEffect(() => {
    setDeviceId((prev) => prev || generateRandomId())
  }, [])

  useEffect(() => {
    if (adapterType === 'mqtt' && selectedDeviceType && deviceId) {
      setConnectionConfig({
        telemetry_topic: `device/${selectedDeviceType}/${deviceId}/uplink`,
        command_topic: `device/${selectedDeviceType}/${deviceId}/downlink`,
      })
    } else {
      setConnectionConfig({})
    }
    if (adapterType !== 'webhook') {
      setWebhookToken('')
    }
  }, [adapterType, selectedDeviceType, deviceId])

  const handleSubmit = useCallback(async () => {
    const newErrors: Record<string, string> = {}
    if (!selectedDeviceType) {
      newErrors.deviceType = t('devices:deviceType') + ' is required'
    }
    if (deviceId && !/^[A-Za-z0-9_-]+$/.test(deviceId)) {
      newErrors.deviceId = t('devices:id.invalid', '设备 ID 只能包含字母、数字、- 和 _')
    }
    if (offlineTimeout && (!Number.isFinite(Number(offlineTimeout)) || Number(offlineTimeout) <= 0)) {
      newErrors.offlineTimeout = t('devices:offlineTimeoutInvalid', '请输入大于 0 的秒数')
    }
    setErrors(newErrors)
    if (Object.keys(newErrors).length > 0) return

    const request: AddDeviceRequest = {
      device_id: deviceId || undefined,
      name: deviceName || deviceId || selectedDeviceType,
      device_type: selectedDeviceType,
      adapter_type: adapterType,
      connection_config: {
        ...connectionConfig,
        ...(adapterType === 'webhook' && webhookToken ? { webhook_token: webhookToken } : {}),
      },
      offline_timeout_secs: offlineTimeout ? Number(offlineTimeout) : undefined,
    }

    const success = await onAdd(request)
    if (success) {
      toast({
        title: t('devices:add.success'),
        description: deviceId ? t('devices:add.successWithId', { deviceId }) : t('devices:add.successGeneric'),
      })
      onSuccess()
    } else {
      toast({
        title: t('devices:add.error'),
        description: t('devices:add.retryMessage'),
        variant: 'destructive',
      })
    }
  }, [selectedDeviceType, adapterType, connectionConfig, deviceId, deviceName, offlineTimeout, webhookToken, onAdd, onSuccess, t])

  // Push footer button to parent
  useEffect(() => {
    renderFooter(
      <Button onClick={handleSubmit} disabled={!selectedDeviceType || adding}>
        {adding ? t('common:loading') : t('common:add')}
      </Button>
    )
  }, [selectedDeviceType, adding, handleSubmit, renderFooter, t])

  return (
    <div className="space-y-5">
      <TabPageHeader
        icon={Pencil}
        title={t('devices:add.title')}
        description={t('devices:add.tabDesc')}
      />

    <FormSectionGroup className="space-y-4">
      {/* Basic Info */}
      <div className="rounded-xl border border-border bg-card p-5 space-y-4">
        {/* Device Type */}
        <FormField label={t('devices:deviceType')} required error={errors.deviceType}>
          <Select value={selectedDeviceType} onValueChange={(v) => { setSelectedDeviceType(v); setErrors(prev => { const next = { ...prev }; delete next.deviceType; return next }) }}>
            <SelectTrigger>
              <SelectValue placeholder={t('devices:add.typePlaceholder')} />
            </SelectTrigger>
            <SelectContent>
              {deviceTypes.map((type) => (
                <SelectItem key={type.device_type} value={type.device_type}>
                  {type.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FormField>

        {/* Device ID & Name */}
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
          <FormField label={t('devices:deviceId')} error={errors.deviceId} helpText={t('devices:id.autoGenerate')}>
            <div className="flex items-center gap-2">
              <Input
                value={deviceId}
                onChange={(e) => {
                  setDeviceId(e.target.value)
                  setErrors((prev) => { const next = { ...prev }; delete next.deviceId; return next })
                }}
                placeholder={t('devices:id.autoGenerate')}
                className="min-w-0 flex-1 font-mono"
              />
              <Button
                type="button"
                variant="outline"
                size="icon"
                className="shrink-0 h-11 w-11 sm:h-10 sm:w-10"
                onClick={() => setDeviceId(generateRandomId())}
                title={t('devices:id.regenerate')}
              >
                <RefreshCw className="h-4 w-4" />
              </Button>
            </div>
          </FormField>
          <FormField label={t('devices:deviceName')}>
            <Input
              value={deviceName}
              onChange={(e) => setDeviceName(e.target.value)}
              placeholder={t('common:optional')}
            />
          </FormField>
        </div>
      </div>

      {/* Connection Settings Section */}
      <div className="rounded-xl border border-border bg-card p-5 space-y-4">
        <div className="space-y-0.5">
          <h4 className="text-sm font-semibold text-foreground">{t('devices:add.connectionSettings')}</h4>
          <p className="text-xs text-muted-foreground">{t('devices:add.connectionSettingsDesc')}</p>
        </div>

        {/* Adapter type — crisp segmented control with icons */}
        <div className="grid grid-cols-2 rounded-xl border border-border bg-muted-30 p-1">
          {ADAPTER_TYPES.map(({ value, icon: AdapterIcon }) => {
            const isActive = adapterType === value
            return (
              <button
                key={value}
                type="button"
                onClick={() => setAdapterType(value)}
                className={cn(
                  'flex min-h-10 sm:min-h-0 sm:h-9 items-center justify-center gap-2 rounded-lg px-3 text-sm font-medium transition-all focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring',
                  isActive
                    ? 'bg-card text-foreground shadow-sm ring-1 ring-inset ring-border'
                    : 'text-muted-foreground hover:text-foreground'
                )}
              >
                <AdapterIcon className="h-4 w-4 shrink-0" />
                {t(`devices:add.adapterLabel_${value}`)}
              </button>
            )
          })}
        </div>

        {/* MQTT Config */}
        {adapterType === 'mqtt' && (
          <div className="space-y-4 pt-0.5">
            {/* Broker connection guide */}
            <div className="rounded-xl border border-border bg-muted-30 p-4 space-y-3">
              <div className="space-y-0.5">
                <div className="flex items-center gap-2 text-sm font-medium text-foreground">
                  <Radio className="h-4 w-4 text-primary" />
                  {t('devices:add.connectionGuide')}
                </div>
                <p className="text-xs text-muted-foreground">{t('devices:add.connectionGuideDesc')}</p>
              </div>

              {/* Broker selector */}
              <FormField label={t('devices:add.selectBroker')}>
                <Select value={selectedBrokerId} onValueChange={setSelectedBrokerId}>
                  <SelectTrigger className="bg-background">
                    <SelectValue placeholder={t('devices:add.selectBrokerPlaceholder')} />
                  </SelectTrigger>
                  <SelectContent>
                    {/* Embedded broker option */}
                    <SelectItem value="embedded" disabled={!mqttStatus?.connected}>
                      <span className="flex items-center gap-2">
                        {mqttStatus?.connected ? (
                          <CheckCircle2 className="h-3 w-3 text-success" />
                        ) : (
                          <XCircle className="h-3 w-3 text-error" />
                        )}
                        {t('devices:auto.builtInBroker')}
                      </span>
                    </SelectItem>
                    {/* External brokers */}
                    {externalBrokers.map((b) => (
                      <SelectItem key={b.id} value={b.id}>
                        <span className="flex items-center gap-2">
                          {b.connected ? (
                            <CheckCircle2 className="h-3 w-3 text-success" />
                          ) : (
                            <XCircle className="h-3 w-3 text-error" />
                          )}
                          {b.name}
                        </span>
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FormField>

              {/* Connection details card */}
              {selectedBrokerId === 'embedded' && embeddedConfig && (
                <div className="space-y-2.5">
                  <div className={cn("gap-3", isMobile ? "grid grid-cols-1" : "grid grid-cols-2")}>
                    <div className="space-y-1">
                      <span className="text-xs text-muted-foreground">{t('devices:add.protocol')}</span>
                      <code className="block min-w-0 break-all rounded-lg border border-border bg-background px-3 py-2 font-mono text-sm">
                        {embeddedConfig.tls_enabled ? 'mqtts' : 'mqtt'}
                      </code>
                    </div>
                    <div className="space-y-1">
                      <span className="text-xs text-muted-foreground">{t('devices:add.serverAddress')}</span>
                      <div className="flex items-center gap-1.5 rounded-lg border border-border bg-background px-3 py-1.5">
                        <code className="min-w-0 flex-1 break-all font-mono text-sm">
                          {serverIp || mqttStatus?.server_ip || 'localhost'}:{embeddedConfig.port}
                        </code>
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon"
                          className="h-7 w-7 shrink-0 sm:h-7 sm:w-7"
                          onClick={() => {
                            copyToClipboard(`${serverIp || mqttStatus?.server_ip || 'localhost'}:${embeddedConfig.port}`)
                            toast({ title: t('common:copied') })
                          }}
                        >
                          <Copy className="h-3.5 w-3.5" />
                        </Button>
                      </div>
                    </div>
                  </div>
                  <div className="flex flex-wrap gap-2">
                    {embeddedConfig.tls_enabled && (
                      <div className="flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-success-light text-success text-xs font-medium">
                        <Lock className="h-3 w-3" />
                        TLS: {embeddedConfig.tls_ca_path ? t('devices:add.tlsWithCa') : t('devices:add.tlsNoCa')}
                      </div>
                    )}
                    {embeddedConfig.auth_enabled ? (
                      <div className="flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-warning-light text-warning text-xs font-medium">
                        <ShieldCheck className="h-3 w-3" />
                        {t('devices:add.authStatus')}: {t('devices:add.authRequired')}
                      </div>
                    ) : (
                      <div className="flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-background text-muted-foreground border border-border text-xs font-medium">
                        {t('devices:add.authStatus')}: {t('devices:add.authNotRequired')}
                      </div>
                    )}
                  </div>
                  {embeddedConfig.tls_enabled && embeddedConfig.tls_ca_path && (
                    <Button
                      variant="outline"
                      size="sm"
                      className="w-full"
                      onClick={async () => {
                        try {
                          await api.downloadMqttCaCert()
                          toast({ title: t('devices:add.caCertDownloaded') })
                        } catch { /* ignore */ }
                      }}
                    >
                      <Download className="h-4 w-4 mr-2" />
                      {t('devices:add.caCertDownload')}
                    </Button>
                  )}
                  {/* Credentials */}
                  {embeddedConfig.auth_enabled && embeddedConfig.credentials.length > 0 && (
                    <div className="space-y-1">
                      <span className="text-xs text-muted-foreground">{t('devices:auto.authInfo')}</span>
                      {embeddedConfig.credentials.map((cred) => (
                        <div key={cred.username} className="flex items-center gap-2 rounded-lg border border-border bg-background px-3 py-1.5">
                          <code className="min-w-0 flex-1 truncate text-sm font-mono">
                            {cred.username} / {cred.password}
                          </code>
                          <Button
                            type="button"
                            variant="ghost"
                            size="icon"
                            className="shrink-0 h-7 w-7 sm:h-7 sm:w-7"
                            onClick={() => {
                              copyToClipboard(`${cred.username}:${cred.password}`)
                              toast({ title: t('common:copied') })
                            }}
                          >
                            <Copy className="h-3.5 w-3.5" />
                          </Button>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              )}

              {selectedBrokerId !== 'embedded' && (() => {
                const broker = externalBrokers.find(b => b.id === selectedBrokerId)
                if (!broker) return null
                return (
                  <div className="space-y-2.5">
                    <div className={cn("gap-3", isMobile ? "grid grid-cols-1" : "grid grid-cols-2")}>
                      <div className="space-y-1">
                        <span className="text-xs text-muted-foreground">{t('devices:add.protocol')}</span>
                        <code className="block min-w-0 break-all rounded-lg border border-border bg-background px-3 py-2 font-mono text-sm">
                          {broker.tls ? 'mqtts' : 'mqtt'}
                        </code>
                      </div>
                      <div className="space-y-1">
                        <span className="text-xs text-muted-foreground">{t('devices:add.serverAddress')}</span>
                        <div className="flex items-center gap-1.5 rounded-lg border border-border bg-background px-3 py-1.5">
                          <code className="min-w-0 flex-1 break-all font-mono text-sm">
                            {broker.broker}:{broker.port}
                          </code>
                          <Button
                            type="button"
                            variant="ghost"
                            size="icon"
                            className="h-7 w-7 shrink-0 sm:h-7 sm:w-7"
                            onClick={() => {
                              copyToClipboard(`${broker.broker}:${broker.port}`)
                              toast({ title: t('common:copied') })
                            }}
                          >
                            <Copy className="h-3.5 w-3.5" />
                          </Button>
                        </div>
                      </div>
                    </div>
                    <div className="flex flex-wrap gap-2">
                      {broker.tls && (
                        <div className="flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-success-light text-success text-xs font-medium">
                          <Lock className="h-3 w-3" />
                          TLS: {t('devices:add.tlsEnabled')}
                        </div>
                      )}
                      {broker.username ? (
                        <div className="flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-warning-light text-warning text-xs font-medium">
                          <ShieldCheck className="h-3 w-3" />
                          {t('devices:add.authStatus')}: {t('devices:add.authRequired')}
                        </div>
                      ) : (
                        <div className="flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-background text-muted-foreground border border-border text-xs font-medium">
                          {t('devices:add.authStatus')}: {t('devices:add.authNotRequired')}
                        </div>
                      )}
                    </div>
                    {/* Credentials */}
                    {broker.username && (
                      <div className="space-y-1">
                        <span className="text-xs text-muted-foreground">{t('devices:auto.authInfo')}</span>
                        <div className="flex items-center gap-2 rounded-lg border border-border bg-background px-3 py-1.5">
                          <code className="min-w-0 flex-1 truncate text-sm font-mono">
                            {broker.username}{broker.password ? ` / ${broker.password}` : ' / ••••••••'}
                          </code>
                          {broker.password && (
                            <Button
                              type="button"
                              variant="ghost"
                              size="icon"
                              className="shrink-0 h-7 w-7 sm:h-7 sm:w-7"
                              onClick={() => {
                                copyToClipboard(`${broker.username}:${broker.password}`)
                                toast({ title: t('common:copied') })
                              }}
                            >
                              <Copy className="h-3.5 w-3.5" />
                            </Button>
                          )}
                        </div>
                      </div>
                    )}
                  </div>
                )
              })()}
            </div>

            <div className="grid grid-cols-1 gap-4">
              <FormField label={t('devices:add.telemetryTopic')} helpText={t('devices:add.telemetryTopicHelp')}>
                <Input
                  value={connectionConfig.telemetry_topic || ''}
                  onChange={(e) => setConnectionConfig({ ...connectionConfig, telemetry_topic: e.target.value })}
                  placeholder="device/{type}/{id}/uplink"
                  className="font-mono text-sm"
                />
              </FormField>
              <FormField label={t('devices:add.commandTopic')} helpText={t('devices:add.commandTopicHelp')}>
                <Input
                  value={connectionConfig.command_topic || ''}
                  onChange={(e) => setConnectionConfig({ ...connectionConfig, command_topic: e.target.value })}
                  placeholder="device/{type}/{id}/downlink"
                  className="font-mono text-sm"
                />
              </FormField>
            </div>
          </div>
        )}

        {/* Webhook Config */}
        {adapterType === 'webhook' && (
          <div className="space-y-4 pt-0.5">
            <div className="rounded-xl border border-border bg-muted-30 p-4 space-y-2">
              <p className="text-xs text-muted-foreground leading-relaxed">
                {t('devices:add.webhookUrlDescription')}
              </p>
              <div className="flex items-center gap-2 rounded-lg border border-border bg-background px-3 py-1.5">
                <code className="min-w-0 flex-1 break-all font-mono text-xs text-foreground">
                  {`${serverUrl}/api/devices/${deviceId}/webhook`}
                </code>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  className="h-7 w-7 shrink-0 sm:h-7 sm:w-7"
                  onClick={() => {
                    copyToClipboard(`${serverUrl}/api/devices/${deviceId}/webhook`)
                    toast({ title: t('common:copied') })
                  }}
                >
                  <Copy className="h-3.5 w-3.5" />
                </Button>
              </div>
            </div>
            <FormField label={t('devices:add.webhookToken')} helpText={t('devices:add.webhookTokenDesc')}>
              <div className="flex items-center gap-2">
                <Input
                  value={webhookToken}
                  onChange={(e) => setWebhookToken(e.target.value)}
                  placeholder={t('devices:add.webhookTokenPlaceholder')}
                  className="min-w-0 flex-1 font-mono text-sm"
                />
                <Button
                  type="button"
                  variant="outline"
                  size="icon"
                  className="shrink-0 h-11 w-11 sm:h-10 sm:w-10"
                  onClick={() => setWebhookToken(generateWebhookToken())}
                  title={t('devices:add.webhookTokenGenerate')}
                >
                  <KeyRound className="h-4 w-4" />
                </Button>
              </div>
            </FormField>
          </div>
        )}
      </div>

      {/* Advanced Section */}
      <div className="rounded-xl border border-border bg-card p-5 space-y-4">
        <h4 className="text-sm font-semibold text-foreground">{t('devices:advanced', '高级')}</h4>
        <FormField
          label={t('devices:detailPage.offlineTimeout', '离线判定时间')}
          helpText={t('devices:offlineTimeoutHelp', '留空时使用设备类型或系统默认值')}
          error={errors.offlineTimeout}
        >
          <Input
            type="number"
            inputMode="numeric"
            min={1}
            value={offlineTimeout}
            onChange={(e) => {
              setOfflineTimeout(e.target.value)
              setErrors((prev) => { const next = { ...prev }; delete next.offlineTimeout; return next })
            }}
            placeholder="300"
          />
        </FormField>
      </div>
    </FormSectionGroup>
    </div>
  )
}
