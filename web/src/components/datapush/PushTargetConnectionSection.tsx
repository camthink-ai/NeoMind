import { useTranslation } from 'react-i18next'
import { Send, Server, KeyRound, Link2 } from 'lucide-react'
import { Input } from '@/components/ui/input'
import { PasswordInput } from '@/components/ui/password-input'
import { Label } from '@/components/ui/label'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import { cn } from '@/lib/utils'
import { textMini, textNano } from '@/design-system/tokens/typography'
import type { PushTargetType, ExternalBroker } from '@/types'
import { isMaskedSecret } from './pushTargetHelpers'

export interface PushTargetConnectionProps {
  isMobile: boolean
  targetType: PushTargetType
  setTargetType: (type: PushTargetType) => void
  name: string
  setName: (v: string) => void
  nameError: string | null
  clearNameError: () => void
  webhookUrl: string
  setWebhookUrl: (v: string) => void
  webhookUrlError: string | null
  clearWebhookUrlError: () => void
  webhookAuthType: 'none' | 'token' | 'basic'
  setWebhookAuthType: (v: 'none' | 'token' | 'basic') => void
  webhookAuthToken: string
  setWebhookAuthToken: (v: string) => void
  webhookAuthUser: string
  setWebhookAuthUser: (v: string) => void
  webhookAuthPass: string
  setWebhookAuthPass: (v: string) => void
  mqttMode: 'select' | 'manual'
  setMqttMode: (v: 'select' | 'manual') => void
  brokers: ExternalBroker[]
  selectedBrokerId: string
  onSelectBroker: (id: string) => void
  mqttBroker: string
  setMqttBroker: (v: string) => void
  mqttBrokerError: string | null
  clearMqttBrokerError: () => void
  mqttPort: number
  setMqttPort: (v: number) => void
  mqttUsername: string
  setMqttUsername: (v: string) => void
  mqttPassword: string
  setMqttPassword: (v: string) => void
  mqttTopic: string
  setMqttTopic: (v: string) => void
  mqttTopicError: string | null
  clearMqttTopicError: () => void
  mqttQos: number
  setMqttQos: (v: number) => void
}

