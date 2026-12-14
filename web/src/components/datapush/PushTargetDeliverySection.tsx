import { useTranslation } from 'react-i18next'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Checkbox } from '@/components/ui/checkbox'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import { cn } from '@/lib/utils'
import { textMini } from '@/design-system/tokens/typography'
import {
  DEFAULT_EVENT_TYPES,
  ONLINE_EVENT_TYPES,
  TRANSPORT_EVENT_TYPES,
  isEventGroupEnabled,
  toggleEventGroup,
} from './pushTargetHelpers'

export interface PushTargetDeliveryProps {
  isMobile: boolean
  scheduleType: 'event_driven' | 'interval'
  setScheduleType: (v: 'event_driven' | 'interval') => void
  intervalSecs: number
  setIntervalSecs: (v: number) => void
  eventTypes: string[]
  setEventTypes: React.Dispatch<React.SetStateAction<string[]>>
  batchEnabled: boolean
  setBatchEnabled: (v: boolean) => void
  batchFormat: 'flat' | 'nested'
  setBatchFormat: (v: 'flat' | 'nested') => void
  batchSize: number
  setBatchSize: (v: number) => void
  batchIntervalMs: number
  setBatchIntervalMs: (v: number) => void
}

const EVENT_GROUPS = [
  {
    group: DEFAULT_EVENT_TYPES,
    key: 'common:dataPush.eventTypeMetrics',
    fallback: 'Device & extension metrics',
  },
  {
    group: ONLINE_EVENT_TYPES,
    key: 'common:dataPush.eventTypeOnline',
    fallback: 'Device online / offline',
  },
  {
    group: TRANSPORT_EVENT_TYPES,
    key: 'common:dataPush.eventTypeTransport',
    fallback: 'Device transport connected / disconnected',
  },
] as const

