import React from 'react'
import { Eye } from 'lucide-react'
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
import type { ComponentConfigSchema } from '@/components/dashboard/config/ComponentConfigBuilder'
import type { SchemaContext, Updaters } from '../types'
export function getAgentMonitorSchema(config: any, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const { t, agents, agentsLoading } = ctx
  const { updateConfig: _updateConfig, updateDataSource } = u
  return {
          dataSourceSections: [
            {
              type: 'custom' as const,
              render: () => {
                // Read from componentConfig which is kept up-to-date by updateDataSource
                const currentAgentId = (config.dataSource as any)?.agentId || ''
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
                          {agentsList.map((agent: any) => (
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

export function getAIAnalystSchema(config: any, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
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
                          {modelsList.map((model: any) => (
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

export function getDeviceCardSchema(config: any, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const { t } = ctx
  const { updateConfig, updateDataSource } = u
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
          </div>
        ),
      },
    ],
    dataSourceSections: [
      {
        type: 'data-source' as const,
        props: {
          dataSource: config.dataSource,
          onChange: updateDataSource,
          allowedTypes: ['device'],
        },
      },
    ],
  }
}

export function getAlertFeedSchema(config: any, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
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
