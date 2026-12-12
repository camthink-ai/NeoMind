import React from 'react'
import { Field } from '@/components/ui/field'
import { Label } from '@/components/ui/label'
import { Input } from '@/components/ui/input'
import { Checkbox } from '@/components/ui/checkbox'
import { ColorPicker } from '@/components/ui/color-picker'
import { IconPicker } from '@/components/ui/icon-picker'
import { DualModeSourceField } from '@/components/dashboard/config'
import type { DataSourceOrList } from '@/types/dashboard'
import type { ComponentConfigSchema } from '@/components/dashboard/config/ComponentConfigBuilder'
import { SelectField } from '../../ConfigFieldComponents'
import type { SchemaContext, Updaters } from '../types'

interface DisplaySchemaConfig {
  src?: string
  alt?: string
  caption?: string
  fit?: string
  rounded?: boolean
  showShadow?: boolean
  showFullscreen?: boolean
  zoomable?: boolean
  loadingState?: string
  timeRange?: number
  limit?: number | string
  showHeader?: boolean
  variant?: string
  allowFullscreen?: boolean
  allowFullScreen?: boolean
  sandbox?: boolean
  content?: string
  type?: string
  autoplay?: boolean
  controls?: boolean
  muted?: boolean
  loop?: boolean
  poster?: string
  size?: string
  accentColor?: string
  icon?: string
  subtitle?: string
  badgeText?: string
  tableMode?: string
  cardStyle?: string
  warningThreshold?: number
  dangerThreshold?: number
  showSparkline?: boolean
  hourFormat?: string
  showSeconds?: boolean
  showDate?: boolean
  showSystemSummary?: boolean
  dataSource?: DataSourceOrList
  [key: string]: unknown
}

export function getImageDisplaySchema(rawConfig: Record<string, unknown>, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const config = rawConfig as DisplaySchemaConfig
  const { t } = ctx
  const { updateConfig, updateDataSource } = u
  return {
          dataSourceSections: [
            {
              type: 'custom' as const,
              render: () => (
                <DualModeSourceField
                  inputType="image"
                  value={config.src || ''}
                  onValueChange={updateConfig('src')}
                  dataSource={config.dataSource}
                  onDataSourceChange={updateDataSource}
                  allowedTypes={['device-metric', 'system', 'extension', 'transform', 'ai']}
                  label={t('visualDashboard.imageSource')}
                  placeholder={t('visualDashboard.urlPlaceholder')}
                />
              ),
            },
          ],
          styleSections: [
            {
              type: 'custom' as const,
              render: () => (
                <div className="space-y-3">
                  <SelectField
                    label={t('visualDashboard.fitMode')}
                    value={config.fit || 'contain'}
                    onChange={updateConfig('fit')}
                    options={[
                      { value: 'contain', label: t('visualDashboard.fitContain') },
                      { value: 'cover', label: t('visualDashboard.fitCover') },
                      { value: 'fill', label: t('visualDashboard.fitFill') },
                      { value: 'none', label: t('visualDashboard.fitNone') },
                      { value: 'scale-down', label: t('visualDashboard.fitScaleDown') },
                    ]}
                  />
                  <div className="flex items-center gap-4">
                    <label className="flex items-center gap-2">
                      <Checkbox
                        checked={config.rounded ?? true}
                        onCheckedChange={(checked) => updateConfig('rounded')(!!checked)}
                      />
                      <span className="text-xs">{t('visualDashboard.rounded')}</span>
                    </label>
                    <label className="flex items-center gap-2">
                      <Checkbox
                        checked={config.zoomable ?? true}
                        onCheckedChange={(checked) => updateConfig('zoomable')(!!checked)}
                      />
                      <span className="text-xs">{t('visualDashboard.zoomable')}</span>
                    </label>
                    <label className="flex items-center gap-2">
                      <Checkbox
                        checked={config.showShadow ?? false}
                        onCheckedChange={(checked) => updateConfig('showShadow')(!!checked)}
                      />
                      <span className="text-xs">{t('visualDashboard.shadow')}</span>
                    </label>
                  </div>
                </div>
              ),
            },
          ],
          displaySections: [
            {
              type: 'custom' as const,
              render: () => (
                <div className="space-y-3">
                  <Field>
                    <Label>{t('imageDisplay.altText')}</Label>
                    <Input
                      value={config.alt || ''}
                      onChange={(e) => updateConfig('alt')(e.target.value)}
                      placeholder={t('placeholders.imageAltText')}
                      className="h-9"
                    />
                    <p className="text-xs text-muted-foreground mt-1">
                      {t('imageDisplay.altHint', 'Alternative text for screen readers and when image fails to load')}
                    </p>
                  </Field>

                  <Field>
                    <Label>{t('imageDisplay.caption', 'Caption')}</Label>
                    <Input
                      value={config.caption || ''}
                      onChange={(e) => updateConfig('caption')(e.target.value)}
                      placeholder={t('placeholders.imageCaption')}
                      className="h-9"
                    />
                  </Field>

                  <SelectField
                    label={t('placeholders.loadingState')}
                    value={config.loadingState || 'lazy'}
                    onChange={updateConfig('loadingState')}
                    options={[
                      { value: 'eager', label: t('imageDisplay.loadImmediately', 'Load Immediately') },
                      { value: 'lazy', label: t('imageDisplay.lazyLoad', 'Lazy Load') },
                    ]}
                  />
                </div>
              ),
            },
          ],
        }
}

