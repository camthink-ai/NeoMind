import React from 'react'
import { chartColorsHex } from '@/design-system/tokens/color'
import { Field } from '@/components/ui/field'
import { Label } from '@/components/ui/label'
import { Input } from '@/components/ui/input'
import { Checkbox } from '@/components/ui/checkbox'
import { ColorPicker } from '@/components/ui/color-picker'
import { DataMappingConfig } from '@/components/dashboard/config/UIConfigSections'
import type { DataSourceOrList } from '@/types/dashboard'
import type { TimeSeriesMappingConfig } from '@/lib/dataMapping'
import type { ComponentConfigSchema } from '@/components/dashboard/config/ComponentConfigBuilder'
import { SelectField } from '../../ConfigFieldComponents'
import type { SchemaContext, Updaters } from '../types'

interface ChartsSchemaConfig {
  color?: string
  size?: string
  cardStyle?: string
  smooth?: boolean
  fillArea?: boolean
  unit?: string
  yMin?: number
  yMax?: number
  warningThreshold?: number
  dangerThreshold?: number
  showGrid?: boolean
  showLegend?: boolean
  showTooltip?: boolean
  showSummary?: boolean
  showPoints?: boolean
  layout?: string
  stacked?: boolean
  variant?: string
  innerRadius?: string
  outerRadius?: string
  showLabels?: boolean
  dataSource?: DataSourceOrList
  dataMapping?: TimeSeriesMappingConfig
  [key: string]: unknown
}

function parseOptionalNumber(raw: string): number | undefined {
  if (raw.trim() === '') return undefined
  const num = Number(raw)
  return Number.isFinite(num) ? num : undefined
}

function renderTimeSeriesStyleFields(config: ChartsSchemaConfig, ctx: SchemaContext, u: Updaters, includeFillArea: boolean) {
  const { t } = ctx
  const { updateConfig } = u
  return (
    <div className="space-y-3">
      <ColorPicker
        value={config.color || chartColorsHex[0]}
        onChange={(color) => updateConfig('color')(color)}
        label={includeFillArea ? t('visualDashboard.lineColor') : t('visualDashboard.areaColor')}
        presets="primary"
      />

      <div className="grid grid-cols-2 gap-3">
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

      <div className="flex flex-wrap items-center gap-4">
        <label className="flex items-center gap-2 cursor-pointer">
          <Checkbox
            checked={config.smooth ?? true}
            onCheckedChange={(checked) => updateConfig('smooth')(!!checked)}
          />
          <span className="text-sm">{t('visualDashboard.smoothCurve')}</span>
        </label>

        {includeFillArea && (
          <label className="flex items-center gap-2 cursor-pointer">
            <Checkbox
              checked={config.fillArea ?? false}
              onCheckedChange={(checked) => updateConfig('fillArea')(!!checked)}
            />
            <span className="text-sm">{t('visualDashboard.fillArea')}</span>
          </label>
        )}
      </div>
    </div>
  )
}

