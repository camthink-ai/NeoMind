import { describe, it, expect } from 'vitest'
import { getRecommendedWidgetSize } from '../widgetSizePresets'

describe('getRecommendedWidgetSize', () => {
  it('adapts value-card recommended dimensions by style variant', () => {
    expect(getRecommendedWidgetSize('value-card', { variant: 'compact' })).toEqual({ w: 2, h: 1 })
    expect(getRecommendedWidgetSize('value-card', { variant: 'minimal' })).toEqual({ w: 2, h: 1 })
    expect(getRecommendedWidgetSize('value-card', { variant: 'icon' })).toEqual({ w: 2, h: 2 })
    expect(getRecommendedWidgetSize('value-card', { variant: 'hero' })).toEqual({ w: 2, h: 2 })
    expect(getRecommendedWidgetSize('value-card', { variant: 'sparkline-bg' })).toEqual({ w: 3, h: 2 })
    expect(getRecommendedWidgetSize('value-card', { variant: 'default' })).toEqual({ w: 3, h: 1 })
  })

  it('adapts progress-bar, gauge, toggle-switch, device-card, kpi-group, and section-header dimensions', () => {
    expect(getRecommendedWidgetSize('progress-bar', { variant: 'default' })).toEqual({ w: 4, h: 1 })
    expect(getRecommendedWidgetSize('progress-bar', { variant: 'circular' })).toEqual({ w: 2, h: 2 })
    expect(getRecommendedWidgetSize('progress-bar', { variant: 'icon' })).toEqual({ w: 2, h: 2 })

    expect(getRecommendedWidgetSize('gauge', { variant: 'semi' })).toEqual({ w: 3, h: 2 })
    expect(getRecommendedWidgetSize('gauge', { variant: 'arc' })).toEqual({ w: 2, h: 3 })

    expect(getRecommendedWidgetSize('toggle-switch', { controlMode: 'slider' })).toEqual({ w: 3, h: 1 })
    expect(getRecommendedWidgetSize('toggle-switch', { controlMode: 'switch' })).toEqual({ w: 2, h: 1 })

    expect(getRecommendedWidgetSize('device-card', { showMedia: true })).toEqual({ w: 4, h: 4 })
    expect(getRecommendedWidgetSize('device-card', { showMedia: false })).toEqual({ w: 3, h: 3 })

    expect(getRecommendedWidgetSize('kpi-group', { columns: 'auto', dataSource: [{}, {}, {}] })).toEqual({ w: 6, h: 2 })
    expect(getRecommendedWidgetSize('kpi-group', { columns: 'auto', dataSource: [{}, {}, {}, {}, {}, {}] })).toEqual({ w: 6, h: 3 })
    expect(getRecommendedWidgetSize('kpi-group', { columns: 'auto', dataSource: new Array(8).fill({}) })).toEqual({ w: 8, h: 3 })
    expect(getRecommendedWidgetSize('kpi-group', { columns: 2, dataSource: [{}, {}] })).toEqual({ w: 4, h: 2 })
    expect(getRecommendedWidgetSize('kpi-group', { variant: 'list', dataSource: [{}, {}, {}, {}] })).toEqual({ w: 4, h: 3 })
    expect(getRecommendedWidgetSize('kpi-group', { variant: 'divided', dataSource: [{}, {}, {}] })).toEqual({ w: 6, h: 2 })
    expect(getRecommendedWidgetSize('kpi-group', { variant: 'featured', dataSource: [{}, {}, {}, {}, {}] })).toEqual({ w: 6, h: 3 })

    expect(getRecommendedWidgetSize('section-header', { variant: 'divider' })).toEqual({ w: 12, h: 1 })
    expect(getRecommendedWidgetSize('clock-banner', { variant: 'default' })).toEqual({ w: 12, h: 1 })
    expect(getRecommendedWidgetSize('clock-banner', { variant: 'centered' })).toEqual({ w: 4, h: 2 })
    expect(getRecommendedWidgetSize('clock-banner', { variant: 'minimal' })).toEqual({ w: 6, h: 1 })
  })

  it('clamps recommendations within component sizeConstraints', () => {
    expect(
      getRecommendedWidgetSize('value-card', { variant: 'compact' }, { minW: 3, minH: 2, maxW: 6, maxH: 4 })
    ).toEqual({ w: 3, h: 2 })
  })
})
