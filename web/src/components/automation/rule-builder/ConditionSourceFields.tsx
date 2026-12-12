import { Field, FieldLabel } from '@/components/ui/field'
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select'
import type { DataSourceType, EntityOption, TranslateFn } from './types'
import { getSelectPlaceholder, getSourceLabel, type EntityOptionGroups } from './sourceSelectors'

interface ConditionSourceFieldsProps {
  sourceType: DataSourceType
  rawSourceType?: DataSourceType
  entityId?: string
  entityOptions: EntityOption[]
  optionGroups: EntityOptionGroups
  onSourceTypeChange: (nextType: DataSourceType) => void
  onEntityChange: (nextEntityId: string) => void
  t: TranslateFn
}

export function ConditionSourceFields({
  sourceType,
  rawSourceType,
  entityId,
  entityOptions,
  optionGroups,
  onSourceTypeChange,
  onEntityChange,
  t,
}: ConditionSourceFieldsProps) {
  const sourceLabel = getSourceLabel(t, rawSourceType)

  return (
    <>
      <Field>
        <FieldLabel>{t('common:type')}</FieldLabel>
        <Select value={sourceType} onValueChange={(v) => onSourceTypeChange(v as DataSourceType)}>
          <SelectTrigger>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="device">{t('automation:ruleBuilder.device')}</SelectItem>
            <SelectItem value="extension">{t('automation:ruleBuilder.extension')}</SelectItem>
            {(optionGroups.transformOptions.length > 0 || sourceType === 'transform') && (
              <SelectItem value="transform">{t('automation:ruleBuilder.transform')}</SelectItem>
            )}
            {(optionGroups.systemOptions.length > 0 || sourceType === 'system') && (
              <SelectItem value="system">{t('automation:ruleBuilder.system')}</SelectItem>
            )}
            {(optionGroups.aiOptions.length > 0 || sourceType === 'ai') && (
              <SelectItem value="ai">{t('automation:ruleBuilder.aiAgent')}</SelectItem>
            )}
          </SelectContent>
        </Select>
      </Field>

      <Field>
        <FieldLabel>{sourceLabel}</FieldLabel>
        <Select value={entityId} onValueChange={onEntityChange}>
          <SelectTrigger>
            <SelectValue placeholder={getSelectPlaceholder(t, rawSourceType)} />
          </SelectTrigger>
          <SelectContent>
            {entityOptions.map((d) => (
              <SelectItem key={d.value} value={d.value}>
                {d.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>
    </>
  )
}
