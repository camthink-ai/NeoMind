/**
 * ComponentConfigDialog Component
 *
 * Unified full-screen dialog for configuring dashboard components.
 * Layout:
 * - Desktop: Left = proportional ComponentPreview, Right = Config (Title / Style / Display) | Data Source | Transform | Advanced tabs
 * - Mobile: Full-screen with scrollable accordions mirroring the same standard structure
 */

import { getPortalRoot } from '@/lib/portalRoot'
import { cn } from '@/lib/utils'
import { useMemo, useState, useEffect, useCallback } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import {
  Settings,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  X,
  Sparkles,
  Loader2,
  Palette,
  SlidersHorizontal,
  Type,
} from 'lucide-react'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Field } from '@/components/ui/field'
import { Tabs, TabsList, TabsTrigger, TabsContent } from '@/components/ui/tabs'
import {
  FullScreenDialog,
  FullScreenDialogHeader,
  FullScreenDialogContent,
  FullScreenDialogFooter,
} from '@/components/automation/dialog'
import { ConfigRenderer } from './ConfigRenderer'
import { ComponentPreview } from './ComponentPreview'
import { getRecommendedWidgetSize } from './widgetSizePresets'
import { UnifiedDataSourceConfig } from './UnifiedDataSourceConfig'
import { DataTransformConfig } from './DataTransformConfig'
import { getComponentMeta } from '@/components/dashboard/registry/registry'
import type { ComponentConfigSchema } from './ComponentConfigBuilder'
import type { DataSource, DataSourceOrList, DataSourceMode, ComponentPosition, ImplementedComponentType } from '@/types/dashboard'
import { normalizeDataSource, getSourceId } from '@/types/dashboard'
import { dialogHeader } from '@/design-system/tokens/size'
import { useIsMobile, useSafeAreaInsets } from '@/hooks/useMobile'
import { useMobileBodyScrollLock } from '@/hooks/useBodyScrollLock'

export interface ComponentConfigDialogProps {
  open: boolean
  onClose: () => void
  onSave: () => void
  title: string
  onTitleChange: (title: string) => void
  configSchema: ComponentConfigSchema | null
  componentType: string
  // Preview props
  previewDataSource?: DataSource
  previewConfig?: Record<string, unknown>
  // Show title in config tab
  showTitleInDisplay?: boolean
  // Component position & parent grid geometry for 1:1 proportional preview
  position?: ComponentPosition
  onSizeChange?: (w: number, h: number) => void
  density?: 'compact' | 'normal' | 'spacious'
  dashboardWidth?: number
}

type ConfigTabValue = 'config' | 'datasource' | 'transform' | 'advanced'
type TransformChartType = 'pie' | 'bar' | 'line' | 'area' | 'card' | 'sparkline' | 'led' | 'progress'

function toTransformChartType(componentType: string): TransformChartType | undefined {
  switch (componentType) {
    case 'line-chart': return 'line'
    case 'area-chart': return 'area'
    case 'bar-chart': return 'bar'
    case 'pie-chart': return 'pie'
    case 'sparkline': return 'sparkline'
    case 'value-card': return 'card'
    case 'progress-bar': return 'progress'
    case 'led-indicator': return 'led'
    default: return undefined
  }
}

function ConfigSectionCard({
  title,
  icon: Icon,
  children,
}: {
  title: string
  icon?: React.ComponentType<{ className?: string }>
  children: React.ReactNode
}) {
  return (
    <section
      data-config-section-card
      className="rounded-xl border border-border bg-card shadow-xs overflow-hidden"
    >
      <div className="flex items-center gap-2 px-3.5 py-2.5 bg-muted-20 border-b border-border">
        {Icon && (
          <span className="flex h-5 w-5 items-center justify-center rounded-md bg-background border border-border text-muted-foreground shrink-0">
            <Icon className="h-3 w-3" />
          </span>
        )}
        <h3 className="text-xs font-semibold text-foreground tracking-tight">
          {title}
        </h3>
      </div>
      <div className="p-3.5 space-y-3.5">
        {children}
      </div>
    </section>
  )
}

