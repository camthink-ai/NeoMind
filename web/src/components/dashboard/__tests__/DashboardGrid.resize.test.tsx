import type React from 'react'
import { describe, it, expect, vi, beforeAll, beforeEach } from 'vitest'
import { render, fireEvent } from '@testing-library/react'
import { DashboardGrid } from '../DashboardGrid'

beforeAll(() => {
  if (typeof globalThis.ResizeObserver === 'undefined') {
    globalThis.ResizeObserver = class {
      observe() {}
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver
  }
})

interface MockRglLayoutItem {
  i?: string
  x?: number
  y?: number
  w?: number
  h?: number
  minW?: number
  minH?: number
  maxW?: number
  maxH?: number
}

interface MockRglProps {
  children?: React.ReactNode
  layouts?: { lg?: MockRglLayoutItem[] }
  resizeConfig?: { enabled?: boolean; handles?: string[] }
  onResizeStop?: (layout: MockRglLayoutItem[], oldItem?: MockRglLayoutItem, newItem?: MockRglLayoutItem) => void
}

let capturedRglProps: MockRglProps | null = null

vi.mock('@/hooks/useMobile', () => ({
  useIsMobile: () => false,
}))

vi.mock('react-grid-layout', () => {
  return {
    ResponsiveGridLayout: (props: MockRglProps) => {
      capturedRglProps = props
      return (
        <div
          data-testid="mock-rgl"
          data-resize-enabled={String(Boolean(props.resizeConfig?.enabled))}
          data-resize-handles={(props.resizeConfig?.handles ?? []).join(',')}
        >
          {props.children}
          <span className="react-resizable-handle react-resizable-handle-se" data-testid="handle-se" />
          <span className="react-resizable-handle react-resizable-handle-e" data-testid="handle-e" />
          <span className="react-resizable-handle react-resizable-handle-s" data-testid="handle-s" />
          <button
            type="button"
            data-testid="trigger-resize-stop"
            onClick={() => {
              const current = props.layouts?.lg?.[0]
              const resizedItem = { ...current, w: 4, h: 1 }
              props.onResizeStop?.([resizedItem], current, resizedItem)
            }}
          />
        </div>
      )
    },
  }
})

describe('DashboardGrid drag-resize behavior', () => {
  beforeEach(() => {
    capturedRglProps = null
  })

  it('enables corner and edge resize handles, excludes handles from item flex rule, overrides stale minH=2 on value-card, and propagates resized bounds', () => {
    const onLayoutChange = vi.fn()
    const origOffsetWidth = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetWidth')
    Object.defineProperty(HTMLElement.prototype, 'offsetWidth', {
      configurable: true,
      get: () => 1200,
    })

    try {
      const { container, getByTestId } = render(
        <DashboardGrid
          editMode={true}
          onLayoutChange={onLayoutChange}
          components={[
            {
              id: 'vc_1',
              type: 'value-card',
              position: { x: 0, y: 0, w: 2, h: 2, minW: 2, minH: 2, maxW: 4, maxH: 2 },
              children: <div>Card Body</div>,
            },
          ]}
        />,
      )

      const mockRgl = getByTestId('mock-rgl')
      expect(mockRgl.getAttribute('data-resize-enabled')).toBe('true')
      expect(mockRgl.getAttribute('data-resize-handles')).toBe('se,e,s')

      expect(getByTestId('handle-se')).toBeInTheDocument()
      expect(getByTestId('handle-e')).toBeInTheDocument()
      expect(getByTestId('handle-s')).toBeInTheDocument()

      const styleText = container.querySelector('style')?.textContent ?? ''
      expect(styleText).toContain('.dashboard-item > :not(.react-resizable-handle)')
      expect(styleText).not.toContain('.dashboard-item > * {')
      expect(styleText).toContain('.react-grid-layout.edit-mode > .react-grid-item > .react-resizable-handle')

      // COMPONENT_SIZE_CONSTRAINTS['value-card'] allows minH=1 & maxW=12 despite stale minH:2 from backend
      expect(capturedRglProps?.layouts?.lg?.[0]?.minH).toBe(1)
      expect(capturedRglProps?.layouts?.lg?.[0]?.maxW).toBe(12)

      fireEvent.click(getByTestId('trigger-resize-stop'))
      expect(onLayoutChange).toHaveBeenCalledTimes(1)
      expect(onLayoutChange.mock.calls[0][0][0]).toMatchObject({ i: 'vc_1', w: 4, h: 1 })
    } finally {
      if (origOffsetWidth) {
        Object.defineProperty(HTMLElement.prototype, 'offsetWidth', origOffsetWidth)
      }
    }
  })
})
