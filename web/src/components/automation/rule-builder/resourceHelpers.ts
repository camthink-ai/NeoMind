import type {
  DeviceType,
  Extension,
  ExtensionCommandDescriptor,
  ExtensionDataSourceInfo,
  ParameterDefinition,
  TransformDataSourceInfo,
  UnifiedDataSourceInfo,
} from '@/types'
import type { MetricOption, ResourceCommand, RuleDeviceResource } from './types'

export function isExtensionId(id: string): boolean {
  return id.startsWith('extension:')
}

export function getExtensionId(formattedId: string): string {
  return formattedId.replace('extension:', '')
}

export function findDeviceTypeTemplate(
  deviceTypeId: string | undefined,
  deviceTypes?: DeviceType[],
): DeviceType | undefined {
  if (!deviceTypeId || !deviceTypes) return undefined
  return deviceTypes.find((t) => t.device_type === deviceTypeId || t.name === deviceTypeId)
}

/** Resource payloads only carry name/param_type. Templates carry the full definition the device dialog renders. */
export function asParameterDefinitions(parameters: unknown): ParameterDefinition[] | undefined {
  if (!Array.isArray(parameters) || parameters.length === 0) return undefined
  return parameters.map((raw) => {
    const param = raw as ParameterDefinition & { param_type?: string }
    if (param.data_type !== undefined) return param
    const paramType = String(param.param_type ?? 'string').toLowerCase()
    let data_type: ParameterDefinition['data_type'] = 'string'
    if (paramType.includes('bool')) data_type = 'boolean'
    else if (paramType.includes('int')) data_type = 'integer'
    else if (paramType.includes('float') || paramType.includes('number')) data_type = 'float'
    else if (paramType.includes('binary')) data_type = 'binary'
    else if (paramType.includes('array')) data_type = 'array'
    return { ...param, data_type }
  })
}

export function getCommandsForResource(
  id: string,
  devices: RuleDeviceResource[],
  deviceTypes?: DeviceType[],
  extensions?: Extension[],
): ResourceCommand[] {
  if (isExtensionId(id)) {
    const extId = getExtensionId(id)
    const ext = extensions?.find((e) => e.id === extId)
    return (
      ext?.commands?.map((c: ExtensionCommandDescriptor) => ({
        name: c.id,
        description: c.description,
        display_name: c.display_name,
      })) || []
    )
  }

  const device = devices?.find((d) => d.id === id)
  const template = findDeviceTypeTemplate(device?.device_type, deviceTypes)
  if (template?.commands && template.commands.length > 0) {
    return template.commands.map((command) => ({
      name: command.name,
      description: command.llm_hints || '',
      display_name: command.display_name || command.name,
      parameters: command.parameters,
      parameter_groups: command.parameter_groups,
    }))
  }

  return (device?.commands ?? []).map((command) => ({
    name: command.name,
    description: command.description || '',
    display_name: command.display_name,
    parameters: asParameterDefinitions(command.parameters),
    parameter_groups: command.parameter_groups,
  }))
}

export function getDeviceMetrics(
  deviceId: string,
  devices: RuleDeviceResource[],
  deviceTypes?: DeviceType[],
): MetricOption[] {
  const device = devices.find((d) => d.id === deviceId)
  if (!device) return []

  if (device.metrics && Array.isArray(device.metrics)) {
    return device.metrics
  }

  const deviceTypeName = device.device_type || deviceTypes?.[0]?.device_type || ''
  const deviceType = deviceTypes?.find((t) => t.device_type === deviceTypeName)

  return deviceType?.metrics || [{ name: 'value', display_name: 'Value', data_type: 'float' }]
}

export function getExtensionMetrics(
  extensionId: string,
  extensions: Extension[],
  extensionDataSources: ExtensionDataSourceInfo[],
): MetricOption[] {
  const ext = extensions.find((e) => e.id === extensionId)
  if (!ext) return []

  const dataSources = extensionDataSources.filter((ds) => ds.extension_id === extensionId)
  const metricsFromDataSources: MetricOption[] = dataSources.map((ds) => ({
    name: ds.field,
    display_name: ds.display_name,
    data_type: ds.data_type,
    unit: ds.unit,
  }))

  if (ext.metrics && ext.metrics.length > 0) {
    const extMetrics: MetricOption[] = ext.metrics.map((m) => ({
      name: m.name,
      display_name: m.display_name || m.name,
      data_type: m.data_type,
      unit: m.unit,
    }))
    const merged = new Map<string, MetricOption>()
    metricsFromDataSources.forEach((m) => merged.set(m.name, m))
    extMetrics.forEach((m) => merged.set(m.name, m))
    return Array.from(merged.values())
  }

  return metricsFromDataSources
}

export function getTransformMetrics(
  transformId: string,
  transformDataSources: TransformDataSourceInfo[],
): MetricOption[] {
  return transformDataSources
    .filter((ds) => ds.transform_id === transformId)
    .map((ds) => ({
      name: ds.metric_name,
      display_name: ds.display_name,
      data_type: ds.data_type,
      unit: ds.unit,
    }))
}

export function getUnifiedSourceMetrics(
  sourceId: string,
  dataSources: UnifiedDataSourceInfo[],
): MetricOption[] {
  return dataSources
    .filter((ds) => ds.source_name === sourceId)
    .map((ds) => ({
      name: ds.field,
      display_name: ds.field_display_name || ds.field,
      data_type: ds.data_type,
      unit: ds.unit,
    }))
}

export function getMetricDataTypeForResource(
  resourceId: string,
  metricName: string,
  devices: RuleDeviceResource[],
  deviceTypes?: DeviceType[],
  _extensions?: Extension[],
  extensionDataSources?: ExtensionDataSourceInfo[],
): string {
  if (
    metricName === '__last_seen_age_secs' ||
    metricName === '__online' ||
    metricName === '__transport_connected'
  ) {
    return 'float'
  }

  if (isExtensionId(resourceId)) {
    const extId = getExtensionId(resourceId)
    const ds = extensionDataSources?.find(
      (d) => d.extension_id === extId && `${d.command}.${d.field}` === metricName,
    )
    return ds ? ds.data_type : 'string'
  }

  const device = devices?.find((d) => d.id === resourceId)
  if (device?.metrics) {
    const metric = device.metrics.find((m) => m.name === metricName)
    if (metric) return metric.data_type
  }

  if (device && deviceTypes) {
    const dt = deviceTypes.find((t) => t.name === device.device_type)
    const metric = dt?.metrics?.find((m) => m.name === metricName)
    if (metric) return metric.data_type || 'string'
  }

  return 'string'
}
