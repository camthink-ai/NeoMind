import type { Rule, RuleAction, RuleCondition, RuleTrigger } from '@/types'
import {
  collectSourcesFromCondition,
  getConditionEntityId,
  ruleConditionToUiCondition,
  uiConditionToRuleCondition,
} from './conditionHelpers'
import { CRON_TEMPLATES } from './cronTemplates'
import type {
  DurationUnit,
  FormErrors,
  RestoredRuleState,
  TranslateFn,
  TriggerType,
  UIAction,
  UICondition,
} from './types'

function durationMsToUnit(ms: number): { value: number; unit: DurationUnit } {
  if (ms >= 3600000 && ms % 3600000 === 0) {
    return { value: ms / 3600000, unit: 'hours' }
  }
  if (ms >= 60000 && ms % 60000 === 0) {
    return { value: ms / 60000, unit: 'minutes' }
  }
  return { value: Math.round(ms / 1000), unit: 'seconds' }
}

function durationToMs(value: number, unit: DurationUnit): number {
  const multiplier = unit === 'seconds' ? 1000 : unit === 'hours' ? 3600000 : 60000
  return value * multiplier
}

export function restoreRuleToFormState(rule: Rule): RestoredRuleState {
  const savedTriggerType = rule.source?.triggerType as TriggerType | undefined
  const savedCronExpression = rule.source?.cronExpression as string | undefined

  let triggerType: TriggerType = 'data_change'
  let cronExpression = '0 0 * * *'
  let selectedCronTemplate = 'daily_midnight'

  if (rule.trigger?.trigger_type === 'schedule' || savedTriggerType === 'schedule') {
    triggerType = 'schedule'
    const resolvedCron =
      savedCronExpression ||
      (rule.trigger?.trigger_type === 'schedule' ? rule.trigger.cron : undefined) ||
      '0 0 * * *'
    cronExpression = resolvedCron
    const matchingTemplate = CRON_TEMPLATES.find((tpl) => tpl.expression === resolvedCron)
    selectedCronTemplate = matchingTemplate?.id || 'custom'
  } else if (rule.trigger?.trigger_type === 'manual' || savedTriggerType === 'manual') {
    triggerType = 'manual'
  }

  const sourceUiCond = rule.source?.uiCondition as UICondition | undefined
  const condition =
    sourceUiCond ?? (rule.condition ? ruleConditionToUiCondition(rule.condition) : null)

  let actions: RuleAction[] = []
  const sourceUiActions = rule.source?.uiActions
  if (sourceUiActions && sourceUiActions.length > 0) {
    actions = sourceUiActions
  } else if (rule.actions && rule.actions.length > 0) {
    actions = rule.actions.map((action) => {
      switch (action.type) {
        case 'notify':
          return {
            type: 'notify',
            message: action.message || '',
            severity: action.severity || 'info',
          }
        case 'execute':
          return {
            type: 'execute',
            target: action.target || '',
            target_type: action.target_type || 'device',
            command: action.command || '',
            params: action.params || {},
          }
        case 'trigger_agent':
          return {
            type: 'trigger_agent',
            agent_id: action.agent_id || '',
            input: action.input,
            data: action.data,
          }
        default:
          return action as RuleAction
      }
    })
  }

  const sourceForDuration = rule.source?.forDuration
  const sourceForUnit = rule.source?.forUnit
  let forDuration = 0
  let forUnit: DurationUnit = 'minutes'
  if (sourceForDuration !== undefined && sourceForUnit !== undefined) {
    forDuration = sourceForDuration
    forUnit = sourceForUnit
  } else if (rule.for_duration) {
    const parsed = durationMsToUnit(rule.for_duration)
    forDuration = parsed.value
    forUnit = parsed.unit
  }

  const sourceCooldownValue = rule.source?.cooldownValue
  const sourceCooldownUnit = rule.source?.cooldownUnit
  let cooldownValue = 1
  let cooldownUnit: DurationUnit = 'minutes'
  if (sourceCooldownValue !== undefined && sourceCooldownUnit !== undefined) {
    cooldownValue = sourceCooldownValue
    cooldownUnit = sourceCooldownUnit as DurationUnit
  } else if (rule.cooldown) {
    const parsed = durationMsToUnit(rule.cooldown)
    cooldownValue = parsed.value
    cooldownUnit = parsed.unit
  }

  return {
    name: rule.name || '',
    description: rule.description || '',
    enabled: rule.enabled ?? true,
    tags: rule.tags || rule.source?.tags || [],
    triggerType,
    cronExpression,
    selectedCronTemplate,
    condition,
    actions,
    forDuration,
    forUnit,
    cooldownValue,
    cooldownUnit,
    parsedCondition: rule.condition,
  }
}

