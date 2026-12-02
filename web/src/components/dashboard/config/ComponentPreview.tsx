/**
 * Component Preview
 *
 * Shows a live preview of a dashboard component with real-time data.
 * Renders the widget at its true dashboard grid pixel size (`naturalW x naturalH`)
 * and uniformly scales it to fit the available preview stage without compression.
 */

import { memo, useRef, useEffect, useState, useCallback, useMemo } from 'react'
import { useTranslation } from 'react-i18next'
import { Check, Eye, LayoutGrid, Loader2, Minus, Plus, Sparkles } from 'lucide-react'
import { cn } from '@/lib/utils'
import ComponentRenderer from '@/components/dashboard/registry/ComponentRenderer'
import { getComponentMeta } from '@/components/dashboard/registry/registry'
import type { DashboardComponent, DataSource, ImplementedComponentType } from '@/types/dashboard'
import { getSourceId } from '@/types/dashboard'
import { createStableKey } from '@/lib/stable-key'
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

/**
 * Create a simple key to detect dataSource changes
 * Includes transform fields (timeWindow, aggregateExt, limit) so that
 * config changes in the Transform tab trigger a preview re-render.
 */
function createDataSourceKey(ds: DataSource | undefined): string {
  if (!ds) return 'no-ds'
  const tw = ds.timeWindow
    ? `${ds.timeWindow.type}:${ds.timeWindow.startTime ?? ''}:${ds.timeWindow.endTime ?? ''}`
    : ''
  return `${ds.type}:${getSourceId(ds) || ''}:${ds.metricId || ds.property || ds.infoProperty || ''}:${ds.command || ''}:${ds.aggregateExt ?? ''}:${tw}:${ds.limit ?? ''}:${ds.timeRange ?? ''}`
}

export interface ComponentPreviewProps {
  componentType: string
  config: Record<string, unknown>
  dataSource?: DataSource
  title?: string
  showHeader?: boolean
  className?: string
  /** Maximum height for the preview content area (default: 200). Ignored when fillContainer is true. */
  maxContentHeight?: number
  /** When true, the preview content area fills the available container height instead of using maxContentHeight */
  fillContainer?: boolean
  /** Override grid width (in grid units) for aspect ratio calculation */
  gridW?: number
  /** Override grid height (in grid units) for aspect ratio calculation */
  gridH?: number
  /** Interactive callback to resize grid span inside preview footer */
  onSizeChange?: (w: number, h: number) => void
  minW?: number
  maxW?: number
  minH?: number
  maxH?: number
  /** Style-adapted recommended grid size for quick one-click apply */
  recommendedSize?: { w: number; h: number }
  /** Dashboard grid density margin matching the parent dashboard */
  density?: 'compact' | 'normal' | 'spacious'
  /** Parent dashboard pixel width for 1:1 grid column width parity */
  dashboardWidth?: number
}

// Variant-aware height fallback only when caller didn't supply an explicit grid height
function getVariantAwareHeight(componentType: string, config: Record<string, unknown>, baseH: number): number {
  if (componentType === 'progress-bar') {
    const variant = config.variant as string
    if (variant === 'icon' || variant === 'circular') return Math.max(baseH, 2)
  }
  return baseH
}

