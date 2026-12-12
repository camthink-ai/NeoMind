/**
 * Dashboard Grid Component
 *
 * Provides a drag-and-drop grid layout using react-grid-layout v2.
 *
 * Layout Strategy:
 * - `layouts` always reflects component positions from props
 * - react-grid-layout is re-driven via `layouts` whenever container width changes
 * - This ensures sidebar toggle / resize always produces correct layout
 * - Positions synced to parent ONLY on drag/resize stop
 */
import { buildMobileLayout, MOBILE_COLS } from './DashboardGrid.layout'

import { useRef, useState, useEffect, useCallback, useMemo } from 'react'
import { ReactElement } from 'react'
import { ResponsiveGridLayout, type Layout, type LayoutItem } from 'react-grid-layout'
import { cn } from '@/lib/utils'
import { useIsMobile } from '@/hooks/useMobile'
import { COMPONENT_SIZE_CONSTRAINTS } from '@/types/dashboard'

import 'react-grid-layout/css/styles.css'
import 'react-resizable/css/styles.css'

const isTouchDevice = () => {
  if (typeof window === 'undefined') return false
  return 'ontouchstart' in window || navigator.maxTouchPoints > 0
}

// ── Mobile responsive layout ──────────────────────────────────────────────
// Phones (<768px) render as a single full-width column (masonry-style). This
// is the Home Assistant pattern and the most predictable mobile UX: no matter
// how the user authored the desktop grid, every card stacks vertically at
// full viewport width.
//
// We tried a 2-column "small vs large" classification first but it was
// unreliable — RGL's compactor didn't reliably pair w=1 cards side-by-side,
// and the right column ended up empty. Single-column sidesteps the whole
// classification problem.
//
// The authored height is kept, floored by a per-type MOBILE_MIN_H so a chart
// the user pinned to h=2 on desktop still gets enough vertical room for its
// axes when it becomes full-width on mobile.

export interface DashboardGridProps {
  components: Array<{
    id: string
    type?: string
    position: { x: number; y: number; w: number; h: number; minW?: number; minH?: number; maxW?: number; maxH?: number }
    children?: ReactElement
    render?: () => ReactElement
  }>
  rowHeight?: number
  margin?: [number, number]
  density?: 'compact' | 'normal' | 'spacious'
  containerPadding?: [number, number]
  breakpoints?: Record<string, number>
  cols?: Record<string, number>
  editMode?: boolean
  onLayoutChange?: (layout: readonly LayoutItem[]) => void
  className?: string
  /** Mobile edit selection — adds `.selected` on the matching grid item for the CSS outline. */
  selectedId?: string | null
}

const DEFAULT_BREAKPOINTS: Record<string, number> = { lg: 1200, md: 996, sm: 768, xs: 0 }
const DEFAULT_COLS: Record<string, number> = { lg: 12, md: 10, sm: 6, xs: MOBILE_COLS }
const DEFAULT_CONTAINER_PADDING: [number, number] = [4, 4]
const DEFAULT_MARGIN: readonly [number, number] = [4, 4]
const RESIZE_HANDLES = ['se', 'e', 's'] as const

const DENSITY_MARGINS: Record<'compact' | 'normal' | 'spacious', [number, number]> = {
  compact: [6, 6],
  normal: [12, 12],
  spacious: [16, 16],
}

