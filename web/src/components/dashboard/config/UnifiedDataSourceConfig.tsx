/**
 * Unified DataSource Configuration
 *
 * Simplified data source selector with direct list-based selection.
 * For device-metric and device-command categories, shows device list on left.
 */

import { useState, useMemo, useEffect, useRef } from 'react'
import { useTranslation } from 'react-i18next'
import { Search, Check, Server, Zap, Info, X, ChevronRight, Loader2, Database, MapPin, Activity, Puzzle, Workflow, Sparkles } from 'lucide-react'
import { Input } from '@/components/ui/input'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/utils'
import { textNano } from '@/design-system/tokens/typography'
import { useStore } from '@/store'
import type { DataSource, DataSourceOrList, DataSourceMode } from '@/types/dashboard'
import { normalizeDataSource, getUnifiedId, getUnifiedField } from '@/types/dashboard'
import type { MetricDefinition, CommandDefinition } from '@/types'
import { useDataAvailability } from '@/hooks/useDataAvailability'
import { useIsMobile, useSafeAreaInsets } from '@/hooks/useMobile'
import { api } from '@/lib/api'
import type { ExtensionCommandDescriptor, ExtensionDataSourceInfo, UnifiedDataSourceInfo } from '@/types'
import { findDevice } from '@/lib/deviceUtils'
import { type CategoryType, getDeviceInfoProperties, getSystemMetrics, getCategories, normalizeAllowedTypes } from './categories'
import { MobileItemSelector } from './mobile'
import { ItemBadge, DataIndicator } from './shared'

// ============================================================================
// Types
// ============================================================================

export interface UnifiedDataSourceConfigProps {
  value?: DataSourceOrList
  onChange: (dataSource: DataSourceOrList | undefined) => void
  allowedTypes?: Array<'device-metric' | 'device-command' | 'device-info' | 'device' | 'metric' | 'command' | 'system' | 'extension' | 'extension-command' | 'transform' | 'ai'>
  multiple?: boolean
  maxSources?: number
  className?: string
  disabled?: boolean
  /** Suggested mode for the data source (e.g. 'latest' for LED, 'timeseries' for charts) */
  suggestedMode?: DataSourceMode
}

// ============================================================================
// Constants & Factory Functions
// ============================================================================

const DEFAULT_TIME_RANGE = 1
const DEFAULT_LIMIT = 50
const DEFAULT_AGGREGATE = 'raw' as const
const DEFAULT_REFRESH = 10

function createDeviceLocationDS(deviceId: string): DataSource {
  return { type: 'device', sourceId: deviceId, source: 'device', id: deviceId, field: 'location', mode: 'info' }
}

function createMetricDS(deviceId: string, field: string, suggestedMode?: DataSourceMode): DataSource {
  const mode = suggestedMode ?? 'timeseries'
  return {
    type: 'telemetry', sourceId: deviceId, metricId: field,
    timeRange: DEFAULT_TIME_RANGE, limit: DEFAULT_LIMIT, aggregate: DEFAULT_AGGREGATE,
    params: { includeRawPoints: true }, transform: 'raw',
    source: 'device', id: deviceId, field, mode,
  }
}

function createCommandDS(deviceId: string, command: string): DataSource {
  return { type: 'command', sourceId: deviceId, command, source: 'device', id: deviceId, field: command, mode: 'command' }
}

function createDeviceInfoDS(deviceId: string, property: string): DataSource {
  return { type: 'device-info', sourceId: deviceId, infoProperty: property as DataSource['infoProperty'], source: 'device', id: deviceId, field: property, mode: 'info' }
}

function createSystemDS(metric: string, scope: 'host' | 'neomind' = 'host', suggestedMode?: DataSourceMode): DataSource {
  const mode: DataSourceMode = suggestedMode === 'timeseries' ? 'timeseries' : 'latest'
  return {
    type: 'system',
    systemMetric: metric as DataSource['systemMetric'],
    refresh: DEFAULT_REFRESH,
    source: 'system',
    id: scope,
    sourceId: scope,
    field: metric,
    property: metric,
    metricId: metric,
    mode,
    ...(mode === 'timeseries'
      ? { timeRange: DEFAULT_TIME_RANGE, limit: DEFAULT_LIMIT, aggregate: DEFAULT_AGGREGATE, params: { includeRawPoints: true }, transform: 'raw' }
      : {}),
  }
}

function createExtensionMetricDS(extId: string, metricName: string, suggestedMode?: DataSourceMode): DataSource {
  const extMetric = metricName.includes(':') ? metricName : `produce:${metricName}`
  return {
    type: 'extension', extensionId: extId, extensionMetric: extMetric,
    refresh: DEFAULT_REFRESH, timeRange: DEFAULT_TIME_RANGE, limit: DEFAULT_LIMIT, aggregate: DEFAULT_AGGREGATE,
    params: { includeRawPoints: true }, transform: 'raw',
    source: 'extension', id: extId, field: extMetric, mode: suggestedMode ?? 'timeseries',
  }
}

function createExtensionCommandDS(extId: string, command: string): DataSource {
  return {
    type: 'extension-command', extensionId: extId, command, extensionCommand: command,
    source: 'extension', id: extId, field: command, mode: 'command',
  }
}

function createTransformDS(transformId: string, field: string, suggestedMode?: DataSourceMode): DataSource {
  const mode: DataSourceMode = suggestedMode === 'latest' ? 'latest' : 'timeseries'
  return {
    type: 'transform', sourceId: `transform:${transformId}`, metricId: field, transformId,
    ...(mode === 'timeseries'
      ? { timeRange: DEFAULT_TIME_RANGE, limit: DEFAULT_LIMIT, aggregate: DEFAULT_AGGREGATE, params: { includeRawPoints: true }, transform: 'raw' as const }
      : {}),
    source: 'transform', id: transformId, field, property: field, mode,
  }
}

function createAiDS(agentId: string, field: string, suggestedMode?: DataSourceMode): DataSource {
  // Structured (L0) agent field, published under the `ai:{agentId}` telemetry namespace.
  const mode: DataSourceMode = suggestedMode === 'latest' ? 'latest' : 'timeseries'
  return {
    type: 'transform', sourceId: `ai:${agentId}`, metricId: field,
    ...(mode === 'timeseries'
      ? { timeRange: DEFAULT_TIME_RANGE, limit: DEFAULT_LIMIT, aggregate: DEFAULT_AGGREGATE, params: { includeRawPoints: true }, transform: 'raw' as const }
      : {}),
    source: 'ai', id: agentId, field, property: field, mode,
  }
}

/** Derive unified source from type for legacy DataSources that lack the `source` field */
function deriveSource(ds: DataSource): string {
  if (ds.source) return ds.source
  switch (ds.type) {
    case 'telemetry': case 'metric': case 'command': case 'device-info': case 'device':
      return 'device'
    case 'system':
      return 'system'
    case 'extension': case 'extension-command':
      return 'extension'
    case 'transform':
      return 'transform'
    default:
      return ''
  }
}

/** Internal identity key for checking if a DataSource is selected. NOT a state format. */
function dsIdentityKey(ds: DataSource): string {
  // Use helper functions with fallback chains for robustness with legacy DataSources
  // that may only have legacy fields (sourceId/metricId) without unified fields (id/field)
  return `${deriveSource(ds)}:${getUnifiedId(ds) ?? ''}:${getUnifiedField(ds) ?? ''}`
}

/** Make identity key from raw components */
function makeKey(source: string, id: string, field: string): string {
  return `${source}:${id}:${field}`
}

function optionCardClass(selected: boolean) {
  return cn(
    'w-full flex items-center gap-2.5 px-3 py-2.5 rounded-lg border text-left transition-all duration-fast',
    selected
      ? 'bg-primary-light border-primary shadow-xs'
      : 'bg-card border-border hover:border-border-hover hover:bg-muted-20',
  )
}

function SelectionCheck({ selected }: { selected: boolean }) {
  return (
    <div
      className={cn(
        'shrink-0 w-4 h-4 rounded flex items-center justify-center transition-colors',
        selected
          ? 'bg-primary text-primary-foreground'
          : 'border border-input bg-background text-transparent',
      )}
    >
      <Check className="h-3 w-3" />
    </div>
  )
}

