/**
 * Component Preview
 *
 * Shows a live preview of a dashboard component with real-time data.
 * Renders the widget at its true dashboard grid pixel size (`naturalW x naturalH`)
 * and uniformly scales it to fit the available preview stage without compression.
 */

import { memo, useRef, useEffect, useState, useCallback, useMemo } from 'react'
import { useTranslation } from 'react-i18next'
import { Eye, Loader2 } from 'lucide-react'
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
        <div className="flex items-center justify-between px-3 py-2 border-b bg-muted-30 shrink-0">
          <div className="flex items-center gap-2">
            <Eye className="h-4 w-4 text-muted-foreground" />
            <span className="text-sm font-medium">{t('componentPreview.title')}</span>
            {isTransitioning && (
              <Loader2 className="h-4 w-4 animate-spin text-muted-foreground" />
            )}
          </div>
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

      {/* Footer with grid units, natural pixels & scale percentage */}
      <div className="px-3 py-1.5 border-t shrink-0 bg-background">
        <div className="flex items-center justify-between text-xs text-muted-foreground">
          <span className="truncate">{meta?.name || componentType}</span>
          <div className="flex items-center gap-2.5 shrink-0 tabular-nums">
            <span>{defaultW}×{defaultH}</span>
            <span>{frame.naturalW}×{frame.naturalH}px</span>
            <span>{Math.round(frame.scale * 100)}%</span>
          </div>
        </div>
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
    prevProps.density === nextProps.density &&
    prevProps.dashboardWidth === nextProps.dashboardWidth
  )
})