export function ComponentConfigDialog({
  open,
  onClose,
  onSave,
  title,
  onTitleChange,
  configSchema,
  componentType,
  previewDataSource,
  previewConfig = {},
  showTitleInDisplay = true,
  position,
  onSizeChange,
  density,
  dashboardWidth,
}: ComponentConfigDialogProps) {
  const { t } = useTranslation('dashboardComponents')
  const isMobile = useIsMobile()
  const insets = useSafeAreaInsets()
  const [saving, setSaving] = useState(false)

  // Extract config schema sections
  const dataSourceSections = configSchema?.dataSourceSections ?? []
  const styleSections = configSchema?.styleSections ?? []
  const displaySections = configSchema?.displaySections ?? []
  const advancedSections = configSchema?.advancedSections ?? []
  const allSections = useMemo(() => configSchema?.sections ?? [], [configSchema?.sections])
  const legacyOtherSections = useMemo(
    () => allSections.filter((s) => s.type !== 'data-source'),
    [allSections]
  )

  const hasDataSource = dataSourceSections.length > 0 || allSections.some((s) => s.type === 'data-source')
  const hasStyleConfig = styleSections.length > 0
  const hasDisplayConfig = displaySections.length > 0
  const hasLegacyConfig = !hasStyleConfig && !hasDisplayConfig && legacyOtherSections.length > 0
  const hasAdvancedConfig = advancedSections.length > 0

  const meta = getComponentMeta(componentType as ImplementedComponentType)

  // Compute suggestedMode for DataSource config based on component type
  const suggestedMode = useMemo((): DataSourceMode | undefined => {
    const latestTypes = ['led-indicator', 'value-card', 'progress-bar', 'gauge', 'kpi-group', 'markdown-display', 'image-display', 'video-display', 'web-display']
    const timeseriesTypes = ['line-chart', 'area-chart', 'bar-chart', 'pie-chart', 'sparkline', 'status-table', 'image-history', 'ai-analyst']
    const commandTypes = ['toggle-switch']
    const infoTypes = ['map-display', 'custom-layer']
    if (latestTypes.includes(componentType)) return 'latest'
    if (timeseriesTypes.includes(componentType)) return 'timeseries'
    if (commandTypes.includes(componentType)) return 'command'
    if (infoTypes.includes(componentType)) return 'info'
    return undefined
  }, [componentType])

  const previewGridW = position?.w ?? meta?.sizeConstraints.defaultW ?? 4
  const previewGridH = position?.h ?? meta?.sizeConstraints.defaultH ?? 3

  // Tab states
  const [mobileDataSourceTab, setMobileDataSourceTab] = useState<'datasource' | 'transform'>('datasource')
  const [configTabValue, setConfigTabValue] = useState<ConfigTabValue>('config')
  const [expandedSections, setExpandedSections] = useState<Set<string>>(new Set(['config', 'dataSource']))

  // Reset state when dialog opens
  useEffect(() => {
    if (open) {
      setMobileDataSourceTab('datasource')
      setConfigTabValue('config')
      setExpandedSections(new Set(['config', 'dataSource']))
    }
  }, [open, componentType])

  // Lock body scroll when mobile dialog is open to prevent layout shift
  useMobileBodyScrollLock(isMobile && open)

  const toggleSection = useCallback((sectionKey: string) => {
    setExpandedSections((prev) => {
      const next = new Set(prev)
      if (next.has(sectionKey)) next.delete(sectionKey)
      else next.add(sectionKey)
      return next
    })
  }, [])

  // Extract data source section props
  const dataSourceSection = [...dataSourceSections, ...allSections].find((s) => s.type === 'data-source')
  const dataSourceProps = dataSourceSection?.type === 'data-source' ? dataSourceSection.props : null
  const multiple = dataSourceProps?.multiple ?? false
  const maxSources = dataSourceProps?.maxSources

  // Check data source status
  const normalizedSources = useMemo(
    () => (previewDataSource ? normalizeDataSource(previewDataSource) : []),
    [previewDataSource]
  )
  const hasConfiguredDataSource = normalizedSources.length > 0
  const hasDeviceInfoOnly = useMemo(() => {
    return normalizedSources.length > 0 && normalizedSources.every((ds: DataSource) => ds.type === 'device-info')
  }, [normalizedSources])

  // Transform support
  const supportsDataTransform = useMemo(() => {
    const transformCapableTypes = ['line-chart', 'area-chart', 'bar-chart', 'pie-chart', 'value-card', 'sparkline', 'progress-bar']
    return transformCapableTypes.includes(componentType)
  }, [componentType])

  const shouldShowDataTransform = hasConfiguredDataSource && supportsDataTransform && !hasDeviceInfoOnly

  // Recover safely to 'config' tab when a conditional tab disappears (e.g. status-table -> devices)
  useEffect(() => {
    if (configTabValue === 'datasource' && !hasDataSource) {
      setConfigTabValue('config')
    } else if (configTabValue === 'transform' && !shouldShowDataTransform) {
      setConfigTabValue('config')
    } else if (configTabValue === 'advanced' && !hasAdvancedConfig) {
      setConfigTabValue('config')
    }
  }, [configTabValue, hasDataSource, shouldShowDataTransform, hasAdvancedConfig])

  useEffect(() => {
    if (mobileDataSourceTab === 'transform' && !shouldShowDataTransform) {
      setMobileDataSourceTab('datasource')
    }
  }, [mobileDataSourceTab, shouldShowDataTransform])

  const handleDataSourceChange = (dataSource: DataSourceOrList | DataSource | undefined) => {
    dataSourceProps?.onChange(dataSource as DataSourceOrList | undefined)
  }

  // Preview key
  const [previewKey, setPreviewKey] = useState<string>('preview-no-ds')
  const coreIdentifier = useMemo(() => {
    if (!previewDataSource) return 'preview-no-ds'
    const sources = normalizeDataSource(previewDataSource)
    return sources
      .map((s) => {
        const tw = s.timeWindow ? `${s.timeWindow.type}:${s.timeWindow.startTime ?? ''}:${s.timeWindow.endTime ?? ''}` : ''
        return `${s.type}:${getSourceId(s) || ''}:${s.metricId || s.property || s.infoProperty || ''}:${s.command || ''}:${s.aggregateExt ?? ''}:${tw}:${s.limit ?? ''}`
      })
      .join('|')
  }, [previewDataSource])

  useEffect(() => {
    setPreviewKey(coreIdentifier)
  }, [coreIdentifier])

  const handleDataTransformChange = (updates: Partial<DataSource>) => {
    if (!previewDataSource) return
    const sources = normalizeDataSource(previewDataSource)
    const updatedSources = sources.map((source) => ({ ...source, ...updates }))
    const result = Array.isArray(previewDataSource) ? updatedSources : updatedSources[0]
    dataSourceProps?.onChange(result as DataSourceOrList)
  }

  const livePreviewConfig = useMemo(() => ({ ...previewConfig, title }), [previewConfig, title])
  const livePreviewDataSource = useMemo(() => previewDataSource, [previewDataSource])
  const recommendedSize = useMemo(
    () =>
      getRecommendedWidgetSize(
        componentType,
        { ...livePreviewConfig, dataSource: livePreviewDataSource ?? (livePreviewConfig as Record<string, unknown>).dataSource },
        meta?.sizeConstraints
      ),
    [componentType, livePreviewConfig, livePreviewDataSource, meta]
  )

  // Render unified Config tab body (Title + Style + Display / Legacy)
  const renderUnifiedConfigSections = () => (
    <div className="space-y-3.5">
      {showTitleInDisplay && (
        <section
          data-config-section-card
          className="rounded-xl border border-border bg-card shadow-xs p-3.5"
        >
          <Field className="space-y-2">
            <Label
              htmlFor="component-title-display"
              className="flex items-center gap-2 text-xs font-semibold text-foreground"
            >
              <span className="flex h-5 w-5 items-center justify-center rounded-md bg-muted-30 text-muted-foreground shrink-0">
                <Type className="h-3 w-3" />
              </span>
              {t('componentConfig.displayTitle')}
            </Label>
            <Input
              id="component-title-display"
              value={title}
              onChange={(e) => onTitleChange(e.target.value)}
              placeholder={t('componentConfig.titlePlaceholder')}
              className="h-9 bg-background"
            />
          </Field>
        </section>
      )}

      {hasStyleConfig && (
        <ConfigSectionCard title={t('componentConfig.style')} icon={Palette}>
          <ConfigRenderer sections={styleSections} />
        </ConfigSectionCard>
      )}

      {hasDisplayConfig && (
        <ConfigSectionCard title={t('componentConfig.display')} icon={SlidersHorizontal}>
          <ConfigRenderer sections={displaySections} />
        </ConfigSectionCard>
      )}

      {hasLegacyConfig && (
        <ConfigSectionCard title={t('componentConfig.configOptions')} icon={Settings}>
          <ConfigRenderer sections={legacyOtherSections} />
        </ConfigSectionCard>
      )}
    </div>
  )

  const handleSaveClick = async () => {
    setSaving(true)
    try {
      await onSave()
    } finally {
      setSaving(false)
    }
  }

  // Mobile layout
  if (isMobile) {
    return createPortal(
      <>
        {open && (
          <div className="fixed inset-0 z-[100] bg-background animate-in fade-in duration-normal">
            <div className="flex h-full w-full flex-col">
              <div
                className={cn(dialogHeader, 'bg-background')}
                style={{ paddingTop: `calc(1rem + ${insets.top}px)` }}
              >
                <div className="flex items-center gap-3 min-w-0 flex-1">
                  <Settings className="h-5 w-5 text-muted-foreground shrink-0" />
                  <div className="min-w-0 flex-1">
                    <h1 className="text-base font-semibold truncate">{t('componentConfig.editComponent')}</h1>
                    <p className="text-xs text-muted-foreground truncate">
                      {componentType.replace(/-/g, ' ').replace(/\b\w/g, (c) => c.toUpperCase())}
                    </p>
                  </div>
                </div>
                <Button variant="ghost" size="icon" onClick={onClose} className="shrink-0">
                  <X className="h-5 w-5" />
                </Button>
              </div>

              <div className="flex-1 overflow-y-auto overflow-x-hidden">
                <div className="p-4 space-y-4">
                  {/* Preview */}
                  <MobileConfigCard
                    title={t('componentConfig.preview')}
                    isExpanded={expandedSections.has('preview')}
                    onToggle={() => toggleSection('preview')}
                  >
                    <div className="rounded-lg border overflow-hidden">
                      <ComponentPreview
                        key={previewKey}
                        componentType={componentType}
                        config={livePreviewConfig}
                        dataSource={livePreviewDataSource}
                        title={title}
                        showHeader={true}
                        maxContentHeight={240}
                        gridW={previewGridW}
                        gridH={previewGridH}
                        onSizeChange={onSizeChange}
                        minW={meta?.sizeConstraints.minW}
                        maxW={meta?.sizeConstraints.maxW}
                        minH={meta?.sizeConstraints.minH}
                        maxH={meta?.sizeConstraints.maxH}
                        recommendedSize={recommendedSize}
                        density={density}
                        dashboardWidth={dashboardWidth}
                      />
                    </div>
                  </MobileConfigCard>

                  {/* Unified Config */}
                  <MobileConfigCard
                    title={t('componentConfig.config')}
                    isExpanded={expandedSections.has('config')}
                    onToggle={() => toggleSection('config')}
                  >
                    {renderUnifiedConfigSections()}
                  </MobileConfigCard>

                  {/* Data Source & Transform */}
                  {hasDataSource && (
                    <MobileConfigCard
                      title={t('componentConfig.dataSource')}
                      isExpanded={expandedSections.has('dataSource')}
                      onToggle={() => toggleSection('dataSource')}
                    >
                      {dataSourceSection ? (
                        shouldShowDataTransform ? (
                          <div className="space-y-3">
                            <div className="flex gap-2 p-1 bg-muted rounded-lg">
                              <button
                                onClick={() => setMobileDataSourceTab('datasource')}
                                className={`flex-1 py-2 px-3 text-sm font-medium rounded-lg transition-all ${
                                  mobileDataSourceTab === 'datasource'
                                    ? 'bg-background text-foreground shadow-sm'
                                    : 'text-muted-foreground'
                                }`}
                              >
                                {t('componentConfig.dataSource')}
                              </button>
                              <button
                                onClick={() => setMobileDataSourceTab('transform')}
                                className={`flex-1 py-2 px-3 text-sm font-medium rounded-lg transition-all ${
                                  mobileDataSourceTab === 'transform'
                                    ? 'bg-background text-foreground shadow-sm'
                                    : 'text-muted-foreground'
                                }`}
                              >
                                {t('componentConfig.transform')}
                              </button>
                            </div>

                            {mobileDataSourceTab === 'datasource' && (
                              <>
                                <UnifiedDataSourceConfig
                                  value={previewDataSource}
                                  onChange={handleDataSourceChange}
                                  allowedTypes={dataSourceProps?.allowedTypes}
                                  multiple={multiple}
                                  maxSources={maxSources}
                                  suggestedMode={suggestedMode}
                                />
                                {dataSourceSections.length > 1 && (
                                  <div className="pt-3 border-t">
                                    <ConfigRenderer sections={dataSourceSections.slice(1)} />
                                  </div>
                                )}
                              </>
                            )}

                            {mobileDataSourceTab === 'transform' && (
                              <DataTransformConfig
                                dataSource={previewDataSource}
                                onChange={handleDataTransformChange}
                                chartType={toTransformChartType(componentType)}
                              />
                            )}
                          </div>
                        ) : (
                          <>
                            <UnifiedDataSourceConfig
                              value={previewDataSource}
                              onChange={handleDataSourceChange}
                              allowedTypes={dataSourceProps?.allowedTypes}
                              multiple={multiple}
                              maxSources={maxSources}
                              suggestedMode={suggestedMode}
                            />
                            {dataSourceSections.length > 1 && (
                              <div className="pt-3 border-t">
                                <ConfigRenderer sections={dataSourceSections.slice(1)} />
                              </div>
                            )}
                          </>
                        )
                      ) : (
                        <ConfigRenderer sections={dataSourceSections} />
                      )}
                    </MobileConfigCard>
                  )}

                  {/* Advanced */}
                  {hasAdvancedConfig && (
                    <MobileConfigCard
                      title={t('componentConfig.advanced', 'Advanced')}
                      isExpanded={expandedSections.has('advanced')}
                      onToggle={() => toggleSection('advanced')}
                    >
                      <ConfigRenderer sections={advancedSections} />
                    </MobileConfigCard>
                  )}
                </div>
              </div>

              <div
                className="flex items-center justify-end gap-3 px-4 py-4 border-t shrink-0"
                style={{ paddingBottom: `calc(1rem + ${insets.bottom}px)` }}
              >
                <Button variant="outline" onClick={onClose} className="min-w-[80px]">
                  {t('common.cancel')}
                </Button>
                <Button onClick={handleSaveClick} className="min-w-[80px]" disabled={saving}>
                  {saving && <Loader2 className="h-4 w-4 mr-1.5 animate-spin" />}
                  {t('common.saveChanges')}
                </Button>
              </div>
            </div>
          </div>
        )}
      </>,
      getPortalRoot()
    )
  }

  // Desktop FullScreenDialog
  return (
    <FullScreenDialog open={open} onOpenChange={(nextOpen) => !nextOpen && onClose()}>
      <FullScreenDialogHeader
        icon={<Settings className="h-5 w-5" />}
        iconBg="bg-muted"
        iconColor="text-primary"
        title={t('componentConfig.editComponent')}
        onClose={onClose}
      />

      <FullScreenDialogContent className="!p-0">
        <div className="h-full w-full flex">
          {/* Left: Proportional True-Pixel Preview */}
          <div data-preview-pane className="flex-1 min-w-0 flex flex-col overflow-hidden border-r border-border">
            <ComponentPreview
              key={previewKey}
              componentType={componentType}
              config={livePreviewConfig}
              dataSource={livePreviewDataSource}
              title={title}
              showHeader={true}
              fillContainer={true}
              gridW={previewGridW}
              gridH={previewGridH}
              onSizeChange={onSizeChange}
              minW={meta?.sizeConstraints.minW}
              maxW={meta?.sizeConstraints.maxW}
              minH={meta?.sizeConstraints.minH}
              maxH={meta?.sizeConstraints.maxH}
              recommendedSize={recommendedSize}
              density={density}
              dashboardWidth={dashboardWidth}
            />
          </div>

          {/* Right: Standardized Tabs */}
          <div data-editor-pane className="flex-1 min-w-0 flex flex-col overflow-hidden bg-background">
            <Tabs
              value={configTabValue}
              onValueChange={(v) => setConfigTabValue(v as ConfigTabValue)}
              className="flex-1 flex flex-col min-h-0"
            >
              <TabsList className="w-full justify-start px-4 h-12 shrink-0 border-b rounded-none bg-transparent gap-1">
                <TabsTrigger value="config" className="data-[state=active]:bg-card data-[state=active]:shadow-sm rounded-lg">
                  {t('componentConfig.config')}
                </TabsTrigger>
                {hasDataSource && (
                  <TabsTrigger value="datasource" className="data-[state=active]:bg-card data-[state=active]:shadow-sm rounded-lg">
                    {t('componentConfig.dataSource')}
                  </TabsTrigger>
                )}
                {shouldShowDataTransform && (
                  <TabsTrigger value="transform" className="data-[state=active]:bg-card data-[state=active]:shadow-sm rounded-lg">
                    {t('componentConfig.transform')}
                  </TabsTrigger>
                )}
                {hasAdvancedConfig && (
                  <TabsTrigger value="advanced" className="data-[state=active]:bg-card data-[state=active]:shadow-sm rounded-lg">
                    {t('componentConfig.advanced', 'Advanced')}
                  </TabsTrigger>
                )}
              </TabsList>

              <TabsContent value="config" className="flex-1 min-h-0 overflow-y-auto p-4 mt-0 bg-muted-20">
                {renderUnifiedConfigSections()}
              </TabsContent>

              {hasDataSource && (
                <TabsContent value="datasource" className="flex-1 min-h-0 flex flex-col overflow-hidden mt-0 bg-muted-20">
                  {dataSourceSection ? (
                    <>
                      <UnifiedDataSourceConfig
                        value={previewDataSource}
                        onChange={handleDataSourceChange}
                        allowedTypes={dataSourceProps?.allowedTypes}
                        multiple={multiple}
                        maxSources={maxSources}
                        suggestedMode={suggestedMode}
                        className="flex-1 min-h-0"
                      />
                      {dataSourceSections.length > 1 && (
                        <div className="p-3 border-t border-border bg-muted-20 shrink-0 max-h-[38%] overflow-y-auto">
                          <div className="rounded-xl border border-border bg-card shadow-xs p-3.5">
                            <ConfigRenderer sections={dataSourceSections.slice(1)} />
                          </div>
                        </div>
                      )}
                    </>
                  ) : (
                    <div className="flex-1 min-h-0 overflow-y-auto p-4">
                      <div className="rounded-xl border border-border bg-card shadow-xs p-3.5">
                        <ConfigRenderer sections={dataSourceSections} />
                      </div>
                    </div>
                  )}
                </TabsContent>
              )}

              {shouldShowDataTransform && (
                <TabsContent value="transform" className="flex-1 min-h-0 overflow-y-auto p-4 mt-0 bg-muted-20">
                  <ConfigSectionCard title={t('componentConfig.transform')} icon={SlidersHorizontal}>
                    <DataTransformConfig
                      dataSource={previewDataSource}
                      onChange={handleDataTransformChange}
                      chartType={toTransformChartType(componentType)}
                    />
                  </ConfigSectionCard>
                </TabsContent>
              )}

              {hasAdvancedConfig && (
                <TabsContent value="advanced" className="flex-1 min-h-0 overflow-y-auto p-4 mt-0 bg-muted-20">
                  <div className="rounded-xl border border-border bg-card shadow-xs p-3.5">
                    <ConfigRenderer sections={advancedSections} />
                  </div>
                </TabsContent>
              )}
            </Tabs>
          </div>
        </div>
      </FullScreenDialogContent>

      <FullScreenDialogFooter>
        <Button variant="outline" onClick={onClose}>
          {t('common.cancel')}
        </Button>
        <Button onClick={handleSaveClick} disabled={saving}>
          {saving ? <Loader2 className="h-4 w-4 mr-2 animate-spin" /> : <Sparkles className="h-4 w-4 mr-2" />}
          {t('common.saveChanges')}
        </Button>
      </FullScreenDialogFooter>
    </FullScreenDialog>
  )
}