export function getImageHistorySchema(rawConfig: Record<string, unknown>, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const config = rawConfig as DisplaySchemaConfig
  const { t } = ctx
  const { updateConfig, updateDataSource } = u
  return {
          dataSourceSections: [
            {
              type: 'data-source' as const,
              props: {
                dataSource: config.dataSource,
                onChange: updateDataSource,
                allowedTypes: ['device-metric', 'system', 'extension', 'transform', 'ai'],
              },
            },
          ],
          styleSections: [
            {
              type: 'custom' as const,
              render: () => (
                <div className="space-y-3">
                  <SelectField
                    label={t('visualDashboard.fitMode')}
                    value={config.fit || 'contain'}
                    onChange={updateConfig('fit')}
                    options={[
                      { value: 'contain', label: t('visualDashboard.fitContain') },
                      { value: 'cover', label: t('visualDashboard.fitCover') },
                      { value: 'fill', label: t('visualDashboard.fitFill') },
                      { value: 'none', label: t('visualDashboard.fitNone') },
                      { value: 'scale-down', label: t('visualDashboard.fitScaleDown') },
                    ]}
                  />
                  <div className="flex flex-wrap items-center gap-3">
                    <label className="flex items-center gap-2 cursor-pointer">
                      <Checkbox
                        checked={config.rounded ?? true}
                        onCheckedChange={(checked) => updateConfig('rounded')(!!checked)}
                      />
                      <span className="text-xs">{t('visualDashboard.rounded')}</span>
                    </label>
                  </div>
                </div>
              ),
            },
          ],
          displaySections: [
            {
              type: 'custom' as const,
              render: () => (
                <div className="space-y-3">
                  {/* Only fields the component actually consumes (slider viewer, not carousel). */}
                  <div className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)] gap-3">
                    <Field>
                      <Label>{t('visualDashboard.maxImages')}</Label>
                      <Input
                        type="number"
                        value={config.limit !== undefined && config.limit !== null && config.limit !== '' ? config.limit : ''}
                        onChange={(e) => {
                          const raw = e.target.value
                          if (raw === '') {
                            updateConfig('limit')(undefined)
                            return
                          }
                          const v = Number(raw)
                          if (Number.isFinite(v)) updateConfig('limit')(v)
                        }}
                        onBlur={(e) => {
                          const v = Number(e.target.value)
                          if (e.target.value !== '' && (!Number.isFinite(v) || v < 1 || v > 200)) {
                            updateConfig('limit')(50)
                          }
                        }}
                        min={1}
                        max={200}
                        placeholder="50"
                        className="h-9"
                      />
                    </Field>
                    <Field>
                      <Label>{t('visualDashboard.timeRangeHours')}</Label>
                      <Input
                        type="number"
                        value={config.timeRange ?? 1}
                        onChange={(e) => updateConfig('timeRange')(Number(e.target.value))}
                        min={1}
                        max={168}
                        step={1}
                        className="h-9"
                      />
                    </Field>
                  </div>
                </div>
              ),
            },
          ],
        }
}

