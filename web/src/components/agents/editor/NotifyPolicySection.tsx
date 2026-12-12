/**
 * Notify policy section — on_complete / on_alert / on_failure + channels.
 */
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { FormField } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import { Label } from '@/components/ui/label'
import { cn } from '@/lib/utils'
import type { NotifyPolicy } from '@/types'
import { EditorSection } from './EditorSection'
import { normalizeNotify } from './defaults'

export interface NotifyPolicySectionProps {
  value: NotifyPolicy
  onChange: (next: NotifyPolicy) => void
  className?: string
}

function FlagRow({
  id,
  label,
  checked,
  onCheckedChange,
}: {
  id: string
  label: string
  checked: boolean
  onCheckedChange: (v: boolean) => void
}) {
  return (
    <div className="flex items-center justify-between gap-3 rounded-md border border-border px-3 py-2.5">
      <Label htmlFor={id} className="text-sm font-medium text-foreground">
        {label}
      </Label>
      <Switch id={id} checked={checked} onCheckedChange={onCheckedChange} />
    </div>
  )
}

export function NotifyPolicySection({ value, onChange, className }: NotifyPolicySectionProps) {
  const { t } = useTranslation('agents')
  const policy = normalizeNotify(value)

  const patch = (partial: Partial<NotifyPolicy>) => {
    onChange({ ...policy, ...partial })
  }

  const channelsJoined = policy.channels.join(', ')
  const [channelsText, setChannelsText] = useState(channelsJoined)
  useEffect(() => {
    setChannelsText((prev) => {
      const prevNorm = prev.split(',').map((s) => s.trim()).filter(Boolean).join(', ')
      return prevNorm === channelsJoined ? prev : channelsJoined
    })
  }, [channelsJoined])

  return (
    <EditorSection
      title={t('editorV2.notify.title')}
      className={cn(className)}
      data-section="notify"
    >
      <FormField label={t('editorV2.notify.channels')}>
        <Input
          value={channelsText}
          onChange={(e) => {
            const raw = e.target.value
            setChannelsText(raw)
            patch({
              channels: raw
                .split(',')
                .map((s) => s.trim())
                .filter(Boolean),
            })
          }}
          onBlur={() => setChannelsText(policy.channels.join(', '))}
          placeholder="IM"
          data-testid="notify-channels"
        />
      </FormField>

      <div className="space-y-2" data-testid="notify-flags">
        <FlagRow
          id="notify-on-complete"
          label={t('editorV2.notify.onComplete')}
          checked={!!policy.on_complete}
          onCheckedChange={(on_complete) => patch({ on_complete })}
        />
        <FlagRow
          id="notify-on-alert"
          label={t('editorV2.notify.onAlert')}
          checked={!!policy.on_alert}
          onCheckedChange={(on_alert) => patch({ on_alert })}
        />
        <FlagRow
          id="notify-on-failure"
          label={t('editorV2.notify.onFailure')}
          checked={!!policy.on_failure}
          onCheckedChange={(on_failure) => patch({ on_failure })}
        />
        <FlagRow
          id="notify-pending"
          label={t('editorV2.notify.pendingConfirmation')}
          checked={!!policy.pending_confirmation}
          onCheckedChange={(pending_confirmation) => patch({ pending_confirmation })}
        />
      </div>
    </EditorSection>
  )
}