interface MobileConfigCardProps {
  title: string
  icon?: React.ComponentType<{ className?: string }>
  isExpanded: boolean
  onToggle: () => void
  children: React.ReactNode
  status?: 'configured' | 'empty'
}

function MobileConfigCard({
  title,
  icon: Icon,
  isExpanded,
  onToggle,
  children,
  status,
}: MobileConfigCardProps) {
  return (
    <div className="overflow-hidden rounded-lg border border-border bg-card">
      <button
        onClick={onToggle}
        className="w-full flex items-center justify-between px-4 py-4 bg-muted-30 hover:bg-muted active:bg-muted-50 transition-colors touch-action-manipulation"
      >
        <div className="flex items-center gap-3">
          {Icon && <Icon className="h-5 w-5 text-muted-foreground" />}
          <span className="font-semibold text-foreground">{title}</span>
        </div>
        <div className="flex items-center gap-2">
          {status === 'configured' && (
            <CheckCircle2 className="h-5 w-5 text-success shrink-0" />
          )}
          <div className="h-8 w-8 rounded-full bg-background flex items-center justify-center shrink-0">
            {isExpanded ? (
              <ChevronUp className="h-4 w-4 text-muted-foreground" />
            ) : (
              <ChevronDown className="h-4 w-4 text-muted-foreground" />
            )}
          </div>
        </div>
      </button>
      {isExpanded && (
        <div className="p-4 bg-background animate-in slide-in-from-top-2 duration-normal border-t border-border">
          {children}
        </div>
      )}
    </div>
  )
}
