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
  getBooleanOperators,
  getComparisonOperators,
  getMetricsForCondition,
  getMetricsForTypeAndEntity,
  getMetricsWithFallback,
  getOptionsWithFallback,
  getSelectFirstPlaceholder,
  isBinaryStatusMetric,
  resolveConditionMetricDataType,
  type ConditionResourceContext,
  type EntityOptionGroups,
} from './sourceSelectors'
import type { DataSourceType, TranslateFn, UICondition } from './types'

interface SimpleConditionCardProps {
  condition: UICondition
  context: ConditionResourceContext
  optionGroups: EntityOptionGroups
  onChange: (c: UICondition | null) => void
  t: TranslateFn
}

export function SimpleConditionCard({
  condition,
  context,
  optionGroups,
  onChange,
  t,
}: SimpleConditionCardProps) {
  const rawMetrics = getMetricsForCondition(context, condition)
  const entityId = getConditionEntityId(condition)
  const hasValidId = !!entityId
  const st = condition.source_type || 'device'
  const metrics = getMetricsWithFallback(rawMetrics, st, condition.metric, 'simple')
  const entityOptions = getOptionsWithFallback(optionGroups, st, entityId)

  const metricDataType = resolveConditionMetricDataType(context, condition, condition.metric)
  const isBinaryMetric = isBinaryStatusMetric(condition.metric)
  const availableOperators = isBinaryMetric
    ? getBooleanOperators(t)
    : getComparisonOperators(t, metricDataType)

  const isStringType = metricDataType === 'string'
  const isBooleanType = metricDataType === 'boolean'
  const isNumericType = ['integer', 'float'].includes(metricDataType)

  const canSelectMetric =
    hasValidId && (metrics.length > 0 || st === 'device' || st === 'extension' || !!condition.metric)

  const renderValueInput = () => {
    if (isBooleanType) {
      return (
        <Select
          value={condition.threshold_value ?? String(condition.threshold ?? '')}
          onValueChange={(v) => {
            onChange({
              ...condition,
              threshold: v === 'true' ? 1 : 0,
              threshold_value: v,
            })
          }}
        >
          <SelectTrigger>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="true">true</SelectItem>
            <SelectItem value="false">false</SelectItem>
          </SelectContent>
        </Select>
      )
    }

    if (isStringType || !isNumericType) {
      return (
        <Input
          type="text"
          value={condition.threshold_value ?? String(condition.threshold ?? '')}
          onChange={(e) => onChange({ ...condition, threshold_value: e.target.value })}
          className="w-full"
          disabled={!hasValidId}
        />
      )
    }

    return (
      <Input
        type="number"
        value={condition.threshold ?? ''}
        onChange={(e) =>
          onChange({
            ...condition,
            threshold: parseFloat(e.target.value) || 0,
            threshold_value: undefined,
          })
        }
        className="w-full"
        disabled={!hasValidId}
      />
    )
  }

  return (
    <div className="rounded-lg border border-border bg-card p-4">
      <div className="mb-4 flex items-center justify-between gap-3">
        <p className="text-sm font-medium">{t('automation:ruleBuilder.simpleCondition')}</p>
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
            onChange({
              ...condition,
              ...withConditionEntityId(v, undefined),
              metric: undefined,
              threshold_value: undefined,
            })
          }}
          onEntityChange={(v) => {
            const newMetrics = getMetricsForTypeAndEntity(context, st, v)
            const nextMetric =
              newMetrics[0]?.name || (st === 'device' || st === 'extension' ? '__online' : 'value')
            const binaryNext = isBinaryStatusMetric(nextMetric)
            const nextOperator = binaryNext
              ? condition.operator === '==' || condition.operator === '!='
                ? condition.operator
                : '=='
              : condition.operator
            const nextThreshold =
              binaryNext && condition.threshold !== 0 && condition.threshold !== 1
                ? 0
                : condition.threshold
            const newDataType = resolveConditionMetricDataType(context, condition, nextMetric)
            const isNumOrBinary = binaryNext || ['integer', 'float'].includes(newDataType)
            onChange({
              ...condition,
              ...withConditionEntityId(st, v),
              metric: nextMetric,
              operator: nextOperator,
              threshold: nextThreshold,
              ...(isNumOrBinary ? { threshold_value: undefined } : {}),
            })
          }}
          t={t}
        />

        <Field>
          <FieldLabel>{t('automation:metric')}</FieldLabel>
          {canSelectMetric ? (
            <Select
              value={condition.metric}
              onValueChange={(v) => {
                const newDataType = resolveConditionMetricDataType(context, condition, v)
                const binaryNext = isBinaryStatusMetric(v)
                const allowedOps = (
                  binaryNext ? getBooleanOperators(t) : getComparisonOperators(t, newDataType)
                ).map((o) => o.value)
                const nextOperator = (
                  condition.operator && allowedOps.includes(condition.operator)
                    ? condition.operator
                    : allowedOps[0]
                )!
                const nextThreshold =
                  binaryNext && condition.threshold !== 0 && condition.threshold !== 1
                    ? 0
                    : condition.threshold
                const isNumOrBinary = binaryNext || ['integer', 'float'].includes(newDataType)
                onChange({
                  ...condition,
                  metric: v,
                  operator: nextOperator,
                  threshold: nextThreshold,
                  ...(isNumOrBinary ? { threshold_value: undefined } : {}),
                })
              }}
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
                    <SelectItem value="__online">
                      {t('automation:ruleBuilder.virtualOnlineStatus')}
                    </SelectItem>
                    <SelectItem value="__transport_connected">
                      {t('automation:ruleBuilder.virtualTransportConnected')}
                    </SelectItem>
                    <SelectItem value="__last_seen_age_secs">
                      {t('automation:ruleBuilder.virtualLastSeenAge')}
                    </SelectItem>
                  </SelectGroup>
                )}
                {st === 'extension' && (
                  <SelectGroup>
                    <SelectLabel className="text-muted-foreground">
                      {t('automation:ruleBuilder.systemMetrics')}
                    </SelectLabel>
                    <SelectItem value="__online">
                      {t('automation:ruleBuilder.virtualOnlineStatus')}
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
          <FieldLabel>{t('automation:operator')}</FieldLabel>
          <Select
            value={condition.operator}
            onValueChange={(v) => onChange({ ...condition, operator: v })}
            disabled={!hasValidId}
          >
            <SelectTrigger>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {availableOperators.map((o) => (
                <SelectItem key={o.value} value={o.value}>
                  {o.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>

        <Field className="sm:col-span-2">
          <FieldLabel>{t('automation:threshold')}</FieldLabel>
          {renderValueInput()}
        </Field>
      </div>
    </div>
  )
}
