import type {
  DeviceType,
  Extension,
  ExtensionDataSourceInfo,
  TransformDataSourceInfo,
  UnifiedDataSourceInfo,
} from '@/types'
import {
  getDeviceMetrics,
  getExtensionMetrics,
  getMetricDataTypeForResource,
  getTransformMetrics,
  getUnifiedSourceMetrics,
} from './resourceHelpers'
import type {
  DataSourceType,
  EntityOption,
  MetricOption,
  RuleDeviceResource,
  TranslateFn,
  UICondition,
} from './types'

export const getNumericOperators = (t: TranslateFn) => [
  { value: '>', label: t('automation:operators.greaterThan') },
  { value: '<', label: t('automation:operators.lessThan') },
  { value: '>=', label: t('automation:operators.greaterThanOrEqual') },
  { value: '<=', label: t('automation:operators.lessThanOrEqual') },
]

export const getStringOperators = (t: TranslateFn) => [
  { value: '==', label: t('automation:operators.equal') },
  { value: '!=', label: t('automation:operators.notEqual') },
  { value: 'contains', label: t('automation:operators.contains') },
  { value: 'starts_with', label: t('automation:operators.startsWith') },
  { value: 'ends_with', label: t('automation:operators.endsWith') },
  { value: 'regex', label: t('automation:operators.regex') },
]

export const getBooleanOperators = (t: TranslateFn) => [
  { value: '==', label: t('automation:operators.equal') },
  { value: '!=', label: t('automation:operators.notEqual') },
]

export const getComparisonOperators = (t: TranslateFn, dataType?: string) => {
  if (dataType === 'string') return getStringOperators(t)
  if (dataType === 'boolean') return getBooleanOperators(t)
  return [
    ...getNumericOperators(t),
    { value: '==', label: t('automation:operators.equal') },
    { value: '!=', label: t('automation:operators.notEqual') },
  ]
}

export function isBinaryStatusMetric(metricName?: string): boolean {
  return metricName === '__online' || metricName === '__transport_connected'
}

export interface ConditionResourceContext {
  devices: RuleDeviceResource[]
  deviceTypes?: DeviceType[]
  extensions?: Extension[]
  extensionDataSources?: ExtensionDataSourceInfo[]
  transformDataSources?: TransformDataSourceInfo[]
  systemDataSources?: UnifiedDataSourceInfo[]
  aiDataSources?: UnifiedDataSourceInfo[]
}

export interface EntityOptionGroups {
  deviceOptions: EntityOption[]
  extensionOptions: EntityOption[]
  transformOptions: EntityOption[]
  systemOptions: EntityOption[]
  aiOptions: EntityOption[]
}

export function buildEntityOptions(
  ctx: ConditionResourceContext,
  t: TranslateFn,
): EntityOptionGroups {
  const deviceOptions: EntityOption[] = ctx.devices.map((d) => ({
    value: d.id,
    label: d.name,
    type: 'device',
  }))

  const extensionOptions: EntityOption[] = (ctx.extensions || []).map((ext) => ({
    value: ext.id,
    label: `${ext.name} (${t('automation:ruleBuilder.extension')})`,
    type: 'extension',
  }))

  const seenTransforms = new Map<string, string>()
  for (const ds of ctx.transformDataSources || []) {
    if (!seenTransforms.has(ds.transform_id)) {
      seenTransforms.set(ds.transform_id, ds.transform_name)
    }
  }
  const transformOptions: EntityOption[] = Array.from(seenTransforms.entries()).map(([id, name]) => ({
    value: id,
    label: `${name} (${t('automation:ruleBuilder.transform')})`,
    type: 'transform',
  }))

  const seenSystems = new Map<string, string>()
  for (const ds of ctx.systemDataSources || []) {
    if (!seenSystems.has(ds.source_name)) {
      seenSystems.set(ds.source_name, ds.source_display_name || ds.source_name)
    }
  }
  const systemOptions: EntityOption[] = Array.from(seenSystems.entries()).map(([id, label]) => ({
    value: id,
    label,
    type: 'system',
  }))

  const seenAi = new Map<string, string>()
  for (const ds of ctx.aiDataSources || []) {
    if (!seenAi.has(ds.source_name)) {
      seenAi.set(ds.source_name, ds.source_display_name || ds.source_name)
    }
  }
  const aiOptions: EntityOption[] = Array.from(seenAi.entries()).map(([id, label]) => ({
    value: id,
    label,
    type: 'ai',
  }))

  return { deviceOptions, extensionOptions, transformOptions, systemOptions, aiOptions }
}

export function getOptionsForType(
  groups: EntityOptionGroups,
  st?: DataSourceType,
): EntityOption[] {
  if (st === 'extension') return groups.extensionOptions
  if (st === 'transform') return groups.transformOptions
  if (st === 'system') return groups.systemOptions
  if (st === 'ai') return groups.aiOptions
  return groups.deviceOptions
}

export function getOptionsWithFallback(
  groups: EntityOptionGroups,
  st: DataSourceType | undefined,
  currentId?: string,
): EntityOption[] {
  const base = getOptionsForType(groups, st)
  if (currentId && !base.some((d) => d.value === currentId)) {
    return [...base, { value: currentId, label: currentId, type: st || 'device' }]
  }
  return base
}

