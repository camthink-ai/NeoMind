import React, { useEffect, useState } from 'react'
import { Check, Eye } from 'lucide-react'
import { api } from '@/lib/api'
import { cn } from '@/lib/utils'
import { isImageDataSource } from '@/hooks/useDataSource/helpers'
import { getSourceId } from '@/types/dashboard'
import type { DeviceCurrentStateResponse } from '@/types/device'
import { Field } from '@/components/ui/field'
import { Label } from '@/components/ui/label'
import { Input } from '@/components/ui/input'
import { Textarea } from '@/components/ui/textarea'
import { Checkbox } from '@/components/ui/checkbox'
import { SelectField } from '../../ConfigFieldComponents'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import type { DataSourceOrList } from '@/types/dashboard'
import type { ComponentConfigSchema } from '@/components/dashboard/config/ComponentConfigBuilder'
import type { SchemaContext, Updaters } from '../types'

interface BusinessSchemaConfig {
  dataSource?: DataSourceOrList
  modelId?: string
  systemPrompt?: string
  contextWindowSize?: number
  cardStyle?: string
  showLastSeen?: boolean
  showMedia?: boolean
  severityFilter?: string
  maxItems?: number
  activeOnly?: boolean
  deviceId?: string
  [key: string]: unknown
}

export function getAgentMonitorSchema(rawConfig: Record<string, unknown>, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const config = rawConfig as BusinessSchemaConfig
  const { t, agents, agentsLoading } = ctx
  const { updateConfig: _updateConfig, updateDataSource } = u
  return {
          dataSourceSections: [
            {
              type: 'custom' as const,
              render: () => {
                // Read from componentConfig which is kept up-to-date by updateDataSource
                const currentAgentId = (config.dataSource as { agentId?: string } | undefined)?.agentId || ''
                // Use agents directly from component state (loaded by the agents loading effect)
                const agentsList = agents
                
                return (
                  <div className="space-y-3">
                    <Field>
                      <Label>{t('dashboardComponents:agentMonitorWidget.selectAgent')}</Label>
                      <Select
                        value={currentAgentId}
                        onValueChange={(value) => {
                          
                          updateDataSource({ type: 'agent', agentId: value })
                        }}
                        disabled={agentsLoading}
                      >
                        <SelectTrigger className="h-9">
                          <SelectValue placeholder={agentsLoading ? t('common:loading') : t('dashboardComponents:agentMonitorWidget.selectAgent')} />
                        </SelectTrigger>
                        <SelectContent>
                          {agentsList.map((agent) => (
                            <SelectItem key={agent.id} value={agent.id}>
                              {agent.name}
                            </SelectItem>
                          ))}
                          {agentsList.length === 0 && !agentsLoading && (
                            <div className="px-2 py-4 text-center text-sm text-muted-foreground">
                              {t('agents:noAgents')}
                            </div>
                          )}
                        </SelectContent>
                      </Select>
                    </Field>
                  </div>
                )
              },
            },
          ],
        }

}

