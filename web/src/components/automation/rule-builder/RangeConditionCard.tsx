import { X } from 'lucide-react'
import { IconButton } from '@/components/ui/button'
import { Field, FieldLabel } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectLabel,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import { ConditionSourceFields } from './ConditionSourceFields'
import { getConditionEntityId, withConditionEntityId } from './conditionHelpers'
import {
  getMetricsForCondition,
  getMetricsForTypeAndEntity,
  getMetricsWithFallback,
  getOptionsWithFallback,
  getSelectFirstPlaceholder,
  type ConditionResourceContext,
  type EntityOptionGroups,
} from './sourceSelectors'
import type { DataSourceType, TranslateFn, UICondition } from './types'

interface RangeConditionCardProps {
  condition: UICondition
  context: ConditionResourceContext
  optionGroups: EntityOptionGroups
  onChange: (c: UICondition | null) => void
  t: TranslateFn
}

export function RangeConditionCard({
  condition,
  context,
  optionGroups,
  onChange,
  t,
}: RangeConditionCardProps) {
  const rawMetrics = getMetricsForCondition(context, condition)
  const entityId = getConditionEntityId(condition)
  const hasValidId = !!entityId
  const st = condition.source_type || 'device'
  const metrics = getMetricsWithFallback(rawMetrics, st, condition.metric, 'range')
  const entityOptions = getOptionsWithFallback(optionGroups, st, entityId)

  return (
    <div className="rounded-lg border border-border bg-card p-4">
      <div className="mb-4 flex items-center justify-between gap-3">
        <p className="text-sm font-medium">{t('automation:ruleBuilder.rangeCondition')}</p>
        <IconButton
          type="button"
          aria-label={t('automation:ruleBuilder.removeCondition')}
          onClick={() => onChange(null)}
        >
          <X className="h-4 w-4" />
        </IconButton>
      </div>
      <div className="grid gap-4 sm:grid-cols-2">
        <ConditionSourceFields
          sourceType={st}
          rawSourceType={condition.source_type}
          entityId={entityId}
          entityOptions={entityOptions}
          optionGroups={optionGroups}
          onSourceTypeChange={(v: DataSourceType) => {
            onChange({ ...condition, ...withConditionEntityId(v, undefined), metric: undefined })
          }}
          onEntityChange={(v) => {
            const newMetrics = getMetricsForTypeAndEntity(context, st, v)
            onChange({
              ...condition,
              ...withConditionEntityId(st, v),
              metric: newMetrics[0]?.name || 'value',
            })
          }}
          t={t}
        />

        <Field className="sm:col-span-2">
          <FieldLabel>{t('automation:metric')}</FieldLabel>
          {hasValidId && (metrics.length > 0 || st === 'device' || !!condition.metric) ? (
            <Select
              value={condition.metric}
              onValueChange={(v) => onChange({ ...condition, metric: v })}
            >
              <SelectTrigger>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {metrics.map((m) => (
                  <SelectItem key={m.name} value={m.name}>
                    {m.display_name || m.name}
                  </SelectItem>
                ))}
                {st === 'device' && (
                  <SelectGroup>
                    <SelectLabel className="text-muted-foreground">
                      {t('automation:ruleBuilder.systemMetrics')}
                    </SelectLabel>
                    <SelectItem value="__last_seen_age_secs">
                      {t('automation:ruleBuilder.virtualLastSeenAge')}
                    </SelectItem>
                  </SelectGroup>
                )}
              </SelectContent>
            </Select>
          ) : (
            <p className="flex h-10 items-center text-sm text-muted-foreground">
              {getSelectFirstPlaceholder(t, condition.source_type)}
            </p>
          )}
        </Field>

        <Field>
          <FieldLabel>{t('automation:ruleBuilder.minPlaceholder')}</FieldLabel>
          <Input
            type="number"
            value={condition.range_min}
            onChange={(e) =>
              onChange({ ...condition, range_min: parseFloat(e.target.value) || 0 })
            }
            placeholder={t('automation:ruleBuilder.minPlaceholder')}
            disabled={!hasValidId}
          />
        </Field>
        <Field>
          <FieldLabel>{t('automation:ruleBuilder.maxPlaceholder')}</FieldLabel>
          <Input
            type="number"
            value={condition.range_max}
            onChange={(e) =>
              onChange({ ...condition, range_max: parseFloat(e.target.value) || 0 })
            }
            placeholder={t('automation:ruleBuilder.maxPlaceholder')}
            disabled={!hasValidId}
          />
        </Field>
      </div>
    </div>
  )
}
