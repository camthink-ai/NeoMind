import { describe, it, expect } from 'vitest'
import { computePreviewFrame, PREVIEW_DENSITY_MARGINS } from '../ComponentPreview'

describe('computePreviewFrame', () => {
  it('preserves true dashboard aspect ratio across varied widget sizes without distortion', () => {
    const cases: Array<{ gridW: number; gridH: number; availW: number; availH: number; label: string }> = [
      { label: '2x1 compact KPI', gridW: 2, gridH: 1, availW: 520, availH: 420 },
      { label: '3x2 standard gauge', gridW: 3, gridH: 2, availW: 520, availH: 420 },
      { label: '4x3 default card', gridW: 4, gridH: 3, availW: 520, availH: 420 },
      { label: '3x6 tall widget', gridW: 3, gridH: 6, availW: 520, availH: 420 },
      { label: '12x1 full-width banner', gridW: 12, gridH: 1, availW: 520, availH: 420 },
      { label: '8x6 map/layer widget', gridW: 8, gridH: 6, availW: 520, availH: 420 },
    ]

    for (const c of cases) {
      const frame = computePreviewFrame({
        gridW: c.gridW,
        gridH: c.gridH,
        availW: c.availW,
        availH: c.availH,
        dashboardWidth: 1200,
        density: 'normal',
      })

      expect(frame.scale, c.label).toBeGreaterThan(0)
      expect(frame.scale, c.label).toBeLessThanOrEqual(1)
      expect(frame.displayW, c.label).toBeLessThanOrEqual(c.availW + 1)
      expect(frame.displayH, c.label).toBeLessThanOrEqual(c.availH + 1)

      const naturalRatio = frame.naturalW / frame.naturalH
      const displayRatio = frame.displayW / frame.displayH
      const relativeError = Math.abs(naturalRatio - displayRatio) / naturalRatio
      expect(relativeError, c.label).toBeLessThan(0.03)
    }
  })

  it('computes naturalH from DashboardGrid 60px row height plus density margin', () => {
    for (const density of ['compact', 'normal', 'spacious'] as const) {
      const margin = PREVIEW_DENSITY_MARGINS[density]
      const frame1 = computePreviewFrame({ gridW: 4, gridH: 1, availW: 600, availH: 500, density })
      const frame3 = computePreviewFrame({ gridW: 4, gridH: 3, availW: 600, availH: 500, density })

      expect(frame1.naturalH).toBe(60)
      expect(frame3.naturalH).toBe(60 * 3 + 2 * margin)
    }
  })

  it('keeps scale = 1 when natural pixels already fit inside the preview stage', () => {
    const frame = computePreviewFrame({
      gridW: 3,
      gridH: 2,
      availW: 520,
      availH: 420,
      dashboardWidth: 1200,
      density: 'normal',
    })
    expect(frame.scale).toBe(1)
    expect(frame.displayW).toBe(frame.naturalW)
    expect(frame.displayH).toBe(frame.naturalH)
  })

  it('scales down uniformly on narrow containers (mobile)', () => {
    const frame = computePreviewFrame({
      gridW: 12,
      gridH: 4,
      availW: 300,
      availH: 220,
      dashboardWidth: 1440,
      density: 'normal',
    })
    expect(frame.scale).toBeLessThan(0.5)
    expect(frame.displayW).toBeLessThanOrEqual(300)
    expect(frame.displayH).toBeLessThanOrEqual(220)
  })
})
