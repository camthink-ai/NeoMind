import { Plus, X } from 'lucide-react'
import { generateId } from '@/lib/id'
import { Badge } from '@/components/ui/badge'
import { Button, IconButton } from '@/components/ui/button'
import type {
  DeviceType,
  Extension,
  ExtensionDataSourceInfo,
  TransformDataSourceInfo,
  UnifiedDataSourceInfo,
} from '@/types'
import { RangeConditionCard } from './RangeConditionCard'
import { SimpleConditionCard } from './SimpleConditionCard'
import { getDeviceMetrics, getExtensionMetrics } from './resourceHelpers'
import { buildEntityOptions, type ConditionResourceContext } from './sourceSelectors'
import type { RuleDeviceResource, TranslateFn, UICondition } from './types'

export interface ConditionEditorProps {
  condition: UICondition
  onChange: (c: UICondition | null) => void
  devices: RuleDeviceResource[]
  deviceTypes?: DeviceType[]
  extensions?: Extension[]
  extensionDataSources?: ExtensionDataSourceInfo[]
  transformDataSources?: TransformDataSourceInfo[]
  systemDataSources?: UnifiedDataSourceInfo[]
  aiDataSources?: UnifiedDataSourceInfo[]
  t: TranslateFn
}

export function ConditionEditor({
  condition,
  onChange,
  devices,
  deviceTypes,
  extensions,
  extensionDataSources,
  transformDataSources,
  systemDataSources,
  aiDataSources,
  t,
}: ConditionEditorProps) {
  const context: ConditionResourceContext = {
    devices,
    deviceTypes,
    extensions,
    extensionDataSources,
    transformDataSources,
    systemDataSources,
    aiDataSources,
  }
  const optionGroups = buildEntityOptions(context, t)

  const removeNestedCondition = (index: number) => {
    if (!condition.conditions) return
    onChange({
      ...condition,
      conditions: condition.conditions.filter((_, i) => i !== index),
    })
  }

  const updateNestedCondition = (index: number, updates: Partial<UICondition> | null) => {
    if (!condition.conditions) return
    if (updates === null) {
      removeNestedCondition(index)
      return
    }
    const newConditions = [...condition.conditions]
    newConditions[index] = { ...newConditions[index], ...updates }
    onChange({ ...condition, conditions: newConditions })
  }

  const addNestedCondition = () => {
    const firstDevice = devices[0]
    const firstExtension = extensions?.[0]
    let newCond: UICondition

    if (firstDevice) {
      const metrics = getDeviceMetrics(firstDevice.id, devices, deviceTypes)
      newCond = {
        id: generateId(),
        type: 'simple',
        source_type: 'device',
        device_id: firstDevice.id,
        metric: metrics[0]?.name || 'value',
        operator: '>',
        threshold: 0,
      }
    } else if (firstExtension) {
      const metrics = getExtensionMetrics(
        firstExtension.id,
        extensions || [],
        extensionDataSources || [],
      )
      newCond = {
        id: generateId(),
        type: 'simple',
        source_type: 'extension',
        extension_id: firstExtension.id,
        metric: metrics[0]?.name || 'value',
        operator: '>',
        threshold: 0,
      }
    } else {
      newCond = {
        id: generateId(),
        type: 'simple',
        source_type: 'device',
        operator: '>',
        threshold: 0,
      }
    }

    onChange({
      ...condition,
      conditions: [...(condition.conditions || []), newCond],
    })
  }

  switch (condition.type) {
    case 'simple':
      return (
        <SimpleConditionCard
          condition={condition}
          context={context}
          optionGroups={optionGroups}
          onChange={onChange}
          t={t}
        />
      )
    case 'range':
      return (
        <RangeConditionCard
          condition={condition}
          context={context}
          optionGroups={optionGroups}
          onChange={onChange}
          t={t}
        />
      )
    case 'and':
    case 'or':
    case 'not': {
      const label = condition.type.toUpperCase()
      const description =
        condition.type === 'and'
          ? t('automation:ruleBuilder.allConditionsMustMeet')
          : condition.type === 'or'
            ? t('automation:ruleBuilder.anyConditionMustMeet')
            : t('automation:ruleBuilder.conditionNotMet')

      return (
        <div className="rounded-lg border border-border bg-card p-4">
          <div className="mb-4 flex items-center gap-3">
            <Badge variant="secondary">{label}</Badge>
            <span className="min-w-0 flex-1 text-sm text-muted-foreground">{description}</span>
            <IconButton
              type="button"
              aria-label={t('automation:ruleBuilder.removeCondition')}
              onClick={() => onChange(null)}
            >
              <X className="h-4 w-4" />
            </IconButton>
          </div>

          <div className="space-y-3">
            {condition.conditions?.map((subCond, i) => (
              <div key={subCond.id} className="relative group">
                {i > 0 && (
                  <div className="flex items-center justify-start -mb-2 mt-1">
                    <span className="rounded-md bg-muted px-2.5 py-1 text-xs font-semibold text-muted-foreground">
                      {label}
                    </span>
                  </div>
                )}
                <ConditionEditor
                  condition={subCond}
                  onChange={(c) => updateNestedCondition(i, c)}
                  devices={devices}
                  deviceTypes={deviceTypes}
                  extensions={extensions}
                  extensionDataSources={extensionDataSources}
                  transformDataSources={transformDataSources}
                  systemDataSources={systemDataSources}
                  aiDataSources={aiDataSources}
                  t={t}
                />
              </div>
            ))}

            <div className="pt-2 border-t border-border">
              <Button
                variant="outline"
                size="sm"
                className="w-full border-dashed"
                onClick={addNestedCondition}
              >
                <Plus className="h-4 w-4 mr-1" />
                {t('automation:ruleBuilder.addCondition')}
              </Button>
            </div>
          </div>
        </div>
      )
    }
    default:
      return null
  }
}