export function PushTargetDeliverySection(props: PushTargetDeliveryProps) {
  const { t } = useTranslation()
  const {
    isMobile,
    scheduleType,
    setScheduleType,
    intervalSecs,
    setIntervalSecs,
    eventTypes,
    setEventTypes,
    batchEnabled,
    setBatchEnabled,
    batchFormat,
    setBatchFormat,
    batchSize,
    setBatchSize,
    batchIntervalMs,
    setBatchIntervalMs,
  } = props

  const fieldCls = isMobile ? 'h-11 text-base' : 'h-9 text-sm'

  return (
    <section className="rounded-xl border border-border bg-card p-4 sm:p-5 space-y-4">
      <h3 className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
        {t('common:dataPush.sectionDelivery', 'Trigger & Delivery')}
      </h3>

      {/* Schedule */}
      <div className="space-y-3">
        <div
          className={cn(
            'grid gap-3',
            scheduleType === 'interval' ? 'grid-cols-1 sm:grid-cols-2' : 'grid-cols-1',
          )}
        >
          <div className="space-y-1.5">
            <Label className="text-sm font-medium">
              {t('common:dataPush.schedule', 'Schedule')}
            </Label>
            <Select
              value={scheduleType}
              onValueChange={(v) => setScheduleType(v as 'event_driven' | 'interval')}
            >
              <SelectTrigger className={fieldCls}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="event_driven">{t('common:dataPush.eventDriven')}</SelectItem>
                <SelectItem value="interval">{t('common:dataPush.intervalSchedule')}</SelectItem>
              </SelectContent>
            </Select>
          </div>

          {scheduleType === 'interval' && (
            <div className="space-y-1.5">
              <Label className="text-sm font-medium">
                {t('common:dataPush.intervalSecs', 'Interval (seconds)')}
              </Label>
              <Input
                type="number"
                value={intervalSecs}
                onChange={(e) => setIntervalSecs(Number(e.target.value))}
                min={1}
                placeholder={t('common:dataPush.intervalSecs')}
                className={fieldCls}
              />
            </div>
          )}
        </div>

        {scheduleType === 'event_driven' && (
          <div className="space-y-2">
            <div className="flex flex-col gap-0.5">
              <span className={cn(textMini, 'font-medium text-muted-foreground')}>
                {t('common:dataPush.eventTypes', 'Event Types')}
              </span>
              <span className={cn(textMini, 'text-muted-foreground')}>
                {t(
                  'common:dataPush.eventTypesHint',
                  'Choose which real-time events trigger this push target',
                )}
              </span>
            </div>
            <div className="space-y-1 rounded-lg border border-border bg-muted/20 p-2">
              {EVENT_GROUPS.map(({ group, key, fallback }) => {
                const checked = isEventGroupEnabled(eventTypes, group)
                const isLastEnabled = checked && toggleEventGroup(eventTypes, group) === eventTypes
                return (
                  <label
                    key={key}
                    className={cn(
                      'flex items-center gap-2.5 rounded-md px-2 py-1.5 text-sm transition-colors',
                      isLastEnabled
                        ? 'cursor-not-allowed opacity-80'
                        : 'cursor-pointer hover:bg-muted/50',
                    )}
                  >
                    <Checkbox
                      checked={checked}
                      disabled={isLastEnabled}
                      onCheckedChange={() =>
                        setEventTypes((prev) => toggleEventGroup(prev, group))
                      }
                    />
                    <span>{t(key, fallback)}</span>
                  </label>
                )
              })}
            </div>
          </div>
        )}
      </div>

      {/* Batch / Aggregation */}
      <div className="space-y-3 border-t border-border pt-4">
        <div className="space-y-1">
          <Label className="text-sm font-medium">
            {t('common:dataPush.batchConfig', 'Batch Aggregation')}
          </Label>
          <p className={cn(textMini, 'text-muted-foreground')}>
            {t(
              'common:dataPush.batchConfigDesc',
              'Aggregate multiple events into a single payload to reduce requests',
            )}
          </p>
        </div>

        <Select
          value={batchEnabled ? 'batched' : 'immediate'}
          onValueChange={(v) => setBatchEnabled(v === 'batched')}
        >
          <SelectTrigger className={fieldCls}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="immediate">
              {t('common:dataPush.batchOff', 'Immediate (per event)')}
            </SelectItem>
            <SelectItem value="batched">
              {t('common:dataPush.batchOn', 'Batched (aggregate)')}
            </SelectItem>
          </SelectContent>
        </Select>

        {batchEnabled && (
          <div className="space-y-3 rounded-lg border border-border bg-muted/20 p-3">
            <div className="space-y-1.5">
              <Label className={cn(textMini, 'font-medium text-muted-foreground')}>
                {t('common:dataPush.batchFormat', 'Payload Format')}
              </Label>
              <Select
                value={batchFormat}
                onValueChange={(v) => setBatchFormat(v as 'flat' | 'nested')}
              >
                <SelectTrigger className={fieldCls}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="flat">
                    {t('common:dataPush.batchFormatFlat', 'Flat (item list)')}
                  </SelectItem>
                  <SelectItem value="nested">
                    {t('common:dataPush.batchFormatNested', 'Nested (by device/source)')}
                  </SelectItem>
                </SelectContent>
              </Select>
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              <div className="space-y-1.5">
                <Label className={cn(textMini, 'font-medium text-muted-foreground')}>
                  {t('common:dataPush.batchSize', 'Batch Size')}
                </Label>
                <Input
                  type="number"
                  value={batchSize}
                  onChange={(e) => setBatchSize(Number(e.target.value))}
                  min={2}
                  max={1000}
                  placeholder="50"
                  className={fieldCls}
                />
              </div>
              <div className="space-y-1.5">
                <Label className={cn(textMini, 'font-medium text-muted-foreground')}>
                  {t('common:dataPush.batchInterval', 'Max Interval (ms)')}
                </Label>
                <Input
                  type="number"
                  value={batchIntervalMs}
                  onChange={(e) => setBatchIntervalMs(Number(e.target.value))}
                  min={100}
                  max={60000}
                  placeholder="2000"
                  className={fieldCls}
                />
              </div>
            </div>

            <p className={cn(textMini, 'text-muted-foreground')}>
              {t(
                'common:dataPush.batchFieldsHint',
                'Flushes when batch size or max interval is reached, whichever comes first',
              )}
            </p>
          </div>
        )}
      </div>
    </section>
  )
}
