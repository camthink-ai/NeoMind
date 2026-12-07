/**
 * PushTargetDialog - create or edit a push target using FullScreenDialog.
 *
 * Single-page layout (like Agent Editor):
 * - All config in one scrollable page
 * - Data source picker with search, group-by, multi-select
 * - No wizard steps
 */

import { useState, useEffect, useCallback, useMemo } from 'react'
import { useStore } from '@/store'
import { useTranslation } from 'react-i18next'
import {
  Send, Server, Puzzle, Workflow, Activity, Sparkles,
  Search, X, Loader2, ChevronRight, ChevronDown, KeyRound, Link2,
} from 'lucide-react'
import { Input } from '@/components/ui/input'
import { PasswordInput } from '@/components/ui/password-input'
import { Label } from '@/components/ui/label'
import { Checkbox } from '@/components/ui/checkbox'
import { Badge } from '@/components/ui/badge'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/utils'
import { textNano, textMini } from '@/design-system/tokens/typography'
import { useIsMobile } from '@/hooks/useMobile'
import { api } from '@/lib/api'
import {
  FullScreenDialog,
  FullScreenDialogHeader,
  FullScreenDialogContent,
  FullScreenDialogFooter,
  FullScreenDialogMain,
} from '@/components/automation/dialog'
import { PushTargetType, CreatePushTargetRequest, UpdatePushTargetRequest, UnifiedDataSourceInfo, ExternalBroker } from '@/types'
import { useFormSubmit } from '@/hooks/useErrorHandler'

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

const SOURCE_TYPE_ICONS: Record<string, typeof Server> = {
  device: Server,
  extension: Puzzle,
  transform: Workflow,
  system: Activity,
  ai: Sparkles,
}

const SOURCE_TYPE_KEYS: Record<string, string> = {
  device: 'common:dataPush.sourceTypeDevice',
  extension: 'common:dataPush.sourceTypeExtension',
  transform: 'common:dataPush.sourceTypeTransform',
  system: 'common:dataPush.sourceTypeSystem',
  ai: 'common:dataPush.sourceTypeAi',
}

const SOURCE_TYPE_BADGE: Record<string, string> = {
  device: 'bg-info-light text-info',
  extension: 'bg-accent-purple-light text-accent-purple',
  transform: 'bg-accent-orange-light text-accent-orange',
  system: 'bg-success-light text-success',
  ai: 'bg-primary-light text-primary',
}

export const DEFAULT_EVENT_TYPES = ['device_metric', 'extension_output'] as const
export const ONLINE_EVENT_TYPES = ['device_online', 'device_offline'] as const
export const TRANSPORT_EVENT_TYPES = ['device_transport_online', 'device_transport_offline'] as const
export const ALL_KNOWN_EVENT_TYPES = [
  ...DEFAULT_EVENT_TYPES,
  ...ONLINE_EVENT_TYPES,
  ...TRANSPORT_EVENT_TYPES,
] as const

export function isEventGroupEnabled(eventTypes: string[], group: readonly string[]): boolean {
  if (eventTypes.length === 0) return true
  return group.some((ev) => eventTypes.includes(ev))
}

export function toggleEventGroup(eventTypes: string[], group: readonly string[]): string[] {
  const base = eventTypes.length === 0 ? [...ALL_KNOWN_EVENT_TYPES] : [...eventTypes]
  const enabled = group.some((ev) => base.includes(ev))
  if (enabled) {
    const groupSet = new Set<string>(group)
    const next = base.filter((ev) => !groupSet.has(ev))
    return next.length > 0 ? next : eventTypes
  }
  const existing = new Set(base)
  for (const ev of group) {
    if (!existing.has(ev)) {
      base.push(ev)
      existing.add(ev)
    }
  }
  return base
}

export function ensureEventTypes(eventTypes: string[], required: readonly string[]): string[] {
  if (eventTypes.length === 0 || required.some((ev) => eventTypes.includes(ev))) {
    return eventTypes
  }
  const existing = new Set(eventTypes)
  const next = [...eventTypes]
  for (const ev of required) {
    if (!existing.has(ev)) {
      next.push(ev)
      existing.add(ev)
    }
  }
  return next
}

export function withDeviceConnectivitySources(
  sources: UnifiedDataSourceInfo[],
  labels: { online: string; transport: string }
): UnifiedDataSourceInfo[] {
  const existingIds = new Set(sources.map((s) => s.id))
  const seenDevices = new Map<string, string>()
  for (const src of sources) {
    if (src.source_type === 'device' && !seenDevices.has(src.source_name)) {
      seenDevices.set(src.source_name, src.source_display_name || src.source_name)
    }
  }
  if (seenDevices.size === 0) return sources

  const extra: UnifiedDataSourceInfo[] = []
  for (const [deviceId, displayName] of seenDevices) {
    const onlineId = `device:${deviceId}:__online`
    if (!existingIds.has(onlineId)) {
      extra.push({
        id: onlineId,
        source_type: 'device',
        source_name: deviceId,
        source_display_name: displayName,
        field: '__online',
        field_display_name: labels.online,
        data_type: 'boolean',
      })
    }
    const transportId = `device:${deviceId}:__transport_connected`
    if (!existingIds.has(transportId)) {
      extra.push({
        id: transportId,
        source_type: 'device',
        source_name: deviceId,
        source_display_name: displayName,
        field: '__transport_connected',
        field_display_name: labels.transport,
        data_type: 'boolean',
      })
    }
  }
  return extra.length > 0 ? [...sources, ...extra] : sources
}

// ---------------------------------------------------------------------------
// Helper: detect masked secret placeholder values returned by the API
// ---------------------------------------------------------------------------

function isMaskedSecret(value: string | undefined | null): boolean {
  if (!value) return false
  const trimmed = value.trim()
  if (!trimmed) return false
  return (
    trimmed === '*****' ||
    trimmed === '****' ||
    /^\*{3,}$/.test(trimmed) ||
    /^\*{3,}|\*{3,}$/.test(trimmed)
  )
}

// ---------------------------------------------------------------------------
// Helper: derive compact source patterns from selected IDs
// ---------------------------------------------------------------------------

