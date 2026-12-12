import { useTranslation } from 'react-i18next'
import { ChevronDown, ChevronRight } from 'lucide-react'
import { FormField } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { PasswordInput } from '@/components/ui/password-input'

interface LocalSamplingSectionProps {
  isOllama: boolean
  isEditing: boolean
  apiKeyConfigured: boolean
  saving: boolean
  advancedOpen: boolean
  samplingSummary: string
  apiKey: string
  temperature: string
  topP: string
  topK: string
  onToggleOpen: () => void
  onApiKeyChange: (value: string) => void
  onTemperatureChange: (value: string) => void
  onTopPChange: (value: string) => void
  onTopKChange: (value: string) => void
}

export function LocalSamplingSection({
  isOllama,
  isEditing,
  apiKeyConfigured,
  saving,
  advancedOpen,
  samplingSummary,
  apiKey,
  temperature,
  topP,
  topK,
  onToggleOpen,
  onApiKeyChange,
  onTemperatureChange,
  onTopPChange,
  onTopKChange,
}: LocalSamplingSectionProps) {
  const { t } = useTranslation(['plugins'])

  return (
    <div className="overflow-hidden rounded-lg border border-border bg-background">
      <button
        type="button"
        aria-expanded={advancedOpen}
        onClick={onToggleOpen}
        className="flex w-full items-center justify-between gap-3 px-3 py-2.5 text-left text-xs font-medium text-foreground transition-colors hover:bg-muted-30"
      >
        <span className="flex shrink-0 items-center gap-1.5 whitespace-nowrap">
          {advancedOpen ? (
            <ChevronDown className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
          ) : (
            <ChevronRight className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
          )}
          <span>
            {isOllama
              ? t('plugins:llm.localSamplingParams', { defaultValue: 'Sampling Parameters' })
              : t('plugins:llm.cloudAdvanced', { defaultValue: 'Advanced' })}
          </span>
        </span>
        <span
          title={samplingSummary}
          className="min-w-0 max-w-[60%] truncate rounded-md border border-border bg-muted px-2 py-0.5 font-mono text-[11px] font-normal tabular-nums text-muted-foreground"
        >
          {samplingSummary}
        </span>
      </button>

      {advancedOpen && (
        <div className="space-y-3 border-t border-border bg-muted-30 px-3 py-3">
          {!isOllama && (
            <FormField
              label={t('plugins:llm.localApiKeyOptional', {
                defaultValue: 'API Key (optional)',
              })}
            >
              <PasswordInput
                value={apiKey}
                onChange={(e) => onApiKeyChange(e.target.value)}
                placeholder={
                  isEditing && apiKeyConfigured
                    ? t('plugins:llm.apiKeyKeepHint')
                    : 'sk-…'
                }
                disabled={saving}
              />
            </FormField>
          )}

          <div className="grid grid-cols-3 gap-2.5">
            <FormField label={t('plugins:llm.localTemperature', { defaultValue: 'Temperature' })}>
              <Input
                value={temperature}
                onChange={(e) => onTemperatureChange(e.target.value)}
                inputMode="decimal"
                className="h-8 font-mono text-xs"
                disabled={saving}
              />
            </FormField>
            <FormField label={t('plugins:llm.localTopP', { defaultValue: 'Top-P' })}>
              <Input
                value={topP}
                onChange={(e) => onTopPChange(e.target.value)}
                inputMode="decimal"
                className="h-8 font-mono text-xs"
                disabled={saving}
              />
            </FormField>
            <FormField label={t('plugins:llm.localTopK', { defaultValue: 'Top-K' })}>
              <Input
                value={topK}
                onChange={(e) => onTopKChange(e.target.value)}
                inputMode="numeric"
                className="h-8 font-mono text-xs"
                disabled={saving}
              />
            </FormField>
          </div>
        </div>
      )}
    </div>
  )
}