export function getMetricsForTypeAndEntity(
  ctx: ConditionResourceContext,
  st: DataSourceType,
  entityId: string,
): MetricOption[] {
  if (st === 'extension') {
    return getExtensionMetrics(entityId, ctx.extensions || [], ctx.extensionDataSources || [])
  }
  if (st === 'transform') {
    return getTransformMetrics(entityId, ctx.transformDataSources || [])
  }
  if (st === 'system') {
    return getUnifiedSourceMetrics(entityId, ctx.systemDataSources || [])
  }
  if (st === 'ai') {
    return getUnifiedSourceMetrics(entityId, ctx.aiDataSources || [])
  }
  return getDeviceMetrics(entityId, ctx.devices, ctx.deviceTypes)
}

export function getMetricsForCondition(
  ctx: ConditionResourceContext,
  cond: UICondition,
): MetricOption[] {
  const st = cond.source_type || 'device'
  if (st === 'extension' && cond.extension_id) {
    return getExtensionMetrics(cond.extension_id, ctx.extensions || [], ctx.extensionDataSources || [])
  }
  if (st === 'transform' && cond.transform_id) {
    return getTransformMetrics(cond.transform_id, ctx.transformDataSources || [])
  }
  if (st === 'system' && cond.system_id) {
    return getUnifiedSourceMetrics(cond.system_id, ctx.systemDataSources || [])
  }
  if (st === 'ai' && cond.ai_id) {
    return getUnifiedSourceMetrics(cond.ai_id, ctx.aiDataSources || [])
  }
  if (st === 'device' && cond.device_id) {
    return getDeviceMetrics(cond.device_id, ctx.devices, ctx.deviceTypes)
  }
  return []
}

export function getMetricsWithFallback(
  metrics: MetricOption[],
  st: DataSourceType,
  currentMetric: string | undefined,
  mode: 'simple' | 'range',
): MetricOption[] {
  if (!currentMetric || metrics.some((m) => m.name === currentMetric)) return metrics
  const hasBuiltinItem =
    (mode === 'simple' &&
      st === 'device' &&
      (currentMetric === '__online' ||
        currentMetric === '__transport_connected' ||
        currentMetric === '__last_seen_age_secs')) ||
    (mode === 'simple' && st === 'extension' && currentMetric === '__online') ||
    (mode === 'range' && st === 'device' && currentMetric === '__last_seen_age_secs')
  if (hasBuiltinItem) return metrics
  return [...metrics, { name: currentMetric, display_name: currentMetric }]
}

export function resolveConditionMetricDataType(
  ctx: ConditionResourceContext,
  cond: UICondition,
  metricName: string | undefined,
): string {
  if (!metricName) return 'float'
  if (
    metricName === '__online' ||
    metricName === '__transport_connected' ||
    metricName === '__last_seen_age_secs'
  ) {
    return 'float'
  }
  const st = cond.source_type || 'device'
  if (st === 'extension' && cond.extension_id) {
    return (
      ctx.extensionDataSources?.find(
        (ds) => ds.extension_id === cond.extension_id && ds.field === metricName,
      )?.data_type || 'float'
    )
  }
  if (st === 'transform' && cond.transform_id) {
    return (
      ctx.transformDataSources?.find(
        (ds) => ds.transform_id === cond.transform_id && ds.metric_name === metricName,
      )?.data_type || 'float'
    )
  }
  if (st === 'system' && cond.system_id) {
    return (
      ctx.systemDataSources?.find(
        (ds) => ds.source_name === cond.system_id && ds.field === metricName,
      )?.data_type || 'float'
    )
  }
  if (st === 'ai' && cond.ai_id) {
    return (
      ctx.aiDataSources?.find(
        (ds) => ds.source_name === cond.ai_id && ds.field === metricName,
      )?.data_type || 'string'
    )
  }
  if (st === 'device' && cond.device_id) {
    return getMetricDataTypeForResource(
      cond.device_id,
      metricName,
      ctx.devices,
      ctx.deviceTypes,
      ctx.extensions,
      ctx.extensionDataSources,
    )
  }
  return 'float'
}

export function getSourceLabel(t: TranslateFn, st?: DataSourceType): string {
  if (st === 'extension') return t('automation:ruleBuilder.extension')
  if (st === 'transform') return t('automation:ruleBuilder.transform')
  if (st === 'system') return t('automation:ruleBuilder.system')
  if (st === 'ai') return t('automation:ruleBuilder.aiAgent')
  return t('automation:ruleBuilder.device')
}

export function getSelectPlaceholder(t: TranslateFn, st?: DataSourceType): string {
  if (st === 'extension') return t('automation:ruleBuilder.selectExtension')
  if (st === 'transform') return t('automation:ruleBuilder.selectTransform')
  if (st === 'system') return t('automation:ruleBuilder.selectSystem')
  if (st === 'ai') return t('automation:ruleBuilder.selectAiAgent')
  return t('automation:ruleBuilder.selectDevice')
}

export function getSelectFirstPlaceholder(t: TranslateFn, st?: DataSourceType): string {
  if (st === 'extension') return t('automation:ruleBuilder.selectExtensionFirst')
  if (st === 'transform') return t('automation:ruleBuilder.selectTransformFirst')
  if (st === 'system') return t('automation:ruleBuilder.selectSystemFirst')
  if (st === 'ai') return t('automation:ruleBuilder.selectAiAgentFirst')
  return t('automation:ruleBuilder.selectDeviceFirst')
}