export function getAIAnalystSchema(rawConfig: Record<string, unknown>, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const config = rawConfig as BusinessSchemaConfig
  const { t, agents: _agents, visionModels, visionModelsLoading } = ctx
  const { updateConfig, updateDataSource } = u
  return {
          dataSourceSections: [
            {
              type: 'data-source' as const,
              props: {
                dataSource: config.dataSource,
                onChange: updateDataSource,
                allowedTypes: ['device-metric', 'extension', 'command', 'extension-command', 'ai'],
                multiple: true,
              },
            },
          ],
          displaySections: [
            {
              type: 'custom' as const,
              render: () => {
                const modelsList = visionModels
                return (
                  <div className="space-y-3">
                    <Field>
                      <Label>{t('dashboardComponents:aiAnalyst.selectModel')}</Label>
                      <Select
                        value={config.modelId || ''}
                        onValueChange={(value) => updateConfig('modelId')(value)}
                        disabled={visionModelsLoading}
                      >
                        <SelectTrigger className="h-9">
                          <SelectValue placeholder={visionModelsLoading ? t('common:loading') : t('dashboardComponents:aiAnalyst.selectModelPlaceholder')} />
                        </SelectTrigger>
                        <SelectContent>
                          {modelsList.map((model) => (
                            <SelectItem key={model.id} value={model.id}>
                              <div className="flex items-center gap-2">
                                <span>{model.name}</span>
                                <span className="text-xs text-muted-foreground">({model.backendName})</span>
                                {model.isMultimodal && (
                                  <Eye className="h-3 w-3 text-info" />
                                )}
                              </div>
                            </SelectItem>
                          ))}
                          {modelsList.length === 0 && !visionModelsLoading && (
                            <div className="px-2 py-4 text-center text-sm text-muted-foreground">
                              {t('dashboardComponents:aiAnalyst.noModels')}
                            </div>
                          )}
                        </SelectContent>
                      </Select>
                    </Field>
                    <Field>
                      <Label>{t('dashboardComponents:aiAnalyst.systemPrompt')}</Label>
                      <Textarea
                        value={config.systemPrompt || ''}
                        onChange={(e) => updateConfig('systemPrompt')(e.target.value)}
                        placeholder={t('dashboardComponents:aiAnalyst.systemPromptPlaceholder')}
                        className="resize-y"
                      />
                    </Field>
                    <Field>
                      <Label>{t('dashboardComponents:aiAnalyst.contextWindow')}</Label>
                      <Input
                        type="number"
                        min={1}
                        max={100}
                        value={config.contextWindowSize || 10}
                        onChange={(e) => updateConfig('contextWindowSize')(Number(e.target.value) || 10)}
                        className="h-9"
                      />
                    </Field>
                  </div>
                )
              },
            },
          ],
        }
}

function extractDeviceIdFromDs(ds: unknown): string | undefined {
  const primary = Array.isArray(ds) ? ds[0] : ds
  if (!primary || typeof primary !== 'object') return undefined
  const source = primary as DataSourceOrList & { id?: string; sourceId?: string }
  return getSourceId(source as Parameters<typeof getSourceId>[0]) || source.id || source.sourceId
}

interface DeviceCardFieldSelectorsProps {
  deviceId?: string
  selectedMetrics?: string[]
  quickCommands?: string[]
  onSelectedMetricsChange: (next: string[] | undefined) => void
  onQuickCommandsChange: (next: string[] | undefined) => void
  t: (key: string) => string
}