export function validateRuleForm(
  params: {
    name: string
    triggerType: TriggerType
    cronExpression: string
    condition: UICondition | null
    actions: RuleAction[]
  },
  t: TranslateFn,
): FormErrors {
  const { name, triggerType, cronExpression, condition, actions } = params
  const errors: FormErrors = {}

  if (!name.trim()) {
    errors.name = t('automation:ruleBuilder.ruleNameRequired')
  }

  if (triggerType === 'schedule') {
    const cron = cronExpression.trim()
    if (!cron) {
      errors.cron = t('automation:ruleBuilder.cronRequired')
    } else {
      const parts = cron.split(/\s+/)
      if (parts.length !== 5) {
        errors.cron = t('automation:ruleBuilder.cronInvalid')
      } else {
        const validField = /^[\d*/,-]+$/
        for (let i = 0; i < 5; i++) {
          if (!validField.test(parts[i])) {
            errors.cron = t('automation:ruleBuilder.cronInvalid')
            break
          }
        }
      }
    }
  }

  const actionErrors: Record<number, string> = {}
  actions.forEach((action, index) => {
    let incomplete = false
    switch (action.type) {
      case 'execute':
        incomplete = !action.target || !action.command
        break
      case 'notify':
        incomplete = !action.message.trim()
        break
      case 'trigger_agent':
        incomplete = !action.agent_id
        break
    }
    if (incomplete) actionErrors[index] = t('automation:ruleBuilder.actionIncomplete')
  })
  if (Object.keys(actionErrors).length > 0) {
    errors.actions = actionErrors
  }

  if (triggerType === 'data_change') {
    if (!condition) {
      errors.condition = [t('automation:ruleBuilder.addTriggerCondition')]
    } else {
      const validateCondition = (cond: UICondition): string[] => {
        const errs: string[] = []
        if (cond.type === 'simple' || cond.type === 'range') {
          if (!getConditionEntityId(cond)) {
            const selectKey =
              cond.source_type === 'extension'
                ? t('automation:ruleBuilder.selectExtension')
                : cond.source_type === 'transform'
                  ? t('automation:ruleBuilder.selectTransform')
                  : cond.source_type === 'system'
                    ? t('automation:ruleBuilder.selectSystem')
                    : cond.source_type === 'ai'
                      ? t('automation:ruleBuilder.selectAiAgent')
                      : t('automation:ruleBuilder.selectDevice')
            errs.push(selectKey)
          }
          if (!cond.metric) errs.push(t('automation:ruleBuilder.selectMetric'))
          if (cond.type === 'simple') {
            const stringOnlyOps = ['contains', 'starts_with', 'ends_with', 'regex']
            if (stringOnlyOps.includes(cond.operator || '')) {
              if (!cond.threshold_value || cond.threshold_value.trim() === '') {
                errs.push(t('automation:ruleBuilder.enterThreshold'))
              }
            } else {
              const hasValue = cond.threshold !== undefined || cond.threshold_value !== undefined
              if (!hasValue) errs.push(t('automation:ruleBuilder.enterThreshold'))
            }
          }
        } else if (cond.type === 'and' || cond.type === 'or' || cond.type === 'not') {
          if (!cond.conditions || cond.conditions.length === 0) {
            errs.push(t('automation:ruleBuilder.addSubConditions'))
          } else {
            cond.conditions.forEach((sub) => {
              errs.push(...validateCondition(sub))
            })
          }
        }
        return errs
      }
      const conditionErrors = validateCondition(condition)
      if (conditionErrors.length > 0) {
        errors.condition = conditionErrors
      }
    }
  }

  return errors
}