export function PushTargetConnectionSection(props: PushTargetConnectionProps) {
  const { t } = useTranslation()
  const {
    isMobile,
    targetType,
    setTargetType,
    name,
    setName,
    nameError,
    clearNameError,
    webhookUrl,
    setWebhookUrl,
    webhookUrlError,
    clearWebhookUrlError,
    webhookAuthType,
    setWebhookAuthType,
    webhookAuthToken,
    setWebhookAuthToken,
    webhookAuthUser,
    setWebhookAuthUser,
    webhookAuthPass,
    setWebhookAuthPass,
    mqttMode,
    setMqttMode,
    brokers,
    selectedBrokerId,
    onSelectBroker,
    mqttBroker,
    setMqttBroker,
    mqttBrokerError,
    clearMqttBrokerError,
    mqttPort,
    setMqttPort,
    mqttUsername,
    setMqttUsername,
    mqttPassword,
    setMqttPassword,
    mqttTopic,
    setMqttTopic,
    mqttTopicError,
    clearMqttTopicError,
    mqttQos,
    setMqttQos,
  } = props

  const fieldCls = isMobile ? 'h-11 text-base' : 'h-9 text-sm'
  const selectedBroker = brokers.find((br) => br.id === selectedBrokerId)

  return (
    <section className="rounded-xl border border-border bg-card p-4 sm:p-5 space-y-4">
      <h3 className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
        {t('common:dataPush.sectionConnection', 'Target & Connection')}
      </h3>

      {/* Target Type */}
      <div className="space-y-2">
        <Label className="text-sm font-medium">
          {t('common:dataPush.targetType', 'Target Type')}
        </Label>
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
          {(['webhook', 'mqtt'] as PushTargetType[]).map((type) => {
            const isActive = targetType === type
            const Icon = type === 'webhook' ? Send : Server
            return (
              <button
                key={type}
                type="button"
                onClick={() => setTargetType(type)}
                className={cn(
                  'flex items-center gap-3 rounded-lg border p-3 text-left transition-colors',
                  isActive
                    ? 'border-foreground/50 bg-muted/60'
                    : 'border-border bg-background hover:border-foreground/30 hover:bg-muted/30',
                )}
              >
                <div
                  className={cn(
                    'flex h-8 w-8 shrink-0 items-center justify-center rounded-md transition-colors',
                    isActive
                      ? 'bg-foreground text-background'
                      : 'bg-muted text-muted-foreground',
                  )}
                >
                  <Icon className="h-4 w-4" />
                </div>
                <div className="min-w-0">
                  <div className="text-sm font-medium leading-tight">
                    {type.toUpperCase()}
                  </div>
                  <p className={cn(textMini, 'mt-0.5 truncate text-muted-foreground')}>
                    {type === 'webhook'
                      ? t('common:dataPush.webhookDesc', 'Send data via HTTP POST')
                      : t('common:dataPush.mqttDesc', 'Publish to MQTT topic')}
                  </p>
                </div>
              </button>
            )
          })}
        </div>
      </div>

      {/* Name */}
      <div className="space-y-1.5">
        <Label className="text-sm font-medium">
          {t('common:dataPush.name', 'Name')} <span className="text-error">*</span>
        </Label>
        <Input
          value={name}
          onChange={(e) => {
            setName(e.target.value)
            clearNameError()
          }}
          placeholder={t('common:dataPush.namePlaceholder', 'My Push Target')}
          className={cn(fieldCls, nameError && 'border-error')}
        />
        {nameError && <p className="text-xs text-error">{nameError}</p>}
      </div>

      {/* Protocol-specific fields */}
      {targetType === 'webhook' ? (
        <div className="space-y-3">
          <div className="space-y-1.5">
            <Label className="text-sm font-medium">
              {t('common:dataPush.webhookUrl', 'Webhook URL')} <span className="text-error">*</span>
            </Label>
            <Input
              type="url"
              value={webhookUrl}
              onChange={(e) => {
                setWebhookUrl(e.target.value)
                clearWebhookUrlError()
              }}
              placeholder="https://example.com/webhook"
              className={cn(fieldCls, webhookUrlError && 'border-error')}
            />
            {webhookUrlError && <p className="text-xs text-error">{webhookUrlError}</p>}
          </div>

          <div className="space-y-1.5">
            <Label className="flex items-center gap-1.5 text-sm font-medium">
              <KeyRound className="h-3.5 w-3.5 text-muted-foreground" />
              {t('common:dataPush.webhookAuthType', 'Authentication')}
            </Label>
            <Select
              value={webhookAuthType}
              onValueChange={(v) => setWebhookAuthType(v as 'none' | 'token' | 'basic')}
            >
              <SelectTrigger className={fieldCls}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="none">{t('common:dataPush.webhookNoAuth', 'None')}</SelectItem>
                <SelectItem value="token">
                  {t('common:dataPush.webhookAuthToken', 'Bearer Token')}
                </SelectItem>
                <SelectItem value="basic">
                  {t('common:dataPush.webhookBasicAuth', 'Basic Auth')}
                </SelectItem>
              </SelectContent>
            </Select>
          </div>

          {webhookAuthType === 'token' && (
            <div className="space-y-1.5">
              <Label className={cn(textMini, 'font-medium text-muted-foreground')}>
                {t('common:dataPush.webhookAuthToken', 'Bearer Token')}
              </Label>
              <PasswordInput
                value={webhookAuthToken}
                onChange={(e) => setWebhookAuthToken(e.target.value)}
                placeholder={t('common:dataPush.webhookAuthTokenPlaceholder', 'Authorization token')}
                className={fieldCls}
              />
            </div>
          )}

          {webhookAuthType === 'basic' && (
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              <div className="space-y-1.5">
                <Label className={cn(textMini, 'font-medium text-muted-foreground')}>
                  {t('common:dataPush.webhookUsername', 'Username')}
                </Label>
                <Input
                  value={webhookAuthUser}
                  onChange={(e) => setWebhookAuthUser(e.target.value)}
                  placeholder={t('common:dataPush.webhookUsername', 'Username')}
                  className={fieldCls}
                />
              </div>
              <div className="space-y-1.5">
                <Label className={cn(textMini, 'font-medium text-muted-foreground')}>
                  {t('common:dataPush.webhookPassword', 'Password')}
                </Label>
                <PasswordInput
                  value={webhookAuthPass}
                  onChange={(e) => setWebhookAuthPass(e.target.value)}
                  placeholder={t('common:dataPush.webhookPassword', 'Password')}
                  className={fieldCls}
                />
              </div>
            </div>
          )}
        </div>
      ) : (
        <div className="space-y-3">
          <div className="space-y-1.5">
            <Label className="text-sm font-medium">
              {t('common:dataPush.mqttBrokerSource', 'Broker Source')}
            </Label>
            <Select
              value={mqttMode}
              onValueChange={(v) => {
                setMqttMode(v as 'select' | 'manual')
                clearMqttBrokerError()
              }}
            >
              <SelectTrigger className={fieldCls}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="select">
                  <span className="flex items-center gap-2">
                    <Link2 className="h-3.5 w-3.5 text-muted-foreground" />
                    {t('common:dataPush.mqttSelectBroker', 'Select broker')}
                  </span>
                </SelectItem>
                <SelectItem value="manual">
                  {t('common:dataPush.mqttManualInput', 'Manual input')}
                </SelectItem>
              </SelectContent>
            </Select>
          </div>

          {mqttMode === 'select' ? (
            <div className="space-y-2">
              <div className="space-y-1.5">
                <Label className={cn(textMini, 'font-medium text-muted-foreground')}>
                  {t('common:dataPush.mqttBroker', 'MQTT Broker')} <span className="text-error">*</span>
                </Label>
                <Select value={selectedBrokerId} onValueChange={onSelectBroker}>
                  <SelectTrigger className={cn(fieldCls, mqttBrokerError && 'border-error')}>
                    <SelectValue placeholder={t('common:dataPush.mqttSelectBroker')} />
                  </SelectTrigger>
                  <SelectContent>
                    {brokers.length === 0 ? (
                      <SelectItem value="_none" disabled>
                        {t('common:dataPush.sourceEmpty', 'No brokers found')}
                      </SelectItem>
                    ) : (
                      brokers.map((b) => (
                        <SelectItem key={b.id} value={b.id}>
                          <span className="flex items-center gap-2">
                            <span className="truncate">{b.name}</span>
                            <span className={cn(textNano, 'font-mono text-muted-foreground')}>
                              {b.broker}:{b.port}
                            </span>
                          </span>
                        </SelectItem>
                      ))
                    )}
                  </SelectContent>
                </Select>
                {mqttBrokerError && <p className="text-xs text-error">{mqttBrokerError}</p>}
              </div>

              {selectedBroker && isMaskedSecret(selectedBroker.password) && (
                <div className="space-y-1.5">
                  <Label className={cn(textMini, 'font-medium text-muted-foreground')}>
                    {t('common:dataPush.mqttPassword', 'Password')}
                  </Label>
                  <PasswordInput
                    value={mqttPassword}
                    onChange={(e) => setMqttPassword(e.target.value)}
                    placeholder={t(
                      'common:dataPush.mqttBrokerPasswordPlaceholder',
                      'Enter broker password (not pre-filled for security)',
                    )}
                    className={fieldCls}
                  />
                  <p className={cn(textMini, 'text-muted-foreground')}>
                    {t(
                      'common:dataPush.mqttBrokerPasswordHint',
                      'Saved broker passwords are masked by the server. Re-enter the password if this broker requires authentication.',
                    )}
                  </p>
                </div>
              )}
            </div>
          ) : (
            <div className="space-y-3">
              <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
                <div className="space-y-1.5 sm:col-span-2">
                  <Label className={cn(textMini, 'font-medium text-muted-foreground')}>
                    {t('common:dataPush.mqttBroker', 'MQTT Broker')} <span className="text-error">*</span>
                  </Label>
                  <Input
                    value={mqttBroker}
                    onChange={(e) => {
                      setMqttBroker(e.target.value)
                      if (mqttBrokerError) clearMqttBrokerError()
                    }}
                    placeholder="broker.example.com"
                    aria-invalid={!!mqttBrokerError}
                    className={cn(fieldCls, mqttBrokerError && 'border-error')}
                  />
                  {mqttBrokerError && <p className="text-xs text-error">{mqttBrokerError}</p>}
                </div>
                <div className="space-y-1.5">
                  <Label className={cn(textMini, 'font-medium text-muted-foreground')}>
                    {t('common:dataPush.mqttPort', 'Port')}
                  </Label>
                  <Input
                    type="number"
                    value={mqttPort}
                    onChange={(e) => setMqttPort(Number(e.target.value))}
                    placeholder={t('common:dataPush.mqttPort', 'Port')}
                    className={fieldCls}
                  />
                </div>
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div className="space-y-1.5">
                  <Label className={cn(textMini, 'font-medium text-muted-foreground')}>
                    {t('common:dataPush.mqttUsername', 'Username')}
                  </Label>
                  <Input
                    value={mqttUsername}
                    onChange={(e) => setMqttUsername(e.target.value)}
                    placeholder={t('common:dataPush.mqttUsername', 'Username')}
                    className={fieldCls}
                  />
                </div>
                <div className="space-y-1.5">
                  <Label className={cn(textMini, 'font-medium text-muted-foreground')}>
                    {t('common:dataPush.mqttPassword', 'Password')}
                  </Label>
                  <PasswordInput
                    value={mqttPassword}
                    onChange={(e) => setMqttPassword(e.target.value)}
                    placeholder={t('common:dataPush.mqttPassword', 'Password')}
                    className={fieldCls}
                  />
                </div>
              </div>
            </div>
          )}

          {/* Topic + QoS */}
          <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
            <div className="space-y-1.5 sm:col-span-2">
              <Label className={cn(textMini, 'font-medium text-muted-foreground')}>
                {t('common:dataPush.mqttTopic', 'Topic')} <span className="text-error">*</span>
              </Label>
              <Input
                value={mqttTopic}
                onChange={(e) => {
                  setMqttTopic(e.target.value)
                  if (mqttTopicError) clearMqttTopicError()
                }}
                placeholder="neomind/data"
                aria-invalid={!!mqttTopicError}
                className={cn(fieldCls, mqttTopicError && 'border-error')}
              />
              {mqttTopicError && <p className="text-xs text-error">{mqttTopicError}</p>}
            </div>
            <div className="space-y-1.5">
              <Label className={cn(textMini, 'font-medium text-muted-foreground')}>
                {t('common:dataPush.mqttQos', 'QoS')}
              </Label>
              <Select value={String(mqttQos)} onValueChange={(v) => setMqttQos(Number(v))}>
                <SelectTrigger className={fieldCls}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="0">QoS 0</SelectItem>
                  <SelectItem value="1">QoS 1</SelectItem>
                  <SelectItem value="2">QoS 2</SelectItem>
                </SelectContent>
              </Select>
            </div>
          </div>
        </div>
      )}
    </section>
  )
}
