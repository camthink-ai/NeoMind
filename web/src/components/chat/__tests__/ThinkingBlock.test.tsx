/// Rendering tests for ThinkingBlock — the collapsible reasoning surface.
/// The global i18n mock returns raw keys, so assertions target keys rather
/// than translated copy.
import { describe, it, expect, vi } from 'vitest'
import { render, screen, fireEvent, act } from '@testing-library/react'
import { ThinkingBlock } from '../ThinkingBlock'

describe('ThinkingBlock', () => {
  it('renders as a flat collapsible section', () => {
    render(<ThinkingBlock thinking="分析设备状态" />)
    const trigger = screen.getByRole('button')
    expect(trigger.getAttribute('aria-expanded')).toBe('false')
    expect(trigger.parentElement?.className).not.toContain('bg-muted-20')
    expect(trigger.parentElement?.className).not.toContain('border-chat-card-border')
    expect(trigger.parentElement?.className).not.toContain('bg-chat-thinking-bg')
    expect(trigger.parentElement?.className).not.toContain('border-l-')
    // Collapsed content is unmounted by Radix.
    expect(screen.queryByText('分析设备状态')).toBeNull()
  })

  it('expands and collapses with aria-expanded reflecting state', () => {
    render(<ThinkingBlock thinking="分析设备状态" />)
    const trigger = screen.getByRole('button')
    fireEvent.click(trigger)
    expect(trigger.getAttribute('aria-expanded')).toBe('true')
    expect(screen.getByText('分析设备状态')).toBeTruthy()
    fireEvent.click(trigger)
    expect(trigger.getAttribute('aria-expanded')).toBe('false')
  })

  it('shows live ticking seconds while streaming instead of static thinking label', () => {
    vi.useFakeTimers()
    try {
      render(<ThinkingBlock thinking="分析设备状态" isStreaming />)
      expect(screen.getByText('1s')).toBeTruthy()
      expect(screen.queryByText('thinking.thinking')).toBeNull()
      expect(screen.queryByText('chat:thinking.characters')).toBeNull()

      act(() => {
        vi.advanceTimersByTime(3000)
      })
      expect(screen.getByText('3s')).toBeTruthy()
    } finally {
      vi.useRealTimers()
    }
  })

  it('renders stacked per-round thinking without R labels', () => {
    render(<ThinkingBlock roundThinking={{ 1: '第一轮', 2: '第二轮' }} />)
    fireEvent.click(screen.getByRole('button'))
    expect(screen.getByText('第一轮')).toBeTruthy()
    expect(screen.getByText('第二轮')).toBeTruthy()
    expect(screen.queryByText('R1')).toBeNull()
    expect(screen.queryByText('R2')).toBeNull()
  })

  it('does not draw an internal divider in inline (timeline) mode', () => {
    render(<ThinkingBlock thinking="思考内容" inline />)
    const trigger = screen.getByRole('button')
    expect(trigger.parentElement?.className).not.toContain('border-b')
    expect(trigger.parentElement?.className).not.toContain('border-t')
    expect(screen.getByText(/thinking\.inlineTitle/)).toBeTruthy()
  })

  it('inline mode shows character count beside the title', () => {
    render(<ThinkingBlock thinking="一二三四五" inline />)
    expect(screen.getByText(/thinking\.inlineTitle/)).toBeTruthy()
    expect(screen.getByText('chat:thinking.characters')).toBeTruthy()
  })
})
