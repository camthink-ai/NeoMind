import type { ExtensionCommandInfo } from './types'

export interface CodeTemplate {
  key: string
  nameKey: string
  code: string
}

export const CODE_TEMPLATES: CodeTemplate[] = [
  {
    key: 'simple',
    nameKey: 'templates.simple',
    code: "// Device metric: input.temperature (Celsius)\nreturn {\n  temp_f: (input.temperature || 0) * 9 / 5 + 32,\n  status: (input.temperature || 0) > 30 ? 'hot' : 'normal'\n};",
  },
  {
    key: 'extensionOnly',
    nameKey: 'templates.extensionOnly',
    code: "// Use extension data from selected sources\n// Access via: input.extensions.{ext_id}.{command}.{field}\nconst ext = input.extensions || {};\n\n// Example: weather extension data\nconst weather = ext.weather?.get_current || {};\nreturn {\n  outdoor_temp: weather.temp_f || 0,\n  condition: weather.condition || 'unknown',\n  has_data: Object.keys(weather).length > 0\n};",
  },
  {
    key: 'combined',
    nameKey: 'templates.combined',
    code: "// Combine device metrics and extension data\nconst deviceTemp = input.temperature || 0;\nconst ext = input.extensions || {};\n\n// Get extension data (check if exists first)\nconst extData = ext[Object.keys(ext)[0]] || {};\nconst firstCommand = extData[Object.keys(extData)[0]] || {};\nconst extTemp = firstCommand.temp_f || deviceTemp;\n\nreturn {\n  // Average of device and extension temperature\n  temp_avg: (deviceTemp + extTemp * 5/9) / 2,\n  // Status based on combined reading\n  is_hot: deviceTemp > 30 || extTemp > 90,\n  // Difference\n  temp_diff: Math.abs(deviceTemp - extTemp * 5 / 9)\n};",
  },
  {
    key: 'batteryStatus',
    nameKey: 'templates.batteryStatus',
    code: "// Battery level status calculation\nconst battery = input.battery || input.batt || input.level || 0;\nreturn {\n  battery_percent: Math.min(100, Math.max(0, battery)),\n  battery_status: battery > 80 ? 'good' : battery > 20 ? 'medium' : 'low',\n  needs_charging: battery < 20\n};",
  },
  {
    key: 'statusCheck',
    nameKey: 'templates.statusCheck',
    code: "// Multi-level status check\nconst value = input.value || input.val || input.temperature || 0;\nreturn {\n  status: value > 100 ? 'critical' : value > 80 ? 'warning' : 'normal',\n  is_alert: value > 100,\n  severity: value > 100 ? 3 : value > 80 ? 2 : 1,\n  normalized: Math.min(100, Math.max(0, value))\n};",
  },
  {
    key: 'passThrough',
    nameKey: 'templates.passThrough',
    code: '// Pass through all input data unchanged\nreturn input;',
  },
  {
    key: 'extensionInvoke',
    nameKey: 'templates.extensionInvoke',
    code: "// Call an extension action to process data\n// Replace {extension_id} and {command} with actual values\n// Click on an action in the Variables Panel to auto-generate code\nconst result = extensions_invoke('{extension_id}', '{command}', {\n  data: input,\n})\n\nreturn result",
  },
]

export function extractParametersFromSchema(
  schema: Record<string, unknown> | undefined,
): ExtensionCommandInfo['parameters'] {
  if (!schema || typeof schema !== 'object') return []
  const params: ExtensionCommandInfo['parameters'] = []
  const properties = schema.properties as Record<string, unknown> | undefined
  const required = (schema.required as string[]) || []
  if (!properties) return params
  for (const [name, propSchema] of Object.entries(properties)) {
    if (typeof propSchema !== 'object' || propSchema === null) continue
    const prop = propSchema as Record<string, unknown>
    let dataType = 'string'
    const type = prop.type as string | undefined
    if (type === 'number' || type === 'integer') dataType = 'number'
    else if (type === 'boolean') dataType = 'boolean'
    else if (type === 'array') dataType = 'array'
    else if (type === 'object') dataType = 'object'
    params.push({
      name,
      display_name: (prop.title as string) || name,
      data_type: dataType,
      required: required.includes(name),
      default_value: prop.default,
      description: prop.description as string | undefined,
    })
  }
  return params
}

export function getTypeColor(type: string): string {
  switch (type) {
    case 'number':
    case 'integer':
    case 'float':
      return 'text-info'
    case 'string':
      return 'text-success'
    case 'boolean':
      return 'text-accent-purple'
    case 'object':
      return 'text-accent-orange'
    case 'array':
      return 'text-accent-cyan'
    case 'binary':
      return 'text-warning'
    default:
      return 'text-muted-foreground'
  }
}

export function getTypeIcon(type: string): string {
  switch (type) {
    case 'number':
    case 'integer':
    case 'float':
      return '#'
    case 'string':
      return '"'
    case 'boolean':
      return 'TF'
    case 'object':
      return '{}'
    case 'array':
      return '[]'
    case 'binary':
      return 'BIN'
    default:
      return '?'
  }
}