function renderTimeSeriesDisplayFields(config: ChartsSchemaConfig, ctx: SchemaContext, u: Updaters) {
  const { t } = ctx
  const { updateConfig } = u
  return (
    <div className="space-y-3">
      <div className="grid grid-cols-3 gap-2">
        <Field>
          <Label>{t('visualDashboard.unit')}</Label>
          <Input
            value={config.unit ?? ''}
            onChange={(e) => updateConfig('unit')(e.target.value || undefined)}
            placeholder="°C / %"
          />
        </Field>
        <Field>
          <Label>{t('visualDashboard.yMin')}</Label>
          <Input
            type="number"
            value={config.yMin ?? ''}
            onChange={(e) => updateConfig('yMin')(parseOptionalNumber(e.target.value))}
            placeholder="Auto"
          />
        </Field>
        <Field>
          <Label>{t('visualDashboard.yMax')}</Label>
          <Input
            type="number"
            value={config.yMax ?? ''}
            onChange={(e) => updateConfig('yMax')(parseOptionalNumber(e.target.value))}
            placeholder="Auto"
          />
        </Field>
      </div>

      <div className="grid grid-cols-2 gap-2">
        <Field>
          <Label>{t('visualDashboard.warningThreshold')}</Label>
          <Input
            type="number"
            value={config.warningThreshold ?? ''}
            onChange={(e) => updateConfig('warningThreshold')(parseOptionalNumber(e.target.value))}
            placeholder="-"
          />
        </Field>
        <Field>
          <Label>{t('visualDashboard.dangerThreshold')}</Label>
          <Input
            type="number"
            value={config.dangerThreshold ?? ''}
            onChange={(e) => updateConfig('dangerThreshold')(parseOptionalNumber(e.target.value))}
            placeholder="-"
          />
        </Field>
      </div>

      <div className="flex flex-wrap items-center gap-4">
        <label className="flex items-center gap-2 cursor-pointer">
          <Checkbox
            checked={config.showGrid ?? true}
            onCheckedChange={(checked) => updateConfig('showGrid')(!!checked)}
          />
          <span className="text-sm">{t('visualDashboard.showGrid')}</span>
        </label>

        <label className="flex items-center gap-2 cursor-pointer">
          <Checkbox
            checked={config.showLegend ?? false}
            onCheckedChange={(checked) => updateConfig('showLegend')(!!checked)}
          />
          <span className="text-sm">{t('visualDashboard.showLegend')}</span>
        </label>

        <label className="flex items-center gap-2 cursor-pointer">
          <Checkbox
            checked={config.showTooltip ?? true}
            onCheckedChange={(checked) => updateConfig('showTooltip')(!!checked)}
          />
          <span className="text-sm">{t('visualDashboard.showTooltip')}</span>
        </label>

        <label className="flex items-center gap-2 cursor-pointer">
          <Checkbox
            checked={config.showSummary ?? false}
            onCheckedChange={(checked) => updateConfig('showSummary')(!!checked)}
          />
          <span className="text-sm">{t('visualDashboard.showSummary')}</span>
        </label>

        <label className="flex items-center gap-2 cursor-pointer">
          <Checkbox
            checked={config.showPoints ?? false}
            onCheckedChange={(checked) => updateConfig('showPoints')(!!checked)}
          />
          <span className="text-sm">{t('visualDashboard.showPoints')}</span>
        </label>
      </div>
    </div>
  )
}

export function getLineChartSchema(rawConfig: Record<string, unknown>, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const config = rawConfig as ChartsSchemaConfig
  const { updateDataSource } = u
  return {
          styleSections: [
            {
              type: 'custom' as const,
              render: () => renderTimeSeriesStyleFields(config, ctx, u, true),
            },
          ],
          displaySections: [
            {
              type: 'custom' as const,
              render: () => renderTimeSeriesDisplayFields(config, ctx, u),
            },
          ],
          dataSourceSections: [
            {
              type: 'data-source' as const,
              props: {
                dataSource: config.dataSource,
                onChange: updateDataSource,
                allowedTypes: ['device-metric', 'system', 'extension', 'transform', 'ai'],
                multiple: true,
                maxSources: 5,
              },
            },
          ],
        }
}

export function getAreaChartSchema(rawConfig: Record<string, unknown>, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const config = rawConfig as ChartsSchemaConfig
  const { t } = ctx
  const { updateDataSource, updateDataMapping } = u
  return {
          styleSections: [
            {
              type: 'custom' as const,
              render: () => renderTimeSeriesStyleFields(config, ctx, u, false),
            },
          ],
          displaySections: [
            {
              type: 'custom' as const,
              render: () => renderTimeSeriesDisplayFields(config, ctx, u),
            },
          ],
          dataSourceSections: [
            {
              type: 'data-source' as const,
              props: {
                dataSource: config.dataSource,
                onChange: updateDataSource,
                allowedTypes: ['device-metric', 'system', 'extension', 'transform', 'ai'],
                multiple: true,
                maxSources: 5,
              },
            },
            {
              type: 'custom' as const,
              render: () => (
                <DataMappingConfig
                  dataMapping={config.dataMapping as TimeSeriesMappingConfig}
                  onChange={updateDataMapping}
                  mappingType="time-series"
                  label={t('visualDashboard.dataMappingConfig')}
                  readonly={false}
                />
              ),
            },
          ],
        }
}

