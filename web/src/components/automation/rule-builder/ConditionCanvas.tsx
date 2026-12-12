import { useMemo, useState } from 'react'
import {
  Ban,
  Calendar,
  Clock,
  GitBranch,
  ListChecks,
  SlidersHorizontal,
  Timer,
  UnfoldHorizontal,
} from 'lucide-react'
import { cn } from '@/lib/utils'
import { Field, FieldLabel, FieldMessage } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import type {
  DeviceType,
  Extension,
  ExtensionDataSourceInfo,
  TransformDataSourceInfo,
  UnifiedDataSourceInfo,
} from '@/types'
import { ConditionEditor } from './ConditionEditor'
import { CRON_TEMPLATES } from './cronTemplates'
import { getNextExecutionTime } from './conditionHelpers'
import type {
  CronTemplate,
  DurationUnit,
  FormErrors,
  RuleDeviceResource,
  TranslateFn,
  TriggerType,
  UICondition,
} from './types'

interface ConditionCanvasProps {
  triggerType: TriggerType
  cronExpression: string
  onCronExpressionChange: (v: string) => void
  selectedCronTemplate: string
  onSelectedCronTemplateChange: (v: string) => void
  condition: UICondition | null
  onConditionChange: (c: UICondition | null) => void
  onAddCondition: () => UICondition
  devices: RuleDeviceResource[]
  deviceTypes?: DeviceType[]
  extensions?: Extension[]
  extensionDataSources?: ExtensionDataSourceInfo[]
  transformDataSources?: TransformDataSourceInfo[]
  systemDataSources?: UnifiedDataSourceInfo[]
  aiDataSources?: UnifiedDataSourceInfo[]
  forDuration: number
  onForDurationChange: (v: number) => void
  forUnit: DurationUnit
  onForUnitChange: (v: DurationUnit) => void
  errors: FormErrors
  t: TranslateFn
}

function renderCronIcon(kind: CronTemplate['iconKind']) {
  switch (kind) {
    case 'timer':
      return <Timer className="h-4 w-4" />
    case 'clock':
      return <Clock className="h-4 w-4" />
    case 'calendar':
      return <Calendar className="h-4 w-4" />
  }
}

function ConditionTypeButton({
  label,
  icon,
  onClick,
}: {
  label: string
  icon: React.ReactNode
  onClick: () => void
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="flex h-auto min-h-[5.25rem] w-full min-w-0 flex-col items-start justify-between gap-3 overflow-visible rounded-lg border border-border bg-card p-3 text-left hover:bg-muted"
    >
      <span className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-muted text-muted-foreground">
        {icon}
      </span>
      <span className="min-w-0 break-words text-sm font-medium leading-5">{label}</span>
    </button>
  )
}