function DeviceCardFieldSelectors({
  deviceId,
  selectedMetrics = [],
  quickCommands = [],
  onSelectedMetricsChange,
  onQuickCommandsChange,
  t,
}: DeviceCardFieldSelectorsProps) {
  const [deviceState, setDeviceState] = useState<DeviceCurrentStateResponse | null>(null)

  useEffect(() => {
    setDeviceState(null)
    if (!deviceId) {
      return
    }
    let cancelled = false
    api
      .getDeviceCurrent(deviceId)
      .then((res) => {
        if (!cancelled) setDeviceState(res)
      })
      .catch(() => {
        if (!cancelled) setDeviceState(null)
      })
    return () => {
      cancelled = true
    }
  }, [deviceId])

  if (!deviceId || !deviceState) return null

  const availableMetrics = Object.entries(deviceState.metrics ?? {})
    .filter(([key, def]) => def.data_type !== 'binary' && !isImageDataSource({ field: key }))
    .map(([key, def]) => ({ key, label: def.display_name || key }))

  const availableCommands = (deviceState.commands ?? []).map((cmd) => ({
    name: cmd.name,
    label: cmd.display_name || cmd.name,
  }))

  const toggleItem = (list: string[], item: string, onChange: (next: string[] | undefined) => void) => {
    const exists = list.includes(item)
    const next = exists ? list.filter((x) => x !== item) : [...list, item]
    onChange(next.length > 0 ? next : undefined)
  }

  return (
    <>
      {availableMetrics.length > 0 && (
        <div className="space-y-2 pt-2 border-t border-border">
          <div>
            <div className="text-xs font-medium text-foreground">{t('visualDashboard.pinnedMetrics')}</div>
            <div className="text-[11px] text-muted-foreground">{t('visualDashboard.pinnedMetricsHint')}</div>
          </div>
          <div className="flex flex-wrap gap-1.5">
            {availableMetrics.map((m) => {
              const checked = selectedMetrics.includes(m.key)
              return (
                <button
                  key={m.key}
                  type="button"
                  onClick={() => toggleItem(selectedMetrics, m.key, onSelectedMetricsChange)}
                  className={cn(
                    'inline-flex items-center gap-1 rounded-md border px-2 py-1 text-xs transition-colors',
                    checked
                      ? 'bg-primary-light border-primary text-primary font-medium'
                      : 'bg-background border-border text-muted-foreground hover:text-foreground hover:bg-muted-30'
                  )}
                >
                  {checked && <Check className="h-3 w-3 shrink-0" />}
                  <span className="truncate max-w-[140px]">{m.label}</span>
                </button>
              )
            })}
          </div>
        </div>
      )}

      {availableCommands.length > 0 && (
        <div className="space-y-2 pt-2 border-t border-border">
          <div>
            <div className="text-xs font-medium text-foreground">{t('visualDashboard.pinnedCommands')}</div>
            <div className="text-[11px] text-muted-foreground">{t('visualDashboard.pinnedCommandsHint')}</div>
          </div>
          <div className="flex flex-wrap gap-1.5">
            {availableCommands.map((cmd) => {
              const checked = quickCommands.includes(cmd.name)
              return (
                <button
                  key={cmd.name}
                  type="button"
                  onClick={() => toggleItem(quickCommands, cmd.name, onQuickCommandsChange)}
                  className={cn(
                    'inline-flex items-center gap-1 rounded-md border px-2 py-1 text-xs transition-colors',
                    checked
                      ? 'bg-primary-light border-primary text-primary font-medium'
                      : 'bg-background border-border text-muted-foreground hover:text-foreground hover:bg-muted-30'
                  )}
                >
                  {checked && <Check className="h-3 w-3 shrink-0" />}
                  <span className="truncate max-w-[140px]">{cmd.label}</span>
                </button>
              )
            })}
          </div>
        </div>
      )}
    </>
  )
}