function buildTrigger(
  triggerType: TriggerType,
  cronExpression: string,
  finalCondition?: RuleCondition | null,
): RuleTrigger {
  if (triggerType === 'schedule') {
    return { trigger_type: 'schedule', cron: cronExpression }
  }
  if (triggerType === 'manual') {
    return { trigger_type: 'manual' }
  }
  const sources = finalCondition ? collectSourcesFromCondition(finalCondition) : []
  return { trigger_type: 'data_change', sources }
}

export function buildRulePayload(params: {
  ruleId?: string
  name: string
  description: string
  enabled: boolean
  tags: string[]
  triggerType: TriggerType
  cronExpression: string
  condition: UICondition | null
  actions: RuleAction[]
  forDuration: number
  forUnit: DurationUnit
  cooldownValue: number
  cooldownUnit: DurationUnit
}): Partial<Rule> {
  const {
    ruleId,
    name,
    description,
    enabled,
    tags,
    triggerType,
    cronExpression,
    condition,
    actions,
    forDuration,
    forUnit,
    cooldownValue,
    cooldownUnit,
  } = params

  const finalCondition =
    triggerType === 'data_change' && condition ? uiConditionToRuleCondition(condition) : undefined
  const trigger = buildTrigger(triggerType, cronExpression, finalCondition)
  const forDurationMs = forDuration > 0 ? durationToMs(forDuration, forUnit) : undefined
  const cooldownMs = cooldownValue > 0 ? durationToMs(cooldownValue, cooldownUnit) : 0

  const ruleData: Partial<Rule> = {
    name,
    description,
    enabled,
    tags: tags.length > 0 ? tags : undefined,
    trigger,
    condition: finalCondition,
    actions:
      actions.length > 0
        ? ((actions as UIAction[]).map(({ _key: _k, ...rest }) => rest) as RuleAction[])
        : undefined,
    for_duration: forDurationMs,
    cooldown: cooldownMs,
    source: {
      condition: finalCondition,
      uiCondition: condition,
      uiActions: actions,
      forDuration,
      forUnit,
      tags,
      triggerType,
      cronExpression,
      cooldownValue,
      cooldownUnit,
    },
  }
  if (ruleId) ruleData.id = ruleId
  return ruleData
}

export function buildPreviewJson(params: {
  name: string
  fallbackName: string
  description: string
  enabled: boolean
  tags: string[]
  triggerType: TriggerType
  cronExpression: string
  condition: UICondition | null
  actions: RuleAction[]
  forDuration: number
  forUnit: DurationUnit
  cooldownValue: number
  cooldownUnit: DurationUnit
}): string {
  const {
    name,
    fallbackName,
    description,
    enabled,
    tags,
    triggerType,
    cronExpression,
    condition,
    actions,
    forDuration,
    forUnit,
    cooldownValue,
    cooldownUnit,
  } = params

  const finalCondition =
    triggerType === 'data_change' && condition ? uiConditionToRuleCondition(condition) : null
  const trigger = buildTrigger(triggerType, cronExpression, finalCondition)
  const forDurationMs = forDuration > 0 ? durationToMs(forDuration, forUnit) : undefined
  const cooldownMs = cooldownValue > 0 ? durationToMs(cooldownValue, cooldownUnit) : 0

  return JSON.stringify(
    {
      name: name || fallbackName,
      description,
      enabled,
      tags: tags.length > 0 ? tags : undefined,
      trigger,
      condition: finalCondition,
      actions,
      for_duration: forDurationMs,
      cooldown: cooldownMs,
    },
    null,
    2,
  )
}
