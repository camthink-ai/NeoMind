import { useTranslation } from 'react-i18next'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Collapsible, CollapsibleContent } from '@/components/ui/collapsible'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import type { PillarDraft } from './decisionCompanionMeta'

interface DecisionPillarRowProps {
  pillarKey: string
  label: string
  minThreshold: number
  maxThreshold: number
  calls: number
  applied: number
  mode?: string
  hasConfig: boolean
  draft: PillarDraft
  tuningOpen: boolean
  canEdit: boolean
  disabled: boolean
  visionUnavailable?: boolean
  onModeChange: (mode: string) => void
  onDraftChange: (next: PillarDraft) => void
  onApplyTuning: () => void
  onResetTuning: () => void
}

const MODE_OPTIONS = [
  { value: 'auto', labelKey: 'plugins:llm.decisionModeAuto' },
  { value: 'active', labelKey: 'plugins:llm.decisionModeActive' },
  { value: 'shadow', labelKey: 'plugins:llm.decisionModeShadow' },
  { value: 'off', labelKey: 'plugins:llm.decisionModeOff' },
] as const

const MODE_LABEL_BY_VALUE: Record<string, string> = Object.fromEntries(
  MODE_OPTIONS.map((o) => [o.value, o.labelKey]),
)

export function DecisionPillarRow({
  pillarKey,
  label,
  minThreshold,
  maxThreshold,
  calls,
  applied,
  mode,
  hasConfig,
  draft,
  tuningOpen,
  canEdit,
  disabled,
  visionUnavailable = false,
  onModeChange,
  onDraftChange,
  onApplyTuning,
  onResetTuning,
}: DecisionPillarRowProps) {
  const { t } = useTranslation(['plugins'])
  const controlsDisabled = disabled || visionUnavailable

  return (
    <div data-settings-row className={controlsDisabled ? 'py-3 opacity-75' : 'py-3'}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-2">
            <Label className="truncate text-sm font-medium text-foreground">{label}</Label>
            {visionUnavailable && (
              <Badge
                variant="outline"
                data-testid={`pillar-vision-unsupported-${pillarKey}`}
                title={t('plugins:llm.pillarRequiresVisionHint')}
                className="shrink-0 text-nano font-normal text-muted-foreground"
              >
                {t('plugins:llm.pillarRequiresVision')}
              </Badge>
            )}
            <Badge
              variant="outline"
              className="shrink-0 font-mono text-mini font-normal text-muted-foreground tabular-nums"
            >
              {calls}/{applied}
            </Badge>
          </div>
          {visionUnavailable && (
            <p className="mt-1 text-nano text-muted-foreground">
              {t('plugins:llm.pillarRequiresVisionHint')}
            </p>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-2">
          {mode &&
            (canEdit ? (
              <Select value={mode} onValueChange={onModeChange} disabled={controlsDisabled}>
                <SelectTrigger
                  data-testid={`pillar-mode-${pillarKey}`}
                  aria-label={label}
                  className="h-8 w-32 text-xs sm:h-8"
                >
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {MODE_OPTIONS.map((opt) => (
                    <SelectItem key={opt.value} value={opt.value} className="text-xs">
                      {t(opt.labelKey)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            ) : (
              <Badge variant="outline" className="text-mini font-normal">
                {MODE_LABEL_BY_VALUE[mode] ? t(MODE_LABEL_BY_VALUE[mode]) : mode}
              </Badge>
            ))}
        </div>
      </div>

      <Collapsible open={tuningOpen && hasConfig && canEdit}>
        <CollapsibleContent>
          <div className="mt-2.5 flex flex-wrap items-end gap-2.5">
            <div className="flex flex-col gap-1">
              <Label
                htmlFor={`pillar-threshold-${pillarKey}`}
                className="text-mini text-muted-foreground"
              >
                {t('plugins:llm.decisionPillarThreshold')}
              </Label>
              <Input
                id={`pillar-threshold-${pillarKey}`}
                type="number"
                min={minThreshold}
                max={maxThreshold}
                step={0.05}
                aria-label={`${label} ${t('plugins:llm.decisionPillarThreshold')}`}
                data-testid={`pillar-threshold-${pillarKey}`}
                value={draft.threshold}
                disabled={controlsDisabled}
                onChange={(e) => onDraftChange({ ...draft, threshold: e.target.value })}
                className="h-8 w-24 font-mono text-xs tabular-nums"
              />
            </div>

            <div className="flex flex-col gap-1">
              <Label
                htmlFor={`pillar-timeout-${pillarKey}`}
                className="text-mini text-muted-foreground"
              >
                {t('plugins:llm.decisionPillarTimeoutMs')}
              </Label>
              <Input
                id={`pillar-timeout-${pillarKey}`}
                type="number"
                min={50}
                max={30000}
                step={100}
                aria-label={`${label} ${t('plugins:llm.decisionPillarTimeoutMs')}`}
                data-testid={`pillar-timeout-${pillarKey}`}
                value={draft.timeoutMs}
                disabled={controlsDisabled}
                onChange={(e) => onDraftChange({ ...draft, timeoutMs: e.target.value })}
                className="h-8 w-28 font-mono text-xs tabular-nums"
              />
            </div>

            <div className="flex items-center gap-1.5">
              <Button
                type="button"
                size="sm"
                variant="outline"
                data-testid={`pillar-apply-${pillarKey}`}
                disabled={controlsDisabled}
                onClick={onApplyTuning}
              >
                {t('plugins:llm.decisionPillarApply')}
              </Button>
              <Button
                type="button"
                size="sm"
                variant="ghost"
                data-testid={`pillar-reset-${pillarKey}`}
                disabled={controlsDisabled}
                className="text-muted-foreground hover:text-foreground"
                onClick={onResetTuning}
              >
                {t('plugins:llm.decisionPillarReset')}
              </Button>
            </div>
          </div>
        </CollapsibleContent>
      </Collapsible>
    </div>
  )
}