export function getDeviceCardSchema(rawConfig: Record<string, unknown>, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const config = rawConfig as BusinessSchemaConfig
  const { t, setComponentConfig } = ctx
  const { updateConfig } = u
  const boundDeviceId = extractDeviceIdFromDs(config.dataSource) || (typeof config.deviceId === 'string' ? config.deviceId : undefined)

  const handleDeviceDataSourceChange = (nextDs: DataSourceOrList | undefined) => {
    setComponentConfig((prev) => {
      const prevDeviceId = extractDeviceIdFromDs(prev.dataSource) || (typeof prev.deviceId === 'string' ? prev.deviceId : undefined)
      const nextDeviceId = extractDeviceIdFromDs(nextDs)
      if (prevDeviceId === nextDeviceId) {
        return { ...prev, dataSource: nextDs }
      }
      const next: Record<string, unknown> = { ...prev, dataSource: nextDs }
      delete next.deviceId
      delete next.selectedMetrics
      delete next.quickCommands
      return next
    })
  }

  return {
    styleSections: [
      {
        type: 'custom' as const,
        render: () => (
          <div className="space-y-3">
            <SelectField
              label={t('visualDashboard.cardStyle')}
              value={config.cardStyle || 'default'}
              onChange={updateConfig('cardStyle')}
              options={[
                { value: 'default', label: t('visualDashboard.cardStyles.default') },
                { value: 'minimal', label: t('visualDashboard.cardStyles.minimal') },
                { value: 'accent', label: t('visualDashboard.cardStyles.accent') },
              ]}
            />
          </div>
        ),
      },
    ],
    displaySections: [
      {
        type: 'custom' as const,
        render: () => (
          <div className="space-y-3">
            <label className="flex items-center gap-2 cursor-pointer">
              <Checkbox
                checked={config.showLastSeen ?? true}
                onCheckedChange={(checked) => updateConfig('showLastSeen')(!!checked)}
              />
              <span className="text-sm">{t('visualDashboard.showLastSeen')}</span>
            </label>
            <label className="flex items-center gap-2 cursor-pointer">
              <Checkbox
                checked={config.showMedia ?? true}
                onCheckedChange={(checked) => updateConfig('showMedia')(!!checked)}
              />
              <span className="text-sm">{t('visualDashboard.showDeviceMedia')}</span>
            </label>
            <DeviceCardFieldSelectors
              deviceId={boundDeviceId}
              selectedMetrics={Array.isArray(config.selectedMetrics) ? config.selectedMetrics : undefined}
              quickCommands={Array.isArray(config.quickCommands) ? config.quickCommands : undefined}
              onSelectedMetricsChange={updateConfig('selectedMetrics')}
              onQuickCommandsChange={updateConfig('quickCommands')}
              t={t}
            />
          </div>
        ),
      },
    ],
    dataSourceSections: [
      {
        type: 'data-source' as const,
        props: {
          dataSource: config.dataSource,
          onChange: handleDeviceDataSourceChange,
          allowedTypes: ['device'],
        },
      },
    ],
  }
}

export function getAlertFeedSchema(rawConfig: Record<string, unknown>, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const config = rawConfig as BusinessSchemaConfig
  const { t } = ctx
  const { updateConfig } = u
  return {
    styleSections: [
      {
        type: 'custom' as const,
        render: () => (
          <div className="space-y-3">
            <SelectField
              label={t('visualDashboard.cardStyle')}
              value={config.cardStyle || 'default'}
              onChange={updateConfig('cardStyle')}
              options={[
                { value: 'default', label: t('visualDashboard.cardStyles.default') },
                { value: 'minimal', label: t('visualDashboard.cardStyles.minimal') },
                { value: 'accent', label: t('visualDashboard.cardStyles.accent') },
              ]}
            />
          </div>
        ),
      },
    ],
    displaySections: [
      {
        type: 'custom' as const,
        render: () => (
          <div className="space-y-3">
            <div className="grid grid-cols-2 gap-3">
              <SelectField
                label={t('visualDashboard.severityFilter')}
                value={config.severityFilter || 'all'}
                onChange={updateConfig('severityFilter')}
                options={[
                  { value: 'all', label: t('visualDashboard.severityAll') },
                  { value: 'info', label: 'Info' },
                  { value: 'warning', label: t('visualDashboard.warning') },
                  { value: 'critical', label: t('visualDashboard.severityCritical') },
                  { value: 'emergency', label: t('visualDashboard.severityEmergency') },
                ]}
              />
              <Field>
                <Label>{t('visualDashboard.maxItems')}</Label>
                <Input
                  type="number"
                  min={1}
                  max={50}
                  value={config.maxItems ?? 10}
                  onChange={(e) => updateConfig('maxItems')(Number(e.target.value) || 10)}
                  className="h-9"
                />
              </Field>
            </div>

            <label className="flex items-center gap-2 cursor-pointer">
              <Checkbox
                checked={config.activeOnly ?? true}
                onCheckedChange={(checked) => updateConfig('activeOnly')(!!checked)}
              />
              <span className="text-sm">{t('visualDashboard.activeOnly')}</span>
            </label>
          </div>
        ),
      },
    ],
  }
}
