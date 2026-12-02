/**
 * Recommended grid dimensions (`w × h`) for built-in dashboard widgets,
 * adapted to each widget's active visual style/variant and control mode.
 */

export interface RecommendedWidgetSize {
  w: number
  h: number
}

export interface WidgetSizeConstraintBounds {
  minW?: number
  maxW?: number
  minH?: number
  maxH?: number
  defaultW?: number
  defaultH?: number
}

function clampGridSpan(val: number, min: number | undefined, max: number | undefined, fallbackMax = 12): number {
  const lo = min ?? 1
  const hi = max ?? fallbackMax
  return Math.max(lo, Math.min(hi, val))
}

export function getRecommendedWidgetSize(
  componentType: string,
  config: Record<string, unknown>,
  constraints?: WidgetSizeConstraintBounds,
): RecommendedWidgetSize {
  const variant = typeof config.variant === 'string' ? config.variant : ''
  const controlMode = typeof config.controlMode === 'string' ? config.controlMode : ''
  const showMedia = config.showMedia !== false

  let target: RecommendedWidgetSize

  switch (componentType) {
    case 'value-card':
      if (variant === 'compact' || variant === 'minimal') target = { w: 2, h: 1 }
      else if (variant === 'icon' || variant === 'vertical' || variant === 'hero') target = { w: 2, h: 2 }
      else if (variant === 'sparkline-bg') target = { w: 3, h: 2 }
      else target = { w: 3, h: 1 }
      break

    case 'progress-bar':
      if (variant === 'circular' || variant === 'icon') target = { w: 2, h: 2 }
      else target = { w: 4, h: 1 }
      break

    case 'gauge':
      if (variant === 'semi') target = { w: 3, h: 2 }
      else target = { w: 2, h: 3 }
      break

    case 'led-indicator':
      target = { w: 2, h: 1 }
      break

    case 'toggle-switch':
      if (controlMode === 'slider' || controlMode === 'segmented') target = { w: 3, h: 1 }
      else target = { w: 2, h: 1 }
      break

    case 'section-header':
      target = { w: 12, h: 1 }
      break

    case 'clock-banner':
      if (variant === 'centered') target = { w: 4, h: 2 }
      else if (variant === 'minimal') target = { w: 6, h: 1 }
      else target = { w: 12, h: 1 }
      break

    case 'device-card':
      target = showMedia ? { w: 4, h: 4 } : { w: 3, h: 3 }
      break

    case 'kpi-group': {
      const dsCount = Array.isArray(config.dataSource)
        ? config.dataSource.length
        : config.dataSource
          ? 1
          : 3
      if (variant === 'list') {
        target = { w: 4, h: Math.max(2, Math.min(8, Math.ceil(dsCount / 2) + 1)) }
        break
      }
      if (variant === 'divided' && dsCount <= 4) {
        target = { w: Math.min(12, Math.max(6, dsCount * 2)), h: 2 }
        break
      }
      if (variant === 'featured') {
        target = {
          w: 6,
          h: dsCount <= 3 ? 2 : Math.min(6, Math.ceil((dsCount - 1) / 2) + 1),
        }
        break
      }
      const cols =
        config.columns === 2 || config.columns === '2'
          ? 2
          : config.columns === 3 || config.columns === '3'
            ? 3
            : config.columns === 4 || config.columns === '4'
              ? 4
              : dsCount <= 2
                ? 2
                : dsCount === 3 || dsCount === 5 || dsCount === 6
                  ? 3
                  : 4
      const rows = Math.max(1, Math.ceil(dsCount / cols))
      const w = cols === 2 ? 4 : cols === 3 ? 6 : 8
      const h = rows <= 1 ? 2 : Math.min(8, rows + 1)
      target = { w, h }
      break
    }

    case 'sparkline':
      target = { w: 3, h: 2 }
      break

    case 'pie-chart':
      target = { w: 4, h: 4 }
      break

    case 'line-chart':
    case 'area-chart':
    case 'bar-chart':
    case 'status-table':
    case 'alert-feed':
      target = { w: 6, h: 4 }
      break

    default:
      target = {
        w: constraints?.defaultW ?? 4,
        h: constraints?.defaultH ?? 3,
      }
      break
  }

  return {
    w: clampGridSpan(target.w, constraints?.minW, constraints?.maxW, 12),
    h: clampGridSpan(target.h, constraints?.minH, constraints?.maxH, 12),
  }
}