export const ComponentPreview = memo(function ComponentPreview({
  componentType,
  config,
  dataSource,
  title,
  showHeader = true,
  className,
  maxContentHeight = 200,
  fillContainer = false,
  gridW: overrideGridW,
  gridH: overrideGridH,
  onSizeChange,
  minW,
  maxW,
  minH,
  maxH,
  recommendedSize,
  density,
  dashboardWidth,
}: ComponentPreviewProps) {
  const { t } = useTranslation('dashboardComponents')
  const meta = getComponentMeta(componentType as ImplementedComponentType)

  const [prevDataSourceKey, setPrevDataSourceKey] = useState<string>(() => createDataSourceKey(dataSource))
  const [prevConfigKey, setPrevConfigKey] = useState<string>(() => createStableKey(config))
  const [isTransitioning, setIsTransitioning] = useState(false)
  const transitionTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)

  const containerRef = useRef<HTMLDivElement>(null)
  const [stageSize, setStageSize] = useState<{ availW: number; availH: number } | null>(null)

  useEffect(() => {
    const newKey = createDataSourceKey(dataSource)
    if (newKey !== prevDataSourceKey) {
      if (transitionTimerRef.current) clearTimeout(transitionTimerRef.current)
      setIsTransitioning(true)
      transitionTimerRef.current = setTimeout(() => {
        setIsTransitioning(false)
        transitionTimerRef.current = null
      }, 200)
      setPrevDataSourceKey(newKey)
    }
  }, [dataSource, prevDataSourceKey])

  useEffect(() => {
    const newKey = createStableKey(config)
    if (newKey !== prevConfigKey) {
      if (transitionTimerRef.current) clearTimeout(transitionTimerRef.current)
      setIsTransitioning(true)
      transitionTimerRef.current = setTimeout(() => {
        setIsTransitioning(false)
        transitionTimerRef.current = null
      }, 150)
      setPrevConfigKey(newKey)
    }
  }, [config, prevConfigKey])

  useEffect(() => {
    return () => {
      if (transitionTimerRef.current) clearTimeout(transitionTimerRef.current)
    }
  }, [])

  const defaultW = overrideGridW ?? meta?.sizeConstraints.defaultW ?? 4
  const baseH = meta?.sizeConstraints.defaultH ?? 3
  const defaultH = overrideGridH ?? getVariantAwareHeight(componentType, config, baseH)

  const componentDisplayTitle = title ?? (config.title as string) ?? (config.label as string) ?? ''

  const mockComponent: DashboardComponent = useMemo(() => ({
    id: 'preview',
    type: componentType as ImplementedComponentType,
    position: { x: 0, y: 0, w: defaultW, h: defaultH },
    title: componentDisplayTitle,
    config: {
      ...config,
      editMode: true,
    },
    dataSource,
  }), [componentType, defaultW, defaultH, componentDisplayTitle, config, dataSource])

  const measureStage = useCallback(() => {
    const el = containerRef.current
    if (!el) return
    const pad = fillContainer ? 32 : 16
    const availW = el.clientWidth - pad
    const availH = el.clientHeight - pad
    if (availW <= 0 || availH <= 0) return
    setStageSize((prev) => {
      if (prev && prev.availW === availW && prev.availH === availH) return prev
      return { availW, availH }
    })
  }, [fillContainer])

  useEffect(() => {
    const rafId = requestAnimationFrame(measureStage)
    const resizeObserver = new ResizeObserver(measureStage)
    if (containerRef.current) {
      resizeObserver.observe(containerRef.current)
    }
    return () => {
      cancelAnimationFrame(rafId)
      resizeObserver.disconnect()
    }
  }, [measureStage])

  const effectiveAvail = stageSize ?? {
    availW: fillContainer ? 560 : 320,
    availH: fillContainer ? 420 : Math.max(100, maxContentHeight - 16),
  }

  const frame = useMemo(
    () =>
      computePreviewFrame({
        gridW: defaultW,
        gridH: defaultH,
        availW: effectiveAvail.availW,
        availH: effectiveAvail.availH,
        dashboardWidth,
        density,
      }),
    [defaultW, defaultH, effectiveAvail.availW, effectiveAvail.availH, dashboardWidth, density]
  )

  return (
    <div className={cn('flex flex-col overflow-hidden', fillContainer && 'h-full', className)}>
      {showHeader && (
        <div className="flex items-center justify-between gap-2 px-4 h-12 border-b border-border bg-card shrink-0">
          <div className="flex items-center gap-2 min-w-0">
            <Eye className="h-4 w-4 text-muted-foreground shrink-0" />
            <span className="text-sm font-medium shrink-0">{t('componentPreview.title')}</span>
            <span className="px-2 py-0.5 rounded-md bg-muted-30 text-[11px] font-medium text-muted-foreground truncate">
              {meta?.name || componentType}
            </span>
            {isTransitioning && (
              <Loader2 className="h-4 w-4 animate-spin text-muted-foreground shrink-0" />
            )}
          </div>
          <span className="px-2 py-0.5 rounded-md bg-muted-30 text-[11px] tabular-nums text-muted-foreground shrink-0">
            {frame.naturalW}×{frame.naturalH}px · {Math.round(frame.scale * 100)}%
          </span>
        </div>
      )}

      {/* Stage area: renders true dashboard pixel size with uniform CSS scale */}
      <div
        ref={containerRef}
        className={cn(
          'w-full bg-muted-30 overflow-hidden relative flex items-center justify-center transition-opacity duration-normal',
          isTransitioning && 'opacity-70',
          fillContainer ? 'flex-1 min-h-0 p-4' : 'p-2'
        )}
        style={!fillContainer ? { height: `${maxContentHeight}px` } : undefined}
      >
        <div
          className={cn(
            'relative shrink-0 rounded-lg overflow-hidden shadow-sm transition-[opacity,filter] duration-normal ease-out',
            isTransitioning && 'blur-[0.5px]'
          )}
          style={{
            width: frame.displayW,
            height: frame.displayH,
          }}
        >
          <div
            style={{
              width: frame.naturalW,
              height: frame.naturalH,
              transform: frame.scale < 1 ? `scale(${frame.scale})` : undefined,
              transformOrigin: 'top left',
            }}
          >
            <ComponentRenderer
              key={`preview-${componentType}-${defaultW}x${defaultH}-${(config.backgroundType as string) || 'default'}`}
              component={mockComponent}
            />
          </div>
        </div>
      </div>

      {/* Dedicated Card Size Dock with tactile W×H steppers & style-linked recommendation */}
      <div className="px-4 py-3 border-t border-border shrink-0 bg-card">
        {onSizeChange ? (
          <div>
            <div className="flex items-center justify-between gap-2 mb-2">
              <div className="flex items-center gap-1.5 min-w-0">
                <LayoutGrid className="h-3.5 w-3.5 text-primary shrink-0" />
                <span className="text-xs font-semibold text-foreground">
                  {t('visualDashboard.cardSize')}
                </span>
              </div>
              <span className="text-[11px] font-medium text-muted-foreground tabular-nums">
                {defaultW} × {defaultH}
              </span>
            </div>

            <div data-preview-size-controls className="flex items-center gap-2.5 flex-wrap">
              <div className="inline-flex items-center rounded-lg border border-border bg-background shadow-xs overflow-hidden h-9">
                <span className="px-2.5 h-full inline-flex items-center text-xs font-medium text-muted-foreground bg-muted-30 border-r border-border select-none">
                  {t('visualDashboard.gridWidth')}
                </span>
                <button
                  type="button"
                  aria-label="Decrease grid width"
                  disabled={defaultW <= (minW ?? 1)}
                  onClick={() => onSizeChange(Math.max(minW ?? 1, defaultW - 1), defaultH)}
                  className="h-9 w-9 inline-flex items-center justify-center hover:bg-muted-50 active:bg-muted disabled:opacity-35 disabled:cursor-not-allowed transition-colors"
                >
                  <Minus className="h-4 w-4" />
                </button>
                <span
                  data-preview-grid-w
                  className="min-w-[36px] px-2 h-full inline-flex items-center justify-center border-x border-border bg-card text-sm font-semibold text-foreground tabular-nums select-none"
                >
                  {defaultW}
                </span>
                <button
                  type="button"
                  aria-label="Increase grid width"
                  disabled={defaultW >= (maxW ?? 12)}
                  onClick={() => onSizeChange(Math.min(maxW ?? 12, defaultW + 1), defaultH)}
                  className="h-9 w-9 inline-flex items-center justify-center hover:bg-muted-50 active:bg-muted disabled:opacity-35 disabled:cursor-not-allowed transition-colors"
                >
                  <Plus className="h-4 w-4" />
                </button>
              </div>

              <span className="text-sm font-medium text-muted-foreground select-none">×</span>

              <div className="inline-flex items-center rounded-lg border border-border bg-background shadow-xs overflow-hidden h-9">
                <span className="px-2.5 h-full inline-flex items-center text-xs font-medium text-muted-foreground bg-muted-30 border-r border-border select-none">
                  {t('visualDashboard.gridHeight')}
                </span>
                <button
                  type="button"
                  aria-label="Decrease grid height"
                  disabled={defaultH <= (minH ?? 1)}
                  onClick={() => onSizeChange(defaultW, Math.max(minH ?? 1, defaultH - 1))}
                  className="h-9 w-9 inline-flex items-center justify-center hover:bg-muted-50 active:bg-muted disabled:opacity-35 disabled:cursor-not-allowed transition-colors"
                >
                  <Minus className="h-4 w-4" />
                </button>
                <span
                  data-preview-grid-h
                  className="min-w-[36px] px-2 h-full inline-flex items-center justify-center border-x border-border bg-card text-sm font-semibold text-foreground tabular-nums select-none"
                >
                  {defaultH}
                </span>
                <button
                  type="button"
                  aria-label="Increase grid height"
                  disabled={defaultH >= (maxH ?? 12)}
                  onClick={() => onSizeChange(defaultW, Math.min(maxH ?? 12, defaultH + 1))}
                  className="h-9 w-9 inline-flex items-center justify-center hover:bg-muted-50 active:bg-muted disabled:opacity-35 disabled:cursor-not-allowed transition-colors"
                >
                  <Plus className="h-4 w-4" />
                </button>
              </div>

              {recommendedSize && (
                recommendedSize.w !== defaultW || recommendedSize.h !== defaultH ? (
                  <button
                    type="button"
                    data-apply-recommended-size
                    onClick={() => onSizeChange(recommendedSize.w, recommendedSize.h)}
                    className="inline-flex items-center gap-1.5 h-9 px-3 rounded-lg border border-border bg-background hover:bg-muted-50 text-foreground text-xs font-medium shadow-xs transition-colors shrink-0 ml-auto"
                  >
                    <Sparkles className="h-3.5 w-3.5 text-primary shrink-0" />
                    <span className="tabular-nums">
                      {t('visualDashboard.recommendedSize')} {recommendedSize.w}×{recommendedSize.h}
                    </span>
                  </button>
                ) : (
                  <span className="inline-flex items-center gap-1.5 h-9 px-3 rounded-lg border border-border bg-muted-20 text-muted-foreground text-xs font-medium shrink-0 ml-auto">
                    <Check className="h-3.5 w-3.5 text-success shrink-0" />
                    <span className="tabular-nums">
                      {t('visualDashboard.recommendedSize')} {recommendedSize.w}×{recommendedSize.h}
                    </span>
                  </span>
                )
              )}
            </div>
          </div>
        ) : (
          <div className="flex items-center justify-between gap-2 text-xs text-muted-foreground">
            <span className="truncate font-medium text-foreground">{meta?.name || componentType}</span>
            <span className="tabular-nums shrink-0">
              {defaultW}×{defaultH} · {frame.naturalW}×{frame.naturalH}px · {Math.round(frame.scale * 100)}%
            </span>
          </div>
        )}
      </div>
    </div>
  )
}, (prevProps, nextProps) => {
  const prevConfigKey = createStableKey(prevProps.config)
  const nextConfigKey = createStableKey(nextProps.config)
  const prevDsKey = createDataSourceKey(prevProps.dataSource)
  const nextDsKey = createDataSourceKey(nextProps.dataSource)

  return (
    prevProps.componentType === nextProps.componentType &&
    prevProps.title === nextProps.title &&
    prevProps.showHeader === nextProps.showHeader &&
    prevConfigKey === nextConfigKey &&
    prevDsKey === nextDsKey &&
    prevProps.maxContentHeight === nextProps.maxContentHeight &&
    prevProps.fillContainer === nextProps.fillContainer &&
    prevProps.gridW === nextProps.gridW &&
    prevProps.gridH === nextProps.gridH &&
    prevProps.onSizeChange === nextProps.onSizeChange &&
    prevProps.minW === nextProps.minW &&
    prevProps.maxW === nextProps.maxW &&
    prevProps.minH === nextProps.minH &&
    prevProps.maxH === nextProps.maxH &&
    prevProps.recommendedSize?.w === nextProps.recommendedSize?.w &&
    prevProps.recommendedSize?.h === nextProps.recommendedSize?.h &&
    prevProps.density === nextProps.density &&
    prevProps.dashboardWidth === nextProps.dashboardWidth
  )
})