export function getWebDisplaySchema(rawConfig: Record<string, unknown>, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const config = rawConfig as DisplaySchemaConfig
  const { t } = ctx
  const { updateConfig, updateDataSource } = u
  return {
          dataSourceSections: [
            {
              type: 'custom' as const,
              render: () => (
                <DualModeSourceField
                  inputType="url"
                  value={config.src || ''}
                  onValueChange={updateConfig('src')}
                  dataSource={config.dataSource}
                  onDataSourceChange={updateDataSource}
                  allowedTypes={['device-metric', 'system', 'extension', 'transform', 'ai']}
                  label={t('webDisplay.websiteUrl', 'Website URL')}
                  placeholder={t('placeholders.urlExample')}
                />
              ),
            },
          ],
          styleSections: [
            {
              type: 'custom' as const,
              render: () => (
                <div className="space-y-3">
                  <div className="flex flex-wrap items-center gap-4">
                    <label className="flex items-center gap-2 cursor-pointer">
                      <Checkbox
                        checked={config.showHeader ?? true}
                        onCheckedChange={(checked) => updateConfig('showHeader')(!!checked)}
                      />
                      <span className="text-sm">{t('visualDashboard.showHeader')}</span>
                    </label>
                  </div>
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
                        checked={config.sandbox ?? true}
                        onCheckedChange={(checked) => updateConfig('sandbox')(!!checked)}
                      />
                      <span className="text-sm">{t('visualDashboard.sandboxIsolation')}</span>
                    </label>
                    <label className="flex items-center gap-2 cursor-pointer">
                      <Checkbox
                        /* Reads the legacy misspelled key (allowFullScreen) for
                           configs saved before the rename — the component prop
                           is allowFullscreen, the old key never reached it. */
                        checked={config.allowFullscreen ?? config.allowFullScreen ?? true}
                        onCheckedChange={(checked) => updateConfig('allowFullscreen')(!!checked)}
                      />
                      <span className="text-sm">{t('webDisplay.allowFullscreen', 'Allow Fullscreen')}</span>
                    </label>
                  </div>
                </div>
              ),
            },
          ],
        }
}