export function getBarChartSchema(rawConfig: Record<string, unknown>, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const config = rawConfig as ChartsSchemaConfig
  const { t } = ctx
  const { updateConfig, updateDataSource } = u
  return {
          styleSections: [
            {
              type: 'custom' as const,
              render: () => (
                <div className="space-y-3">
                  <ColorPicker
                    value={config.color || chartColorsHex[0]}
                    onChange={(color) => updateConfig('color')(color)}
                    label={t('visualDashboard.barColor')}
                    presets="primary"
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

                  <SelectField
                    label={t('visualDashboard.layout')}
                    value={config.layout || 'vertical'}
                    onChange={updateConfig('layout')}
                    options={[
                      { value: 'vertical', label: t('visualDashboard.vertical') },
                      { value: 'horizontal', label: t('visualDashboard.horizontal') },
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
                  <div className="flex flex-wrap items-center gap-4">
                    <label className="flex items-center gap-2 cursor-pointer">
                      <Checkbox
                        checked={config.stacked ?? false}
                        onCheckedChange={(checked) => updateConfig('stacked')(!!checked)}
                      />
                      <span className="text-sm">{t('visualDashboard.stacked')}</span>
                    </label>

                    <label className="flex items-center gap-2 cursor-pointer">
                      <Checkbox
                        checked={config.showGrid ?? true}
                        onCheckedChange={(checked) => updateConfig('showGrid')(!!checked)}
                      />
                      <span className="text-sm">{t('visualDashboard.showGrid')}</span>
                    </label>

                    <label className="flex items-center gap-2 cursor-pointer">
                      <Checkbox
                        checked={config.showLegend ?? false}
                        onCheckedChange={(checked) => updateConfig('showLegend')(!!checked)}
                      />
                      <span className="text-sm">{t('visualDashboard.showLegend')}</span>
                    </label>

                    <label className="flex items-center gap-2 cursor-pointer">
                      <Checkbox
                        checked={config.showTooltip ?? true}
                        onCheckedChange={(checked) => updateConfig('showTooltip')(!!checked)}
                      />
                      <span className="text-sm">{t('visualDashboard.showTooltip')}</span>
                    </label>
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
                allowedTypes: ['device-metric', 'system', 'extension', 'transform', 'ai'],
                multiple: true,
                maxSources: 3,
              },
            },
          ],
        }
}

export function getPieChartSchema(rawConfig: Record<string, unknown>, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const config = rawConfig as ChartsSchemaConfig
  const { t } = ctx
  const { updateConfig, updateDataSource } = u
  return {
          styleSections: [
            {
              type: 'custom' as const,
              render: () => (
                <div className="space-y-3">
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

                  <SelectField
                    label={t('visualDashboard.type')}
                    value={config.variant || 'donut'}
                    onChange={updateConfig('variant')}
                    options={[
                      { value: 'pie', label: t('visualDashboard.pie') },
                      { value: 'donut', label: t('visualDashboard.donut') },
                    ]}
                  />

                  {(config.variant || 'donut') === 'donut' && (
                    <Field>
                      <Label>{t('visualDashboard.innerRadius')}</Label>
                      <Input
                        type="text"
                        value={config.innerRadius || '60%'}
                        onChange={(e) => updateConfig('innerRadius')(e.target.value)}
                        placeholder="60% or 60"
                        className="h-9"
                      />
                    </Field>
                  )}

                  <Field>
                    <Label>{t('visualDashboard.outerRadius')}</Label>
                    <Input
                      type="text"
                      value={config.outerRadius || '80%'}
                      onChange={(e) => updateConfig('outerRadius')(e.target.value)}
                      placeholder="80% or 80"
                      className="h-9"
                    />
                  </Field>
                </div>
              ),
            },
          ],
          displaySections: [
            {
              type: 'custom' as const,
              render: () => (
                <div className="space-y-3">
                  <div className="flex flex-wrap items-center gap-4">
                    <label className="flex items-center gap-2 cursor-pointer">
                      <Checkbox
                        checked={config.showLegend ?? false}
                        onCheckedChange={(checked) => updateConfig('showLegend')(!!checked)}
                      />
                      <span className="text-sm">{t('visualDashboard.showLegend')}</span>
                    </label>

                    <label className="flex items-center gap-2 cursor-pointer">
                      <Checkbox
                        checked={config.showTooltip ?? true}
                        onCheckedChange={(checked) => updateConfig('showTooltip')(!!checked)}
                      />
                      <span className="text-sm">{t('visualDashboard.showTooltip')}</span>
                    </label>

                    <label className="flex items-center gap-2 cursor-pointer">
                      <Checkbox
                        checked={config.showLabels ?? false}
                        onCheckedChange={(checked) => updateConfig('showLabels')(!!checked)}
                      />
                      <span className="text-sm">{t('visualDashboard.showLabel')}</span>
                    </label>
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
                allowedTypes: ['device-metric', 'system', 'extension', 'transform', 'ai'],
                multiple: true,
                maxSources: 8,
              },
            },
          ],
        }
}
