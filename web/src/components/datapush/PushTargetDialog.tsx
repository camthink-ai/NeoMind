/**
 * PushTargetDialog - create or edit a push target using FullScreenDialog.
 *
 * Centered two-column desktop layout (stacked on mobile):
 * - Left: Target & Connection + Trigger & Delivery monochrome cards
 * - Right: Sticky Data Source Selection panel
 */

import { useTranslation } from 'react-i18next'
import { Send, Loader2 } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { useIsMobile } from '@/hooks/useMobile'
import {
  FullScreenDialog,
  FullScreenDialogHeader,
  FullScreenDialogContent,
  FullScreenDialogFooter,
  FullScreenDialogMain,
} from '@/components/automation/dialog'
import { PushTargetConnectionSection } from './PushTargetConnectionSection'
import { PushTargetDeliverySection } from './PushTargetDeliverySection'
import { PushTargetSourcePicker } from './PushTargetSourcePicker'
import { usePushTargetForm } from './usePushTargetForm'

export function PushTargetDialog() {
  const { t } = useTranslation()
  const isMobile = useIsMobile()
  const form = usePushTargetForm()

  return (
    <FullScreenDialog
      open={form.pushTargetDialogOpen}
      onOpenChange={form.setPushTargetDialogOpen}
    >
      <FullScreenDialogHeader
        icon={<Send className="h-4 w-4" />}
        iconBg="bg-muted"
        iconColor="text-foreground"
        title={
          form.isEditing
            ? t('common:dataPush.editTarget', 'Edit Push Target')
            : t('common:dataPush.createTarget', 'Create Push Target')
        }
        onClose={() => form.setPushTargetDialogOpen(false)}
      />

      <FullScreenDialogContent>
        <FullScreenDialogMain className="overflow-hidden">
          <div className="h-full overflow-y-auto">
            <div className="mx-auto w-full max-w-5xl px-4 py-5 sm:px-6 sm:py-6">
              <div className="grid grid-cols-1 gap-5 lg:grid-cols-[minmax(0,1.15fr)_minmax(0,1fr)] lg:items-start">
                <div className="min-w-0 space-y-5">
                  <PushTargetConnectionSection
                    isMobile={isMobile}
                    targetType={form.targetType}
                    setTargetType={form.setTargetType}
                    name={form.name}
                    setName={form.setName}
                    nameError={form.nameError}
                    clearNameError={form.clearNameError}
                    webhookUrl={form.webhookUrl}
                    setWebhookUrl={form.setWebhookUrl}
                    webhookUrlError={form.webhookUrlError}
                    clearWebhookUrlError={form.clearWebhookUrlError}
                    webhookAuthType={form.webhookAuthType}
                    setWebhookAuthType={form.setWebhookAuthType}
                    webhookAuthToken={form.webhookAuthToken}
                    setWebhookAuthToken={form.setWebhookAuthToken}
                    webhookAuthUser={form.webhookAuthUser}
                    setWebhookAuthUser={form.setWebhookAuthUser}
                    webhookAuthPass={form.webhookAuthPass}
                    setWebhookAuthPass={form.setWebhookAuthPass}
                    mqttMode={form.mqttMode}
                    setMqttMode={form.setMqttMode}
                    brokers={form.brokers}
                    selectedBrokerId={form.selectedBrokerId}
                    onSelectBroker={form.handleSelectBroker}
                    mqttBroker={form.mqttBroker}
                    setMqttBroker={form.setMqttBroker}
                    mqttBrokerError={form.mqttBrokerError}
                    clearMqttBrokerError={form.clearMqttBrokerError}
                    mqttPort={form.mqttPort}
                    setMqttPort={form.setMqttPort}
                    mqttUsername={form.mqttUsername}
                    setMqttUsername={form.setMqttUsername}
                    mqttPassword={form.mqttPassword}
                    setMqttPassword={form.setMqttPassword}
                    mqttTopic={form.mqttTopic}
                    setMqttTopic={form.setMqttTopic}
                    mqttTopicError={form.mqttTopicError}
                    clearMqttTopicError={form.clearMqttTopicError}
                    mqttQos={form.mqttQos}
                    setMqttQos={form.setMqttQos}
                  />

                  <PushTargetDeliverySection
                    isMobile={isMobile}
                    scheduleType={form.scheduleType}
                    setScheduleType={form.setScheduleType}
                    intervalSecs={form.intervalSecs}
                    setIntervalSecs={form.setIntervalSecs}
                    eventTypes={form.eventTypes}
                    setEventTypes={form.setEventTypes}
                    batchEnabled={form.batchEnabled}
                    setBatchEnabled={form.setBatchEnabled}
                    batchFormat={form.batchFormat}
                    setBatchFormat={form.setBatchFormat}
                    batchSize={form.batchSize}
                    setBatchSize={form.setBatchSize}
                    batchIntervalMs={form.batchIntervalMs}
                    setBatchIntervalMs={form.setBatchIntervalMs}
                  />
                </div>

                <PushTargetSourcePicker
                  isMobile={isMobile}
                  sourcesLoading={form.sourcesLoading}
                  groupedSources={form.groupedSources}
                  selectedSources={form.selectedSources}
                  selectedSourcesList={form.selectedSourcesList}
                  sourceSearch={form.sourceSearch}
                  setSourceSearch={form.setSourceSearch}
                  expandedGroups={form.expandedGroups}
                  toggleGroupExpand={form.toggleGroupExpand}
                  toggleGroup={form.toggleGroup}
                  toggleSource={form.toggleSource}
                  clearAll={form.clearAll}
                  showAdvanced={form.showAdvanced}
                  setShowAdvanced={form.setShowAdvanced}
                  manualPatterns={form.manualPatterns}
                  setManualPatterns={form.setManualPatterns}
                />
              </div>
            </div>
          </div>
        </FullScreenDialogMain>
      </FullScreenDialogContent>

      <FullScreenDialogFooter className="flex-col items-stretch">
        <div className="mx-auto flex w-full max-w-5xl items-center justify-between gap-3">
          <div className="hidden sm:flex items-center gap-2 text-xs text-muted-foreground">
            <span className="font-mono uppercase text-foreground">{form.targetType}</span>
            <span>·</span>
            <span>
              {form.selectedSourcesList.length > 0
                ? t('common:dataPush.sourceSelected', {
                    count: form.selectedSourcesList.length,
                  })
                : t('common:dataPush.allSources', 'All sources')}
            </span>
          </div>
          <div className="flex flex-1 sm:flex-initial justify-end gap-2">
            <Button
              variant="outline"
              size={isMobile ? 'default' : 'sm'}
              onClick={() => form.setPushTargetDialogOpen(false)}
              disabled={form.isSubmitting}
              className={isMobile ? 'min-w-[100px] h-11 flex-1' : ''}
            >
              {t('common:cancel', 'Cancel')}
            </Button>
            <Button
              size={isMobile ? 'default' : 'sm'}
              onClick={form.handleSave}
              disabled={!form.isValid || form.isSubmitting}
              className={isMobile ? 'min-w-[100px] h-11 flex-1' : ''}
            >
              {form.isSubmitting ? <Loader2 className="h-4 w-4 mr-2 animate-spin" /> : null}
              {form.isEditing ? t('common:save', 'Save') : t('common:create', 'Create')}
            </Button>
          </div>
        </div>
      </FullScreenDialogFooter>
    </FullScreenDialog>
  )
}
