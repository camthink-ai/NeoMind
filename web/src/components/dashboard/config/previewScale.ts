import { responsiveCols } from '@/design-system/tokens/size'

// Match DashboardGrid's exact grid geometry
const GRID_ROW_HEIGHT = 60
const GRID_PADDING = 4
const GRID_COLS = responsiveCols.lg // 12

export const PREVIEW_DENSITY_MARGINS: Record<'compact' | 'normal' | 'spacious', number> = {
  compact: 6,
  normal: 12,
  spacious: 16,
}

export interface PreviewFrame {
  naturalW: number
  naturalH: number
  displayW: number
  displayH: number
  scale: number
}

/**
 * Computes true-pixel dashboard dimensions and uniform fit scale (`<= 1`)
 * so any grid aspect ratio (e.g. 12x1 banner, 3x6 tall card, 8x6 map)
 * previews strictly proportionally without squash or distortion.
 */
export function computePreviewFrame(params: {
  gridW: number
  gridH: number
  availW: number
  availH: number
  dashboardWidth?: number
  density?: 'compact' | 'normal' | 'spacious'
}): PreviewFrame {
  const safeGridW = Math.max(1, params.gridW)
  const safeGridH = Math.max(1, params.gridH)
  const margin = params.density ? PREVIEW_DENSITY_MARGINS[params.density] : 12
  const refWidth =
    params.dashboardWidth && params.dashboardWidth >= 600
      ? params.dashboardWidth
      : 1200

  const colWidth = (refWidth - margin * (GRID_COLS - 1) - GRID_PADDING * 2) / GRID_COLS
  const naturalW = Math.max(80, Math.round(colWidth * safeGridW + Math.max(0, safeGridW - 1) * margin))
  const naturalH = Math.max(48, Math.round(GRID_ROW_HEIGHT * safeGridH + Math.max(0, safeGridH - 1) * margin))

  const safeAvailW = Math.max(120, params.availW)
  const safeAvailH = Math.max(80, params.availH)
  const rawScale = Math.min(1, safeAvailW / naturalW, safeAvailH / naturalH)
  const scale = Math.max(0.15, Math.round(rawScale * 10000) / 10000)

  return {
    naturalW,
    naturalH,
    displayW: Math.max(1, Math.round(naturalW * scale)),
    displayH: Math.max(1, Math.round(naturalH * scale)),
    scale,
  }
}
