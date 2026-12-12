import type {
  Rule,
  RuleCondition,
  RuleAction,
  DeviceType,
  Extension,
  ExtensionDataSourceInfo,
  TransformDataSourceInfo,
  UnifiedDataSourceInfo,
  ParameterDefinition,
  ParameterGroup,
} from '@/types'

export interface RuleDeviceResource {
  id: string
  name: string
  device_type: string
  metrics?: Array<{ name: string; data_type: string; unit?: string | null; display_name?: string }>
  commands?: Array<{
    name: string
    description: string
    display_name?: string
    parameters?: unknown
    parameter_groups?: ParameterGroup[]
  }>
  online?: boolean
}

export interface RuleBuilderResources {
  devices: RuleDeviceResource[]
  deviceTypes?: DeviceType[]
  extensions?: Extension[]
  extensionDataSources?: ExtensionDataSourceInfo[]
  transformDataSources?: TransformDataSourceInfo[]
  systemDataSources?: UnifiedDataSourceInfo[]
  aiDataSources?: UnifiedDataSourceInfo[]
  messageChannels?: Array<{ name: string; type: string; enabled: boolean }>
  agents?: Array<{ id: string; name: string }>
}

export interface RuleBuilderProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  rule?: Rule
  onSave: (rule: Partial<Rule>) => Promise<void>
  resources?: RuleBuilderResources
}

export interface ResourceCommand {
  name: string
  description: string
  display_name?: string
  parameters?: ParameterDefinition[]
  parameter_groups?: ParameterGroup[]
}

export type ConditionType = 'simple' | 'range' | 'and' | 'or' | 'not'
export type DataSourceType = 'device' | 'extension' | 'transform' | 'system' | 'ai'

export interface UICondition {
  id: string
  type: ConditionType
  source_type?: DataSourceType
  device_id?: string
  extension_id?: string
  transform_id?: string
  system_id?: string
  ai_id?: string
  metric?: string
  operator?: string
  threshold?: number
  threshold_value?: string
  range_min?: number
  range_max?: number
  conditions?: UICondition[]
}

export interface FormErrors {
  name?: string
  condition?: string[]
  actions?: Record<number, string>
  cron?: string
}

export type TriggerType = 'data_change' | 'schedule' | 'manual'
export type DurationUnit = 'seconds' | 'minutes' | 'hours'

export interface CronTemplate {
  id: string
  label: string
  expression: string
  description: string
  iconKind: 'timer' | 'clock' | 'calendar'
}

/** A RuleAction carrying the builder's transient React-key field. The
 *  builder round-trips these in its local state and strips `_key` at save. */
export type UIAction = RuleAction & { _key?: string }

export interface EntityOption {
  value: string
  label: string
  type: DataSourceType
}

export interface MetricOption {
  name: string
  display_name?: string
  data_type?: string
  unit?: string | null
}

export type TranslateFn = (key: string) => string

export interface RestoredRuleState {
  name: string
  description: string
  enabled: boolean
  tags: string[]
  triggerType: TriggerType
  cronExpression: string
  selectedCronTemplate: string
  condition: UICondition | null
  actions: RuleAction[]
  forDuration: number
  forUnit: DurationUnit
  cooldownValue: number
  cooldownUnit: DurationUnit
  parsedCondition: RuleCondition | undefined
}
