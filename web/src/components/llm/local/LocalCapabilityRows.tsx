import type { ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { AlignLeft, Brain, Eye, RotateCcw, Scale, Wrench } from 'lucide-react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select'
import { Switch } from '@/components/ui/switch'
import type { ThinkingEffort } from '@/types/llm-backend'
import {
  formatContextTokens,
  type DetectedCapabilities,
  type MultimodalOverrideState,
  type ThinkingEffortState,
} from './types'

interface LocalCapabilityRowsProps {
  isEditing: boolean
  detectedCapabilities: DetectedCapabilities
  overrideState: MultimodalOverrideState
  thinkingState: ThinkingEffortState
  onPatchMultimodalOverride: (value: boolean | null) => void
  onPatchEffort: (effort: ThinkingEffort) => void
}

function CapabilityRow({
  icon,
  label,
  right,
}: {
  icon: ReactNode
  label: string
  right: ReactNode
}) {
  return (
    <div className="flex min-h-9 items-center justify-between gap-3 py-1">
      <div className="flex min-w-0 items-center gap-2">
        <span className="shrink-0 text-muted-foreground">{icon}</span>
        <span className="truncate text-xs font-medium text-foreground">{label}</span>
      </div>
      <div className="flex shrink-0 items-center gap-2">{right}</div>
    </div>
  )
}

export function LocalCapabilityRows({
  isEditing,
  detectedCapabilities,
  overrideState,
  thinkingState,
  onPatchMultimodalOverride,
  onPatchEffort,
}: LocalCapabilityRowsProps) {
  const { t } = useTranslation(['plugins'])
  const showVision =
    detectedCapabilities.supports_multimodal || (isEditing && overrideState.override != null)
  const control = detectedCapabilities.reasoning?.control
  const thinkingReadOnly = control === 'readonly' || control === undefined

  return (
    <>
      {detectedCapabilities.decision && (
        <CapabilityRow
          icon={<Scale className="h-3.5 w-3.5" />}
          label={t('plugins:llm.capabilityDecision', { defaultValue: 'Decision' })}
          right={
            <Badge variant="outline" className="h-5 px-2 text-[11px] font-medium">
              {t('plugins:llm.capabilityDecisionSupported', { defaultValue: 'Supported' })}
            </Badge>
          }
        />
      )}

      {showVision && (
        <CapabilityRow
          icon={<Eye className="h-3.5 w-3.5" />}
          label={t('plugins:llm.capabilityVision')}
          right={
            isEditing ? (
              <>
                <span className="text-[11px] text-muted-foreground">
                  {overrideState.override != null
                    ? t('plugins:llm.capabilityVisionOverrideLabelText')
                    : t('plugins:llm.capabilityVisionAutoLabel')}
                </span>
                <Switch
                  checked={overrideState.effective}
                  onCheckedChange={() => onPatchMultimodalOverride(!overrideState.effective)}
                  disabled={overrideState.pending}
                  aria-label={t('plugins:llm.capabilityVision')}
                />
                {overrideState.override != null && (
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    className="h-6 w-6 p-0"
                    onClick={() => onPatchMultimodalOverride(null)}
                    disabled={overrideState.pending}
                    aria-label={t('plugins:llm.resetToAuto')}
                    title={t('plugins:llm.resetToAuto')}
                  >
                    <RotateCcw className="h-3 w-3" />
                  </Button>
                )}
              </>
            ) : (
              <Badge variant="outline" className="h-5 px-2 text-[11px] font-medium">
                {t('plugins:llm.capabilityVisionSupported', { defaultValue: 'Supported' })}
              </Badge>
            )
          }
        />
      )}

      {detectedCapabilities.supports_thinking && (
        <CapabilityRow
          icon={<Brain className="h-3.5 w-3.5" />}
          label={t('plugins:llm.capabilityThinking')}
          right={
            !isEditing || thinkingReadOnly ? (
              <Badge variant="outline" className="h-5 px-2 text-[11px] font-medium">
                {t('plugins:llm.capabilityThinkingReadOnly', { defaultValue: 'Supported' })}
              </Badge>
            ) : (
              <Select
                value={thinkingState.effort}
                onValueChange={(v) => onPatchEffort(v as ThinkingEffort)}
                disabled={thinkingState.pending}
              >
                <SelectTrigger
                  className="h-7 w-[124px] text-xs"
                  aria-label={t('plugins:llm.capabilityThinking')}
                >
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="none">{t('plugins:llm.effortNone')}</SelectItem>
                  {control !== 'boolean' && (
                    <>
                      <SelectItem value="low">{t('plugins:llm.effortLow')}</SelectItem>
                      <SelectItem value="medium">{t('plugins:llm.effortMedium')}</SelectItem>
                    </>
                  )}
                  <SelectItem value="high">{t('plugins:llm.effortHigh')}</SelectItem>
                </SelectContent>
              </Select>
            )
          }
        />
      )}

      {detectedCapabilities.supports_tools && (
        <CapabilityRow
          icon={<Wrench className="h-3.5 w-3.5" />}
          label={t('plugins:llm.capabilityTools')}
          right={
            <Badge variant="outline" className="h-5 px-2 text-[11px] font-medium">
              {t('plugins:llm.capabilityToolsSupported', { defaultValue: 'Supported' })}
            </Badge>
          }
        />
      )}

      <CapabilityRow
        icon={<AlignLeft className="h-3.5 w-3.5" />}
        label={t('plugins:llm.capabilityContext', { defaultValue: 'Context Window' })}
        right={
          <span className="font-mono text-xs tabular-nums text-foreground">
            {formatContextTokens(detectedCapabilities.max_context)}
          </span>
        }
      />
    </>
  )
}