// ============================================================================
// Main Component
// ============================================================================

export function UnifiedDataSourceConfig({
  value,
  onChange,
  allowedTypes,
  multiple = false,
  maxSources = 10,
  className,
  suggestedMode,
}: UnifiedDataSourceConfigProps) {
  const { t } = useTranslation(['dashboardComponents', 'extensions'])
  const storeDevices = useStore((s) => s.devices)
  const storeDeviceTypes = useStore((s) => s.deviceTypes)
  const storeExtensions = useStore((s) => s.extensions)
  const storeExtensionDataSources = useStore((s) => s.extensionDataSources)
  const devices = useMemo(() => storeDevices ?? [], [storeDevices])
  const deviceTypes = useMemo(() => storeDeviceTypes ?? [], [storeDeviceTypes])
  const extensions = useMemo(() => storeExtensions ?? [], [storeExtensions])
  const extensionDataSources = useMemo(() => storeExtensionDataSources ?? [], [storeExtensionDataSources])
  const extensionsLoading = useStore((s) => s.extensionsLoading)
  const isMobile = useIsMobile()
  const insets = useSafeAreaInsets()

  const [searchQuery, setSearchQuery] = useState('')
  const [selectedCategory, setSelectedCategory] = useState<CategoryType>('device-metric')
  const [selectedDeviceId, setSelectedDeviceId] = useState<string | null>(null)
  const [selectedExtensionId, setSelectedExtensionId] = useState<string | null>(null)

  // Mobile: full-screen selector state
  const [showMobileSelector, setShowMobileSelector] = useState(false)

  // Unified data sources state (for transform tab — not available in store)
  const [unifiedDataSources, setUnifiedDataSources] = useState<UnifiedDataSourceInfo[]>([])
  const [unifiedSourcesLoading, setUnifiedSourcesLoading] = useState(false)
  const hasFetchedUnifiedSources = useRef(false)
  const hasFetchedExtensionSources = useRef(false)

  // Stable ref to store actions to avoid useEffect dependency issues
  const storeActions = useStore((s) => ({
    fetchDevices: s.fetchDevices,
    fetchDeviceTypes: s.fetchDeviceTypes,
    fetchExtensions: s.fetchExtensions,
    extensions: s.extensions,
    extensionDataSources: s.extensionDataSources,
    setExtensionDataSources: s.setExtensionDataSources,
  }))
  const storeRef = useRef(storeActions)
  storeRef.current = storeActions

  // Ensure devices and deviceTypes are loaded when config opens
  // (dashboard page may delay loading, causing empty metrics on first render)
  useEffect(() => {
    if (devices.length === 0) storeRef.current.fetchDevices()
    if (deviceTypes.length === 0) storeRef.current.fetchDeviceTypes()
  }, []) // eslint-disable-line react-hooks/exhaustive-deps

  // Data availability checking - now includes summaries with virtual metrics
  const { availability, summaries, loading: checkingData, checkDevice } = useDataAvailability()

  // Initialize selected items from current data source
  const [selectedDataSources, setSelectedDataSources] = useState<DataSource[]>(() =>
    value ? normalizeDataSource(value) : []
  )

  // Derive lookup Set from state for O(1) selection checks
  const selectedKeys = useMemo(
    () => new Set(selectedDataSources.map(dsIdentityKey)),
    [selectedDataSources]
  )

  // Track previous value to detect actual selection changes
  const prevCoreFieldsRef = useRef<string>()
  const prevValueRef = useRef<DataSourceOrList>()

  // Track if we've already restored extension selection from value
  const hasRestoredExtensionSelection = useRef(false)

  // Extract core identifying fields for comparison (ignores transform settings)
  const getCoreFields = (ds: DataSourceOrList | undefined): string => {
    if (!ds) return ''
    const sources = normalizeDataSource(ds)
    return sources.map(dsIdentityKey).sort().join('|')
  }

  // Calculate current core fields
  const currentCoreFields = getCoreFields(value)

  useEffect(() => {
    // Initialize on first render
    if (prevValueRef.current === undefined) {
      prevValueRef.current = value
      prevCoreFieldsRef.current = currentCoreFields
      return
    }

    // Only update if core fields actually changed (selection changed)
    // Transform settings like timeRange, aggregate, etc. should NOT trigger reset
    if (prevCoreFieldsRef.current !== currentCoreFields) {
      prevValueRef.current = value
      prevCoreFieldsRef.current = currentCoreFields
      setSelectedDataSources(value ? normalizeDataSource(value) : [])
    }
    // If only transform settings changed, update the value ref but don't reset selection
    else if (prevCoreFieldsRef.current === currentCoreFields && value !== prevValueRef.current) {
      prevValueRef.current = value
    }
  }, [value, currentCoreFields])

  // Helper for checking selection in render code
  const isSelected = (source: string, id: string, field: string) => selectedKeys.has(makeKey(source, id, field))

  // Available categories based on allowedTypes
  const availableCategories = useMemo(
    () => getCategories(t).filter(c => (normalizeAllowedTypes(allowedTypes) as CategoryType[]).includes(c.id)),
    [allowedTypes, t]
  )

  // Set initial category to first available (useEffect instead of useMemo to avoid setState during render)
  useEffect(() => {
    if (availableCategories.length > 0 && !availableCategories.find(c => c.id === selectedCategory)) {
      setSelectedCategory(availableCategories[0]!.id)
      setSelectedDeviceId(null)
    }
  }, [availableCategories, selectedCategory])

  // Build device metrics map
  const deviceMetricsMap = useMemo(() => {
    const map = new Map<string, MetricDefinition[]>()
    for (const device of devices) {
      const deviceType = deviceTypes.find(dt => dt.device_type === device.device_type)

      if (deviceType?.metrics && deviceType.metrics.length > 0) {
        map.set(device.id, deviceType.metrics)
      } else {
        // Fallback: use current_values
        if (device.current_values && typeof device.current_values === 'object') {
          const dynamicMetrics: MetricDefinition[] = Object.keys(device.current_values).map(key => ({
            name: key,
            display_name: key,
            data_type: 'float' as const,
            unit: '',
          }))
          map.set(device.id, dynamicMetrics)
        } else {
          map.set(device.id, [{ name: 'value', display_name: t('chart.value'), data_type: 'float' as const, unit: '' }])
        }
      }
    }
    return map
  }, [devices, deviceTypes, t])

  // Fetch extension + unified data sources when needed
  useEffect(() => {
    const needsExt = availableCategories.some(c => c.id === 'extension' || c.id === 'extension-command')
    // AI fields ride in the same unified listing as transforms — a widget
    // may allow 'ai' without 'transform', and the fetch must still happen.
    const needsUnified = availableCategories.some(c => c.id === 'transform' || c.id === 'ai')
    if (!needsExt) {
      hasFetchedExtensionSources.current = false
    }
    if (!needsExt && !needsUnified) {
      hasFetchedUnifiedSources.current = false
      return
    }

    // Skip if all needed data already loaded
    const extListAlreadyLoaded = !needsExt || storeRef.current.extensions.length > 0
    const extSourcesAlreadyLoaded =
      !needsExt || storeRef.current.extensionDataSources.length > 0 || hasFetchedExtensionSources.current
    const unifiedAlreadyLoaded = !needsUnified || hasFetchedUnifiedSources.current
    if (extListAlreadyLoaded && extSourcesAlreadyLoaded && unifiedAlreadyLoaded) return

    let cancelled = false
    const fetchData = async () => {
      setUnifiedSourcesLoading(true)

      try {
        const promises: Promise<unknown>[] = []

        // Fetch extensions list via store (separate endpoint)
        if (needsExt && !extListAlreadyLoaded) {
          promises.push(storeRef.current.fetchExtensions())
        }

        // Fetch extension data sources (store does not auto-fetch them unless visited elsewhere)
        if (needsExt && !extSourcesAlreadyLoaded) {
          promises.push(
            api.listUnifiedDataSources({ limit: 500, skip_telemetry: 'true', source_type: 'extension' }).then((result) => {
              if (cancelled) return
              const mapped: ExtensionDataSourceInfo[] = (result?.data ?? [])
                .filter((ds) => ds.source_type === 'extension')
                .map((ds) => ({
                  id: ds.id,
                  extension_id: ds.source_name,
                  command: '',
                  field: ds.field,
                  display_name: ds.field_display_name || ds.field,
                  data_type: (ds.data_type as ExtensionDataSourceInfo['data_type']) || 'float',
                  unit: ds.unit,
                  description: ds.description || ds.field_display_name,
                  aggregatable: true,
                  default_agg_func: 'last' as const,
                }))
              hasFetchedExtensionSources.current = true
              storeRef.current.setExtensionDataSources(mapped)
            })
          )
        }

        // Unified API call for transform/ai source types. Both are served by
        // the same endpoint, but requested WITH source_type filters so the
        // backend skips the heavy device/extension collectors — without the
        // filter those run on every picker open and the tab spins for ages.
        if (!unifiedAlreadyLoaded) {
          const merge = (result: { data?: UnifiedDataSourceInfo[] }) => {
            if (cancelled) return
            const sources = result?.data ?? []
            setUnifiedDataSources(prev => {
              const seen = new Set(prev.map(s => s.id))
              return [...prev, ...sources.filter(s => !seen.has(s.id))]
            })
            hasFetchedUnifiedSources.current = true
          }
          promises.push(
            api.listUnifiedDataSources({ limit: 500, skip_telemetry: 'true', source_type: 'transform' }).then(merge),
            api.listUnifiedDataSources({ limit: 500, skip_telemetry: 'true', source_type: 'ai' }).then(merge),
          )
        }

        await Promise.all(promises)
      } finally {
        if (!cancelled) setUnifiedSourcesLoading(false)
      }
    }
    fetchData()
    return () => { cancelled = true }
  }, [availableCategories])

  // Computed lists for transform / structured-agent (ai) sources
  const transformSources = useMemo(
    () => unifiedDataSources.filter(s => s.source_type === 'transform'),
    [unifiedDataSources]
  )
  const aiSources = useMemo(
    () => unifiedDataSources.filter(s => s.source_type === 'ai'),
    [unifiedDataSources]
  )

  // Restore extension selection from saved value (only runs once after extensions are loaded)
  useEffect(() => {
    // Skip if already restored or no extensions loaded yet
    if (hasRestoredExtensionSelection.current || extensions.length === 0) return

    if (!value) {
      hasRestoredExtensionSelection.current = true
      return
    }

    const dataSources = normalizeDataSource(value)

    // Find first extension or extension-command data source
    const extensionSource = dataSources.find(ds =>
      ds.type === 'extension' || ds.type === 'extension-command'
    )

    if (extensionSource?.extensionId) {
      // Check if this extension exists in the loaded extensions
      const extensionExists = extensions.some(e => e.id === extensionSource.extensionId)

      if (extensionExists) {
        // Restore the selected extension
        setSelectedExtensionId(extensionSource.extensionId)

        // Also set the correct category based on the data source type
        if (extensionSource.type === 'extension-command') {
          setSelectedCategory('extension-command')
        } else if (extensionSource.type === 'extension') {
          setSelectedCategory('extension')
        }
      }
    }

    // Mark as restored regardless of whether we found an extension
    hasRestoredExtensionSelection.current = true
  }, [value, extensions])

  // Build extension metrics map by merging extension metadata metrics and fetched data sources
  const extensionMetricsMap = useMemo(() => {
    const byExt = new Map<
      string,
      Map<string, { name: string; display_name: string; data_type: string; unit?: string }>
    >()

    const upsert = (
      extId: string,
      entry: { name: string; display_name: string; data_type: string; unit?: string }
    ) => {
      let extMap = byExt.get(extId)
      if (!extMap) {
        extMap = new Map()
        byExt.set(extId, extMap)
      }
      const existing = extMap.get(entry.name)
      if (!existing) {
        extMap.set(entry.name, entry)
      } else {
        extMap.set(entry.name, {
          name: entry.name,
          display_name: existing.display_name && existing.display_name !== entry.name ? existing.display_name : entry.display_name,
          data_type: existing.data_type || entry.data_type,
          unit: existing.unit || entry.unit,
        })
      }
    }

    for (const ext of extensions) {
      for (const m of ext.metrics ?? []) {
        upsert(ext.id, {
          name: m.name,
          display_name: m.display_name || m.name,
          data_type: m.data_type,
          unit: m.unit || undefined,
        })
      }
    }

    for (const ds of extensionDataSources) {
      upsert(ds.extension_id, {
        name: ds.field,
        display_name: ds.display_name || ds.field,
        data_type: ds.data_type,
        unit: ds.unit || undefined,
      })
    }

    const result = new Map<string, Array<{ name: string; display_name: string; data_type: string; unit?: string }>>()
    byExt.forEach((metricsMap, extId) => {
      result.set(extId, Array.from(metricsMap.values()))
    })
    return result
  }, [extensions, extensionDataSources])

  // Check data availability when device is selected (for metrics category)
  useEffect(() => {
    if (selectedCategory === 'device-metric' && selectedDeviceId) {
      const metrics = deviceMetricsMap.get(selectedDeviceId) || []
      const metricIds = metrics.map(m => m.name)
      if (metricIds.length > 0) {
        checkDevice(selectedDeviceId, metricIds)
      }
    }
  }, [selectedCategory, selectedDeviceId, deviceMetricsMap, checkDevice])

  // Build device commands map - only show commands that are actually defined in the device template
  const deviceCommandsMap = useMemo(() => {
    const map = new Map<string, CommandDefinition[]>()
    for (const device of devices) {
      const deviceType = deviceTypes.find(dt => dt.device_type === device.device_type)

      // Only include commands that are actually defined in the device type
      // No fallback commands - this prevents users from selecting commands that don't exist
      if (deviceType?.commands && deviceType.commands.length > 0) {
        map.set(device.id, deviceType.commands)
      } else {
        // No commands defined - return empty array
        map.set(device.id, [])
      }
    }
    return map
  }, [devices, deviceTypes])

  // Handle item selection - takes a DataSource object directly
  const handleSelectItem = (ds: DataSource) => {
    const key = dsIdentityKey(ds)
    setSelectedDataSources(prev => {
      if (multiple) {
        if (prev.some(d => dsIdentityKey(d) === key)) {
          return prev.filter(d => dsIdentityKey(d) !== key)
        } else if (prev.length < maxSources) {
          return [...prev, ds]
        }
        return prev
      } else {
        if (prev.some(d => dsIdentityKey(d) === key)) {
          return []
        }
        return [ds]
      }
    })
  }

  // Clear all selections
  const handleClearSelection = () => setSelectedDataSources([])

  const onChangeRef = useRef(onChange)
  onChangeRef.current = onChange

  // Notify parent of data source changes via effect (avoids setState-during-render warning)
  useEffect(() => {
    if (selectedDataSources.length === 0) {
      onChangeRef.current(undefined)
    } else if (multiple) {
      onChangeRef.current(selectedDataSources)
    } else {
      onChangeRef.current(selectedDataSources[0])
    }
  }, [selectedDataSources, multiple])

  // Filter devices by search query
  const filteredDevices = useMemo(() => {
    if (!searchQuery) return devices

    const query = searchQuery.toLowerCase()
    return devices.filter(d =>
      d.id.toLowerCase().includes(query) ||
      (d.name && d.name.toLowerCase().includes(query))
    )
  }, [devices, searchQuery])

  // selectedDataSources is already an array for display

  // Check if category uses split layout
  const usesDeviceSplitLayout = selectedCategory === 'device-metric' || selectedCategory === 'device-command'
  const usesExtensionSplitLayout = selectedCategory === 'extension' || selectedCategory === 'extension-command'

  // Get selected device/extension
  const selectedDevice = findDevice(devices, selectedDeviceId ?? undefined)
  const selectedExtension = extensions.find(e => e.id === selectedExtensionId)

  // Filter extensions by search query
  const filteredExtensions = useMemo(() => {
    if (!searchQuery) return extensions
    return extensions.filter(e =>
      e.id.toLowerCase().includes(searchQuery) ||
      (e.name && e.name.toLowerCase().includes(searchQuery))
    )
  }, [extensions, searchQuery])

  // Render device list for split layout
  const renderDeviceList = () => {
    return (
      <div className="flex flex-col h-full">
        {/* Search input inside device list */}
        <div className="p-2.5 border-b border-border">
          <div className="relative">
            <Search className="absolute left-2.5 top-1/2 -translate-y-1/2 h-4 w-4 text-muted-foreground" />
            <Input
              placeholder={t('dataSource.searchPlaceholder')}
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              className="h-8 pl-8 text-xs bg-background"
            />
          </div>
        </div>

        {/* Device list header with count */}
        <div className="px-3 py-2 border-b border-border text-xs font-medium text-muted-foreground bg-muted-20 flex items-center justify-between">
          <span>{t('dataSource.deviceList')}</span>
          <span className="text-[11px] tabular-nums text-muted-foreground bg-background border border-border px-1.5 py-0.5 rounded-md">
            {filteredDevices.length} {t('dataSource.count')}
          </span>
        </div>

        {/* Device list */}
        {filteredDevices.length === 0 ? (
          <div className="p-4 text-center text-muted-foreground text-xs">{t('dataSource.noDevices')}</div>
        ) : (
          <div className="flex-1 overflow-y-auto p-1.5 space-y-0.5">
            {filteredDevices.map(device => {
              const isDeviceRowSelected = selectedDeviceId === device.id
              // Count selected items for this device
              const deviceSourcePrefix = selectedCategory === 'device-metric' || selectedCategory === 'device-command' ? 'device' : 'device'
              const selectedCount = selectedDataSources.filter(ds =>
                dsIdentityKey(ds).startsWith(`${deviceSourcePrefix}:${device.id}:`)
              ).length

              // Get available items count (metrics or commands)
              let availableCount = 0
              if (selectedCategory === 'device-metric') {
                const metrics = deviceMetricsMap.get(device.id) || []
                availableCount = metrics.length
              } else if (selectedCategory === 'device-command') {
                const commands = deviceCommandsMap.get(device.id) || []
                availableCount = commands.length
              }

              return (
                <button
                  key={device.id}
                  type="button"
                  onClick={() => {
                    if (isMobile) {
                      setShowMobileSelector(true)
                    }
                    setSelectedDeviceId(device.id)
                  }}
                  className={cn(
                    'w-full flex items-center gap-2.5 px-2.5 py-2 rounded-lg text-left transition-colors',
                    isDeviceRowSelected
                      ? 'bg-primary-light text-primary font-medium'
                      : 'bg-transparent text-foreground hover:bg-muted-30'
                  )}
                >
                  <div className="flex-1 min-w-0">
                    <div className={cn(
                      'text-xs truncate',
                      isDeviceRowSelected ? 'font-medium text-primary' : 'font-normal text-foreground'
                    )}>{device.name || device.id}</div>
                    <div className={cn(textNano, "text-muted-foreground truncate flex items-center gap-1.5")}>
                      <span>{device.device_type}</span>
                      {availableCount > 0 && (
                        <>
                          <span className="text-muted-foreground">•</span>
                          <span className="text-muted-foreground">
                            {selectedCategory === 'device-metric' ? `${availableCount} ${t('dataSource.metricsCount')}` : `${availableCount} ${t('dataSource.commandsCount')}`}
                          </span>
                        </>
                      )}
                    </div>
                  </div>
                  {isMobile && (
                    <ChevronRight className="h-4 w-4 text-muted-foreground shrink-0" />
                  )}
                  {!isMobile && selectedCount > 0 && (
                    <span className="shrink-0 min-w-[18px] h-[18px] px-1 flex items-center justify-center text-[10px] tabular-nums font-medium bg-primary text-primary-foreground rounded-md">
                      {selectedCount}
                    </span>
                  )}
                </button>
              )
            })}
          </div>
        )
      }
      </div>
    )
  }

  // Render metrics/commands for selected device
  const renderDeviceContent = () => {
    if (!selectedDevice) {
      return (
        <div className="flex-1 flex items-center justify-center text-muted-foreground text-sm">
          {t('dataSource.selectDevice')}
        </div>
      )
    }

    if (selectedCategory === 'device-metric') {
      const metrics = deviceMetricsMap.get(selectedDevice.id) || []
      const deviceSummary = summaries.get(selectedDevice.id) || {}

      // Track template metric names to identify virtual metrics
      const templateMetricNames = new Set(metrics.map(m => m.name))

      type Item = {
        key: string
        propertyName: string
        propertyDisplayName: string
        currentValue?: unknown
        isSelected: boolean
        hasData: boolean | null
        dataPointCount?: number
        itemType: 'template' | 'ai' | 'virtual' | 'runtime' | 'info'
        unit?: string
        dataType?: string
      }

      const items: Item[] = []

      // Helper to resolve dot-notation path in nested objects (e.g., "values.devName" → current_values.values.devName)
      const resolvePath = (obj: unknown, path: string): unknown => {
        if (!obj || typeof obj !== 'object') return undefined
        let current: unknown = obj
        for (const part of path.split('.')) {
          if (current && typeof current === 'object' && part in (current as Record<string, unknown>)) {
            current = (current as Record<string, unknown>)[part]
          } else {
            return undefined
          }
        }
        return current
      }

      // Add template metrics
      for (const metric of metrics) {
        const availabilityKey = `${selectedDevice.id}:${metric.name}`
        const metricAvailability = availability.get(availabilityKey)
        items.push({
          key: `device:${selectedDevice.id}:${metric.name}`,
          propertyName: metric.name,
          propertyDisplayName: metric.display_name || metric.name,
          currentValue: resolvePath(selectedDevice.current_values, metric.name),
          isSelected: isSelected('device', selectedDevice.id, metric.name),
          hasData: metricAvailability?.hasData ?? null,
          dataPointCount: metricAvailability?.dataPointCount,
          itemType: 'template',
          unit: metric.unit,
          dataType: metric.data_type,
        })
      }

      // Add non-template metrics from summary: transform-generated virtual
      // metrics AND runtime auto-extracted metrics the device actually reported.
      // Gating on is_virtual hid the only metrics with data whenever a type's
      // template didn't match the device's real payload.
      for (const [metricId, metricSummary] of Object.entries(deviceSummary)) {
        if (!templateMetricNames.has(metricId)) {
          const availabilityKey = `${selectedDevice.id}:${metricId}`
          const metricAvailability = availability.get(availabilityKey)
          items.push({
            key: `device:${selectedDevice.id}:${metricId}`,
            propertyName: metricId,
            propertyDisplayName: metricSummary.display_name || metricId,
            currentValue: metricSummary.current,
            isSelected: isSelected('device', selectedDevice.id, metricId),
            hasData: metricAvailability?.hasData ?? null,
            dataPointCount: metricAvailability?.dataPointCount,
            itemType: metricSummary.source === 'ai' ? 'ai' : metricSummary.is_virtual ? 'virtual' : 'runtime',
            unit: metricSummary.unit,
            dataType: metricSummary.data_type,
          })
        }
      }

      // Add device info properties
      for (const infoProp of getDeviceInfoProperties(t)) {
        const itemKey = `device:${selectedDevice.id}:${infoProp.id}`
        let currentValue: unknown = undefined

        // Get current value from device
        switch (infoProp.id) {
          case 'name':
            currentValue = selectedDevice.name
            break
          case 'status':
            currentValue = selectedDevice.status
            break
          case 'online':
            currentValue = selectedDevice.online
            break
          case 'last_seen':
            currentValue = selectedDevice.last_seen
            break
          case 'device_type':
            currentValue = selectedDevice.device_type
            break
          case 'plugin_name':
            currentValue = selectedDevice.plugin_name
            break
          case 'adapter_id':
            currentValue = selectedDevice.adapter_id
            break
        }

        items.push({
          key: itemKey,
          propertyName: infoProp.id,
          propertyDisplayName: infoProp.name,
          currentValue,
          isSelected: isSelected('device', selectedDevice.id, infoProp.id),
          hasData: null, // Info props don't have historical data
          itemType: 'info',
        })
      }

      // Sort items: template metrics first, then device info, then AI / virtual / runtime metrics
      items.sort((a, b) => {
        const order = { template: 0, info: 1, ai: 2, virtual: 3, runtime: 4 }
        return order[a.itemType] - order[b.itemType]
      })

      if (items.length === 0) {
        return <div className="p-4 text-center text-muted-foreground text-sm">{t('dataSource.noAvailableMetrics')}</div>
      }

      // Helper to format current value
      const formatValue = (val: unknown): string => {
        if (val === null || val === undefined) return '-'
        if (typeof val === 'number') return val.toLocaleString('en-US', { maximumFractionDigits: 2 })
        if (typeof val === 'boolean') return val ? t('dataSource.yes') : t('dataSource.no')
        return String(val)
      }


      return (
        <div className="flex flex-col h-full">
          <div className="px-3.5 py-2 border-b border-border text-xs font-medium text-muted-foreground bg-card flex items-center justify-between">
            <span className="flex items-center gap-1.5 min-w-0 truncate">
              <Database className="h-3.5 w-3.5 shrink-0" />
              <span className="truncate">{t('dataSource.metricsOf', { device: selectedDevice.name || selectedDevice.id })}</span>
            </span>
            <span className="text-[11px] tabular-nums text-muted-foreground bg-muted-30 border border-border px-1.5 py-0.5 rounded-md shrink-0">
              {items.length} {t('dataSource.count')}
            </span>
          </div>
          <div className="flex-1 overflow-y-auto p-2.5 space-y-1.5">
            {items.map(item => {
              const [_source, _deviceId, ...fieldParts] = item.key.split(':')
              const field = fieldParts.join(':')
              return (
              <button
                key={item.key}
                type="button"
                data-ds-option-card
                onClick={() => {
                  const ds = item.itemType === 'info'
                    ? createDeviceInfoDS(selectedDevice.id, field)
                    : createMetricDS(selectedDevice.id, field, suggestedMode)
                  handleSelectItem(ds)
                }}
                className={optionCardClass(item.isSelected)}
              >
                <SelectionCheck selected={item.isSelected} />

                {/* Main content */}
                <div className="flex-1 min-w-0 space-y-1">
                  {/* Header row */}
                  <div className="flex items-center gap-1.5 min-w-0">
                    <ItemBadge itemType={item.itemType} t={t} />
                    <span className={cn(
                      'text-xs truncate',
                      item.isSelected ? 'font-medium text-primary' : 'font-medium text-foreground'
                    )}>{item.propertyDisplayName}</span>
                    <div className="flex-1" />
                    {item.hasData !== null && (
                      <DataIndicator hasData={item.hasData} count={item.dataPointCount} t={t} />
                    )}
                    {item.hasData === null && checkingData && (
                      <Loader2 className="h-3.5 w-3.5 animate-spin text-muted-foreground shrink-0" />
                    )}
                  </div>

                  {/* Subtitle row */}
                  <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
                    <code className="px-1.5 py-0.5 bg-muted-50 rounded text-[11px] font-mono text-muted-foreground">
                      {item.propertyName}
                    </code>
                    {item.currentValue !== undefined && item.currentValue !== null && (
                      <>
                        <span>·</span>
                        <span className="text-foreground truncate max-w-[140px] inline-block align-bottom" title={formatValue(item.currentValue)}>{t('dataSource.current')}: {formatValue(item.currentValue)}</span>
                        {item.unit && item.unit !== '-' && (
                          <span className="shrink-0 px-1.5 py-0.5 rounded-md bg-muted-30 text-[11px] text-muted-foreground tabular-nums">{item.unit}</span>
                        )}
                      </>
                    )}
                  </div>
                </div>
              </button>
              )
            })}
          </div>
        </div>
      )
    }

    if (selectedCategory === 'device-command') {
      const commands = deviceCommandsMap.get(selectedDevice.id) || []
      const items: Array<{
        key: string
        commandName: string
        commandDisplayName: string
        isSelected: boolean
      }> = []

      for (const cmd of commands) {
        items.push({
          key: `device:${selectedDevice.id}:${cmd.name}`,
          commandName: cmd.name,
          commandDisplayName: cmd.display_name || cmd.name,
          isSelected: isSelected('device', selectedDevice.id, cmd.name),
        })
      }

      if (items.length === 0) {
        return <div className="p-4 text-center text-muted-foreground text-sm">{t('dataSource.noAvailableCommands')}</div>
      }

      return (
        <div className="flex flex-col h-full">
          <div className="px-3.5 py-2 border-b border-border text-xs font-medium text-muted-foreground bg-card flex items-center justify-between">
            <span className="flex items-center gap-1.5 min-w-0 truncate">
              <Zap className="h-3.5 w-3.5 shrink-0" />
              <span className="truncate">{t('dataSource.commandsOf', { device: selectedDevice.name || selectedDevice.id })}</span>
            </span>
            <span className="text-[11px] tabular-nums text-muted-foreground bg-muted-30 border border-border px-1.5 py-0.5 rounded-md shrink-0">
              {items.length} {t('dataSource.count')}
            </span>
          </div>
          <div className="flex-1 overflow-y-auto p-2.5 space-y-1.5">
            {items.map(item => (
              <button
                key={item.key}
                type="button"
                data-ds-option-card
                onClick={() => {
                  const [_src, _devId, ...cmdParts] = item.key.split(':')
                  handleSelectItem(createCommandDS(selectedDevice.id, cmdParts.join(':')))
                }}
                className={optionCardClass(item.isSelected)}
              >
                <SelectionCheck selected={item.isSelected} />
                <div className="flex-1 min-w-0 space-y-0.5">
                  <div className={cn(
                    'text-xs font-medium truncate',
                    item.isSelected ? 'text-primary' : 'text-foreground'
                  )}>{item.commandDisplayName}</div>
                  <div className="text-[11px] text-muted-foreground">
                    <code className="px-1.5 py-0.5 bg-muted-50 rounded text-[11px] font-mono text-muted-foreground">
                      {item.commandName}
                    </code>
                  </div>
                </div>
                <Zap className={cn(
                  'h-3.5 w-3.5 shrink-0',
                  item.isSelected ? 'text-primary' : 'text-muted-foreground'
                )} />
              </button>
            ))}
          </div>
        </div>
      )
    }

    return null
  }

  // Render extension list for split layout (left sidebar)
  const renderExtensionList = () => {
    return (
      <div className="flex flex-col h-full">
        {/* Search input inside extension list */}
        <div className="p-2.5 border-b border-border">
          <div className="relative">
            <Search className="absolute left-2.5 top-1/2 -translate-y-1/2 h-4 w-4 text-muted-foreground" />
            <Input
              placeholder={t('dataSource.searchPlaceholder')}
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              className="h-8 pl-8 text-xs bg-background"
            />
          </div>
        </div>

        {/* Extension list header with count */}
        <div className="px-3 py-2 border-b border-border text-xs font-medium text-muted-foreground bg-muted-20 flex items-center justify-between">
          <span>{t('extensions:extensionList') || 'Extensions'}</span>
          <span className="text-[11px] tabular-nums text-muted-foreground bg-background border border-border px-1.5 py-0.5 rounded-md">
            {filteredExtensions.length} {t('dataSource.count')}
          </span>
        </div>

        {/* Extension list */}
        <div className="flex-1 overflow-y-auto p-1.5 space-y-0.5">
          {extensionsLoading ? (
            <div className="p-4 text-center text-muted-foreground text-sm flex items-center justify-center gap-2">
              <Loader2 className="h-4 w-4 animate-spin" />
              {t('extensions:loading') || 'Loading...'}
            </div>
          ) : filteredExtensions.length === 0 ? (
            <div className="p-4 text-center text-muted-foreground text-sm">
              {t('extensions:noExtensions') || 'No extensions'}
            </div>
          ) : (
            filteredExtensions.map(ext => {
              const isSelectedRow = selectedExtensionId === ext.id
              const selectedCount = selectedDataSources.filter(ds =>
                dsIdentityKey(ds).startsWith(`extension:${ext.id}:`)
              ).length
              return (
                <button
                  key={ext.id}
                  type="button"
                  onClick={() => setSelectedExtensionId(ext.id)}
                  className={cn(
                    'w-full flex items-center gap-2.5 px-2.5 py-2 rounded-lg text-left transition-colors',
                    isSelectedRow
                      ? 'bg-primary-light text-primary font-medium'
                      : 'bg-transparent text-foreground hover:bg-muted-30'
                  )}
                >
                  <Puzzle className={cn(
                    'h-4 w-4 shrink-0',
                    isSelectedRow ? 'text-primary' : 'text-muted-foreground'
                  )} />
                  <div className="flex-1 min-w-0">
                    <div className={cn(
                      'text-xs truncate',
                      isSelectedRow ? 'font-medium text-primary' : 'font-normal text-foreground'
                    )}>
                      {ext.name}
                    </div>
                    <div className={cn(textNano, "text-muted-foreground truncate")}>
                      {ext.version && `v${ext.version}`}
                      {ext.description && ` · ${ext.description}`}
                    </div>
                  </div>
                  {selectedCount > 0 && (
                    <span className="shrink-0 min-w-[18px] h-[18px] px-1 flex items-center justify-center text-[10px] tabular-nums font-medium bg-primary text-primary-foreground rounded-md">
                      {selectedCount}
                    </span>
                  )}
                </button>
              )
            })
          )}
        </div>
      </div>
    )
  }

  // Render extension content for split layout (right side)
  const renderExtensionContent = () => {
    if (!selectedExtension) {
      return (
        <div className="flex-1 flex items-center justify-center text-muted-foreground text-sm">
          {t('extensions:selectExtension') || 'Select an extension'}
        </div>
      )
    }

    if (selectedCategory === 'extension') {
      // Show extension metrics
      const metrics = extensionMetricsMap.get(selectedExtension.id) || []

      // Show loading spinner while data sources are being fetched
      if (metrics.length === 0 && (extensionsLoading || unifiedSourcesLoading)) {
        return (
          <div className="flex-1 flex items-center justify-center text-muted-foreground text-sm gap-2">
            <Loader2 className="h-4 w-4 animate-spin" />
            {t('extensions:loading') || 'Loading...'}
          </div>
        )
      }

      if (metrics.length === 0) {
        return (
          <div className="flex-1 flex items-center justify-center text-muted-foreground text-sm">
            {t('extensions:noMetrics') || 'No metrics available'}
          </div>
        )
      }

      return (
        <div className="flex flex-col h-full">
          <div className="px-3.5 py-2 border-b border-border text-xs font-medium text-muted-foreground bg-card flex items-center justify-between">
            <span className="truncate">{selectedExtension.name} · {t('dataSource.metrics') || 'Metrics'}</span>
            <span className="text-[11px] tabular-nums text-muted-foreground bg-muted-30 border border-border px-1.5 py-0.5 rounded-md shrink-0">
              {metrics.length} {t('dataSource.count')}
            </span>
          </div>
          <div className="flex-1 overflow-y-auto p-2.5 space-y-1.5">
            {metrics.map(metric => {
              const metricField = metric.name.includes(':') ? metric.name : `produce:${metric.name}`
              const metricIsSelected = isSelected('extension', selectedExtension.id, metricField)

              return (
                <button
                  key={metric.name}
                  type="button"
                  data-ds-option-card
                  onClick={() => handleSelectItem(createExtensionMetricDS(selectedExtension.id, metric.name, suggestedMode))}
                  className={optionCardClass(metricIsSelected)}
                >
                  <SelectionCheck selected={metricIsSelected} />
                  <div className="flex-1 min-w-0 space-y-0.5">
                    <div className={cn(
                      'text-xs font-medium truncate',
                      metricIsSelected ? 'text-primary' : 'text-foreground'
                    )}>{metric.display_name || metric.name}</div>
                    <div className="text-[11px] text-muted-foreground truncate">
                      <code className="px-1.5 py-0.5 bg-muted-50 rounded text-[11px] font-mono text-muted-foreground">
                        {metric.name}
                      </code>
                    </div>
                  </div>
                  {metric.unit && metric.unit !== '-' && (
                    <span className="shrink-0 px-1.5 py-0.5 rounded-md bg-muted-30 text-[11px] text-muted-foreground tabular-nums">
                      {metric.unit}
                    </span>
                  )}
                </button>
              )
            })}
          </div>
        </div>
      )
    }

    if (selectedCategory === 'extension-command') {
      // Show extension commands
      const commands = selectedExtension.commands || []

      if (commands.length === 0) {
        return (
          <div className="flex-1 flex items-center justify-center text-muted-foreground text-sm">
            {t('extensions:noCommands') || 'No commands available'}
          </div>
        )
      }

      return (
        <div className="flex flex-col h-full">
          <div className="px-3.5 py-2 border-b border-border text-xs font-medium text-muted-foreground bg-card flex items-center justify-between">
            <span className="truncate">{selectedExtension.name} · {t('dataSource.commands') || 'Commands'}</span>
            <span className="text-[11px] tabular-nums text-muted-foreground bg-muted-30 border border-border px-1.5 py-0.5 rounded-md shrink-0">
              {commands.length} {t('dataSource.count')}
            </span>
          </div>
          <div className="flex-1 overflow-y-auto p-2.5 space-y-1.5">
            {commands.map((cmd: ExtensionCommandDescriptor) => {
              const cmdIsSelected = isSelected('extension', selectedExtension.id, cmd.id)

              return (
                <button
                  key={cmd.id}
                  type="button"
                  data-ds-option-card
                  onClick={() => handleSelectItem(createExtensionCommandDS(selectedExtension.id, cmd.id))}
                  className={optionCardClass(cmdIsSelected)}
                >
                  <SelectionCheck selected={cmdIsSelected} />
                  <div className="flex-1 min-w-0 space-y-0.5">
                    <div className={cn(
                      'text-xs font-medium truncate',
                      cmdIsSelected ? 'text-primary' : 'text-foreground'
                    )}>{cmd.display_name || cmd.id}</div>
                    <div className="text-[11px] text-muted-foreground truncate">{cmd.description || cmd.id}</div>
                  </div>
                  <Zap className={cn(
                    'h-3.5 w-3.5 shrink-0',
                    cmdIsSelected ? 'text-primary' : 'text-muted-foreground'
                  )} />
                </button>
              )
            })}
          </div>
        </div>
      )
    }

    return null
  }

  // Render content based on category
  const renderCategoryContent = () => {
    switch (selectedCategory) {
      case 'device-metric':
      case 'device-command':
      case 'extension':
      case 'extension-command':
        // Split layout handled separately
        return null

      case 'device':
        // Device category - show device list directly for selection (for map markers)
        return (
          <div className="space-y-1.5">
            {filteredDevices.length === 0 ? (
              <div className="p-4 text-center text-muted-foreground text-sm">{t('dataSource.noDevices')}</div>
            ) : (
              filteredDevices.map(device => {
                const devIsSelected = isSelected('device', device.id, 'location')

                return (
                  <button
                    key={device.id}
                    type="button"
                    data-ds-option-card
                    onClick={() => handleSelectItem(createDeviceLocationDS(device.id))}
                    className={optionCardClass(devIsSelected)}
                  >
                    <SelectionCheck selected={devIsSelected} />

                    {/* Device info */}
                    <div className="flex-1 min-w-0 space-y-0.5">
                      <div className={cn(
                        'text-xs font-medium truncate',
                        devIsSelected ? 'text-primary' : 'text-foreground'
                      )}>
                        {device.name || device.id}
                      </div>
                      <div className="text-[11px] text-muted-foreground truncate">
                        {device.device_type}
                      </div>
                    </div>

                    {/* Status indicator */}
                    <div className={cn(
                      'w-2 h-2 rounded-full shrink-0',
                      device.online ? 'bg-success' : 'bg-muted-foreground'
                    )} />
                  </button>
                )
              })
            )}
          </div>
        )

      case 'system': {
        // System metrics - filter out static properties for timeseries charts
        const systemMetrics = getSystemMetrics(t).filter(m =>
          suggestedMode === 'timeseries' ? !m.isStatic : true
        )
        return (
          <div className="space-y-1.5">
            {systemMetrics.map(metric => {
              const metricIsSelected = isSelected('system', metric.scope, metric.id)

              return (
                <button
                  key={metric.id}
                  type="button"
                  data-ds-option-card
                  onClick={() => handleSelectItem(createSystemDS(metric.id, metric.scope, suggestedMode))}
                  className={optionCardClass(metricIsSelected)}
                >
                  <SelectionCheck selected={metricIsSelected} />

                  {/* Metric info */}
                  <div className="flex-1 min-w-0 space-y-0.5">
                    <div className={cn(
                      'text-xs font-medium truncate',
                      metricIsSelected ? 'text-primary' : 'text-foreground'
                    )}>
                      {metric.name}
                    </div>
                    <div className="text-[11px] text-muted-foreground truncate">
                      {metric.description}
                    </div>
                  </div>

                  {/* Data type indicator */}
                  <div className="shrink-0 px-1.5 py-0.5 rounded-md bg-muted-30 text-[11px] text-muted-foreground tabular-nums">
                    {metric.unit || '—'}
                  </div>
                </button>
              )
            })}
          </div>
        )
      }

      case 'transform':
        // Transform data sources - flat list layout
        return (
          <div className="space-y-1.5">
            {unifiedSourcesLoading ? (
              <div className="p-4 text-center text-muted-foreground text-sm flex items-center justify-center gap-2">
                <Loader2 className="h-4 w-4 animate-spin" />
                Loading...
              </div>
            ) : transformSources.length === 0 ? (
              <div className="p-4 text-center text-muted-foreground text-sm">{t('dataSource.noTransforms')}</div>
            ) : (
              transformSources.map(source => {
                const tfIsSelected = isSelected('transform', source.source_name, source.field)
                return (
                  <button
                    key={source.id}
                    type="button"
                    data-ds-option-card
                    onClick={() => handleSelectItem(createTransformDS(source.source_name, source.field, suggestedMode))}
                    className={optionCardClass(tfIsSelected)}
                  >
                    <SelectionCheck selected={tfIsSelected} />
                    <div className="flex-1 min-w-0 space-y-1">
                      <div className={cn(
                        'text-xs font-medium truncate',
                        tfIsSelected ? 'text-primary' : 'text-foreground'
                      )}>
                        {source.source_display_name} · {source.field_display_name}
                      </div>
                      <div className="text-[11px] text-muted-foreground truncate flex items-center gap-1.5">
                        <code className="px-1.5 py-0.5 bg-muted-50 rounded text-[11px] font-mono text-muted-foreground">
                          {source.source_name}:{source.field}
                        </code>
                        {source.unit && source.unit !== '-' && (
                          <span className="shrink-0 px-1.5 py-0.5 rounded-md bg-muted-30 text-[11px] text-muted-foreground tabular-nums">
                            {source.unit}
                          </span>
                        )}
                        {source.current_value !== undefined && source.current_value !== null && (
                          <>
                            <span>·</span>
                            <span className="text-foreground">{String(source.current_value)}</span>
                          </>
                        )}
                      </div>
                    </div>
                    <span className={cn("shrink-0", textNano, "px-1.5 py-0.5 rounded-md bg-accent-indigo-light text-accent-indigo")}>
                      {t('dataSource.transform')}
                    </span>
                  </button>
                )
              })
            )}
          </div>
        )
      case 'ai':
        // Transform data sources - flat list layout
        return (
          <div className="space-y-1.5">
            {unifiedSourcesLoading ? (
              <div className="p-4 text-center text-muted-foreground text-sm flex items-center justify-center gap-2">
                <Loader2 className="h-4 w-4 animate-spin" />
                Loading...
              </div>
            ) : aiSources.length === 0 ? (
              <div className="p-4 text-center text-muted-foreground text-sm">{t('dataSource.noAiAgents')}</div>
            ) : (
              aiSources.map(source => {
                const tfIsSelected = isSelected('ai', source.source_name, source.field)
                return (
                  <button
                    key={source.id}
                    type="button"
                    data-ds-option-card
                    onClick={() => handleSelectItem(createAiDS(source.source_name, source.field, suggestedMode))}
                    className={optionCardClass(tfIsSelected)}
                  >
                    <SelectionCheck selected={tfIsSelected} />
                    <div className="flex-1 min-w-0 space-y-1">
                      <div className={cn(
                        'text-xs font-medium truncate',
                        tfIsSelected ? 'text-primary' : 'text-foreground'
                      )}>
                        {source.source_display_name} · {source.field_display_name}
                      </div>
                      <div className="text-[11px] text-muted-foreground truncate flex items-center gap-1.5">
                        <code className="px-1.5 py-0.5 bg-muted-50 rounded text-[11px] font-mono text-muted-foreground">
                          {source.source_name}:{source.field}
                        </code>
                        {source.unit && source.unit !== '-' && (
                          <span className="shrink-0 px-1.5 py-0.5 rounded-md bg-muted-30 text-[11px] text-muted-foreground tabular-nums">
                            {source.unit}
                          </span>
                        )}
                        {source.current_value !== undefined && source.current_value !== null && (
                          <>
                            <span>·</span>
                            <span className="text-foreground">{String(source.current_value)}</span>
                          </>
                        )}
                      </div>
                    </div>
                    <span className={cn("shrink-0", textNano, "px-1.5 py-0.5 rounded-md bg-accent-indigo-light text-accent-indigo")}>
                      {t('dataSource.aiAgent')}
                    </span>
                  </button>
                )
              })
            )}
          </div>
        )

      default:
        return null
    }
  }

  return (
    <>
      <div className={cn('flex flex-col h-full', className)}>
        {/* Selected items bar - compact single row */}
      {selectedDataSources.length > 0 && (
        <div className="px-3.5 py-2 border-b border-border bg-muted-20 flex flex-wrap gap-2 items-center shrink-0">
          <div className="flex items-center gap-1.5 text-xs font-medium text-primary shrink-0">
            <Check className="h-3.5 w-3.5" />
            {t('dataSource.selectedItems', { count: selectedDataSources.length })}
          </div>
          <div className="h-4 w-px bg-border" />
          <div className="flex flex-wrap gap-1.5 flex-1 min-w-0">
            {selectedDataSources.slice(0, 3).map(ds => {
              const source = ds.source ?? ''
              const entityId = ds.id ?? ''
              const field = ds.field ?? ''

              // Resolve entity name
              let entityName = entityId
              if (source === 'extension') {
                const ext = extensions.find(e => e.id === entityId)
                entityName = ext?.name || entityId
              } else {
                const device = findDevice(devices, entityId)
                entityName = device?.name || entityId
              }

              // Bound device no longer in the registry — flag the chip so a
              // dangling binding can't be saved on without noticing.
              const deviceMissing = source === 'device' &&
                (devices?.length ?? 0) > 0 && !findDevice(devices, entityId)

              // Icon and color based on DataSource type
              let TypeIcon = Info
              let iconColor = 'text-accent-emerald'
              let displayLabel = field
              let showSeparator = true

              if (ds.type === 'telemetry') {
                TypeIcon = Server
                iconColor = 'text-info'
              } else if (ds.type === 'command') {
                TypeIcon = Zap
                iconColor = 'text-warning'
              } else if (ds.type === 'device') {
                TypeIcon = MapPin
                iconColor = 'text-accent-purple'
                displayLabel = ''  // No label for device type, just device name
                showSeparator = false
              } else if (ds.type === 'extension') {
                TypeIcon = Puzzle
                iconColor = 'text-accent-cyan'
              } else if (ds.type === 'extension-command') {
                TypeIcon = Zap
                iconColor = 'text-accent-orange'
              } else if (source === 'ai') {
                TypeIcon = Sparkles
                iconColor = 'text-accent-indigo'
              } else if (ds.type === 'transform') {
                TypeIcon = Workflow
                iconColor = 'text-accent-indigo'
              } else if (ds.type === 'device-info') {
                TypeIcon = Server
                iconColor = 'text-info'
              } else if (ds.type === 'system') {
                TypeIcon = Activity
                iconColor = 'text-accent-emerald'
              }

              return (
                <div
                  key={dsIdentityKey(ds)}
                  title={deviceMissing ? t('dataSource.deviceRemoved', 'Bound device no longer exists') : undefined}
                  className={cn(
                    'inline-flex items-center gap-1.5 px-2 py-1 rounded-md text-xs transition-all max-w-[220px] shadow-xs',
                    deviceMissing
                      ? 'bg-warning-light border border-warning text-warning'
                      : 'bg-card border border-border',
                  )}
                >
                  <TypeIcon className={cn('h-3.5 w-3.5 shrink-0', deviceMissing ? 'text-warning' : iconColor)} />
                  <span
                    className={cn('max-w-[110px] truncate', deviceMissing ? 'text-warning' : 'text-foreground')}
                    title={entityName}
                  >
                    {entityName}
                  </span>
                  {showSeparator && <span className={deviceMissing ? 'text-warning' : 'text-muted-foreground'}>·</span>}
                  {displayLabel && (
                    <span
                      className={cn('truncate', deviceMissing ? 'text-warning' : 'text-foreground')}
                      title={displayLabel}
                    >
                      {displayLabel}
                    </span>
                  )}
                </div>
              )
            })}
            {selectedDataSources.length > 3 && (
              <div className="inline-flex items-center px-2 py-1 rounded-md bg-muted-50 text-xs text-muted-foreground tabular-nums">
                +{selectedDataSources.length - 3} {t('dataSource.more')}
              </div>
            )}
          </div>
          <Button
            variant="ghost"
            size="sm"
            onClick={handleClearSelection}
            className="h-7 w-7 p-0 text-muted-foreground hover:bg-muted hover:text-error shrink-0 sm:h-7"
            title={t('dataSource.clearAllSelections')}
          >
            <X className="h-4 w-4" />
          </Button>
        </div>
      )}

      {/* Category tabs — horizontal pill bar */}
      <div
        data-ds-category-bar
        className="flex min-w-0 shrink-0 items-center gap-1 overflow-x-auto px-3 py-2 border-b border-border bg-background scrollbar-none [-webkit-overflow-scrolling:touch]"
      >
        {availableCategories.map(cat => {
          const Icon = cat.icon
          const isActive = selectedCategory === cat.id
          return (
            <button
              key={cat.id}
              type="button"
              onClick={() => {
                setSelectedCategory(cat.id)
                setSelectedDeviceId(null)
                setSelectedExtensionId(null)
              }}
              className={cn(
                'flex shrink-0 items-center gap-1.5 h-8 px-2.5 rounded-lg text-xs font-medium transition-colors',
                isActive
                  ? 'bg-primary text-primary-foreground shadow-xs'
                  : 'text-muted-foreground hover:text-foreground hover:bg-muted-50'
              )}
            >
              <Icon className="h-3.5 w-3.5 shrink-0" />
              <span className="whitespace-nowrap">{cat.name}</span>
            </button>
          )
        })}
      </div>

      {/* Content area */}
      {usesDeviceSplitLayout ? (
        // Split layout: device list on left, metrics/commands on right
        // Mobile: Show device list only, content opens in full screen
        isMobile ? (
          <div className="flex-1 min-h-0 flex overflow-hidden bg-card">
            <div className="flex-1 overflow-hidden flex flex-col">
              {renderDeviceList()}
            </div>
          </div>
        ) : (
          <div className="flex-1 min-h-0 flex overflow-hidden">
            {/* Left: Device list */}
            <div className="w-52 lg:w-56 shrink-0 overflow-hidden flex flex-col border-r border-border bg-card">
              {renderDeviceList()}
            </div>

            {/* Right: Device content */}
            <div className="flex-1 min-w-0 overflow-hidden flex flex-col bg-muted-20">
              {renderDeviceContent()}
            </div>
          </div>
        )
      ) : usesExtensionSplitLayout ? (
        // Split layout: extension list on left, metrics/commands on right
        // Mobile: Show extension list only, content opens in full screen
        isMobile ? (
          <div className="flex-1 min-h-0 flex overflow-hidden bg-card">
            <div className="flex-1 overflow-hidden flex flex-col">
              {renderExtensionList()}
            </div>
          </div>
        ) : (
          <div className="flex-1 min-h-0 flex overflow-hidden">
            {/* Left: Extension list */}
            <div className="w-52 lg:w-56 shrink-0 overflow-hidden flex flex-col border-r border-border bg-card">
              {renderExtensionList()}
            </div>

            {/* Right: Extension content */}
            <div className="flex-1 min-w-0 overflow-hidden flex flex-col bg-muted-20">
              {renderExtensionContent()}
            </div>
          </div>
        )
      ) : (
        // Single column layout
        <div className="flex-1 min-h-0 overflow-y-auto p-3 bg-muted-20">
          {renderCategoryContent()}
        </div>
      )}
    </div>

    {/* Mobile: Full-screen selector for device/extension content */}
    {isMobile && showMobileSelector && (
      <MobileItemSelector
        isOpen={showMobileSelector}
        onClose={() => setShowMobileSelector(false)}
        selectedDevice={selectedDevice}
        selectedExtension={selectedExtension}
        selectedCategory={selectedCategory}
        selectedItems={selectedKeys}
        onSelectItem={(itemKey: string) => {
          // Mobile components emit keys in unified format "source:id:field".
          // Route to the correct factory based on selectedCategory (only one category is visible at a time).
          const parts = itemKey.split(':')
          const id = parts[1] ?? ''
          switch (selectedCategory) {
            case 'device':
              handleSelectItem(createDeviceLocationDS(id))
              break
            case 'device-metric': {
              const field = parts.slice(2).join(':')
              // MobileMetricsList renders both metrics and device info properties with the same key format.
              // Check if this field is a known info property to use the correct factory.
              const isInfoProp = getDeviceInfoProperties(t).some(p => p.id === field)
              if (isInfoProp) {
                handleSelectItem(createDeviceInfoDS(id, field))
              } else {
                handleSelectItem(createMetricDS(id, field, suggestedMode))
              }
              break
            }
            case 'device-command': {
              const field = parts.slice(2).join(':')
              handleSelectItem(createCommandDS(id, field))
              break
            }
            case 'system': {
              const metricId = parts.slice(1).join(':')
              const matched = getSystemMetrics(t).find(m => m.id === metricId)
              handleSelectItem(createSystemDS(metricId, matched?.scope ?? 'host', suggestedMode))
              break
            }
            case 'extension': {
              const field = parts.slice(2).join(':')
              const metricName = field.startsWith('produce:') ? field.slice(8) : field
              handleSelectItem(createExtensionMetricDS(id, metricName, suggestedMode))
              break
            }
            case 'extension-command': {
              const field = parts.slice(2).join(':')
              handleSelectItem(createExtensionCommandDS(id, field))
              break
            }
            case 'transform': {
              const field = parts.slice(2).join(':')
              handleSelectItem(createTransformDS(id, field))
              break
            }
          }
        }}
        deviceMetricsMap={deviceMetricsMap}
        deviceCommandsMap={deviceCommandsMap}
        extensionMetricsMap={extensionMetricsMap}
        devices={devices}
        extensions={extensions}
        summaries={summaries}
        availability={availability}
        checkingData={checkingData}
        getDeviceInfoProperties={getDeviceInfoProperties}
        t={t}
        insets={insets}
      />
    )}
    </>
  )
}

export default UnifiedDataSourceConfig
