import { describe, it, expect, vi, afterEach } from 'vitest'
import { render, screen } from '@testing-library/react'
import { TurnTimeline } from '../TurnTimeline'
import type { ToolCall } from '@/types'

describe('TurnTimeline timing', () => {
  afterEach(() => {
    vi.useRealTimers()
  })

  it('shows cumulative live turn elapsed on header and per-round elapsed on round 2+ thinking', () => {
    vi.useFakeTimers()
    const now = 1_700_000_050_000
    vi.setSystemTime(now)

    const calls: ToolCall[] = [
      {
        id: 't1',
        name: 'shell',
        arguments: { command: 'neomind device list' },
        result: 'ok',
        round: 1,
        startedAt: now - 25_000,
        durationMs: 2_000,
      },
    ]

    render(
      <TurnTimeline
        toolCalls={calls}
        roundThinking={{ 1: '第一轮思考', 2: '第二轮继续分析' }}
        isStreaming
        currentRound={2}
        streamStartedAt={now - 25_000}
      />,
    )

    const headerButton = screen.getByRole('button', { name: /chat:timeline\.title/ })
    expect(headerButton.textContent).toContain('25s')

    const round2 = screen.getByTestId('turn-round-2')
    expect(round2.textContent).toContain('1s')
    expect(round2.textContent).not.toContain('25s')
  })

  it('shares streamStartedAt seamlessly with round 1 thinking', () => {
    vi.useFakeTimers()
    const now = 1_700_000_050_000
    vi.setSystemTime(now)

    const calls: ToolCall[] = [
      {
        id: 'bg_t1_1700000042',
        name: 'task',
        arguments: { task_action: 'result', task_id: 't1' },
        result: { status: 'completed' },
        round: 1,
      },
    ]

    render(
      <TurnTimeline
        toolCalls={calls}
        roundThinking={{ 1: '首轮持续思考' }}
        isStreaming
        currentRound={1}
        streamStartedAt={now - 8_000}
      />,
    )

    const headerButton = screen.getByRole('button', { name: /chat:timeline\.title/ })
    expect(headerButton.textContent).toContain('8s')

    const round1 = screen.getByTestId('turn-round-1')
    expect(round1.textContent).toContain('8s')
  })

  it('switches header from live turn timer to completed durationMs when streaming ends', () => {
    vi.useFakeTimers()
    const now = 1_700_000_050_000
    vi.setSystemTime(now)

    const calls: ToolCall[] = [
      {
        id: 't1',
        name: 'shell',
        arguments: { command: 'neomind device list' },
        result: 'ok',
        round: 1,
        startedAt: now - 25_000,
        durationMs: 3_500,
      },
    ]

    const { rerender } = render(
      <TurnTimeline
        toolCalls={calls}
        roundThinking={{ 1: '思考完成' }}
        isStreaming
        currentRound={1}
        streamStartedAt={now - 25_000}
      />,
    )

    expect(screen.getByRole('button', { name: /chat:timeline\.title/ }).textContent).toContain('25s')

    rerender(
      <TurnTimeline
        toolCalls={calls}
        roundThinking={{ 1: '思考完成' }}
        isStreaming={false}
        currentRound={1}
        finalContent="已完成。"
        streamStartedAt={now - 25_000}
      />,
    )

    const doneHeader = screen.getByRole('button', { name: /chat:timeline\.title/ }).textContent ?? ''
    expect(doneHeader).toContain('3.5s')
    expect(doneHeader).not.toContain('25s')
  })
})
