import { useState, useEffect, useCallback, useMemo } from 'react'
import { useStore } from '@/store'
import { useTranslation } from 'react-i18next'
import { api } from '@/lib/api'
import { useFormSubmit } from '@/hooks/useErrorHandler'
import type {
  PushTargetType,
  UnifiedDataSourceInfo,
  ExternalBroker,
} from '@/types'
import {
  DEFAULT_EVENT_TYPES,
  ONLINE_EVENT_TYPES,
  TRANSPORT_EVENT_TYPES,
  ensureEventTypes,
  withDeviceConnectivitySources,
  isMaskedSecret,
  initialPushTargetValues,
  buildPushTargetPayload,
} from './pushTargetHelpers'

export function usePushTargetForm() {
  const { t } = useTranslation()
  const {
    pushTargetDialogOpen,
    editingPushTarget,
    createPushTarget,
    updatePushTarget,
    setPushTargetDialogOpen,
  } = useStore()

  const isEditing = !!editingPushTarget

  const [name, setName] = useState('')
  const [nameError, setNameError] = useState<string | null>(null)
  const [targetType, setTargetType] = useState<PushTargetType>('webhook')
  const [webhookUrl, setWebhookUrl] = useState('')
  const [webhookUrlError, setWebhookUrlError] = useState<string | null>(null)
  const [mqttBrokerError, setMqttBrokerError] = useState<string | null>(null)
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
  const [webhookAuthType, setWebhookAuthType] = useState<'none' | 'token' | 'basic'>('none')
  const [webhookAuthToken, setWebhookAuthToken] = useState('')
  const [webhookAuthUser, setWebhookAuthUser] = useState('')
  const [webhookAuthPass, setWebhookAuthPass] = useState('')
  const [scheduleType, setScheduleType] = useState<'event_driven' | 'interval'>('event_driven')
  const [eventTypes, setEventTypes] = useState<string[]>([...DEFAULT_EVENT_TYPES])
  const [intervalSecs, setIntervalSecs] = useState(60)
  const [sources, setSources] = useState<UnifiedDataSourceInfo[]>([])
  const [sourcesLoading, setSourcesLoading] = useState(false)
  const [sourcesLoaded, setSourcesLoaded] = useState(false)
  const [selectedSources, setSelectedSources] = useState<Set<string>>(new Set())
  const [sourceSearch, setSourceSearch] = useState('')
  const [showAdvanced, setShowAdvanced] = useState(false)
  const [manualPatterns, setManualPatterns] = useState('')
  const [expandedGroups, setExpandedGroups] = useState<Set<string>>(new Set())
  const [batchEnabled, setBatchEnabled] = useState(false)
  const [batchSize, setBatchSize] = useState(50)
  const [batchIntervalMs, setBatchIntervalMs] = useState(2000)
  const [batchFormat, setBatchFormat] = useState<'flat' | 'nested'>('flat')
  const [pendingPatterns, setPendingPatterns] = useState<string[] | null>(null)

  const toggleGroupExpand = useCallback((key: string) => {
    setExpandedGroups((prev) => {
      const next = new Set(prev)
      if (next.has(key)) next.delete(key)
      else next.add(key)
      return next
    })
  }, [])

  const { isSubmitting, handleSubmit: wrapSubmit } = useFormSubmit({
    onSuccess: () => setPushTargetDialogOpen(false),
    errorOperation: isEditing ? 'Update push target' : 'Create push target',
  })

  useEffect(() => {
    if (!pushTargetDialogOpen) return
    const v = initialPushTargetValues(editingPushTarget)
    setNameError(null)
    setWebhookUrlError(null)
    setMqttBrokerError(null)
    setMqttTopicError(null)
    setSelectedBrokerId('')
    setSelectedSources(new Set())
    setSourceSearch('')
    setShowAdvanced(false)
    setManualPatterns('')
    setName(v.name)
    setTargetType(v.targetType)
    setWebhookUrl(v.webhookUrl)
    setWebhookAuthType(v.webhookAuthType)
    setWebhookAuthToken(v.webhookAuthToken)
    setWebhookAuthUser(v.webhookAuthUser)
    setWebhookAuthPass(v.webhookAuthPass)
    setMqttMode(v.mqttMode)
    setMqttBroker(v.mqttBroker)
    setMqttTopic(v.mqttTopic)
    setMqttPort(v.mqttPort)
    setMqttUsername(v.mqttUsername)
    setMqttPassword(v.mqttPassword)
    setMqttQos(v.mqttQos)
    setScheduleType(v.scheduleType)
    setEventTypes(v.eventTypes)
    setIntervalSecs(v.intervalSecs)
    setBatchEnabled(v.batchEnabled)
    setBatchSize(v.batchSize)
    setBatchIntervalMs(v.batchIntervalMs)
    setBatchFormat(v.batchFormat)
    setPendingPatterns(v.pendingPatterns)
  }, [pushTargetDialogOpen, editingPushTarget])

  useEffect(() => {
    if (!pushTargetDialogOpen) return
    let cancelled = false
    setSourcesLoading(true)
    setSourcesLoaded(false)
    api
      .listUnifiedDataSources({ limit: 500, skip_telemetry: 'true' })
      .then((res) => {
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
    api
      .getBrokers()
      .then((res) => {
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
        transport: t(
          'common:dataPush.fieldTransportConnected',
          'Transport connected (__transport_connected)',
        ),
      }),
    [sources, t],
  )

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

  const toggleSource = useCallback(
    (id: string) => {
      const adding = !selectedSources.has(id)
      setSelectedSources((prev) => {
        const next = new Set(prev)
        if (next.has(id)) next.delete(id)
        else next.add(id)
        return next
      })
      if (adding) {
        if (id.endsWith(':__online')) {
          setEventTypes((evPrev) => ensureEventTypes(evPrev, ONLINE_EVENT_TYPES))
        } else if (id.endsWith(':__transport_connected')) {
          setEventTypes((evPrev) => ensureEventTypes(evPrev, TRANSPORT_EVENT_TYPES))
        }
      }
    },
    [selectedSources],
  )

  const toggleGroup = useCallback(
    (sourceKey: string) => {
      const groupIds = (sourceGroupsByName.get(sourceKey) || []).map((s) => s.id)
      setSelectedSources((prev) => {
        const next = new Set(prev)
        const allSelected = groupIds.every((id) => next.has(id))
        if (allSelected) {
          for (const id of groupIds) next.delete(id)
        } else {
          for (const id of groupIds) next.add(id)
        }
        return next
      })
    },
    [sourceGroupsByName],
  )

  const clearAll = useCallback(() => setSelectedSources(new Set()), [])

  const selectedSourcesList = useMemo(
    () => displaySources.filter((s) => selectedSources.has(s.id)),
    [displaySources, selectedSources],
  )

  const resolvedMqttBroker = useMemo(
    () =>
      mqttMode === 'select' && selectedBrokerId
        ? brokers.find((b) => b.id === selectedBrokerId) ?? null
        : null,
    [mqttMode, selectedBrokerId, brokers],
  )

  const isValid = Boolean(
    name.trim() &&
      (targetType === 'webhook'
        ? webhookUrl.trim()
        : (resolvedMqttBroker || mqttBroker.trim()) && mqttTopic.trim()),
  )

  const handleSelectBroker = (id: string) => {
    setSelectedBrokerId(id)
    setMqttBrokerError(null)
    const b = brokers.find((br) => br.id === id)
    if (b) {
      setMqttBroker(b.broker)
      setMqttPort(b.port)
      setMqttUsername(b.username || '')
      setMqttPassword(isMaskedSecret(b.password) ? '' : b.password || '')
    }
  }

  const handleSave = useCallback(async () => {
    if (!name.trim()) {
      setNameError(t('common:dataPush.nameRequired', 'Name is required'))
      return
    }
    if (targetType === 'webhook' && !webhookUrl.trim()) {
      setWebhookUrlError(t('common:dataPush.urlRequired', 'URL is required'))
      return
    }
    if (targetType === 'mqtt' && !resolvedMqttBroker && !mqttBroker.trim()) {
      setMqttBrokerError(t('common:dataPush.mqttBrokerRequired', 'Broker is required'))
      return
    }
    setMqttBrokerError(null)
    if (targetType === 'mqtt' && !mqttTopic.trim()) {
      setMqttTopicError(t('common:dataPush.topicRequired', 'Topic is required'))
      return
    }
    setMqttTopicError(null)

    const payload = buildPushTargetPayload({
      isEditing,
      editingPushTarget,
      name,
      targetType,
      webhookUrl,
      webhookAuthType,
      webhookAuthToken,
      webhookAuthUser,
      webhookAuthPass,
      mqttBroker,
      mqttTopic,
      mqttPort,
      mqttUsername,
      mqttPassword,
      mqttQos,
      resolvedMqttBroker,
      scheduleType,
      eventTypes,
      intervalSecs,
      showAdvanced,
      manualPatterns,
      selectedSources,
      displaySources,
      batchEnabled,
      batchSize,
      batchIntervalMs,
      batchFormat,
    })

    await wrapSubmit(async () => {
      if (isEditing && editingPushTarget) {
        const ok = await updatePushTarget(editingPushTarget.id, payload)
        if (!ok) throw new Error(useStore.getState().pushTargetError || 'Update failed')
      } else {
        const ok = await createPushTarget(payload)
        if (!ok) throw new Error(useStore.getState().pushTargetError || 'Create failed')
      }
    })()
  }, [
    wrapSubmit,
    isEditing,
    editingPushTarget,
    name,
    targetType,
    webhookUrl,
    webhookAuthType,
    webhookAuthToken,
    webhookAuthUser,
    webhookAuthPass,
    mqttBroker,
    mqttTopic,
    mqttPort,
    mqttUsername,
    mqttPassword,
    mqttQos,
    resolvedMqttBroker,
    scheduleType,
    eventTypes,
    intervalSecs,
    showAdvanced,
    manualPatterns,
    selectedSources,
    displaySources,
    batchEnabled,
    batchSize,
    batchIntervalMs,
    batchFormat,
    createPushTarget,
    updatePushTarget,
    t,
  ])

  return {
    pushTargetDialogOpen,
    setPushTargetDialogOpen,
    isEditing,
    isSubmitting,
    isValid,
    name,
    setName,
    nameError,
    clearNameError: () => setNameError(null),
    targetType,
    setTargetType,
    webhookUrl,
    setWebhookUrl,
    webhookUrlError,
    clearWebhookUrlError: () => setWebhookUrlError(null),
    webhookAuthType,
    setWebhookAuthType,
    webhookAuthToken,
    setWebhookAuthToken,
    webhookAuthUser,
    setWebhookAuthUser,
    webhookAuthPass,
    setWebhookAuthPass,
    mqttMode,
    setMqttMode,
    brokers,
    selectedBrokerId,
    handleSelectBroker,
    mqttBroker,
    setMqttBroker,
    mqttBrokerError,
    clearMqttBrokerError: () => setMqttBrokerError(null),
    mqttPort,
    setMqttPort,
    mqttUsername,
    setMqttUsername,
    mqttPassword,
    setMqttPassword,
    mqttTopic,
    setMqttTopic,
    mqttTopicError,
    clearMqttTopicError: () => setMqttTopicError(null),
    mqttQos,
    setMqttQos,
    scheduleType,
    setScheduleType,
    intervalSecs,
    setIntervalSecs,
    eventTypes,
    setEventTypes,
    batchEnabled,
    setBatchEnabled,
    batchFormat,
    setBatchFormat,
    batchSize,
    setBatchSize,
    batchIntervalMs,
    setBatchIntervalMs,
    sourcesLoading,
    groupedSources,
    selectedSources,
    selectedSourcesList,
    sourceSearch,
    setSourceSearch,
    expandedGroups,
    toggleGroupExpand,
    toggleGroup,
    toggleSource,
    clearAll,
    showAdvanced,
    setShowAdvanced,
    manualPatterns,
    setManualPatterns,
    handleSave,
  }
}