export function DashboardGrid({
  components,
  rowHeight = 60,
  margin,
  density,
  containerPadding = DEFAULT_CONTAINER_PADDING,
  // xs: 0 so every width below the sm (768) floor lands in xs and gets the
  // 2-column mobile layout. Without this, very narrow phones (360–480px)
  // had no matching breakpoint and RGL fell back to the largest one (lg),
  // dropping them onto the 12-col desktop layout.
  breakpoints = DEFAULT_BREAKPOINTS,
  // xs: 2 — the "双列 + 智能重排" mobile grid. lg/md/sm keep their previous
  // column counts (12/10/6) so desktop authoring is unchanged.
  cols = DEFAULT_COLS,
  editMode = false,
  onLayoutChange,
  className,
  selectedId = null,
}: DashboardGridProps) {
  const resolvedMargin = useMemo<readonly [number, number]>(
    () => margin ?? (density ? DENSITY_MARGINS[density] : DEFAULT_MARGIN),
    [margin, density],
  )
  const containerRef = useRef<HTMLDivElement>(null)
  const [width, setWidth] = useState(0)
  const isMobile = useIsMobile()
  const touchEnabled = isTouchDevice()

  // Track active drag/resize to prevent layout reset during interaction
  const isInteractingRef = useRef(false)

  // Component ID string — changes when dashboard switches (different widgets)
  const componentIdKey = useMemo(() => components.map(c => c.id).join(','), [components])

  // Track container width via ResizeObserver
  // Skip updates during drag/resize to prevent layout reset ("jump" bug)
  const widthRef = useRef(0)
  const updateWidth = useCallback(() => {
    if (containerRef.current && !isInteractingRef.current) {
      const w = containerRef.current.offsetWidth
      widthRef.current = w
      setWidth(w)
    }
  }, [])

  // Re-observe when componentIdKey changes (dashboard switch) so width is
  // re-measured immediately, preventing the "grid disappears" bug caused by
  // stale width=0 after ResponsiveGridLayout remounts via key={componentIdKey}.
  useEffect(() => {
    updateWidth()
    const resizeObserver = new ResizeObserver(() => {
      requestAnimationFrame(updateWidth)
    })
    if (containerRef.current) resizeObserver.observe(containerRef.current)
    return () => {
      resizeObserver.disconnect()
    }
  }, [updateWidth, componentIdKey])

  // Build layouts — include `width` in deps so the object reference changes
  // whenever the container resizes. This forces react-grid-layout to fully
  // recalculate positions from the original component.position values, preventing
  // stale compacted positions from sidebar toggle or window resize.
  //
  // xs is generated separately by buildMobileLayout (2-col smart rearrange).
  // The same desktop `layout` array is shared across lg/md/sm — RGL treats
  // layouts as immutable and clones internally, so sharing the reference is
  // safe and avoids a triple allocation on every width change.
  const layouts = useMemo(() => {
    // Reference width so react-grid-layout recalculates positions on container resize
    if (width < 0) {
      return { lg: [], md: [], sm: [], xs: [] }
    }
    const layout: Layout = components.map((c) => {
      const constraints = c.type
        ? COMPONENT_SIZE_CONSTRAINTS[c.type as keyof typeof COMPONENT_SIZE_CONSTRAINTS]
        : undefined
      return {
        i: c.id,
        x: c.position.x ?? 0,
        y: c.position.y ?? 0,
        w: c.position.w ?? constraints?.defaultW ?? 4,
        h: c.position.h ?? constraints?.defaultH ?? 3,
        minW: constraints?.minW ?? c.position.minW ?? 1,
        minH: constraints?.minH ?? c.position.minH ?? 1,
        maxW: constraints?.maxW ?? c.position.maxW,
        maxH: constraints?.maxH ?? c.position.maxH,
        static: false,
      }
    })
    const mobile = buildMobileLayout(components)
    return { lg: layout, md: layout, sm: layout, xs: mobile }
  }, [width, components])

  const dragConfig = useMemo(
    () => ({ enabled: editMode && !isMobile, bounded: false }),
    [editMode, isMobile],
  )
  const resizeConfig = useMemo(
    () => ({ enabled: editMode && !isMobile, handles: RESIZE_HANDLES }),
    [editMode, isMobile],
  )

  // When dashboard switches (componentIdKey changes), synchronously re-measure
  // container width to avoid the grid being hidden by the `width > 0` guard.
  // ResizeObserver fires asynchronously which can leave width=0 for one render.
  useEffect(() => {
    if (containerRef.current) {
      const w = containerRef.current.offsetWidth
      if (w > 0) {
        widthRef.current = w
        setWidth(w)
      }
    }
  }, [componentIdKey])

  // Drag/resize handlers — freeze width updates during interaction, persist on stop
  const handleDragStart = useCallback(() => {
    isInteractingRef.current = true
  }, [])

  const handleDragStop = useCallback((layout: readonly LayoutItem[]) => {
    isInteractingRef.current = false
    if (onLayoutChange && editMode) {
      onLayoutChange(layout)
    }
    // Re-measure width after drag (container may have changed)
    requestAnimationFrame(updateWidth)
  }, [onLayoutChange, editMode, updateWidth])

  const handleResizeStart = useCallback(() => {
    isInteractingRef.current = true
  }, [])

  const handleResizeStop = useCallback((layout: readonly LayoutItem[], _oldItem?: LayoutItem | null, newItem?: LayoutItem | null) => {
    isInteractingRef.current = false
    if (onLayoutChange && editMode) {
      const mergedLayout = newItem && Array.isArray(layout)
        ? layout.map((item) => (item.i === newItem.i ? { ...item, x: newItem.x, y: newItem.y, w: newItem.w, h: newItem.h } : item))
        : layout
      onLayoutChange(mergedLayout)
    }
    requestAnimationFrame(updateWidth)
  }, [onLayoutChange, editMode, updateWidth])

  // Transitions
  const [transitionsEnabled, setTransitionsEnabled] = useState(false)
  useEffect(() => {
    if (width > 0 && !transitionsEnabled) {
      const timer = setTimeout(() => setTransitionsEnabled(true), 300)
      return () => clearTimeout(timer)
    }
  }, [width, transitionsEnabled])

  return (
    <div ref={containerRef} className={cn('w-full', className)}>
      <style>{`
        .react-grid-layout { display: block !important; }
        .react-grid-item {
          ${transitionsEnabled ? 'transition: transform 200ms ease;' : 'transition: none;'}
        }
        ${touchEnabled ? `
        .react-grid-item { touch-action: none; }
        .react-grid-item > :not(.react-resizable-handle) { touch-action: pan-y pinch-zoom; }
        .react-grid-layout.edit-mode .react-grid-item { touch-action: none; }
        .react-grid-layout:not(.edit-mode) .react-grid-item { touch-action: pan-y pan-x pinch-zoom; }
        .react-grid-item button[style*="touch-action: manipulation"] {
          touch-action: manipulation !important;
          pointer-events: auto !important;
        }
        ` : ''}
        .dashboard-item {
          width: 100%; height: 100%;
          display: flex; flex-direction: column; overflow: hidden;
        }
        .dashboard-item > :not(.react-resizable-handle) {
          height: 100%; min-height: 0;
          display: flex; flex-direction: column;
        }
        .react-grid-layout.edit-mode {
          background-image: radial-gradient(color-mix(in oklch, var(--foreground) 12%, transparent) 1px, transparent 1px);
          background-size: 20px 20px;
          border-radius: 0.75rem;
        }
        .react-grid-placeholder {
          background: color-mix(in oklch, var(--primary) 12%, transparent) !important;
          border: 1px dashed color-mix(in oklch, var(--primary) 45%, transparent) !important;
          border-radius: 0.75rem; margin: 0;
          transition: all 150ms ease;
        }
        .react-grid-layout.edit-mode > .react-grid-item.react-draggable-dragging {
          z-index: 100;
          box-shadow: var(--shadow-xl);
          transition: none; opacity: 0.9;
        }
        .react-grid-layout.edit-mode > .react-grid-item.resizing {
          z-index: 100; transition: none;
        }
        .react-grid-layout.edit-mode > .react-grid-item > .react-resizable-handle {
          position: absolute;
          background: transparent;
          background-image: none;
          padding: 0;
          z-index: 30;
          pointer-events: auto;
          opacity: 0.75;
        }
        .react-grid-layout.edit-mode > .react-grid-item > .react-resizable-handle.react-resizable-handle-se {
          width: ${isMobile ? '36px' : '22px'};
          height: ${isMobile ? '36px' : '22px'};
          bottom: 0;
          right: 0;
          cursor: se-resize;
        }
        .react-grid-layout.edit-mode > .react-grid-item > .react-resizable-handle.react-resizable-handle-e {
          width: 8px;
          height: calc(100% - 24px);
          top: 12px;
          right: 0;
          margin-top: 0;
          transform: none;
          cursor: ew-resize;
        }
        .react-grid-layout.edit-mode > .react-grid-item > .react-resizable-handle.react-resizable-handle-s {
          height: 8px;
          width: calc(100% - 24px);
          left: 12px;
          bottom: 0;
          margin-left: 0;
          transform: none;
          cursor: ns-resize;
        }
        .react-grid-layout.edit-mode > .react-grid-item > .react-resizable-handle-se::after {
          content: '';
          position: absolute;
          right: 4px;
          bottom: 4px;
          width: 8px;
          height: 8px;
          border-right: 2px solid color-mix(in oklch, var(--muted-foreground) 60%, transparent);
          border-bottom: 2px solid color-mix(in oklch, var(--muted-foreground) 60%, transparent);
          border-radius: 0 0 2px 0;
        }
        .react-grid-layout.edit-mode > .react-grid-item > .react-resizable-handle-e::after,
        .react-grid-layout.edit-mode > .react-grid-item > .react-resizable-handle-s::after {
          display: none;
        }
        .react-grid-layout.edit-mode > .react-grid-item:hover > .react-resizable-handle-se::after {
          border-right-color: var(--primary);
          border-bottom-color: var(--primary);
          width: 10px;
          height: 10px;
        }
        .react-grid-layout:not(.edit-mode) > .react-grid-item > .react-resizable-handle { display: none; }
        .react-grid-layout:not(.edit-mode) > .react-grid-item {
          transition: none !important;
        }
      `}</style>
      {width > 0 && (
        <ResponsiveGridLayout
          key={componentIdKey}
          className={cn('dashboard-grid', editMode && 'edit-mode')}
          layouts={layouts}
          breakpoints={breakpoints}
          cols={cols}
          width={width}
          rowHeight={rowHeight}
          margin={resolvedMargin}
          containerPadding={containerPadding}
          maxRows={Infinity}
          dragConfig={dragConfig}
          resizeConfig={resizeConfig}
          onDragStart={handleDragStart}
          onDragStop={handleDragStop}
          onResizeStart={handleResizeStart}
          onResizeStop={handleResizeStop}
        >
          {components.map((component) => (
            <div
              key={component.id}
              className={cn(
                'dashboard-item h-full',
                selectedId === component.id && 'selected',
              )}
            >
              {component.children ?? component.render?.()}
            </div>
          ))}
        </ResponsiveGridLayout>
      )}
      {editMode && <div className="h-48" />}
    </div>
  )
}