export function ConditionCanvas({
  triggerType,
  cronExpression,
  onCronExpressionChange,
  selectedCronTemplate,
  onSelectedCronTemplateChange,
  condition,
  onConditionChange,
  onAddCondition,
  devices,
  deviceTypes,
  extensions,
  extensionDataSources,
  transformDataSources,
  systemDataSources,
  aiDataSources,
  forDuration,
  onForDurationChange,
  forUnit,
  onForUnitChange,
  errors,
  t,
}: ConditionCanvasProps) {
  const [showCustomCron, setShowCustomCron] = useState(false)

  const handleCronTemplateSelect = (templateId: string) => {
    if (templateId === 'custom') {
      setShowCustomCron(true)
      onSelectedCronTemplateChange('custom')
    } else {
      setShowCustomCron(false)
      const template = CRON_TEMPLATES.find((tpl) => tpl.id === templateId)
      if (template) {
        onCronExpressionChange(template.expression)
        onSelectedCronTemplateChange(templateId)
      }
    }
  }

  const nextExecution = useMemo(() => {
    if (triggerType === 'schedule') {
      return getNextExecutionTime(cronExpression)
    }
    return null
  }, [triggerType, cronExpression])

  return (
    <section className="space-y-4">
      {triggerType === 'data_change' && (
        <>
          <div className="space-y-1">
            <h3 className="text-sm font-semibold text-foreground">
              {t('automation:ruleBuilder.triggerDevice')}
            </h3>
            <p className="text-sm text-muted-foreground">
              {t('automation:ruleBuilder.deviceTriggerDesc')}
            </p>
          </div>

          {!condition && (
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 xl:grid-cols-5">
              <ConditionTypeButton
                label={t('automation:ruleBuilder.simpleCondition')}
                icon={<SlidersHorizontal className="h-4 w-4" />}
                onClick={() => onConditionChange(onAddCondition())}
              />
              <ConditionTypeButton
                label={t('automation:ruleBuilder.rangeCondition')}
                icon={<UnfoldHorizontal className="h-4 w-4" />}
                onClick={() => {
                  const c = onAddCondition()
                  c.type = 'range'
                  c.range_min = 0
                  c.range_max = 100
                  onConditionChange(c)
                }}
              />
              <ConditionTypeButton
                label={t('automation:ruleBuilder.andCombination')}
                icon={<ListChecks className="h-4 w-4" />}
                onClick={() => {
                  const c = onAddCondition()
                  c.type = 'and'
                  c.conditions = [onAddCondition(), onAddCondition()]
                  onConditionChange(c)
                }}
              />
              <ConditionTypeButton
                label={t('automation:ruleBuilder.orCombination')}
                icon={<GitBranch className="h-4 w-4" />}
                onClick={() => {
                  const c = onAddCondition()
                  c.type = 'or'
                  c.conditions = [onAddCondition(), onAddCondition()]
                  onConditionChange(c)
                }}
              />
              <ConditionTypeButton
                label={t('automation:ruleBuilder.notCondition')}
                icon={<Ban className="h-4 w-4" />}
                onClick={() => {
                  const c = onAddCondition()
                  c.type = 'not'
                  c.conditions = [onAddCondition()]
                  onConditionChange(c)
                }}
              />
            </div>
          )}

          {condition && (
            <div className="space-y-4">
              <ConditionEditor
                condition={condition}
                onChange={onConditionChange}
                devices={devices}
                deviceTypes={deviceTypes}
                extensions={extensions}
                extensionDataSources={extensionDataSources}
                transformDataSources={transformDataSources}
                systemDataSources={systemDataSources}
                aiDataSources={aiDataSources}
                t={t}
              />

              <Field className="max-w-md">
                <FieldLabel>{t('automation:ruleBuilder.duration')}</FieldLabel>
                <div className="flex gap-2">
                  <Input
                    type="number"
                    min={0}
                    value={forDuration}
                    onChange={(e) => onForDurationChange(parseInt(e.target.value) || 0)}
                    className="w-28"
                  />
                  <Select value={forUnit} onValueChange={(v) => onForUnitChange(v as DurationUnit)}>
                    <SelectTrigger className="w-32">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="seconds">{t('automation:ruleBuilder.seconds')}</SelectItem>
                      <SelectItem value="minutes">{t('automation:ruleBuilder.minutes')}</SelectItem>
                      <SelectItem value="hours">{t('automation:ruleBuilder.hours')}</SelectItem>
                    </SelectContent>
                  </Select>
                </div>
              </Field>

              {errors.condition && errors.condition.length > 0 && (
                <div className="p-3 bg-error-light border border-error rounded-lg">
                  {errors.condition.map((err, i) => (
                    <p key={i} className="text-sm text-error">
                      • {err}
                    </p>
                  ))}
                </div>
              )}
            </div>
          )}
        </>
      )}

      {triggerType === 'schedule' && (
        <>
          <div className="space-y-1">
            <h3 className="text-sm font-semibold text-foreground">
              {t('automation:ruleBuilder.triggerSchedule')}
            </h3>
            <p className="text-sm text-muted-foreground">
              {t('automation:ruleBuilder.scheduleTriggerDesc')}
            </p>
          </div>

          <div className="space-y-4">
            <div>
              <Label className="text-xs text-muted-foreground">
                {t('automation:ruleBuilder.cronTemplate')}
              </Label>
              <div className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)] sm:grid-cols-4 gap-2 mt-2">
                {CRON_TEMPLATES.slice(0, 8).map((template) => (
                  <button
                    key={template.id}
                    type="button"
                    onClick={() => handleCronTemplateSelect(template.id)}
                    className={cn(
                      'flex min-h-[4.5rem] flex-col items-center justify-center gap-1.5 rounded-lg border p-2 text-sm transition-colors',
                      selectedCronTemplate === template.id
                        ? 'border-foreground bg-muted text-foreground'
                        : 'border-border text-muted-foreground hover:bg-muted hover:text-foreground',
                    )}
                  >
                    {renderCronIcon(template.iconKind)}
                    <span>{t(template.label)}</span>
                  </button>
                ))}
              </div>
            </div>

            <div>
              <div className="flex items-center justify-between mb-2">
                <Label className="text-xs text-muted-foreground">
                  {t('automation:ruleBuilder.cronExpression')}
                  <span className="text-error ml-0.5">*</span>
                </Label>
                <button
                  type="button"
                  onClick={() => {
                    setShowCustomCron(!showCustomCron)
                    if (showCustomCron) {
                      const template = CRON_TEMPLATES.find((tpl) => tpl.expression === cronExpression)
                      onSelectedCronTemplateChange(template ? template.id : 'custom')
                    } else {
                      onSelectedCronTemplateChange('custom')
                    }
                  }}
                  className="text-xs text-muted-foreground underline-offset-2 hover:text-foreground hover:underline"
                >
                  {showCustomCron
                    ? t('automation:ruleBuilder.useTemplate')
                    : t('automation:ruleBuilder.customCron')}
                </button>
              </div>
              {showCustomCron ? (
                <Input
                  type="text"
                  value={cronExpression}
                  onChange={(e) => onCronExpressionChange(e.target.value)}
                  placeholder="* * * * *"
                  aria-invalid={!!errors.cron}
                  className={cn('font-mono text-sm h-9', errors.cron && 'border-error')}
                />
              ) : (
                <div className="p-3 rounded-lg border">
                  <code className="text-sm font-mono">{cronExpression}</code>
                </div>
              )}
              <p className="text-xs text-muted-foreground mt-1">
                {t('automation:ruleBuilder.cronFormat')}
              </p>
              {errors.cron && <FieldMessage>{errors.cron}</FieldMessage>}
            </div>

            {nextExecution && (
              <div className="flex items-center gap-2 rounded-lg border border-border bg-muted-30 px-3 py-2">
                <Calendar className="h-4 w-4 text-muted-foreground" />
                <span className="text-xs text-muted-foreground">
                  {t('automation:ruleBuilder.nextExecution')}:{' '}
                  {nextExecution.toLocaleString('zh-CN', {
                    month: 'short',
                    day: 'numeric',
                    hour: '2-digit',
                    minute: '2-digit',
                  })}
                </span>
              </div>
            )}
          </div>
        </>
      )}

      {triggerType === 'manual' && (
        <>
          <div className="space-y-1">
            <h3 className="text-sm font-semibold text-foreground">
              {t('automation:ruleBuilder.triggerManual')}
            </h3>
            <p className="text-sm text-muted-foreground">
              {t('automation:ruleBuilder.manualTriggerDesc')}
            </p>
          </div>

          <ol className="space-y-2">
            <li className="flex items-center gap-3 rounded-lg border border-border px-3 py-2.5">
              <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-md bg-muted text-xs font-medium text-foreground">
                1
              </span>
              <p className="text-sm text-muted-foreground">
                {t('automation:ruleBuilder.manualStep1')}
              </p>
            </li>
            <li className="flex items-center gap-3 rounded-lg border border-border px-3 py-2.5">
              <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-md bg-muted text-xs font-medium text-foreground">
                2
              </span>
              <p className="text-sm text-muted-foreground">
                {t('automation:ruleBuilder.manualStep2')}
              </p>
            </li>
          </ol>
        </>
      )}
    </section>
  )
}
