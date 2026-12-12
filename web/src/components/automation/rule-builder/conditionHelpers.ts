import { generateId } from '@/lib/id'
import type { RuleCondition } from '@/types'
import type { DataSourceType, UICondition } from './types'

export function getConditionEntityId(
  cond: Pick<
    UICondition,
    'source_type' | 'device_id' | 'extension_id' | 'transform_id' | 'system_id' | 'ai_id'
  >,
): string | undefined {
  switch (cond.source_type) {
    case 'extension':
      return cond.extension_id
    case 'transform':
      return cond.transform_id
    case 'system':
      return cond.system_id
    case 'ai':
      return cond.ai_id
    default:
      return cond.device_id
  }
}

export function buildConditionSourceId(cond: UICondition): string {
  const st = cond.source_type || 'device'
  const id = getConditionEntityId(cond) || ''
  return `${st}:${id}:${cond.metric || 'value'}`
}

export function withConditionEntityId(
  sourceType: DataSourceType,
  entityId?: string,
): Partial<UICondition> {
  return {
    source_type: sourceType,
    device_id: sourceType === 'device' ? entityId : undefined,
    extension_id: sourceType === 'extension' ? entityId : undefined,
    transform_id: sourceType === 'transform' ? entityId : undefined,
    system_id: sourceType === 'system' ? entityId : undefined,
    ai_id: sourceType === 'ai' ? entityId : undefined,
  }
}

/** True if the condition tree references the periodic-poll virtual metric
 *  (`__last_seen_age_secs`). Event-driven `__online` does not enforce the 60s
 *  cooldown floor. */
export function conditionUsesVirtualMetric(condition: UICondition | null): boolean {
  if (!condition) return false
  if (condition.metric === '__last_seen_age_secs') return true
  return (condition.conditions || []).some((c) => conditionUsesVirtualMetric(c))
}

export function getNextExecutionTime(cronExpression: string): Date | null {
  try {
    const parts = cronExpression.trim().split(/\s+/)
    if (parts.length !== 5) return null

    const [minute, hour, dayOfMonth, month, dayOfWeek] = parts
    const now = new Date()
    const next = new Date(now)

    if (
      minute === '*' &&
      hour === '*' &&
      dayOfMonth === '*' &&
      month === '*' &&
      dayOfWeek === '*'
    ) {
      next.setSeconds(next.getSeconds() + 60)
      return next
    }

    if (minute.startsWith('*/')) {
      const interval = parseInt(minute.slice(2))
      next.setMinutes(next.getMinutes() + (interval - (next.getMinutes() % interval)))
    } else if (minute !== '*') {
      const targetMin = parseInt(minute)
      if (next.getMinutes() >= targetMin) {
        next.setHours(next.getHours() + 1)
      }
      next.setMinutes(targetMin)
    }

    if (hour !== '*' && !minute.startsWith('*/')) {
      const targetHour = parseInt(hour)
      if (next.getHours() >= targetHour) {
        next.setDate(next.getDate() + 1)
      }
      next.setHours(targetHour)
    }

    return next
  } catch {
    return null
  }
}

export function uiConditionToRuleCondition(cond: UICondition): RuleCondition {
  switch (cond.type) {
    case 'simple': {
      const op = cond.operator || '>'
      const stringOnlyOps = ['contains', 'starts_with', 'ends_with', 'regex']
      const sourceId = buildConditionSourceId(cond)

      if (stringOnlyOps.includes(op)) {
        return {
          condition_type: 'comparison',
          source: sourceId,
          operator: op,
          threshold: 0,
          threshold_value: cond.threshold_value ?? '',
        }
      }

      const strVal = cond.threshold_value
      if (
        (op === '==' || op === '!=') &&
        strVal !== undefined &&
        strVal !== '' &&
        isNaN(Number(strVal))
      ) {
        return {
          condition_type: 'comparison',
          source: sourceId,
          operator: op,
          threshold: 0,
          threshold_value: strVal,
        }
      }

      const thresholdValue =
        cond.threshold_value !== undefined ? Number(cond.threshold_value) || 0 : (cond.threshold ?? 0)

      return {
        condition_type: 'comparison',
        source: sourceId,
        operator: op,
        threshold: thresholdValue,
      }
    }
    case 'range': {
      return {
        condition_type: 'range',
        source: buildConditionSourceId(cond),
        min: cond.range_min,
        max: cond.range_max,
      }
    }
    case 'and':
    case 'or':
    case 'not':
      return {
        condition_type: 'logical',
        operator: cond.type,
        conditions: cond.conditions?.map(uiConditionToRuleCondition) || [],
      }
    default:
      return {
        condition_type: 'comparison',
        source: 'device::value',
        operator: '>',
        threshold: 0,
      }
  }
}

export function ruleConditionToUiCondition(ruleCond?: RuleCondition): UICondition {
  if (!ruleCond) {
    return {
      id: generateId(),
      type: 'simple',
      source_type: 'device',
      device_id: '',
      metric: 'value',
      operator: '>',
      threshold: 0,
    }
  }

  if ('conditions' in ruleCond && Array.isArray(ruleCond.conditions)) {
    const op = ruleCond.operator
    if (op === 'and' || op === 'or') {
      return {
        id: generateId(),
        type: op,
        source_type: undefined,
        conditions: (ruleCond.conditions || []).map((c) => ruleConditionToUiCondition(c)),
      }
    }
    if (op === 'not') {
      return {
        id: generateId(),
        type: 'not',
        source_type: undefined,
        conditions: [ruleConditionToUiCondition(ruleCond.conditions?.[0])].filter(Boolean),
      }
    }
  }

  const sourceStr = ruleCond.source || ''
  const sourceParts = sourceStr.split(':')
  const rawType = sourceParts[0]
  const sourceType: DataSourceType =
    rawType === 'extension' || rawType === 'transform' || rawType === 'system' || rawType === 'ai'
      ? rawType
      : 'device'
  const sourceId = sourceParts[1] || ''
  const sourceField = sourceParts.length >= 3 ? sourceParts.slice(2).join(':') : 'value'

  if (ruleCond.condition_type === 'range' || ('min' in ruleCond && ruleCond.min !== undefined)) {
    return {
      id: generateId(),
      type: 'range',
      ...withConditionEntityId(sourceType, sourceId),
      metric: sourceField,
      range_min: ruleCond.min,
      range_max: ruleCond.max,
    }
  }

  const thresholdValue = ruleCond.threshold
  const isStringThreshold = typeof thresholdValue === 'string'
  const apiThresholdValue = ruleCond.threshold_value as string | undefined

  return {
    id: generateId(),
    type: 'simple',
    ...withConditionEntityId(sourceType, sourceId),
    metric: sourceField,
    operator: ruleCond.operator || '>',
    threshold: isStringThreshold ? undefined : typeof thresholdValue === 'number' ? thresholdValue : 0,
    threshold_value: apiThresholdValue ?? (isStringThreshold ? thresholdValue : undefined),
  }
}

export function collectSourcesFromCondition(cond: RuleCondition): string[] {
  const sources: string[] = []
  if (cond.source) {
    sources.push(cond.source)
  }
  if (cond.conditions) {
    for (const sub of cond.conditions) {
      sources.push(...collectSourcesFromCondition(sub))
    }
  }
  return sources
}