export function getMarkdownDisplaySchema(rawConfig: Record<string, unknown>, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const config = rawConfig as DisplaySchemaConfig
  const { t } = ctx
  const { updateConfig, updateDataSource } = u
  const activeVariant = config.variant || 'default'
  return {
          dataSourceSections: [
            {
              type: 'custom' as const,
              render: () => (
                <DualModeSourceField
                  inputType="text"
                  value={config.content || ''}
                  onValueChange={updateConfig('content')}
                  dataSource={config.dataSource}
                  onDataSourceChange={updateDataSource}
                  allowedTypes={['device-metric', 'system', 'extension', 'transform', 'ai']}
                  label={t('visualDashboard.markdownContent')}
                  placeholder={t('visualDashboard.markdownPlaceholder')}
                  rows={6}
                />
              ),
            },
          ],
          styleSections: [
            {
              type: 'custom' as const,
              render: () => (
                <div className="space-y-3">
                  <div className="grid grid-cols-2 gap-3">
                    <SelectField
                      label={t('visualDashboard.style')}
                      value={activeVariant}
                      onChange={updateConfig('variant')}
                      options={[
                        { value: 'default', label: t('visualDashboard.markdownStyles.default') },
                        { value: 'compact', label: t('visualDashboard.markdownStyles.compact') },
                        { value: 'callout', label: t('visualDashboard.markdownStyles.callout') },
                        { value: 'minimal', label: t('visualDashboard.markdownStyles.minimal') },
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
                  {activeVariant !== 'minimal' && activeVariant !== 'callout' && (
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
                  )}
                </div>
              ),
            },
          ],
        }
}

export function getVideoDisplaySchema(rawConfig: Record<string, unknown>, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const config = rawConfig as DisplaySchemaConfig
  const { t } = ctx
  const { updateConfig, updateDataSource } = u
  return {
          dataSourceSections: [
            {
              type: 'custom' as const,
              render: () => (
                <DualModeSourceField
                  inputType="url"
                  value={config.src || ''}
                  onValueChange={updateConfig('src')}
                  dataSource={config.dataSource}
                  onDataSourceChange={updateDataSource}
                  allowedTypes={['device', 'device-info', 'device-metric']}
                  label={t('visualDashboard.videoSource')}
                  placeholder={t('visualDashboard.videoUrlPlaceholder')}
                />
              ),
            },
          ],
          styleSections: [
            {
              type: 'custom' as const,
              render: () => (
                <div className="space-y-3">
                  <SelectField
                    label={t('visualDashboard.videoType')}
                    value={config.type || 'file'}
                    onChange={updateConfig('type')}
                    options={[
                      { value: 'file', label: t('visualDashboard.videoFile') },
                      { value: 'hls', label: t('videoDisplay.hlsLabel') },
                      { value: 'device-camera', label: t('visualDashboard.deviceCamera') },
                    ]}
                  />

                  {/* Type-specific hints */}
                  {config.type === 'hls' && (
                    <div className="p-2 bg-success-light border border-success-light rounded-md">
                      <p className="text-xs text-success">
                        <strong>{t('videoDisplay.hlsUrlFormat')}:</strong> http://server/path/index.m3u8
                      </p>
                    </div>
                  )}

                  {config.type === 'device-camera' && (
                    <div className="p-2 bg-info-light border border-info rounded-md">
                      <p className="text-xs text-info">
                        <strong>{t('visualDashboard.deviceCamera')}:</strong> {t('videoDisplay.deviceCameraHint')}
                      </p>
                    </div>
                  )}

                  <SelectField
                    label={t('visualDashboard.fitMethod')}
                    value={config.fit || 'contain'}
                    onChange={updateConfig('fit')}
                    options={[
                      { value: 'contain', label: t('visualDashboard.fitContainFull') },
                      { value: 'cover', label: t('visualDashboard.fitCoverFill') },
                      { value: 'fill', label: t('visualDashboard.fitStretch') },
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
                  <Field>
                    <Label>{t('videoDisplay.posterImageUrl', 'Poster Image URL')}</Label>
                    <Input
                      value={config.poster || ''}
                      onChange={(e) => updateConfig('poster')(e.target.value)}
                      placeholder={t('videoDisplay.posterPlaceholder', 'https://example.com/poster.jpg')}
                      className="h-9"
                    />
                    <p className="text-xs text-muted-foreground mt-1">
                      {t('videoDisplay.posterHint', 'Image shown before video plays')}
                    </p>
                  </Field>

                  <div className="flex flex-wrap items-center gap-4">
                    <label className="flex items-center gap-2 cursor-pointer">
                      <Checkbox
                        checked={config.autoplay ?? false}
                        onCheckedChange={(checked) => updateConfig('autoplay')(!!checked)}
                      />
                      <span className="text-sm">{t('visualDashboard.autoPlay')}</span>
                    </label>
                    <label className="flex items-center gap-2 cursor-pointer">
                      <Checkbox
                        checked={config.muted ?? true}
                        onCheckedChange={(checked) => updateConfig('muted')(!!checked)}
                      />
                      <span className="text-sm">{t('visualDashboard.muted')}</span>
                    </label>
                    <label className="flex items-center gap-2 cursor-pointer">
                      <Checkbox
                        checked={config.controls ?? true}
                        onCheckedChange={(checked) => updateConfig('controls')(!!checked)}
                      />
                      <span className="text-sm">{t('visualDashboard.showControls')}</span>
                    </label>
                    <label className="flex items-center gap-2 cursor-pointer">
                      <Checkbox
                        checked={config.loop ?? false}
                        onCheckedChange={(checked) => updateConfig('loop')(!!checked)}
                      />
                      <span className="text-sm">{t('visualDashboard.loop')}</span>
                    </label>
                    <label className="flex items-center gap-2 cursor-pointer">
                      <Checkbox
                        checked={config.showFullscreen ?? true}
                        onCheckedChange={(checked) => updateConfig('showFullscreen')(!!checked)}
                      />
                      <span className="text-sm">{t('visualDashboard.fullscreenButton')}</span>
                    </label>
                  </div>
                </div>
              ),
            },
          ],
        }
}

export function getSectionHeaderSchema(rawConfig: Record<string, unknown>, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const config = rawConfig as DisplaySchemaConfig
  const { t } = ctx
  const { updateConfig } = u
  return {
    styleSections: [
      {
        type: 'custom' as const,
        render: () => (
          <div className="space-y-3">
            <SelectField
              label={t('visualDashboard.variant')}
              value={config.variant || 'bar'}
              onChange={updateConfig('variant')}
              options={[
                { value: 'bar', label: t('visualDashboard.headerBar') },
                { value: 'divider', label: t('visualDashboard.headerDivider') },
                { value: 'banner', label: t('visualDashboard.headerBanner') },
              ]}
            />
            <IconPicker
              value={config.icon || ''}
              onChange={(iconName: string) => updateConfig('icon')(iconName || undefined)}
              label={t('visualDashboard.selectIcon')}
            />
            <ColorPicker
              value={config.accentColor || ''}
              onChange={(c) => updateConfig('accentColor')(c || undefined)}
              label={t('visualDashboard.accentColor')}
              presets="primary"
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
            <Field>
              <Label>{t('visualDashboard.subtitle')}</Label>
              <Input
                value={config.subtitle ?? ''}
                onChange={(e) => updateConfig('subtitle')(e.target.value || undefined)}
                className="h-9"
              />
            </Field>
            <Field>
              <Label>{t('visualDashboard.badgeText')}</Label>
              <Input
                value={config.badgeText ?? ''}
                onChange={(e) => updateConfig('badgeText')(e.target.value || undefined)}
                className="h-9"
              />
            </Field>
          </div>
        ),
      },
    ],
  }
}

export function getStatusTableSchema(rawConfig: Record<string, unknown>, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const config = rawConfig as DisplaySchemaConfig
  const { t } = ctx
  const { updateConfig, updateDataSource } = u
  const tableMode = config.tableMode || 'metrics'
  return {
    styleSections: [
      {
        type: 'custom' as const,
        render: () => (
          <div className="space-y-3">
            <div className="grid grid-cols-2 gap-3">
              <SelectField
                label={t('visualDashboard.tableMode')}
                value={tableMode}
                onChange={updateConfig('tableMode')}
                options={[
                  { value: 'metrics', label: t('visualDashboard.tableModeMetrics') },
                  { value: 'devices', label: t('visualDashboard.tableModeDevices') },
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
          </div>
        ),
      },
    ],
    displaySections: tableMode === 'metrics'
      ? [
          {
            type: 'custom' as const,
            render: () => (
              <div className="space-y-3">
                <div className="grid grid-cols-2 gap-2">
                  <Field>
                    <Label>{t('visualDashboard.warningThreshold')}</Label>
                    <Input
                      type="number"
                      value={config.warningThreshold ?? ''}
                      onChange={(e) => updateConfig('warningThreshold')(e.target.value === '' ? undefined : Number(e.target.value))}
                      className="h-9"
                    />
                  </Field>
                  <Field>
                    <Label>{t('visualDashboard.dangerThreshold')}</Label>
                    <Input
                      type="number"
                      value={config.dangerThreshold ?? ''}
                      onChange={(e) => updateConfig('dangerThreshold')(e.target.value === '' ? undefined : Number(e.target.value))}
                      className="h-9"
                    />
                  </Field>
                </div>
                <label className="flex items-center gap-2 cursor-pointer">
                  <Checkbox
                    checked={config.showSparkline ?? true}
                    onCheckedChange={(checked) => updateConfig('showSparkline')(!!checked)}
                  />
                  <span className="text-sm">{t('visualDashboard.showSparkline')}</span>
                </label>
              </div>
            ),
          },
        ]
      : undefined,
    dataSourceSections: tableMode === 'metrics'
      ? [
          {
            type: 'data-source' as const,
            props: {
              dataSource: config.dataSource,
              onChange: updateDataSource,
              allowedTypes: ['device-metric', 'system', 'extension', 'transform', 'ai'],
              multiple: true,
              maxSources: 20,
            },
          },
        ]
      : undefined,
  }
}

export function getClockBannerSchema(rawConfig: Record<string, unknown>, ctx: SchemaContext, u: Updaters): ComponentConfigSchema {
  const config = rawConfig as DisplaySchemaConfig
  const { t } = ctx
  const { updateConfig } = u
  return {
    styleSections: [
      {
        type: 'custom' as const,
        render: () => (
          <div className="space-y-3">
            <div className="grid grid-cols-2 gap-3">
              <SelectField
                label={t('visualDashboard.style')}
                value={config.variant || 'default'}
                onChange={updateConfig('variant')}
                options={[
                  { value: 'default', label: t('visualDashboard.clockStyles.default') },
                  { value: 'centered', label: t('visualDashboard.clockStyles.centered') },
                  { value: 'split', label: t('visualDashboard.clockStyles.split') },
                  { value: 'minimal', label: t('visualDashboard.clockStyles.minimal') },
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
                label={t('visualDashboard.hourFormat')}
                value={config.hourFormat || '24h'}
                onChange={updateConfig('hourFormat')}
                options={[
                  { value: '24h', label: '24h' },
                  { value: '12h', label: '12h' },
                ]}
              />
            </div>
          </div>
        ),
      },
    ],
    displaySections: [
      {
        type: 'custom' as const,
        render: () => (
          <div className="space-y-3">
            <Field>
              <Label>{t('visualDashboard.subtitle')}</Label>
              <Input
                value={config.subtitle ?? ''}
                onChange={(e) => updateConfig('subtitle')(e.target.value || undefined)}
                className="h-9"
              />
            </Field>

            <div className="flex flex-wrap items-center gap-4">
              <label className="flex items-center gap-2 cursor-pointer">
                <Checkbox checked={config.showSeconds ?? true} onCheckedChange={(c) => updateConfig('showSeconds')(!!c)} />
                <span className="text-sm">{t('visualDashboard.showSeconds')}</span>
              </label>
              <label className="flex items-center gap-2 cursor-pointer">
                <Checkbox checked={config.showDate ?? true} onCheckedChange={(c) => updateConfig('showDate')(!!c)} />
                <span className="text-sm">{t('visualDashboard.showDate')}</span>
              </label>
              <label className="flex items-center gap-2 cursor-pointer">
                <Checkbox checked={config.showSystemSummary ?? true} onCheckedChange={(c) => updateConfig('showSystemSummary')(!!c)} />
                <span className="text-sm">{t('visualDashboard.showSystemSummary')}</span>
              </label>
            </div>
          </div>
        ),
      },
    ],
  }
}
