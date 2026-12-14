/**
 * SimpleRuleBuilderSplit Component
 *
 * Full-screen dialog for creating/editing automation rules.
 * Using unified FullScreenDialog components with glassmorphism style.
 *
 * @module automation
 */

import { useCallback, useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Loader2, Zap } from 'lucide-react'
import { generateId } from '@/lib/id'
import { cn } from '@/lib/utils'
import { Button } from '@/components/ui/button'
import type { RuleAction } from '@/types'
import { BuilderShell } from './dialog/BuilderShell'
import { WorkspaceSegmentedControl } from './dialog/WorkspaceSegmentedControl'
import { ActionCanvas } from './rule-builder/ActionCanvas'
import { ConditionCanvas } from './rule-builder/ConditionCanvas'
import { RuleConfigSidebar } from './rule-builder/RuleConfigSidebar'
import { RulePreviewPanel } from './rule-builder/RulePreviewPanel'
import { getDeviceMetrics, getExtensionMetrics } from './rule-builder/resourceHelpers'
import {
  buildPreviewJson,
  buildRulePayload,
  restoreRuleToFormState,
  validateRuleForm,
} from './rule-builder/ruleSerialization'
import type {
  DurationUnit,
  FormErrors,
  RuleBuilderProps,
  TriggerType,
  UICondition,
} from './rule-builder/types'

