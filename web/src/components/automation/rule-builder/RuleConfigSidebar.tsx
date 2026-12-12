import { X } from 'lucide-react'
import { Badge } from '@/components/ui/badge'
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
import { Switch } from '@/components/ui/switch'
import { Textarea } from '@/components/ui/textarea'
import { conditionUsesVirtualMetric } from './conditionHelpers'
import type { DurationUnit, FormErrors, TranslateFn, TriggerType, UICondition } from './types'

interface RuleConfigSidebarProps {
  name: string
  onNameChange: (v: string) => void
  description: string
  onDescriptionChange: (v: string) => void
  tags: string[]
  onTagsChange: (v: string[]) => void
  tagInput: string
  onTagInputChange: (v: string) => void
  triggerType: TriggerType
  onTriggerTypeChange: (v: TriggerType) => void
  cooldownValue: number
  onCooldownValueChange: (v: number) => void
  cooldownUnit: DurationUnit
  onCooldownUnitChange: (v: DurationUnit) => void
  enabled: boolean
  onEnabledChange: (v: boolean) => void
  condition: UICondition | null
  formErrors: FormErrors
  t: TranslateFn
}

export function RuleConfigSidebar({
  name,
  onNameChange,
  description,
  onDescriptionChange,
  tags,
  onTagsChange,
  tagInput,
  onTagInputChange,
  triggerType,
  onTriggerTypeChange,
  cooldownValue,
  onCooldownValueChange,
  cooldownUnit,
  onCooldownUnitChange,
  enabled,
  onEnabledChange,
  condition,
  formErrors,
  t,
}: RuleConfigSidebarProps) {
  return (
    <div className="space-y-4">
      <Field>
        <FieldLabel htmlFor="rule-name">
          {t('automation:ruleBuilder.ruleName')}
          <span className="text-error ml-0.5">*</span>
        </FieldLabel>
        <Input
          id="rule-name"
          value={name}
          onChange={(e) => onNameChange(e.target.value)}
          aria-invalid={!!formErrors.name}
          className={formErrors.name ? 'border-error' : undefined}
        />
        {formErrors.name && <FieldMessage>{formErrors.name}</FieldMessage>}
      </Field>

      <Field>
        <FieldLabel htmlFor="rule-desc">{t('automation:ruleBuilder.description')}</FieldLabel>
        <Textarea
          id="rule-desc"
          value={description}
          onChange={(e) => onDescriptionChange(e.target.value)}
          rows={3}
        />
      </Field>

      <Field>
        <FieldLabel>{t('automation:ruleBuilder.tags')}</FieldLabel>
        <div className="flex flex-wrap gap-2 p-2 border border-input bg-card rounded-md min-h-[42px] focus-within:ring-1 focus-within:ring-ring transition-all">
          {tags.map((tag) => (
            <Badge key={tag} variant="secondary" className="gap-1 pl-2">
              {tag}
              <button
                type="button"
                onClick={() => onTagsChange(tags.filter((item) => item !== tag))}
                aria-label={`${t('automation:ruleBuilder.removeTag')}: ${tag}`}
                className="rounded-full p-0 hover:bg-muted"
              >
                <X className="h-3 w-3" />
              </button>
            </Badge>
          ))}
          <Input
            type="text"
            value={tagInput}
            onChange={(e) => onTagInputChange(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault()
                const trimmed = tagInput.trim()
                if (trimmed && !tags.includes(trimmed)) {
                  onTagsChange([...tags, trimmed])
                  onTagInputChange('')
                }
              } else if (e.key === 'Backspace' && !tagInput && tags.length > 0) {
                onTagsChange(tags.slice(0, -1))
              }
            }}
            placeholder={tags.length === 0 ? t('automation:ruleBuilder.addTag') : ''}
            className="flex-1 min-w-[80px] border-0 bg-transparent px-0 shadow-none focus-visible:ring-0"
          />
        </div>
      </Field>

      <Field>
        <FieldLabel>{t('automation:ruleBuilder.triggerType')}</FieldLabel>
        <Select value={triggerType} onValueChange={(v) => onTriggerTypeChange(v as TriggerType)}>
          <SelectTrigger className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="data_change">{t('automation:ruleBuilder.triggerDevice')}</SelectItem>
            <SelectItem value="schedule">{t('automation:ruleBuilder.triggerSchedule')}</SelectItem>
            <SelectItem value="manual">{t('automation:ruleBuilder.triggerManual')}</SelectItem>
          </SelectContent>
        </Select>
      </Field>

      <Field>
        <FieldLabel>{t('automation:ruleBuilder.cooldown')}</FieldLabel>
        <div className="flex items-center gap-2">
          <Input
            type="number"
            min={0}
            value={cooldownValue}
            onChange={(e) => onCooldownValueChange(Math.max(0, parseInt(e.target.value) || 0))}
            className="flex-1"
          />
          <Select value={cooldownUnit} onValueChange={(v) => onCooldownUnitChange(v as DurationUnit)}>
            <SelectTrigger className="w-28">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="seconds">{t('automation:ruleBuilder.seconds')}</SelectItem>
              <SelectItem value="minutes">{t('automation:ruleBuilder.minutes')}</SelectItem>
              <SelectItem value="hours">{t('automation:ruleBuilder.hours')}</SelectItem>
            </SelectContent>
          </Select>
        </div>
        <p className="text-xs text-muted-foreground mt-1">
          {conditionUsesVirtualMetric(condition)
            ? t('automation:ruleBuilder.cooldownHintVirtualMetric')
            : t('automation:ruleBuilder.cooldownHint')}
        </p>
      </Field>

      <div className="flex items-center justify-between gap-3">
        <Label htmlFor="rule-enabled" className="cursor-pointer text-sm font-medium">
          {t('automation:ruleBuilder.enabled')}
        </Label>
        <Switch
          id="rule-enabled"
          checked={enabled}
          onCheckedChange={(checked) => onEnabledChange(!!checked)}
        />
      </div>
    </div>
  )
}