export function derivePatterns(selectedIds: Set<string>, allSources: UnifiedDataSourceInfo[]): string[] {
  if (selectedIds.size === 0) return []

  const byPrefix = new Map<string, Set<string>>()
  const prefixAllFields = new Map<string, number>()

  for (const src of allSources) {
    const prefix = `${src.source_type}:${src.source_name}:`
    prefixAllFields.set(prefix, (prefixAllFields.get(prefix) || 0) + 1)
  }

  for (const id of selectedIds) {
    const parts = id.split(':')
    if (parts.length < 3) continue
    const prefix = `${parts[0]}:${parts[1]}:`
    if (!byPrefix.has(prefix)) byPrefix.set(prefix, new Set())
    byPrefix.get(prefix)!.add(id)
  }

  const patterns: string[] = []
  for (const [prefix, ids] of byPrefix) {
    const totalForPrefix = prefixAllFields.get(prefix) || Infinity
    if (ids.size >= totalForPrefix) {
      patterns.push(prefix)
    } else {
      for (const id of ids) patterns.push(id)
    }
  }
  return patterns
}

// ---------------------------------------------------------------------------
// Main Component
// ---------------------------------------------------------------------------

export function PushTargetDialog() {
  const { t } = useTranslation()
  const isMobile = useIsMobile()
  const {
    pushTargetDialogOpen,
    editingPushTarget,
    createPushTarget,
    updatePushTarget,
    setPushTargetDialogOpen,
  } = useStore()

  const isEditing = !!editingPushTarget

  // Form state
  const [name, setName] = useState('')
  const [nameError, setNameError] = useState<string | null>(null)
  const [targetType, setTargetType] = useState<PushTargetType>('webhook')
  const [webhookUrl, setWebhookUrl] = useState('')
  const [webhookUrlError, setWebhookUrlError] = useState<string | null>(null)
  const [mqttTopicError, setMqttTopicError] = useState<string | null>(null)
  const [mqttBroker, setMqttBroker] = useState('')
  const [mqttTopic, setMqttTopic] = useState('')
  const [mqttPort, setMqttPort] = useState(1883)
  const [mqttUsername, setMqttUsername] = useState('')
  const [mqttPassword, setMqttPassword] = useState('')
  const [mqttQos, setMqttQos] = useState(1)
  const [mqttMode, setMqttMode] = useState<'select' | 'manual'>('select')
  const [brokers, setBrokers] = useState<ExternalBroker[]>([])
  const [selectedBrokerId, setSelectedBrokerId] = useState('')
  // Webhook auth
  const [webhookAuthType, setWebhookAuthType] = useState<'none' | 'token' | 'basic'>('none')
  const [webhookAuthToken, setWebhookAuthToken] = useState('')
  const [webhookAuthUser, setWebhookAuthUser] = useState('')
  const [webhookAuthPass, setWebhookAuthPass] = useState('')
  const [scheduleType, setScheduleType] = useState<'event_driven' | 'interval'>('event_driven')
  const [eventTypes, setEventTypes] = useState<string[]>([...DEFAULT_EVENT_TYPES])
  const [intervalSecs, setIntervalSecs] = useState(60)
  // Source picker state
  const [sources, setSources] = useState<UnifiedDataSourceInfo[]>([])
  const [sourcesLoading, setSourcesLoading] = useState(false)
  const [sourcesLoaded, setSourcesLoaded] = useState(false)
  const [selectedSources, setSelectedSources] = useState<Set<string>>(new Set())
  const [sourceSearch, setSourceSearch] = useState('')
  const [showAdvanced, setShowAdvanced] = useState(false)
  const [manualPatterns, setManualPatterns] = useState('')
  const [expandedGroups, setExpandedGroups] = useState<Set<string>>(new Set())
  // Batch config
  const [batchEnabled, setBatchEnabled] = useState(false)
  const [batchSize, setBatchSize] = useState(50)
  const [batchIntervalMs, setBatchIntervalMs] = useState(2000)
  const [batchFormat, setBatchFormat] = useState<'flat' | 'nested'>('flat')
  // Pending patterns from editing target — expanded into selectedSources once sources load
  const [pendingPatterns, setPendingPatterns] = useState<string[] | null>(null)

  const toggleGroupExpand = useCallback((key: string) => {
    setExpandedGroups(prev => {
      const next = new Set(prev)
      if (next.has(key)) next.delete(key)
      else next.add(key)
      return next
    })
  }, [])

  const { isSubmitting, handleSubmit: wrapSubmit } = useFormSubmit({
    onSuccess: () => {
      setPushTargetDialogOpen(false)
    },
    errorOperation: isEditing ? 'Update push target' : 'Create push target',
  })

  // Reset form when dialog opens/closes
  useEffect(() => {
    if (pushTargetDialogOpen) {
      if (editingPushTarget) {
        setSelectedSources(new Set())
        setShowAdvanced(false)
        setManualPatterns('')
        setPendingPatterns(null)
        setBatchEnabled(false)
        setName(editingPushTarget.name)
        setTargetType(editingPushTarget.target_type)
        setScheduleType(editingPushTarget.schedule.type)
        setEventTypes(
          editingPushTarget.schedule.type === 'event_driven' &&
          Array.isArray(editingPushTarget.schedule.event_types)
            ? [...editingPushTarget.schedule.event_types]
            : [...DEFAULT_EVENT_TYPES]
        )
        setIntervalSecs(editingPushTarget.schedule.interval_secs || 60)
        if (editingPushTarget.target_type === 'webhook') {
          setWebhookUrl(editingPushTarget.config?.url || '')
          if (editingPushTarget.config?.auth_token) {
            setWebhookAuthType('token')
            setWebhookAuthToken(editingPushTarget.config.auth_token)
            setWebhookAuthUser('')
            setWebhookAuthPass('')
          } else if (editingPushTarget.config?.auth_basic) {
            setWebhookAuthType('basic')
            setWebhookAuthUser(editingPushTarget.config.auth_basic.username || '')
            setWebhookAuthPass(editingPushTarget.config.auth_basic.password || '')
            setWebhookAuthToken('')
          } else {
            setWebhookAuthType('none')
            setWebhookAuthToken('')
            setWebhookAuthUser('')
            setWebhookAuthPass('')
          }
        } else {
          setMqttBroker(editingPushTarget.config?.broker || '')
          setMqttTopic(editingPushTarget.config?.topic || '')
          setMqttTopicError(null)
          setMqttPort(editingPushTarget.config?.port || 1883)
          setMqttUsername(editingPushTarget.config?.username || '')
          setMqttPassword(
            isMaskedSecret(editingPushTarget.config?.password)
              ? ''
              : (editingPushTarget.config?.password || '')
          )
          setMqttQos(editingPushTarget.config?.qos ?? 1)
        }

        const patterns = editingPushTarget.data_filter.source_patterns
        if (patterns.length > 0) {
          // Store patterns for later expansion once sources are loaded
          setPendingPatterns(patterns)
        }

        // Batch config
        const bc = editingPushTarget.batch_config
        if (bc && bc.batch_size > 1) {
          setBatchEnabled(true)
          setBatchSize(bc.batch_size)
          setBatchIntervalMs(bc.batch_interval_ms || 1000)
          setBatchFormat(bc.format === 'nested' ? 'nested' : 'flat')
        }
      } else {
        resetForm()
      }
    }
  }, [pushTargetDialogOpen, editingPushTarget])

  // Fetch data sources + external brokers when dialog opens
  useEffect(() => {
    if (!pushTargetDialogOpen) return
    let cancelled = false
    setSourcesLoading(true)
    setSourcesLoaded(false)
    api.listUnifiedDataSources({ limit: 500, skip_telemetry: 'true' })
      .then(res => {
        if (!cancelled) setSources(res.data || [])
      })
      .catch(() => {
        if (!cancelled) setSources([])
      })
      .finally(() => {
        if (!cancelled) {
          setSourcesLoading(false)
          setSourcesLoaded(true)
        }
      })
    api.getBrokers()
      .then(res => {
        if (!cancelled) setBrokers(res.brokers || [])
      })
      .catch(() => {
        if (!cancelled) setBrokers([])
      })
    return () => {
      cancelled = true
    }
  }, [pushTargetDialogOpen])

  const displaySources = useMemo(
    () =>
      withDeviceConnectivitySources(sources, {
        online: t('common:dataPush.fieldOnlineStatus', 'Online status (__online)'),
        transport: t('common:dataPush.fieldTransportConnected', 'Transport connected (__transport_connected)'),
      }),
    [sources, t]
  )

  // Expand pending source patterns into selectedSources once sources are loaded
  useEffect(() => {
    if (!pendingPatterns || !sourcesLoaded) return
    const exact: string[] = []
    let hasUnmatched = false
    for (const p of pendingPatterns) {
      if (p.endsWith(':')) {
        const matched = displaySources.filter((src) => src.id.startsWith(p))
        if (matched.length > 0) {
          for (const src of matched) exact.push(src.id)
        } else {
          hasUnmatched = true
        }
      } else if (displaySources.some((src) => src.id === p)) {
        exact.push(p)
      } else {
        hasUnmatched = true
      }
    }
    setSelectedSources(new Set(exact))
    if (hasUnmatched) {
      setManualPatterns(pendingPatterns.join(', '))
      setShowAdvanced(true)
    }
    setPendingPatterns(null)
  }, [pendingPatterns, sourcesLoaded, displaySources])

  const resetForm = () => {
    setName('')
    setNameError(null)
    setWebhookUrlError(null)
    setMqttTopicError(null)
    setTargetType('webhook')
    setWebhookUrl('')
    setWebhookAuthType('none')
    setWebhookAuthToken('')
    setWebhookAuthUser('')
    setWebhookAuthPass('')
    setMqttBroker('')
    setMqttTopic('')
    setMqttPort(1883)
    setMqttUsername('')
    setMqttPassword('')
    setMqttQos(1)
    setMqttMode('select')
    setSelectedBrokerId('')
    setScheduleType('event_driven')
    setEventTypes([...DEFAULT_EVENT_TYPES])
    setIntervalSecs(60)
    setSelectedSources(new Set())
    setSourceSearch('')
    setShowAdvanced(false)
    setManualPatterns('')
    setBatchEnabled(false)
    setBatchSize(10)
    setBatchIntervalMs(1000)
    setBatchFormat('flat')
    setPendingPatterns(null)
  }

  // Group sources by type → then by source_name
  const groupedSources = useMemo(() => {
    const groups = new Map<string, UnifiedDataSourceInfo[]>()
    const search = sourceSearch.toLowerCase()
    for (const src of displaySources) {
      if (search) {
        const match =
          src.id.toLowerCase().includes(search) ||
          src.source_display_name.toLowerCase().includes(search) ||
          src.field_display_name.toLowerCase().includes(search) ||
          src.source_type.toLowerCase().includes(search)
        if (!match) continue
      }
      const list = groups.get(src.source_type) || []
      list.push(src)
      groups.set(src.source_type, list)
    }
    return groups
  }, [displaySources, sourceSearch])

  const sourceGroupsByName = useMemo(() => {
    const groups = new Map<string, UnifiedDataSourceInfo[]>()
    for (const src of displaySources) {
      const key = `${src.source_type}:${src.source_name}`
      const list = groups.get(key) || []
      list.push(src)
      groups.set(key, list)
    }
    return groups
  }, [displaySources])

  const toggleSource = useCallback((id: string) => {
    const adding = !selectedSources.has(id)
    setSelectedSources(prev => {
      const next = new Set(prev)
      if (next.has(id)) {
        next.delete(id)
      } else {
        next.add(id)
      }
      return next
    })
    if (adding) {
      if (id.endsWith(':__online')) {
        setEventTypes((evPrev) => ensureEventTypes(evPrev, ONLINE_EVENT_TYPES))
      } else if (id.endsWith(':__transport_connected')) {
        setEventTypes((evPrev) => ensureEventTypes(evPrev, TRANSPORT_EVENT_TYPES))
      }
    }
  }, [selectedSources])

  const toggleGroup = useCallback((sourceKey: string) => {
    const groupSources = sourceGroupsByName.get(sourceKey) || []
    const groupIds = groupSources.map(s => s.id)
    setSelectedSources(prev => {
      const next = new Set(prev)
      const allSelected = groupIds.every(id => next.has(id))
      if (allSelected) {
        for (const id of groupIds) next.delete(id)
      } else {
        for (const id of groupIds) next.add(id)
      }
      return next
    })
  }, [sourceGroupsByName])

  const clearAll = useCallback(() => setSelectedSources(new Set()), [])

  // Selected source items for display
  const selectedSourcesList = useMemo(() => {
    return displaySources.filter(s => selectedSources.has(s.id))
  }, [displaySources, selectedSources])

  const isValid = name.trim() && (targetType !== 'webhook' || webhookUrl.trim())

  const handleSave = useCallback(async () => {
    if (!name.trim()) {
      setNameError(t('common:dataPush.nameRequired', 'Name is required'))
      return
    }
    if (targetType === 'webhook' && !webhookUrl.trim()) {
      setWebhookUrlError(t('common:dataPush.urlRequired', 'URL is required'))
      return
    }
    if (targetType === 'mqtt' && !mqttTopic.trim()) {
      setMqttTopicError(t('common:dataPush.topicRequired', 'Topic is required'))
      return
    }
    setMqttTopicError(null)

    // Resolve MQTT broker from selected external broker or manual input
    const resolvedMqttBroker = mqttMode === 'select' && selectedBrokerId
      ? brokers.find(b => b.id === selectedBrokerId)
      : null

    // Never send a masked placeholder (e.g. "*****") as an MQTT password.
    const safeMqttPassword = (() => {
      if (mqttPassword && !isMaskedSecret(mqttPassword)) return mqttPassword
      if (resolvedMqttBroker?.password && !isMaskedSecret(resolvedMqttBroker.password)) {
        return resolvedMqttBroker.password
      }
      return ''
    })()

    const config: Record<string, unknown> = targetType === 'webhook'
      ? {
          url: webhookUrl,
          method: 'POST',
          timeout_secs: 30,
          ...(webhookAuthType === 'token' && webhookAuthToken.trim()
            ? { auth_token: webhookAuthToken.trim() }
            : {}),
          ...(webhookAuthType === 'basic' && webhookAuthUser.trim()
            ? { auth_basic: { username: webhookAuthUser.trim(), password: webhookAuthPass } }
            : {}),
        }
      : {
          broker: resolvedMqttBroker ? resolvedMqttBroker.broker : mqttBroker,
          // Cleared number input yields NaN/0 — fall back to the MQTT default.
          port: resolvedMqttBroker
            ? resolvedMqttBroker.port
            : Number.isFinite(mqttPort) && mqttPort > 0 ? Math.round(mqttPort) : 1883,
          topic: mqttTopic,
          qos: mqttQos,
          ...(resolvedMqttBroker?.username ? { username: resolvedMqttBroker.username } : mqttUsername.trim() ? { username: mqttUsername } : {}),
          ...(safeMqttPassword ? { password: safeMqttPassword } : {}),
        }

    // Typed number inputs can hold NaN (cleared field) — fall back to the
    // defaults instead of serializing null into the request.
    const safeInterval = Number.isFinite(intervalSecs) && intervalSecs >= 1 ? Math.round(intervalSecs) : 60
    const schedule = scheduleType === 'event_driven'
      ? { type: 'event_driven' as const, event_types: eventTypes }
      : { type: 'interval' as const, interval_secs: safeInterval }

    let sourcePatterns: string[]
    if (showAdvanced && manualPatterns.trim()) {
      sourcePatterns = manualPatterns.split(',').map(s => s.trim()).filter(Boolean)
    } else {
      sourcePatterns = derivePatterns(selectedSources, displaySources)
    }

    const dataFilter = {
      source_patterns: sourcePatterns,
      only_changes: false,
    }

    const batchConfig = batchEnabled ? {
      batch_size: Number.isFinite(batchSize) ? Math.min(1000, Math.max(2, Math.round(batchSize))) : 50,
      batch_interval_ms: Number.isFinite(batchIntervalMs) ? Math.min(60000, Math.max(100, Math.round(batchIntervalMs))) : 2000,
      format: batchFormat,
    } : undefined

    await wrapSubmit(async () => {
      if (isEditing && editingPushTarget) {
        const update: UpdatePushTargetRequest = {
          name,
          target_type: targetType,
          config,
          schedule,
          data_filter: dataFilter,
          batch_config: batchConfig,
        }
        const ok = await updatePushTarget(editingPushTarget.id, update)
        if (!ok) throw new Error('Update failed')
      } else {
        const create: CreatePushTargetRequest = {
          name,
          target_type: targetType,
          config,
          schedule,
          data_filter: dataFilter,
          batch_config: batchConfig,
        }
        const ok = await createPushTarget(create)
        if (!ok) throw new Error('Create failed')
      }
    })()
  }, [wrapSubmit, isEditing, editingPushTarget, name, targetType, webhookUrl, webhookAuthType, webhookAuthToken, webhookAuthUser, webhookAuthPass, mqttBroker, mqttTopic, mqttPort, mqttUsername, mqttPassword, mqttQos, mqttMode, selectedBrokerId, brokers, scheduleType, eventTypes, intervalSecs, showAdvanced, manualPatterns, selectedSources, displaySources, batchEnabled, batchSize, batchIntervalMs, batchFormat, createPushTarget, updatePushTarget, t])

  return (
    <FullScreenDialog open={pushTargetDialogOpen} onOpenChange={setPushTargetDialogOpen}>
      <FullScreenDialogHeader
        icon={<Send className="h-5 w-5" />}
        iconBg="bg-accent-orange-light"
        iconColor="text-accent-orange"
        title={isEditing
          ? t('common:dataPush.editTarget', 'Edit Push Target')
          : t('common:dataPush.createTarget', 'Create Push Target')}
        onClose={() => setPushTargetDialogOpen(false)}
      />

      <FullScreenDialogContent>
        <FullScreenDialogMain className="overflow-hidden">
          <div className="h-full overflow-y-auto">
            <div className={cn("space-y-6", isMobile ? "px-4 py-6" : "px-4 py-6")}>

              {/* ── Target Type ── */}
              <div className="space-y-2">
                <Label className={cn("font-medium", isMobile ? "text-base" : "text-sm")}>
                  {t('common:dataPush.targetType', 'Target Type')}
                </Label>
                <div className={cn("gap-3", isMobile ? "grid grid-cols-1" : "grid grid-cols-2")}>
                  {(['webhook', 'mqtt'] as PushTargetType[]).map((type) => {
                    const isActive = targetType === type
                    const Icon = type === 'webhook' ? Send : Server
                    return (
                      <button
                        key={type}
                        type="button"
                        onClick={() => setTargetType(type)}
                        className={cn(
                          "relative flex flex-col items-start gap-1.5 rounded-lg border p-3 text-left transition-colors",
                          isActive
                            ? "border-primary bg-muted shadow-sm"
                            : "border-border hover:border-border"
                        )}
                      >
                        <div className="flex items-center gap-2 w-full">
                          <div className={cn(
                            "h-8 w-8 rounded-lg flex items-center justify-center shrink-0",
                            isActive ? "bg-primary text-primary-foreground" : "bg-muted"
                          )}>
                            <Icon className="h-4 w-4" />
                          </div>
                          <span className="text-sm font-medium">{type.toUpperCase()}</span>
                        </div>
                        <p className={cn(textMini, "text-muted-foreground pl-10")}>
                          {type === 'webhook'
                            ? t('common:dataPush.webhookUrl', 'Send data via HTTP POST')
                            : t('common:dataPush.mqttBroker', 'Publish to MQTT topic')}
                        </p>
                      </button>
                    )
                  })}
                </div>
              </div>

              {/* ── Name ── */}
              <div className="space-y-2">
                <Label className={cn("font-medium", isMobile ? "text-base" : "text-sm")}>
                  {t('common:dataPush.name', 'Name')} <span className="text-error">*</span>
                </Label>
                <Input
                  value={name}
                  onChange={(e) => { setName(e.target.value); setNameError(null) }}
                  placeholder={t('common:dataPush.namePlaceholder', 'My Push Target')}
                  className={cn(isMobile ? "h-12 text-base" : "h-10", nameError && "border-error")}
                />
                {nameError && <p className="text-sm text-error mt-1">{nameError}</p>}
              </div>

              {/* ── Target Config ── */}
              {targetType === 'webhook' ? (
                <div className="space-y-3">
                  <div className="space-y-2">
                    <Label className={cn("font-medium", isMobile ? "text-base" : "text-sm")}>
                      {t('common:dataPush.webhookUrl', 'Webhook URL')} <span className="text-error">*</span>
                    </Label>
                    <Input
                      type="url"
                      value={webhookUrl}
                      onChange={(e) => { setWebhookUrl(e.target.value); setWebhookUrlError(null) }}
                      placeholder="https://example.com/webhook"
                      className={cn(isMobile ? "h-12 text-base" : "h-10", webhookUrlError && "border-error")}
                    />
                    {webhookUrlError && <p className="text-sm text-error mt-1">{webhookUrlError}</p>}
                  </div>

                  {/* Auth type selector */}
                  <div className="space-y-2">
                    <Label className={cn("font-medium flex items-center gap-1.5", isMobile ? "text-base" : "text-sm")}>
                      <KeyRound className="h-4 w-4 text-muted-foreground" />
                      {t('common:dataPush.webhookAuthType', 'Authentication')}
                    </Label>
                    <Select value={webhookAuthType} onValueChange={(v) => setWebhookAuthType(v as 'none' | 'token' | 'basic')}>
                      <SelectTrigger className={isMobile ? "h-12 text-base" : "h-10"}>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="none">{t('common:dataPush.webhookNoAuth', 'None')}</SelectItem>
                        <SelectItem value="token">{t('common:dataPush.webhookAuthToken', 'Bearer Token')}</SelectItem>
                        <SelectItem value="basic">{t('common:dataPush.webhookBasicAuth', 'Basic Auth')}</SelectItem>
                      </SelectContent>
                    </Select>
                  </div>

                  {/* Bearer Token */}
                  {webhookAuthType === 'token' && (
                    <Input
                      value={webhookAuthToken}
                      onChange={(e) => setWebhookAuthToken(e.target.value)}
                      placeholder={t('common:dataPush.webhookAuthTokenPlaceholder', 'Authorization token')}
                      className={isMobile ? "h-12 text-base" : "h-10"}
                    />
                  )}

                  {/* Basic Auth */}
                  {webhookAuthType === 'basic' && (
                    <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                      <Input
                        value={webhookAuthUser}
                        onChange={(e) => setWebhookAuthUser(e.target.value)}
                        placeholder={t('common:dataPush.webhookUsername', 'Username')}
                        className={isMobile ? "h-12 text-base" : "h-10"}
                      />
                      <PasswordInput
                        value={webhookAuthPass}
                        onChange={(e) => setWebhookAuthPass(e.target.value)}
                        placeholder={t('common:dataPush.webhookPassword', 'Password')}
                        className={isMobile ? "h-12 text-base" : "h-10"}
                      />
                    </div>
                  )}
                </div>
              ) : (
                <div className="space-y-3">
                  {/* MQTT mode: select broker or manual */}
                  <Select value={mqttMode} onValueChange={(v) => setMqttMode(v as 'select' | 'manual')}>
                    <SelectTrigger className={isMobile ? "h-12 text-base" : "h-10"}>
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="select">
                        <span className="flex items-center gap-2">
                          <Link2 className="h-4 w-4" />
                          {t('common:dataPush.mqttSelectBroker', 'Select broker')}
                        </span>
                      </SelectItem>
                      <SelectItem value="manual">
                        {t('common:dataPush.mqttManualInput', 'Manual input')}
                      </SelectItem>
                    </SelectContent>
                  </Select>

                  {mqttMode === 'select' ? (
                    <div className="space-y-2">
                      <Select value={selectedBrokerId} onValueChange={(id) => {
                        setSelectedBrokerId(id)
                        const b = brokers.find(br => br.id === id)
                        if (b) {
                          setMqttBroker(b.broker)
                          setMqttPort(b.port)
                          setMqttUsername(b.username || '')
                          setMqttPassword(isMaskedSecret(b.password) ? '' : (b.password || ''))
                        }
                      }}>
                        <SelectTrigger className={isMobile ? "h-12 text-base" : "h-10"}>
                          <SelectValue placeholder={t('common:dataPush.mqttSelectBroker')} />
                        </SelectTrigger>
                        <SelectContent>
                          {brokers.length === 0 ? (
                            <SelectItem value="_none" disabled>
                              {t('common:dataPush.sourceEmpty', 'No brokers found')}
                            </SelectItem>
                          ) : (
                            brokers.map(b => (
                              <SelectItem key={b.id} value={b.id}>
                                <span className="flex items-center gap-2">
                                  <span className="truncate">{b.name}</span>
                                  <span className={cn(textNano, "text-muted-foreground")}>{b.broker}:{b.port}</span>
                                </span>
                              </SelectItem>
                            ))
                          )}
                        </SelectContent>
                      </Select>
                      {(() => {
                        const selectedBroker = brokers.find(br => br.id === selectedBrokerId)
                        if (!selectedBroker || !isMaskedSecret(selectedBroker.password)) return null
                        return (
                          <div className="space-y-1">
                            <PasswordInput
                              value={mqttPassword}
                              onChange={(e) => setMqttPassword(e.target.value)}
                              placeholder={t(
                                'common:dataPush.mqttBrokerPasswordPlaceholder',
                                'Enter broker password (not pre-filled for security)'
                              )}
                              className={isMobile ? "h-12 text-base" : "h-10"}
                            />
                            <p className={cn(textMini, "text-muted-foreground")}>
                              {t(
                                'common:dataPush.mqttBrokerPasswordHint',
                                'Saved broker passwords are masked by the server. Re-enter the password if this broker requires authentication.'
                              )}
                            </p>
                          </div>
                        )
                      })()}
                    </div>
                  ) : (
                    <div className="space-y-3">
                      <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                        <Input
                          value={mqttBroker}
                          onChange={(e) => setMqttBroker(e.target.value)}
                          placeholder="broker.example.com"
                          className={isMobile ? "h-12 text-base" : "h-10"}
                        />
                        <Input
                          type="number"
                          value={mqttPort}
                          onChange={(e) => setMqttPort(Number(e.target.value))}
                          placeholder={t('common:dataPush.mqttPort', 'Port')}
                          className={isMobile ? "h-12 text-base" : "h-10"}
                        />
                      </div>
                      <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                        <Input
                          value={mqttUsername}
                          onChange={(e) => setMqttUsername(e.target.value)}
                          placeholder={t('common:dataPush.mqttUsername', 'Username')}
                          className={isMobile ? "h-12 text-base" : "h-10"}
                        />
                        <PasswordInput
                          value={mqttPassword}
                          onChange={(e) => setMqttPassword(e.target.value)}
                          placeholder={t('common:dataPush.mqttPassword', 'Password')}
                          className={isMobile ? "h-12 text-base" : "h-10"}
                        />
                      </div>
                    </div>
                  )}

                  {/* Topic + QoS — always shown */}
                  <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
                    <div className="sm:col-span-2">
                      <Input
                        value={mqttTopic}
                        onChange={(e) => { setMqttTopic(e.target.value); if (mqttTopicError) setMqttTopicError(null) }}
                        placeholder="neomind/data"
                        aria-invalid={!!mqttTopicError}
                        className={cn(isMobile ? "h-12 text-base" : "h-10", mqttTopicError && "border-error")}
                      />
                      {mqttTopicError && <p className="text-sm text-error mt-1">{mqttTopicError}</p>}
                    </div>
                    <Select value={String(mqttQos)} onValueChange={(v) => setMqttQos(Number(v))}>
                      <SelectTrigger className={isMobile ? "h-12 text-base" : "h-10"}>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="0">QoS 0</SelectItem>
                        <SelectItem value="1">QoS 1</SelectItem>
                        <SelectItem value="2">QoS 2</SelectItem>
                      </SelectContent>
                    </Select>
                  </div>
                </div>
              )}

              {/* ── Schedule ── */}
              <div className="space-y-2">
                <Label className={cn("font-medium", isMobile ? "text-base" : "text-sm")}>
                  {t('common:dataPush.schedule', 'Schedule')}
                </Label>
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                  <Select value={scheduleType} onValueChange={(v) => setScheduleType(v as 'event_driven' | 'interval')}>
                    <SelectTrigger className={isMobile ? "h-12 text-base" : "h-10"}>
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="event_driven">{t('common:dataPush.eventDriven')}</SelectItem>
                      <SelectItem value="interval">{t('common:dataPush.intervalSchedule')}</SelectItem>
                    </SelectContent>
                  </Select>
                  {scheduleType === 'interval' && (
                    <Input
                      type="number"
                      value={intervalSecs}
                      onChange={(e) => setIntervalSecs(Number(e.target.value))}
                      min={1}
                      placeholder={t('common:dataPush.intervalSecs')}
                      className={isMobile ? "h-12 text-base" : "h-10"}
                    />
                  )}
                </div>
                {scheduleType === 'event_driven' && (
                  <div className="space-y-2 pt-1">
                    <div className="flex flex-col gap-0.5">
                      <span className={cn(textMini, "font-medium text-muted-foreground")}>
                        {t('common:dataPush.eventTypes', 'Event Types')}
                      </span>
                      <span className={cn(textMini, "text-muted-foreground")}>
                        {t('common:dataPush.eventTypesHint', 'Choose which real-time events trigger this push target')}
                      </span>
                    </div>
                    <div className="space-y-1.5 rounded-lg border p-2.5">
                      {([
                        { group: DEFAULT_EVENT_TYPES, key: 'common:dataPush.eventTypeMetrics', fallback: 'Device & extension metrics' },
                        { group: ONLINE_EVENT_TYPES, key: 'common:dataPush.eventTypeOnline', fallback: 'Device online / offline' },
                        { group: TRANSPORT_EVENT_TYPES, key: 'common:dataPush.eventTypeTransport', fallback: 'Device transport connected / disconnected' },
                      ] as const).map(({ group, key, fallback }) => {
                        const checked = isEventGroupEnabled(eventTypes, group)
                        const isLastEnabled = checked && toggleEventGroup(eventTypes, group) === eventTypes
                        return (
                          <label
                            key={key}
                            className={cn(
                              "flex items-center gap-2.5 rounded-md px-2 py-1.5 text-sm transition-colors",
                              isLastEnabled ? "cursor-not-allowed opacity-80" : "cursor-pointer hover:bg-muted-30"
                            )}
                          >
                            <Checkbox
                              checked={checked}
                              disabled={isLastEnabled}
                              onCheckedChange={() => setEventTypes((prev) => toggleEventGroup(prev, group))}
                            />
                            <span>{t(key, fallback)}</span>
                          </label>
                        )
                      })}
                    </div>
                  </div>
                )}
              </div>

              {/* ── Batch / Aggregation ── */}
              <div className="space-y-2">
                <Label className={cn("font-medium", isMobile ? "text-base" : "text-sm")}>
                  {t('common:dataPush.batchConfig', 'Batch Aggregation')}
                </Label>
                <p className={cn(textMini, "text-muted-foreground")}>
                  {t('common:dataPush.batchConfigDesc', 'Aggregate multiple events into a single payload to reduce requests')}
                </p>
                <Select value={batchEnabled ? 'batched' : 'immediate'} onValueChange={(v) => setBatchEnabled(v === 'batched')}>
                  <SelectTrigger className={isMobile ? "h-12 text-base" : "h-10"}>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="immediate">{t('common:dataPush.batchOff', 'Immediate (per event)')}</SelectItem>
                    <SelectItem value="batched">{t('common:dataPush.batchOn', 'Batched (aggregate)')}</SelectItem>
                  </SelectContent>
                </Select>
                {batchEnabled && (
                  <div className="space-y-2 mt-2">
                    <div className="space-y-1.5">
                      <Label className={cn(textMini, "font-medium text-muted-foreground")}>
                        {t('common:dataPush.batchFormat', 'Payload Format')}
                      </Label>
                      <Select value={batchFormat} onValueChange={(v) => setBatchFormat(v as 'flat' | 'nested')}>
                        <SelectTrigger className={isMobile ? "h-12 text-base" : "h-10"}>
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          <SelectItem value="flat">{t('common:dataPush.batchFormatFlat', 'Flat (item list)')}</SelectItem>
                          <SelectItem value="nested">{t('common:dataPush.batchFormatNested', 'Nested (by device/source)')}</SelectItem>
                        </SelectContent>
                      </Select>
                    </div>
                    <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                      <div className="space-y-1.5">
                        <Label className={cn(textMini, "font-medium text-muted-foreground")}>
                          {t('common:dataPush.batchSize', 'Batch Size')}
                        </Label>
                        <Input
                          type="number"
                          value={batchSize}
                          onChange={(e) => setBatchSize(Number(e.target.value))}
                          min={2}
                          max={1000}
                          placeholder="50"
                          className={isMobile ? "h-12 text-base" : "h-10"}
                        />
                      </div>
                      <div className="space-y-1.5">
                        <Label className={cn(textMini, "font-medium text-muted-foreground")}>
                          {t('common:dataPush.batchInterval', 'Max Interval (ms)')}
                        </Label>
                        <Input
                          type="number"
                          value={batchIntervalMs}
                          onChange={(e) => setBatchIntervalMs(Number(e.target.value))}
                          min={100}
                          max={60000}
                          placeholder="2000"
                          className={isMobile ? "h-12 text-base" : "h-10"}
                        />
                      </div>
                    </div>
                    <p className={cn(textMini, "text-muted-foreground")}>
                      {t('common:dataPush.batchFieldsHint', 'Flushes when batch size or max interval is reached, whichever comes first')}
                    </p>
                  </div>
                )}
              </div>

              {/* ── Data Source Selection ── */}
              <div className="space-y-3">
                <div className="flex items-center justify-between">
                  <div className="flex items-center gap-2">
                    <Label className={cn("font-medium", isMobile ? "text-base" : "text-sm")}>
                      {t('common:dataPush.sourcePicker', 'Data Source Selection')}
                    </Label>
                    {selectedSourcesList.length > 0 && (
                      <Badge variant="secondary" className={cn(textNano, "h-5 px-1.5")}>
                        {selectedSourcesList.length}
                      </Badge>
                    )}
                  </div>
                  {selectedSources.size > 0 && (
                    <Button variant="ghost" size="xs" className="text-muted-foreground" onClick={clearAll}>
                      {t('common:dataPush.deselectAllFields')}
                    </Button>
                  )}
                </div>

                {/* Search */}
                <div className="relative">
                  <Search className="absolute left-3 top-1/2 -translate-y-1/2 h-4 w-4 text-muted-foreground" />
                  <Input
                    value={sourceSearch}
                    onChange={(e) => setSourceSearch(e.target.value)}
                    placeholder={t('common:dataPush.sourceSearch')}
                    className={cn("pl-9", isMobile ? "h-12 text-base" : "h-10")}
                  />
                </div>

                {/* Source list */}
                <div className="border rounded-lg overflow-hidden">
                  {sourcesLoading ? (
                    <div className="flex items-center justify-center py-8 text-muted-foreground">
                      <Loader2 className="h-4 w-4 animate-spin mr-2" />
                      {t('common:dataPush.sourceLoading')}
                    </div>
                  ) : groupedSources.size === 0 ? (
                    <div className="flex items-center justify-center py-8 text-muted-foreground">
                      {t('common:dataPush.sourceEmpty')}
                    </div>
                  ) : (
                    Array.from(groupedSources.entries()).map(([sourceType, items]) => {
                      const TypeIcon = SOURCE_TYPE_ICONS[sourceType] || Activity
                      const badgeClass = SOURCE_TYPE_BADGE[sourceType] || 'bg-muted text-muted-foreground'
                      const typeExpanded = expandedGroups.has(sourceType)

                      // Count selected in this type
                      const selectedInType = items.filter(s => selectedSources.has(s.id)).length

                      // Sub-group by source_name
                      const subGroups = new Map<string, UnifiedDataSourceInfo[]>()
                      for (const item of items) {
                        const key = `${item.source_type}:${item.source_name}`
                        const list = subGroups.get(key) || []
                        list.push(item)
                        subGroups.set(key, list)
                      }

                      return (
                        <div key={sourceType} className="border-b last:border-b-0">
                          {/* Type header - collapsible */}
                          <button
                            onClick={() => toggleGroupExpand(sourceType)}
                            className="w-full flex items-center gap-2 px-3 py-2.5 text-left hover:bg-muted-30 transition-colors"
                          >
                            {typeExpanded
                              ? <ChevronDown className="h-4 w-4 text-muted-foreground shrink-0" />
                              : <ChevronRight className="h-4 w-4 text-muted-foreground shrink-0" />
                            }
                            <div className={cn(
                              'w-6 h-6 rounded flex items-center justify-center shrink-0',
                              badgeClass
                            )}>
                              <TypeIcon className="h-3.5 w-3.5" />
                            </div>
                            <span className="text-sm font-semibold">{t(SOURCE_TYPE_KEYS[sourceType] || sourceType)}</span>
                            <span className={cn(textMini, 'text-muted-foreground')}>
                              {selectedInType > 0
                                ? t('common:dataPush.sourceSelected', { count: `${selectedInType}/${items.length}` })
                                : `(${items.length})`
                              }
                            </span>
                          </button>

                          {/* Expanded content */}
                          {typeExpanded && (
                            <div className="pl-6">
                              {Array.from(subGroups.entries()).map(([sourceKey, sourceItems]) => {
                                const subExpanded = expandedGroups.has(sourceKey)
                                const allSelected = sourceItems.every(s => selectedSources.has(s.id))
                                const someSelected = sourceItems.some(s => selectedSources.has(s.id))
                                const displayName = sourceItems[0]?.source_display_name || sourceKey

                                return (
                                  <div key={sourceKey} className="border-t first:border-t-0 border-l">
                                    {/* Source row: checkbox + expand/collapse */}
                                    <div className="flex items-center">
                                      <button
                                        onClick={(e) => { e.stopPropagation(); toggleGroup(sourceKey) }}
                                        className={cn(
                                          'flex items-center gap-2 px-3 py-2 text-left hover:bg-muted-30 transition-colors flex-1 min-w-0',
                                          someSelected && !allSelected && 'bg-primary-light'
                                        )}
                                      >
                                        <Checkbox checked={allSelected} />
                                        <span className="text-body font-medium truncate">{displayName}</span>
                                        {someSelected && (
                                          <Badge variant="secondary" className={cn(textNano, "h-4 px-1 shrink-0")}>
                                            {sourceItems.filter(s => selectedSources.has(s.id)).length}
                                          </Badge>
                                        )}
                                      </button>
                                      <button
                                        onClick={() => toggleGroupExpand(sourceKey)}
                                        className="inline-flex items-center justify-center h-8 w-8 rounded-md text-muted-foreground hover:text-foreground hover:bg-muted transition-colors shrink-0"
                                        aria-label={subExpanded ? 'Collapse' : 'Expand'}
                                      >
                                        {subExpanded
                                          ? <ChevronDown className="h-4 w-4 text-muted-foreground" />
                                          : <ChevronRight className="h-4 w-4 text-muted-foreground" />
                                        }
                                      </button>
                                    </div>

                                    {/* Fields (expanded) */}
                                    {subExpanded && (
                                      <div className="pl-7 pr-3 pb-1">
                                        {sourceItems.map(src => (
                                          <button
                                            key={src.id}
                                            onClick={() => toggleSource(src.id)}
                                            className={cn(
                                              'w-full flex items-center gap-2 px-2 py-1.5 rounded-md text-left hover:bg-muted-30 transition-colors',
                                              selectedSources.has(src.id) && 'bg-primary-light'
                                            )}
                                          >
                                            <Checkbox checked={selectedSources.has(src.id)} />
                                            <span className="text-xs truncate">{src.field_display_name}</span>
                                            {src.data_type && (
                                              <span className={cn(
                                                'ml-auto px-1.5 py-0.5 rounded text-nano font-mono shrink-0',
                                                badgeClass
                                              )}>
                                                {src.data_type}
                                              </span>
                                            )}
                                            {src.unit && (
                                              <span className={cn(textNano, 'text-muted-foreground shrink-0')}>
                                                {src.unit}
                                              </span>
                                            )}
                                          </button>
                                        ))}
                                      </div>
                                    )}
                                  </div>
                                )
                              })}
                            </div>
                          )}
                        </div>
                      )
                    })
                  )}
                </div>

                <p className={cn(textMini, "text-muted-foreground")}>
                  {t('common:dataPush.sourcePickerDesc')}
                </p>

                {/* Selected badges */}
                {selectedSourcesList.length > 0 && (
                  <div className="flex flex-wrap gap-1.5">
                    {selectedSourcesList.map(src => {
                      const SrcIcon = SOURCE_TYPE_ICONS[src.source_type] || Activity
                      return (
                        <span
                          key={src.id}
                          className="inline-flex items-center gap-1 px-2 py-1 rounded-md bg-muted text-xs font-medium"
                        >
                          <SrcIcon className="h-3 w-3" />
                          <span className="max-w-[120px] truncate">{src.source_display_name}</span>
                          <span className="text-muted-foreground">:</span>
                          <span className="max-w-[80px] truncate">{src.field_display_name}</span>
                          <button
                            onClick={() => toggleSource(src.id)}
                            className="ml-0.5 inline-flex items-center justify-center h-5 w-5 rounded-md text-muted-foreground hover:text-foreground hover:bg-muted transition-colors"
                            aria-label={t('common:dataPush.removeSource')}
                          >
                            <X className="h-3 w-3" aria-hidden="true" />
                          </button>
                        </span>
                      )
                    })}
                  </div>
                )}

                {/* Advanced: manual pattern input */}
                <div>
                  <button
                    onClick={() => setShowAdvanced(!showAdvanced)}
                    className="flex items-center gap-1 text-sm text-muted-foreground hover:text-foreground transition-colors"
                  >
                    <ChevronRight className={cn('h-4 w-4 transition-transform', showAdvanced && 'rotate-90')} />
                    {t('common:dataPush.sourceAdvanced')}
                  </button>
                  {showAdvanced && (
                    <div className="mt-2">
                      <Input
                        value={manualPatterns}
                        onChange={(e) => setManualPatterns(e.target.value)}
                        placeholder="device:sensor1:, extension:weather:"
                        className={isMobile ? "h-12 text-base" : "h-10"}
                      />
                      <p className={cn(textMini, "text-muted-foreground mt-1")}>
                        {t('common:dataPush.sourcePatternsHint')}
                      </p>
                    </div>
                  )}
                </div>
              </div>

            </div>
          </div>
        </FullScreenDialogMain>
      </FullScreenDialogContent>

      {/* Footer */}
      <FullScreenDialogFooter className="flex-col items-stretch">
        <div className="flex gap-2 justify-end">
          <Button
            variant="outline"
            size={isMobile ? "default" : "sm"}
            onClick={() => setPushTargetDialogOpen(false)}
            disabled={isSubmitting}
            className={isMobile ? "min-w-[100px] h-12" : ""}
          >
            {t('common:cancel', 'Cancel')}
          </Button>
          <Button
            size={isMobile ? "default" : "sm"}
            onClick={handleSave}
            disabled={!isValid || isSubmitting}
            className={isMobile ? "min-w-[100px] h-12" : ""}
          >
            {isSubmitting ? <Loader2 className="h-4 w-4 mr-2 animate-spin" /> : null}
            {isEditing ? t('common:save', 'Save') : t('common:create', 'Create')}
          </Button>
        </div>
      </FullScreenDialogFooter>
    </FullScreenDialog>
  )
}
