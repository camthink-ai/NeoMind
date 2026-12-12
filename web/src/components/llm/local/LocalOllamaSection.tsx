import { useTranslation } from 'react-i18next'
import { Badge } from '@/components/ui/badge'
import { FormField } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select'
import type { ThinkingEffort } from '@/types/llm-backend'
import { LocalCapabilityRows } from './LocalCapabilityRows'
import {
  formatBytes,
  type DetectedCapabilities,
  type MultimodalOverrideState,
  type OllamaModelItem,
  type ThinkingEffortState,
} from './types'

interface LocalOllamaSectionProps {
  isEditing: boolean
  isActiveStatus: boolean
  saving: boolean
  ollamaModels: OllamaModelItem[]
  selectedModel: string
  name: string
  nameDirty: boolean
  nameError: string | null
  detectedCapabilities: DetectedCapabilities
  overrideState: MultimodalOverrideState
  thinkingState: ThinkingEffortState
  onModelChange: (modelName: string) => void
  onManualModelChange: (modelName: string) => void
  onNameChange: (name: string) => void
  onNameDirtyChange: (dirty: boolean) => void
  onClearNameError: () => void
  onPatchMultimodalOverride: (value: boolean | null) => void
  onPatchEffort: (effort: ThinkingEffort) => void
}

export function LocalOllamaSection({
  isEditing,
  isActiveStatus,
  saving,
  ollamaModels,
  selectedModel,
  name,
  nameDirty,
  nameError,
  detectedCapabilities,
  overrideState,
  thinkingState,
  onModelChange,
  onManualModelChange,
  onNameChange,
  onNameDirtyChange,
  onClearNameError,
  onPatchMultimodalOverride,
  onPatchEffort,
}: LocalOllamaSectionProps) {
  const { t } = useTranslation(['plugins'])

  return (
    <>
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <FormField label={t('plugins:llm.model')}>
          {ollamaModels.length > 0 ? (
            <Select value={selectedModel} onValueChange={onModelChange}>
              <SelectTrigger className="w-full font-mono text-sm">
                <SelectValue
                  placeholder={t('plugins:llm.selectModelPlaceholder', {
                    defaultValue: 'Select a model...',
                  })}
                />
              </SelectTrigger>
              <SelectContent>
                {selectedModel && !ollamaModels.some((m) => m.name === selectedModel) && (
                  <SelectItem value={selectedModel}>
                    <span className="font-mono">{selectedModel}</span>
                  </SelectItem>
                )}
                {ollamaModels.map((m) => {
                  const sz = formatBytes(m.size)
                  return (
                    <SelectItem key={m.name} value={m.name}>
                      <span className="flex w-full items-center justify-between gap-2">
                        <span className="font-mono">{m.name}</span>
                        {sz && (
                          <span className="font-mono text-[11px] text-muted-foreground">{sz}</span>
                        )}
                      </span>
                    </SelectItem>
                  )
                })}
              </SelectContent>
            </Select>
          ) : (
            <Input
              value={selectedModel}
              onChange={(e) => {
                const v = e.target.value
                onManualModelChange(v)
                if (!isEditing && !nameDirty) onNameChange(v)
              }}
              placeholder={t('plugins:llm.localModelPlaceholder', {
                defaultValue: 'e.g. qwen3.5:9b',
              })}
              className="font-mono text-sm"
              disabled={saving}
            />
          )}
        </FormField>

        <div className="space-y-1.5">
          <div className="flex items-center justify-between gap-2">
            <label className="text-sm font-medium text-foreground">
              {t('plugins:instanceName', { defaultValue: 'Instance Name' })}
              <span className="ml-0.5 text-error">*</span>
            </label>
            {isEditing && (
              <Badge
                variant={isActiveStatus ? 'default' : 'secondary'}
                className="h-5 px-1.5 text-[10px]"
              >
                {isActiveStatus
                  ? t('plugins:active', { defaultValue: 'Active' })
                  : t('plugins:inactive', { defaultValue: 'Inactive' })}
              </Badge>
            )}
          </div>
          <Input
            value={name}
            onChange={(e) => {
              onNameChange(e.target.value)
              onNameDirtyChange(e.target.value.trim().length > 0)
              if (nameError) onClearNameError()
            }}
            placeholder={t('plugins:instanceNamePlaceholder', { defaultValue: 'My Instance' })}
            disabled={saving}
          />
          {nameError && <p className="text-xs text-error">{nameError}</p>}
        </div>
      </div>

      {(selectedModel || isEditing) && (
        <div className="divide-y divide-border rounded-lg border border-border bg-muted-30 px-3 py-1">
          <LocalCapabilityRows
            isEditing={isEditing}
            detectedCapabilities={detectedCapabilities}
            overrideState={overrideState}
            thinkingState={thinkingState}
            onPatchMultimodalOverride={onPatchMultimodalOverride}
            onPatchEffort={onPatchEffort}
          />
        </div>
      )}
    </>
  )
}
