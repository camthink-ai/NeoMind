import { cn } from '@/lib/utils'
import { Field, FieldDescription, FieldLabel, FieldMessage } from '@/components/ui/field'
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
import type { ScopeType, TransformFormErrors, TransformTranslateFn } from './types'

interface TransformConfigSidebarProps {
  name: string
  onNameChange: (v: string) => void
  description: string
  onDescriptionChange: (v: string) => void
  scopeType: ScopeType
  onScopeTypeChange: (v: ScopeType) => void
  scopeValue: string
  onScopeValueChange: (v: string) => void
  scopeOptions: Array<{ value: string; label: string }>
  outputPrefix: string
  onOutputPrefixChange: (v: string) => void
  enabled: boolean
  onEnabledChange: (v: boolean) => void
  formErrors: TransformFormErrors
  t: TransformTranslateFn
}

export function TransformConfigSidebar({
  name,
  onNameChange,
  description,
  onDescriptionChange,
  scopeType,
  onScopeTypeChange,
  scopeValue,
  onScopeValueChange,
  scopeOptions,
  outputPrefix,
  onOutputPrefixChange,
  enabled,
  onEnabledChange,
  formErrors,
  t,
}: TransformConfigSidebarProps) {
  return (
    <div className="space-y-4">
      <Field>
        <FieldLabel>
          {t('automation:transformBuilder.name')} <span className="text-error">*</span>
        </FieldLabel>
        <Input
          value={name}
          onChange={(e) => onNameChange(e.target.value)}
          placeholder={t('automation:transformBuilder.transformNamePlaceholder')}
          aria-invalid={!!formErrors.name}
        />
        {formErrors.name && <FieldMessage>{formErrors.name}</FieldMessage>}
      </Field>

      <Field>
        <FieldLabel>{t('automation:transformBuilder.description')}</FieldLabel>
        <Textarea
          value={description}
          onChange={(e) => onDescriptionChange(e.target.value)}
          placeholder={t('automation:transformBuilder.descriptionPlaceholder')}
          className="resize-none"
          rows={2}
        />
      </Field>

      <Field>
        <FieldLabel>{t('automation:transformBuilder.scopeLabel')}</FieldLabel>
        <Select value={scopeType} onValueChange={(v) => onScopeTypeChange(v as ScopeType)}>
          <SelectTrigger>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="global">{t('automation:transformBuilder.scope.global')}</SelectItem>
            <SelectItem value="device_type">
              {t('automation:transformBuilder.scope.deviceType')}
            </SelectItem>
            <SelectItem value="device">{t('automation:transformBuilder.scope.device')}</SelectItem>
          </SelectContent>
        </Select>
      </Field>

      {scopeType !== 'global' && (
        <Field>
          <FieldLabel>
            {scopeType === 'device_type'
              ? t('automation:transformBuilder.scope.deviceType')
              : t('automation:transformBuilder.scope.device')}
          </FieldLabel>
          <Select value={scopeValue} onValueChange={onScopeValueChange}>
            <SelectTrigger aria-invalid={!!formErrors.scopeValue}>
              <SelectValue placeholder={t('automation:transformBuilder.selectScope')} />
            </SelectTrigger>
            <SelectContent>
              {scopeOptions.map((opt) => (
                <SelectItem key={opt.value} value={opt.value}>
                  {opt.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          {formErrors.scopeValue && <FieldMessage>{formErrors.scopeValue}</FieldMessage>}
        </Field>
      )}

      <Field>
        <FieldLabel>{t('automation:transformBuilder.outputPrefix')}</FieldLabel>
        <Input
          value={outputPrefix}
          onChange={(e) => onOutputPrefixChange(e.target.value)}
          placeholder={t('automation:transformBuilder.outputPrefixPlaceholder')}
          className={cn(formErrors.outputPrefix && 'border-error')}
        />
        {formErrors.outputPrefix && <p className="text-xs text-error">{formErrors.outputPrefix}</p>}
        <FieldDescription>{t('automation:transformBuilder.outputPrefixHint')}</FieldDescription>
      </Field>

      <div className="flex items-center justify-between gap-3">
        <Label htmlFor="transform-enabled" className="cursor-pointer text-sm font-medium">
          {t('automation:transformBuilder.enabled')}
        </Label>
        <Switch
          id="transform-enabled"
          checked={enabled}
          onCheckedChange={(checked) => onEnabledChange(!!checked)}
        />
      </div>
    </div>
  )
}
