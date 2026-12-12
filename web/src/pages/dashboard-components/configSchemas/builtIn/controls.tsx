import React from 'react'
import { Field } from '@/components/ui/field'
import { Label } from '@/components/ui/label'
import { Input } from '@/components/ui/input'
import type { DataSourceOrList } from '@/types/dashboard'
import type { ComponentConfigSchema } from '@/components/dashboard/config/ComponentConfigBuilder'
import { SelectField } from '../../ConfigFieldComponents'
import type { SchemaContext, Updaters } from '../types'

interface ControlsSchemaConfig {
  controlMode?: string
  size?: string
  paramName?: string
  onValue?: unknown
  offValue?: unknown
  min?: number
  max?: number
  step?: number
  unit?: string
  dataSource?: DataSourceOrList
  [key: string]: unknown
}

export function getToggleSwitchSchema(rawConfig: Record<string, unknown>, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const config = rawConfig as ControlsSchemaConfig
  const { t } = ctx
  const { updateConfig, updateDataSource } = u
  const controlMode = config.controlMode || 'dialog'
  return {
          styleSections: [
            {
              type: 'custom' as const,
              render: () => (
                <div className="space-y-3">
                  <SelectField
                    label={t('visualDashboard.controlMode')}
                    value={controlMode}
                    onChange={updateConfig('controlMode')}
                    options={[
                      { value: 'dialog', label: t('visualDashboard.controlModes.dialog') },
                      { value: 'switch', label: t('visualDashboard.controlModes.switch') },
                      { value: 'slider', label: t('visualDashboard.controlModes.slider') },
                      { value: 'segmented', label: t('visualDashboard.controlModes.segmented') },
                    ]}
                  />
                  <SelectField
                    label={t('visualDashboard.size')}
                    value={config.size || 'md'}
                    onChange={updateConfig('size')}
                    options={[
                      { value: 'sm', label: t('sizes.sm') },
                      { value: 'md', label: t('sizes.md') },
                      { value: 'lg', label: t('sizes.lg') },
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
                  {controlMode !== 'dialog' && (
                    <Field>
                      <Label>{t('visualDashboard.paramName')}</Label>
                      <Input
                        value={config.paramName ?? 'value'}
                        onChange={(e) => updateConfig('paramName')(e.target.value)}
                        placeholder="value"
                        className="h-9 font-mono text-xs"
                      />
                    </Field>
                  )}

                  {controlMode === 'switch' && (
                    <div className="grid grid-cols-2 gap-2">
                      <Field>
                        <Label>{t('visualDashboard.onValue')}</Label>
                        <Input
                          value={config.onValue !== undefined ? String(config.onValue) : 'true'}
                          onChange={(e) => updateConfig('onValue')(e.target.value === 'true' ? true : e.target.value)}
                          className="h-9"
                        />
                      </Field>
                      <Field>
                        <Label>{t('visualDashboard.offValue')}</Label>
                        <Input
                          value={config.offValue !== undefined ? String(config.offValue) : 'false'}
                          onChange={(e) => updateConfig('offValue')(e.target.value === 'false' ? false : e.target.value)}
                          className="h-9"
                        />
                      </Field>
                    </div>
                  )}

                  {controlMode === 'slider' && (
                    <div className="grid grid-cols-4 gap-2">
                      <Field>
                        <Label>{t('visualDashboard.minValue')}</Label>
                        <Input type="number" value={config.min ?? 0} onChange={(e) => updateConfig('min')(Number(e.target.value))} className="h-9" />
                      </Field>
                      <Field>
                        <Label>{t('visualDashboard.maxShort')}</Label>
                        <Input type="number" value={config.max ?? 100} onChange={(e) => updateConfig('max')(Number(e.target.value))} className="h-9" />
                      </Field>
                      <Field>
                        <Label>{t('visualDashboard.stepValue')}</Label>
                        <Input type="number" value={config.step ?? 1} onChange={(e) => updateConfig('step')(Number(e.target.value) || 1)} className="h-9" />
                      </Field>
                      <Field>
                        <Label>{t('visualDashboard.unit')}</Label>
                        <Input value={config.unit ?? ''} onChange={(e) => updateConfig('unit')(e.target.value)} className="h-9" />
                      </Field>
                    </div>
                  )}

                  <div className="p-3 rounded-lg bg-info-light border border-info">
                    <p className="text-sm text-info">
                      {t('visualDashboard.commandButtonHint')}
                    </p>
                  </div>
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
                allowedTypes: ['device-command', 'extension-command'],
              },
            },
            {
              type: 'custom' as const,
              render: () => (
                <div className="space-y-3">
                  <div className="p-3 rounded-lg bg-info-light border border-info">
                    <p className="text-sm text-info">
                      <strong>{t('visualDashboard.commandInterface')}</strong><br />
                      {t('visualDashboard.commandInterfaceDesc')}
                    </p>
                  </div>
                </div>
              ),
            },
          ],
        }
}