export function SimpleRuleBuilderSplit({
  open,
  onOpenChange,
  rule,
  onSave,
  resources = { devices: [], deviceTypes: [] },
}: RuleBuilderProps) {
  const { t } = useTranslation(['automation', 'common', 'dashboardComponents', 'extensions'])

  const [workspaceTab, setWorkspaceTab] = useState<'form' | 'dsl'>('form')
  const [name, setName] = useState('')
  const [description, setDescription] = useState('')
  const [tags, setTags] = useState<string[]>([])
  const [tagInput, setTagInput] = useState('')
  const [enabled, setEnabled] = useState(true)
  const [triggerType, setTriggerType] = useState<TriggerType>('data_change')
  const [cronExpression, setCronExpression] = useState('0 0 * * *')
  const [selectedCronTemplate, setSelectedCronTemplate] = useState('daily_midnight')
  const [condition, setCondition] = useState<UICondition | null>(null)
  const [forDuration, setForDuration] = useState<number>(0)
  const [forUnit, setForUnit] = useState<DurationUnit>('minutes')
  const [cooldownValue, setCooldownValue] = useState<number>(1)
  const [cooldownUnit, setCooldownUnit] = useState<DurationUnit>('minutes')
  const [actions, setActions] = useState<RuleAction[]>([])
  const [saving, setSaving] = useState(false)
  const [formErrors, setFormErrors] = useState<FormErrors>({})

  const resetForm = useCallback(() => {
    setName('')
    setDescription('')
    setTags([])
    setTagInput('')
    setEnabled(true)
    setTriggerType('data_change')
    setCronExpression('0 0 * * *')
    setSelectedCronTemplate('daily_midnight')
    setCondition(null)
    setForDuration(0)
    setForUnit('minutes')
    setCooldownValue(1)
    setCooldownUnit('minutes')
    setActions([{ type: 'notify', message: 'Rule triggered', severity: 'info' }])
    setFormErrors({})
  }, [])

  useEffect(() => {
    if (!open) return
    if (!rule) {
      resetForm()
      return
    }
    const restored = restoreRuleToFormState(rule)
    setName(restored.name)
    setDescription(restored.description)
    setEnabled(restored.enabled)
    setTags(restored.tags)
    setFormErrors({})
    setTriggerType(restored.triggerType)
    setCronExpression(restored.cronExpression)
    setSelectedCronTemplate(restored.selectedCronTemplate)
    setCondition(restored.condition)
    setActions(restored.actions)
    setForDuration(restored.forDuration)
    setForUnit(restored.forUnit)
    setCooldownValue(restored.cooldownValue)
    setCooldownUnit(restored.cooldownUnit)
  }, [open, rule, resetForm])

  const createDefaultCondition = useCallback((): UICondition => {
    const firstDevice = resources.devices[0]
    const firstExtension = resources.extensions?.[0]

    if (!firstDevice && !firstExtension) {
      return {
        id: generateId(),
        type: 'simple',
        source_type: 'device',
        metric: 'value',
        operator: '>',
        threshold: 0,
      }
    }

    if (firstDevice) {
      const metrics = getDeviceMetrics(firstDevice.id, resources.devices, resources.deviceTypes)
      return {
        id: generateId(),
        type: 'simple',
        source_type: 'device',
        device_id: firstDevice.id,
        metric: metrics[0]?.name || 'value',
        operator: '>',
        threshold: 0,
      }
    }

    const metrics = getExtensionMetrics(
      firstExtension!.id,
      resources.extensions || [],
      resources.extensionDataSources || [],
    )
    return {
      id: generateId(),
      type: 'simple',
      source_type: 'extension',
      extension_id: firstExtension!.id,
      metric: metrics[0]?.name || 'value',
      operator: '>',
      threshold: 0,
    }
  }, [
    resources.devices,
    resources.deviceTypes,
    resources.extensions,
    resources.extensionDataSources,
  ])

  const handleSave = async () => {
    const errors = validateRuleForm(
      { name, triggerType, cronExpression, condition, actions },
      t,
    )
    setFormErrors(errors)
    if (Object.keys(errors).length > 0) return

    setSaving(true)
    try {
      const ruleData = buildRulePayload({
        ruleId: rule?.id,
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
      })
      await onSave(ruleData)
    } finally {
      setSaving(false)
    }
  }

  const previewJSON = useMemo(
    () =>
      buildPreviewJson({
        name,
        fallbackName: t('automation:ruleBuilder.name'),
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
      }),
    [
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
      t,
    ],
  )

  const ruleWorkspaceContent = (
    <div className="space-y-4">
      <WorkspaceSegmentedControl
        accent="indigo"
        segments={[
          { value: 'form', label: t('automation:ruleBuilder.form') },
          { value: 'dsl', label: t('automation:ruleBuilder.dsl') },
        ]}
        value={workspaceTab}
        onChange={(v) => setWorkspaceTab(v as 'form' | 'dsl')}
      />

      {workspaceTab === 'form' && (
        <div className="space-y-4">
          <ConditionCanvas
            triggerType={triggerType}
            cronExpression={cronExpression}
            onCronExpressionChange={setCronExpression}
            selectedCronTemplate={selectedCronTemplate}
            onSelectedCronTemplateChange={setSelectedCronTemplate}
            condition={condition}
            onConditionChange={setCondition}
            onAddCondition={createDefaultCondition}
            devices={resources.devices}
            deviceTypes={resources.deviceTypes}
            extensions={resources.extensions}
            extensionDataSources={resources.extensionDataSources}
            transformDataSources={resources.transformDataSources}
            systemDataSources={resources.systemDataSources}
            aiDataSources={resources.aiDataSources}
            forDuration={forDuration}
            onForDurationChange={setForDuration}
            forUnit={forUnit}
            onForUnitChange={setForUnit}
            errors={formErrors}
            t={t}
          />
          <ActionCanvas
            actions={actions}
            onActionsChange={setActions}
            devices={resources.devices}
            deviceTypes={resources.deviceTypes}
            extensions={resources.extensions}
            agents={resources.agents}
            errors={formErrors}
            t={t}
          />
        </div>
      )}

      {workspaceTab === 'dsl' && <RulePreviewPanel previewJSON={previewJSON} t={t} />}
    </div>
  )

  return (
    <BuilderShell
      open={open}
      onOpenChange={onOpenChange}
      accent="indigo"
      mobileConfigLabel={t('automation:ruleBuilder.config')}
      title={rule ? t('automation:ruleBuilder.editRule') : t('automation:newRule')}
      icon={<Zap className="h-5 w-5" />}
      statusIndicator={
        <span className="flex items-center gap-1.5 text-xs text-muted-foreground">
          <span
            className={cn(
              'h-1.5 w-1.5 rounded-full',
              enabled ? 'bg-success' : 'bg-muted-foreground opacity-40',
            )}
          />
          {enabled ? t('automation:ruleBuilder.enabled') : t('automation:ruleBuilder.disabled')}
        </span>
      }
      config={
        <RuleConfigSidebar
          name={name}
          onNameChange={setName}
          description={description}
          onDescriptionChange={setDescription}
          tags={tags}
          onTagsChange={setTags}
          tagInput={tagInput}
          onTagInputChange={setTagInput}
          triggerType={triggerType}
          onTriggerTypeChange={setTriggerType}
          cooldownValue={cooldownValue}
          onCooldownValueChange={setCooldownValue}
          cooldownUnit={cooldownUnit}
          onCooldownUnitChange={setCooldownUnit}
          enabled={enabled}
          onEnabledChange={setEnabled}
          condition={condition}
          formErrors={formErrors}
          t={t}
        />
      }
      workspace={ruleWorkspaceContent}
      footer={
        <Button onClick={handleSave} disabled={saving}>
          {saving && <Loader2 className="mr-2 h-4 w-4 animate-spin" />}
          {t('automation:ruleBuilder.save')}
        </Button>
      }
    />
  )
}
