/// Tests for the shared chat stream state machine (useChatStream) — the
/// single WS-event interpreter both chat surfaces consume. Covers the full
/// turn lifecycle, multi-round semantics, the session filter (the fix for
/// page/panel cross-talk), cancellation, and token-usage reporting.
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { render, act, cleanup } from '@testing-library/react'
import {
  tipUsageRatioFromTruncation,
  useChatStream,
  type StreamEndResult,
  type UseChatStreamOptions,
} from '../useChatStream'
import { useLiveElapsed } from '../useLiveElapsed'
import type { ServerMessage } from '@/types'

// ── ws singleton mock: capture the subscriber the hook registers ──
type Listener = (data: ServerMessage) => void
const listeners = new Set<Listener>()
const mockStopTask = vi.fn()
vi.mock('@/lib/websocket', () => ({
  ws: {
    onMessage: (fn: Listener) => {
      listeners.add(fn)
      return () => listeners.delete(fn)
    },
    stopTask: (...args: unknown[]) => mockStopTask(...args),
  },
}))
const emit = (data: Partial<ServerMessage> & { type: string }) => {
  listeners.forEach((l) => l(data as ServerMessage))
}
const nextFrame = () => new Promise((r) => requestAnimationFrame(() => r(null)))

// ── harness: expose the hook's live return value ──
// eslint-disable-next-line @typescript-eslint/no-explicit-any
let latest: any = null
function Harness(props: Partial<UseChatStreamOptions>) {
  latest = useChatStream({
    onEnd: () => {},
    ...props,
  })
  return null
}

describe('useChatStream', () => {
  it('reports compaction without reviving a completed turn', () => {
    const onContextCompacting = vi.fn()
    const onContextCompacted = vi.fn()
    render(
      <Harness
        sessionId="s1"
        onContextCompacting={onContextCompacting}
        onContextCompacted={onContextCompacted}
      />,
    )
    act(() => emit({ type: 'ContextCompacting', sessionId: 's2' }))
    expect(onContextCompacting).not.toHaveBeenCalled()
    act(() => emit({ type: 'ContextCompacting', sessionId: 's1' }))
    expect(onContextCompacting).toHaveBeenCalledWith('s1')

    act(() => emit({ type: 'ContextCompacted', sessionId: 's2', summarizedMessages: 12 }))
    expect(onContextCompacted).not.toHaveBeenCalled()
    act(() => emit({ type: 'ContextCompacted', sessionId: 's1', summarizedMessages: 12 }))
    expect(onContextCompacted).toHaveBeenCalledWith(12, 's1')
    act(() => emit({ type: 'ContextCompacted', sessionId: 's1', summarizedMessages: 0, failed: true }))
    expect(onContextCompacted).toHaveBeenLastCalledWith(0, 's1', true)
    expect(latest.isStreaming).toBe(false)
  })

  it('applies post-compact tokenUsage to the meter without ending the turn', () => {
    const onTokenUsage = vi.fn()
    const onContextCompacted = vi.fn()
    render(<Harness sessionId="s1" onTokenUsage={onTokenUsage} onContextCompacted={onContextCompacted} />)
    act(() => emit({
      type: 'ContextCompacted',
      sessionId: 's1',
      summarizedMessages: 8,
      tokenUsage: { promptTokens: 4200, systemPromptTokens: 1000, toolTokens: 2000, maxContextTokens: 32768 },
    }))
    expect(onContextCompacted).toHaveBeenCalledWith(8, 's1')
    expect(onTokenUsage).toHaveBeenCalledWith(
      { promptTokens: 4200, systemPromptTokens: 1000, toolTokens: 2000, maxContextTokens: 32768 },
      's1',
    )
    expect(latest.isStreaming).toBe(false)
  })

  it('updates measured context during a turn without ending it or accepting another session', () => {
    const onTokenUsage = vi.fn()
    render(<Harness sessionId="s1" onTokenUsage={onTokenUsage} />)
    act(() => latest.beginTurn())
    act(() => emit({ type: 'ContextUsage', sessionId: 's2', tokenUsage: { promptTokens: 99999 } }))
    expect(onTokenUsage).not.toHaveBeenCalled()
    act(() => emit({ type: 'ContextUsage', sessionId: 's1', tokenUsage: { promptTokens: 12000, maxContextTokens: 32768 } }))
    expect(onTokenUsage).toHaveBeenLastCalledWith({ promptTokens: 12000, maxContextTokens: 32768 }, 's1')
    expect(latest.isStreaming).toBe(true)
    act(() => emit({ type: 'ContextUsage', sessionId: 's1', tokenUsage: { promptTokens: 7000, maxContextTokens: 32768 } }))
    expect(onTokenUsage).toHaveBeenLastCalledWith({ promptTokens: 7000, maxContextTokens: 32768 }, 's1')
  })

  beforeEach(() => {
    listeners.clear()
    latest = null
  })
  afterEach(cleanup)

  it('heartbeats do not hide an error with no terminal frame', () => {
    vi.useFakeTimers()
    try {
      const onStalled = vi.fn()
      render(<Harness sessionId="s1" onStalled={onStalled} />)
      act(() => latest.beginTurn())
      act(() => emit({ type: 'Error', message: 'failed', sessionId: 's1' }))
      for (let i = 0; i < 4; i++) {
        act(() => {
          emit({ type: 'Heartbeat', sessionId: 's1' })
          vi.advanceTimersByTime(10_000)
        })
      }
      expect(onStalled).toHaveBeenCalledTimes(1)
      expect(onStalled).toHaveBeenCalledWith('error without terminal event')
      expect(latest.isStreaming).toBe(false)
    } finally {
      cleanup()
      vi.useRealTimers()
    }
  })

  it('actual fallback content clears the error deadline', () => {
    vi.useFakeTimers()
    try {
      const onStalled = vi.fn()
      const onEnd = vi.fn()
      render(<Harness sessionId="s1" onStalled={onStalled} onEnd={onEnd} />)
      act(() => latest.beginTurn())
      act(() => emit({ type: 'Error', message: 'retrying', sessionId: 's1' }))
      act(() => {
        vi.advanceTimersByTime(10_000)
        emit({ type: 'Content', content: 'recovered', sessionId: 's1' })
        vi.advanceTimersByTime(40_000)
      })
      expect(onStalled).not.toHaveBeenCalled()
      expect(latest.isStreaming).toBe(true)
      act(() => emit({ type: 'end', sessionId: 's1' }))
      expect(onEnd).toHaveBeenCalledTimes(1)
    } finally {
      cleanup()
      vi.useRealTimers()
    }
  })

  it('runs a complete turn: chunks accumulate, end delivers the assembled message', async () => {
    const onEnd = vi.fn()
    render(<Harness onEnd={onEnd} />)

    act(() => latest.beginTurn())
    expect(latest.isStreaming).toBe(true)
    expect(latest.streamingMessageId).toBeTruthy()

    await act(async () => {
      emit({ type: 'Thinking', content: '思考', sessionId: 's1' })
      emit({ type: 'Content', content: '你好', sessionId: 's1' })
      emit({ type: 'Content', content: '世界', sessionId: 's1' })
      await nextFrame() // frame-throttled content flush
    })
    expect(latest.streamingContent).toBe('你好世界')
    expect(latest.streamingThinking).toBe('思考')

    await act(async () => {
      emit({ type: 'ToolCallStart', tool: 'shell', arguments: { command: 'ls' }, sessionId: 's1' })
      emit({ type: 'ToolCallEnd', tool: 'shell', result: 'ok', sessionId: 's1' })
      emit({ type: 'end', sessionId: 's1' })
    })
    // onEnd fired exactly once with the assembled turn
    expect(onEnd).toHaveBeenCalledTimes(1)
    const result = onEnd.mock.calls[0][0] as StreamEndResult
    expect(result.content).toBe('你好世界')
    expect(result.thinking).toBe('思考')
    expect(result.toolCalls).toHaveLength(1)
    expect(result.toolCalls[0]).toMatchObject({ name: 'shell', result: 'ok' })
    // stream state fully reset
    expect(latest.isStreaming).toBe(false)
    expect(latest.streamingContent).toBe('')
    expect(latest.streamingToolCalls).toHaveLength(0)
    expect(latest.streamingMessageId).toBeNull()
  })

  it('multi-round: intermediate rounds go to roundContents, final round becomes content', async () => {
    const onEnd = vi.fn()
    render(<Harness onEnd={onEnd} />)

    act(() => latest.beginTurn())
    await act(async () => {
      emit({ type: 'Content', content: 'round-1-body', sessionId: 's1' })
      emit({ type: 'IntermediateEnd', sessionId: 's1' })
      emit({ type: 'Content', content: 'final-body', sessionId: 's1' })
      emit({ type: 'end', sessionId: 's1' })
    })

    const result = onEnd.mock.calls[0][0] as StreamEndResult
    expect(result.content).toBe('final-body')
    expect(result.roundContents).toEqual({ 1: 'round-1-body' })
    // thinking carries across rounds
    expect(result.thinking).toBeUndefined()
  })

  it('transient intermediate_end discards bare-promise prose without polluting roundContents', async () => {
    const onEnd = vi.fn()
    render(<Harness onEnd={onEnd} />)

    act(() => latest.beginTurn())
    await act(async () => {
      emit({ type: 'Content', content: 'Let me check that right away.', sessionId: 's1' })
      emit({ type: 'intermediate_end', transient: true, sessionId: 's1' })
      emit({ type: 'ToolCallStart', tool: 'shell', arguments: { command: 'neomind device list' }, sessionId: 's1' })
      emit({ type: 'ToolCallEnd', tool: 'shell', result: 'ok', success: true, sessionId: 's1' })
      emit({ type: 'Content', content: 'Found 2 devices.', sessionId: 's1' })
      emit({ type: 'end', sessionId: 's1' })
    })

    const result = onEnd.mock.calls[0][0] as StreamEndResult
    expect(result.content).toBe('Found 2 devices.')
    expect(result.roundContents).toBeUndefined()
  })

  it('session filter: events from another session are dropped; control-plane events pass', async () => {
    const onEnd = vi.fn()
    const onRawEvent = vi.fn()
    render(<Harness sessionId="mine" onEnd={onEnd} onRawEvent={onRawEvent} />)

    act(() => latest.beginTurn())
    await act(async () => {
      // Another surface's turn (e.g. the side panel on another session)
      emit({ type: 'Content', content: 'panel-noise', sessionId: 'theirs' })
      emit({ type: 'end', sessionId: 'theirs' })
      await nextFrame()
    })
    expect(latest.streamingContent).toBe('') // dropped
    expect(onEnd).not.toHaveBeenCalled() // their end never lands here

    // Control-plane event with a foreign sessionId is EXEMPT (it names the
    // session to switch TO — dropping it would break cross-tab switching)
    await act(async () => {
      emit({ type: 'session_switched', sessionId: 'next-session' } as unknown as ServerMessage)
    })
    expect(onRawEvent).toHaveBeenCalledTimes(1)

    // Own session still streams normally
    await act(async () => {
      emit({ type: 'Content', content: 'mine-body', sessionId: 'mine' })
      emit({ type: 'end', sessionId: 'mine' })
    })
    expect(onEnd).toHaveBeenCalledTimes(1)
    expect((onEnd.mock.calls[0][0] as StreamEndResult).content).toBe('mine-body')
  })

  it('cancelled resets all stream state without an end event', async () => {
    const onEnd = vi.fn()
    render(<Harness onEnd={onEnd} />)

    act(() => latest.beginTurn())
    await act(async () => {
      emit({ type: 'Content', content: 'partial', sessionId: 's1' })
      emit({ type: 'cancelled', sessionId: 's1' })
    })
    expect(latest.isStreaming).toBe(false)
    expect(onEnd).not.toHaveBeenCalled()
  })

  it('end reports token usage when the backend provides it', async () => {
    const onTokenUsage = vi.fn()
    render(<Harness onEnd={vi.fn()} onTokenUsage={onTokenUsage} />)

    act(() => latest.beginTurn())
    await act(async () => {
      emit({
        type: 'end',
        sessionId: 's1',
        tokenUsage: { promptTokens: 120, systemPromptTokens: 30, toolTokens: 10 },
      } as ServerMessage)
    })
    expect(onTokenUsage).toHaveBeenCalledWith(
      { promptTokens: 120, systemPromptTokens: 30, toolTokens: 10 },
      's1',
    )
  })

  it('end passes goalStatus and endReason through without rewriting content', async () => {
    const onEnd = vi.fn()
    render(<Harness onEnd={onEnd} sessionId="s1" />)
    act(() => latest.beginTurn())
    await act(async () => {
      emit({ type: 'Content', content: '模型说已成功', sessionId: 's1' })
      emit({
        type: 'end',
        sessionId: 's1',
        endReason: 'normal',
        goalStatus: {
          status: 'incomplete',
          reason: 'need command_dispatched',
        },
      } as ServerMessage)
    })
    expect(onEnd).toHaveBeenCalledTimes(1)
    const result = onEnd.mock.calls[0][0] as StreamEndResult
    expect(result.content).toBe('模型说已成功')
    expect(result.goalStatus).toEqual({
      status: 'incomplete',
      reason: 'need command_dispatched',
    })
    expect(result.endReason).toBe('normal')
  })

  it('end not_applicable is received as-is (not treated as verified success)', async () => {
    const onEnd = vi.fn()
    render(<Harness onEnd={onEnd} sessionId="s1" />)
    act(() => latest.beginTurn())
    await act(async () => {
      emit({ type: 'Content', content: 'ok', sessionId: 's1' })
      emit({
        type: 'end',
        sessionId: 's1',
        endReason: 'interrupted',
        goalStatus: { status: 'not_applicable' },
      } as ServerMessage)
    })
    const result = onEnd.mock.calls[0][0] as StreamEndResult
    expect(result.goalStatus).toEqual({ status: 'not_applicable' })
    expect(result.endReason).toBe('interrupted')
  })

  it('end with u32::MAX does not replace a previously valid meter', async () => {
    const onTokenUsage = vi.fn()
    render(<Harness onEnd={vi.fn()} onTokenUsage={onTokenUsage} />)

    act(() => latest.beginTurn())
    await act(async () => {
      emit({
        type: 'end',
        sessionId: 's1',
        tokenUsage: {
          promptTokens: 4200,
          systemPromptTokens: 1000,
          toolTokens: 200,
          maxContextTokens: 32768,
        },
      } as ServerMessage)
    })
    expect(onTokenUsage).toHaveBeenCalledTimes(1)
    expect(onTokenUsage.mock.calls[0][0].promptTokens).toBe(4200)

    act(() => latest.beginTurn())
    await act(async () => {
      emit({
        type: 'end',
        sessionId: 's1',
        tokenUsage: {
          promptTokens: 0xffffffff,
          maxContextTokens: 32768,
        },
      } as ServerMessage)
    })
    // Invalid End must not call onTokenUsage — prior valid meter stands.
    expect(onTokenUsage).toHaveBeenCalledTimes(1)
  })

  // ── mid-turn interruption (session switch / detach-restore) ──

  it('a mid-turn hardReset marks the end result interrupted (view takes server history)', async () => {
    const onEnd = vi.fn()
    render(<Harness onEnd={onEnd} sessionId="s1" />)

    act(() => latest.beginTurn())
    await act(async () => {
      emit({ type: 'Content', content: '前半段', sessionId: 's1' })
      await nextFrame()
    })

    // User switches away mid-stream: the session-switch effect hard-resets.
    act(() => latest.hardReset())

    await act(async () => {
      emit({ type: 'Content', content: '后半段', sessionId: 's1' })
      await nextFrame()
      emit({ type: 'end', sessionId: 's1' })
    })

    expect(onEnd).toHaveBeenCalledTimes(1)
    const result = onEnd.mock.calls[0][0] as StreamEndResult
    // The local assembly holds only the post-switch tail...
    expect(result.content).toBe('后半段')
    // ...so it is flagged: the view must finalize from server history.
    expect(result.interrupted).toBe(true)
  })

  it('a normal uninterrupted turn does NOT set interrupted', async () => {
    const onEnd = vi.fn()
    render(<Harness onEnd={onEnd} sessionId="s1" />)
    act(() => latest.beginTurn())
    await act(async () => {
      emit({ type: 'Content', content: '完整', sessionId: 's1' })
      emit({ type: 'end', sessionId: 's1' })
    })
    const result = onEnd.mock.calls[0][0] as StreamEndResult
    expect(result.interrupted).toBeUndefined()
  })

  it('an interrupted turn with an EMPTY accumulator still fires onEnd (reload signal)', async () => {
    const onEnd = vi.fn()
    render(<Harness onEnd={onEnd} sessionId="s1" />)
    act(() => latest.beginTurn())
    await act(async () => {
      emit({ type: 'Content', content: '全部内容在切走前', sessionId: 's1' })
      await nextFrame()
    })
    act(() => latest.hardReset())
    await act(async () => {
      emit({ type: 'end', sessionId: 's1' })
    })
    // Empty content + interrupted → onEnd MUST still fire so the view
    // reloads the server's persisted message.
    expect(onEnd).toHaveBeenCalledTimes(1)
    expect(onEnd.mock.calls[0][0].interrupted).toBe(true)
  })

  it('no-body End with only goalStatus/endReason still fires onEnd (list reload)', async () => {
    const onEnd = vi.fn()
    render(<Harness onEnd={onEnd} sessionId="s1" />)
    act(() => latest.beginTurn())
    await act(async () => {
      emit({
        type: 'end',
        sessionId: 's1',
        endReason: 'normal',
        goalStatus: { status: 'not_applicable' },
      } as ServerMessage)
    })
    expect(onEnd).toHaveBeenCalledTimes(1)
    const result = onEnd.mock.calls[0][0] as StreamEndResult
    expect(result.content).toBe('')
    expect(result.toolCalls).toEqual([])
    expect(result.thinking).toBeUndefined()
    expect(result.interrupted).toBeUndefined()
    expect(result.goalStatus).toEqual({ status: 'not_applicable' })
    expect(result.endReason).toBe('normal')
  })

  it('restore() marks the reattached turn interrupted', async () => {
    const onEnd = vi.fn()
    render(<Harness onEnd={onEnd} sessionId="s1" />)
    act(() => latest.restore('服务端快照前缀', '思考前缀'))
    expect(latest.isStreaming).toBe(true)
    await act(async () => {
      emit({ type: 'Content', content: '+增量', sessionId: 's1' })
      await nextFrame()
      emit({ type: 'end', sessionId: 's1' })
    })
    const result = onEnd.mock.calls[0][0] as StreamEndResult
    expect(result.content).toBe('服务端快照前缀+增量')
    expect(result.interrupted).toBe(true)
  })

  it('restore with extras brings back the tool process and round narration', async () => {
    render(<Harness sessionId="s1" />)
    act(() => latest.restore('正文', '', {
      toolCalls: [{ name: 'shell', arguments: { command: 'ls' }, result: 'ok', round: 1 }],
      roundContents: { 1: '第一轮旁白' },
    }))
    expect(latest.streamingToolCalls).toHaveLength(1)
    expect(latest.streamingToolCalls[0]).toMatchObject({ name: 'shell', result: 'ok' })
    expect(latest.roundContents[1]).toBe('第一轮旁白')
  })

  it('restoreIfBehind adopts on tool-count growth alone (slow tools grow no text)', async () => {
    render(<Harness sessionId="s1" />)
    act(() => latest.restore('正文', ''))
    // Same text, but the snapshot now has a tool call — the detached page's
    // only aliveness signal during a long tool execution.
    act(() => latest.restoreIfBehind('正文', '', {
      toolCalls: [{ name: 'shell', arguments: {}, result: 'ok', round: 1 }],
    }))
    expect(latest.streamingToolCalls).toHaveLength(1)
  })

  it('restoreIfBehind adopts the server snapshot only when it is ahead of local', async () => {
    render(<Harness sessionId="s1" />)
    act(() => latest.restore('短快照', ''))
    // Server ahead → adopt
    act(() => latest.restoreIfBehind('长一些的服务端快照', ''))
    expect(latest.streamingContent).toBe('长一些的服务端快照')
    // Local ahead (live events fresher than the ≤2s-lagged snapshot) → keep local
    act(() => latest.restoreIfBehind('长一些的服务端快', ''))
    expect(latest.streamingContent).toBe('长一些的服务端快照')
  })

  it('clears pendingAuthorizeConfirms on session switch (idle)', async () => {
    const { rerender } = render(<Harness sessionId="s1" />)
    act(() => {
      emit({
        type: 'AuthorizeConfirmRequest',
        sessionId: 's1',
        requestId: 'req-1',
        priorOperationId: 'op-1',
        writeFingerprint: 'shell|cmd with spaces',
        toolName: 'shell',
        target: null,
        validUntilMs: Date.now() + 60_000,
      } as ServerMessage)
    })
    expect(latest.pendingAuthorizeConfirms).toHaveLength(1)

    rerender(<Harness sessionId="s2" />)
    expect(latest.pendingAuthorizeConfirms).toHaveLength(0)
  })

  // ── P1: truncation tip must not mix attempts ──

  it('tip uses same-attempt omit ratio (50%) while ring keeps last request (70%)', async () => {
    const onEnd = vi.fn()
    const onTokenUsage = vi.fn()
    render(<Harness sessionId="s1" onEnd={onEnd} onTokenUsage={onTokenUsage} />)
    act(() => latest.beginTurn())
    await act(async () => {
      emit({ type: 'Content', content: 'ok', sessionId: 's1' })
      emit({
        type: 'end',
        sessionId: 's1',
        historyTruncated: true,
        truncation: {
          outerDropped: 0,
          innerDropped: 7,
          droppedMessages: 7,
          estimatedBefore: 12000,
          // Sticky omit from request2 @ 50%; request3 endUsage is 70%.
          measuredPromptTokens: 16384,
          usageRatio: 0.5,
        },
        tokenUsage: {
          promptTokens: 22938,
          maxContextTokens: 32768,
          usageRatio: 0.7,
        },
      } as ServerMessage)
    })
    expect(onEnd).toHaveBeenCalledTimes(1)
    const result = onEnd.mock.calls[0][0] as StreamEndResult
    expect(result.truncation?.droppedMessages).toBe(7)
    expect(result.usageRatio).toBe(0.5)
    expect(onTokenUsage).toHaveBeenCalledWith(
      expect.objectContaining({ promptTokens: 22938, maxContextTokens: 32768 }),
      's1',
    )
    // Ring ratio from last request — not the tip's 50%.
    expect(onTokenUsage.mock.calls[0][0].promptTokens / 32768).toBeCloseTo(0.7, 1)
  })

  it('tip is count-only when omit snapshot lacks measured tokens', async () => {
    const onEnd = vi.fn()
    render(<Harness sessionId="s1" onEnd={onEnd} />)
    act(() => latest.beginTurn())
    await act(async () => {
      emit({ type: 'Content', content: 'ok', sessionId: 's1' })
      emit({
        type: 'end',
        sessionId: 's1',
        historyTruncated: true,
        truncation: {
          outerDropped: 0,
          innerDropped: 7,
          droppedMessages: 7,
          estimatedBefore: 12000,
          measuredPromptTokens: null,
        },
        tokenUsage: {
          promptTokens: 22938,
          maxContextTokens: 32768,
          usageRatio: 0.7,
        },
      } as ServerMessage)
    })
    expect(onEnd).toHaveBeenCalledTimes(1)
    const result = onEnd.mock.calls[0][0] as StreamEndResult
    expect(result.truncation?.droppedMessages).toBe(7)
    expect(result.usageRatio).toBeUndefined()
  })

  it('tipUsageRatioFromTruncation derives from measured when usageRatio omitted', () => {
    expect(
      tipUsageRatioFromTruncation(
        { measuredPromptTokens: 16384 },
        { maxContextTokens: 32768 },
      ),
    ).toBe(0.5)
    expect(
      tipUsageRatioFromTruncation(
        { measuredPromptTokens: null },
        { maxContextTokens: 32768 },
      ),
    ).toBeUndefined()
  })

  it('defers pendingBulkDeleteConfirm while streaming and surfaces it on end', async () => {
    const onEnd = vi.fn()
    render(<Harness sessionId="s1" onEnd={onEnd} />)
    act(() => latest.beginTurn())
    await act(async () => {
      emit({
        type: 'BulkDeleteConfirmRequest',
        actionId: 'act-1',
        domain: 'device',
        targets: ['d1', 'd2'],
        message: 'Confirm deleting 2 devices',
        sessionId: 's1',
      })
    })
    // Hidden while the assistant is still streaming Turn 1 (no disabled button shown).
    expect(latest.isStreaming).toBe(true)
    expect(latest.pendingBulkDeleteConfirm).toBeNull()

    await act(async () => {
      emit({ type: 'Content', content: 'Please confirm deleting d1, d2.', sessionId: 's1' })
      emit({ type: 'end', sessionId: 's1' })
    })
    expect(latest.isStreaming).toBe(false)
    expect(latest.pendingBulkDeleteConfirm).toEqual({
      actionId: 'act-1',
      domain: 'device',
      targets: ['d1', 'd2'],
      message: 'Confirm deleting 2 devices',
    })

    // Dismissing clears it immediately.
    act(() => latest.dismissBulkDeleteConfirm())
    expect(latest.pendingBulkDeleteConfirm).toBeNull()
  })

  it('clears deferred pendingBulkDeleteConfirm when turn is cancelled mid-stream', async () => {
    const onCancelled = vi.fn()
    render(<Harness sessionId="s1" onCancelled={onCancelled} />)
    act(() => latest.beginTurn())
    await act(async () => {
      emit({
        type: 'BulkDeleteConfirmRequest',
        actionId: 'act-cancel-1',
        domain: 'rule',
        targets: ['r1', 'r2'],
        message: 'Confirm deleting 2 rules',
        sessionId: 's1',
      })
      emit({ type: 'cancelled', sessionId: 's1' })
    })
    expect(latest.isStreaming).toBe(false)
    expect(onCancelled).toHaveBeenCalledTimes(1)
    expect(latest.pendingBulkDeleteConfirm).toBeNull()
  })

  it('restore preserves prior thinking across TransientIntermediateEnd and drops transient thinking', async () => {
    const onEnd = vi.fn()
    render(<Harness sessionId="s1" onEnd={onEnd} />)

    act(() => {
      latest.restore('round2 partial', 'prior-round-thinking', {
        currentRound: 2,
        roundContents: { 1: 'round1 prose' },
      })
    })
    expect(latest.streamingThinking).toBe('prior-round-thinking')

    await act(async () => {
      emit({ type: 'Thinking', content: ' + bare-promise-thinking', sessionId: 's1' })
      emit({ type: 'Content', content: ' + bare-promise-prose', sessionId: 's1' })
      await nextFrame()
    })
    expect(latest.streamingThinking).toBe('prior-round-thinking + bare-promise-thinking')

    await act(async () => {
      emit({ type: 'IntermediateEnd', transient: true, sessionId: 's1' } as ServerMessage)
      await nextFrame()
    })
    expect(latest.streamingThinking).toBe('prior-round-thinking')
    expect(latest.streamingContent).toBe('')

    // When restored round already executed a tool call, TransientIntermediateEnd keeps all thinking.
    act(() => {
      latest.restore('post-tool', 'prior+tool-thinking', {
        currentRound: 2,
        toolCalls: [{ id: 'tc1', name: 'shell', arguments: {}, result: 'ok', round: 2 }],
      })
    })
    await act(async () => {
      emit({ type: 'Thinking', content: '+more', sessionId: 's1' })
      emit({ type: 'IntermediateEnd', transient: true, sessionId: 's1' } as ServerMessage)
      await nextFrame()
    })
    expect(latest.streamingThinking).toBe('prior+tool-thinking+more')
  })

  it('restoreIfBehind adopts round advances and detached loop-trimmed snapshots without clobbering live deltas', async () => {
    render(<Harness sessionId="s1" onEnd={vi.fn()} />)

    act(() => {
      latest.restore('long repetitive prose tail...', 't0', {
        currentRound: 1,
        roundContents: {},
      })
    })
    // Advance via currentRound/roundContents even if content got shorter (loop trim).
    act(() => {
      latest.restoreIfBehind('trimmed prose', 't0', {
        currentRound: 2,
        roundContents: { 1: 'round1' },
      })
    })
    expect(latest.streamingContent).toBe('trimmed prose')
    expect(latest.currentRound).toBe(2)
    expect(latest.roundContents).toEqual({ 1: 'round1' })

    // Detached poll (no live deltas yet) can still adopt another detached trim shrinkage.
    act(() => {
      latest.restoreIfBehind('shorter', 't0', {
        currentRound: 2,
        roundContents: { 1: 'round1' },
      })
    })
    expect(latest.streamingContent).toBe('shorter')

    // Once a live WS delta arrives after restore, a shorter snapshot must NOT revert live progress.
    await act(async () => {
      emit({ type: 'Content', content: ' + live delta tail', sessionId: 's1' })
      await nextFrame()
    })
    expect(latest.streamingContent).toBe('shorter + live delta tail')
    act(() => {
      latest.restoreIfBehind('stale shorter', 't0', {
        currentRound: 2,
        roundContents: { 1: 'round1' },
      })
    })
    expect(latest.streamingContent).toBe('shorter + live delta tail')
  })

  it('restoreIfBehind ignores lagged earlier-round snapshots after a live IntermediateEnd', async () => {
    render(<Harness sessionId="s1" onEnd={vi.fn()} />)

    await act(async () => {
      emit({ type: 'Content', content: 'round1 prose', sessionId: 's1' })
      emit({ type: 'IntermediateEnd', sessionId: 's1' })
      await nextFrame()
    })
    expect(latest.currentRound).toBe(2)
    expect(latest.roundContents).toEqual({ 1: 'round1 prose' })
    expect(latest.streamingContent).toBe('')

    // Lagged server snapshot still on round 1 must not rewind round 2 or wipe roundContents.
    act(() => {
      latest.restoreIfBehind('round1 prose', 't1', {
        currentRound: 1,
        roundContents: {},
      })
    })
    expect(latest.currentRound).toBe(2)
    expect(latest.roundContents).toEqual({ 1: 'round1 prose' })
    expect(latest.streamingContent).toBe('')
  })

  it('restore clears roundThinking so subsequent IntermediateEnd does not duplicate completed rounds', async () => {
    render(<Harness sessionId="s1" onEnd={vi.fn()} />)

    await act(async () => {
      emit({ type: 'Thinking', content: 'T1', sessionId: 's1' })
      emit({ type: 'Content', content: 'R1', sessionId: 's1' })
      emit({ type: 'IntermediateEnd', sessionId: 's1' })
      await nextFrame()
    })
    expect(latest.streamingRoundThinking).toEqual({ 1: 'T1' })

    // Re-attach on round 2 with cumulative server snapshot thinking.
    act(() => {
      latest.restore('R2', 'T1', {
        currentRound: 2,
        roundContents: { 1: 'R1' },
      })
    })
    expect(latest.streamingRoundThinking).toEqual({})
    expect(latest.streamingThinking).toBe('T1')

    await act(async () => {
      emit({ type: 'Thinking', content: '+T2', sessionId: 's1' })
      emit({ type: 'IntermediateEnd', sessionId: 's1' })
      await nextFrame()
    })
    expect(latest.streamingRoundThinking[1]).toBeUndefined()
    expect(latest.streamingRoundThinking[2]).toBe('T1+T2')
    expect(Object.values(latest.streamingRoundThinking).join('')).toBe('T1+T2')
  })

  it('pairs ToolCallEnd by round before falling back so unclosed prior-round calls are not clobbered', async () => {
    const onEnd = vi.fn()
    render(<Harness onEnd={onEnd} />)

    act(() => latest.beginTurn())
    await act(async () => {
      emit({ type: 'ToolCallStart', tool: 'shell', arguments: { command: 'first' }, round: 1, sessionId: 's1' })
      emit({ type: 'IntermediateEnd', sessionId: 's1' })
      emit({ type: 'ToolCallStart', tool: 'shell', arguments: { command: 'second' }, round: 2, sessionId: 's1' })
      emit({ type: 'ToolCallEnd', tool: 'shell', result: 'round2-ok', success: true, round: 2, sessionId: 's1' })
      emit({ type: 'end', sessionId: 's1' })
    })

    const result = onEnd.mock.calls[0][0] as StreamEndResult
    expect(result.toolCalls).toHaveLength(2)
    expect(result.toolCalls[0].result).toBeNull()
    expect(result.toolCalls[1]).toMatchObject({ result: 'round2-ok', success: true, round: 2 })
  })

  it('accumulates ToolOutputDelta by callId, clears liveOutput on ToolCallEnd, and uses authoritative durationMs', async () => {
    const onEnd = vi.fn()
    render(<Harness onEnd={onEnd} />)

    act(() => latest.beginTurn())
    await act(async () => {
      emit({
        type: 'ToolCallStart',
        tool: 'shell',
        arguments: { command: 'python3 tmp/scan.py' },
        round: 1,
        callId: 'tc-1-0',
        startedAtMs: 1000,
        sessionId: 's1',
      })
      emit({
        type: 'ToolOutputDelta',
        callId: 'tc-1-0',
        tool: 'shell',
        stream: 'stdout',
        chunk: 'line 1\n',
        round: 1,
        sessionId: 's1',
      })
      emit({
        type: 'ToolOutputDelta',
        callId: 'tc-1-0',
        tool: 'shell',
        stream: 'stderr',
        chunk: 'warn 1\n',
        round: 1,
        sessionId: 's1',
      })
      await nextFrame()
    })

    expect(latest.streamingToolCalls).toHaveLength(1)
    expect(latest.streamingToolCalls[0].liveOutput).toEqual({
      stdout: 'line 1\n',
      stderr: 'warn 1\n',
    })

    await act(async () => {
      emit({
        type: 'ToolCallEnd',
        tool: 'shell',
        result: '{"exit_code":0,"stdout":"line 1\\n"}',
        success: true,
        round: 1,
        callId: 'tc-1-0',
        durationMs: 1234,
        sessionId: 's1',
      })
      emit({ type: 'end', sessionId: 's1' })
    })

    const result = onEnd.mock.calls[0][0] as StreamEndResult
    expect(result.toolCalls[0]).toMatchObject({
      id: 'tc-1-0',
      durationMs: 1234,
      success: true,
    })
    expect(result.toolCalls[0].liveOutput).toBeUndefined()
  })

  it('tracks running-only background tasks, vanishes on finish, and handles auto_continue_start', () => {
    mockStopTask.mockClear()
    const onEnd = vi.fn()
    const { rerender } = render(<Harness sessionId="s1" onEnd={onEnd} />)

    act(() => {
      emit({
        type: 'bg_tasks_snapshot',
        sessionId: 's1',
        tasks: [
          {
            id: 't1',
            sessionId: 's1',
            command: 'python3 tmp/scan.py',
            status: 'running',
            startedAtMs: 1000,
            elapsedMs: 20000,
          },
          {
            id: 't0',
            sessionId: 's1',
            command: 'echo old',
            status: 'completed',
            startedAtMs: 500,
            elapsedMs: 1000,
          },
        ],
      })
    })

    expect(latest.activeBackgroundTasks).toHaveLength(1)
    expect(latest.activeBackgroundTasks[0].id).toBe('t1')

    act(() => {
      latest.stopBackgroundTask('t1')
    })
    expect(mockStopTask).toHaveBeenCalledWith('t1', 's1')

    // Terminal update immediately removes task from bar
    act(() => {
      emit({
        type: 'bg_task_update',
        sessionId: 's1',
        task: {
          id: 't1',
          sessionId: 's1',
          command: 'python3 tmp/scan.py',
          status: 'completed',
          startedAtMs: 1000,
          elapsedMs: 26200,
          exitCode: 0,
        },
      })
    })
    expect(latest.activeBackgroundTasks).toHaveLength(0)

    // auto_continue_start wakes UI stream cleanly without fake user turn
    act(() => {
      emit({ type: 'auto_continue_start', sessionId: 's1', taskIds: ['t1'] })
    })
    expect(latest.isStreaming).toBe(true)

    // Session switch clears active tasks
    act(() => {
      emit({
        type: 'bg_task_update',
        sessionId: 's1',
        task: {
          id: 't2',
          sessionId: 's1',
          command: 'sleep 5',
          status: 'running',
          startedAtMs: 2000,
          elapsedMs: 500,
        },
      })
    })
    expect(latest.activeBackgroundTasks).toHaveLength(1)
    rerender(<Harness sessionId="s2" onEnd={onEnd} />)
    expect(latest.activeBackgroundTasks).toHaveLength(0)

    // Side-panel / second session syncBackgroundTasks + sessionId routing
    act(() => {
      latest.syncBackgroundTasks([
        {
          id: 't3',
          sessionId: 's2',
          command: 'python3 tmp/probe.py',
          status: 'running',
          startedAtMs: 3000,
          elapsedMs: 5000,
        },
      ])
    })
    expect(latest.activeBackgroundTasks).toHaveLength(1)
    expect(latest.activeBackgroundTasks[0].id).toBe('t3')

    // Events for s1 must be ignored while subscribed to s2
    act(() => {
      emit({
        type: 'bg_task_update',
        sessionId: 's1',
        task: {
          id: 't3',
          sessionId: 's1',
          command: 'other',
          status: 'completed',
          startedAtMs: 3000,
          elapsedMs: 5000,
        },
      })
    })
    expect(latest.activeBackgroundTasks).toHaveLength(1)

    // Sentinel sessionId (__welcome_detached__ and \u0000__panel_unbound__) must not be passed to ws.stopTask
    mockStopTask.mockReturnValue(true)
    mockStopTask.mockClear()
    rerender(<Harness sessionId="__welcome_detached__" onEnd={onEnd} />)
    act(() => {
      latest.stopBackgroundTask('t9')
    })
    expect(mockStopTask).toHaveBeenCalledWith('t9', undefined)

    mockStopTask.mockClear()
    rerender(<Harness sessionId={'\u0000__panel_unbound__'} onEnd={onEnd} />)
    act(() => {
      latest.stopBackgroundTask('t10')
    })
    expect(mockStopTask).toHaveBeenCalledWith('t10', undefined)
  })

  it('preserves streaming state across sentinel-to-real session bind during first send', async () => {
    const onEnd = vi.fn()
    const { rerender } = render(<Harness sessionId={'\u0000__panel_unbound__'} onEnd={onEnd} />)

    act(() => {
      latest.beginTurn('msg-1', 'new-sess-1')
    })
    expect(latest.isStreaming).toBe(true)

    // Prop catches up asynchronously to real sessionId after React commit.
    rerender(<Harness sessionId="new-sess-1" onEnd={onEnd} />)
    expect(latest.isStreaming).toBe(true)

    await act(async () => {
      emit({ type: 'Content', sessionId: 'new-sess-1', content: 'Hello world' })
      await nextFrame()
    })
    expect(latest.streamingContent).toBe('Hello world')

    act(() => {
      emit({ type: 'end', sessionId: 'new-sess-1' })
    })
    expect(onEnd).toHaveBeenCalledTimes(1)
    expect(Boolean(onEnd.mock.calls[0][0].interrupted)).toBe(false)
    expect(onEnd.mock.calls[0][0].content).toBe('Hello world')
  })

  it('tracks bgAutoWakeSuppressed across cancelled, syncBackgroundTasks, and auto_continue_start', () => {
    render(<Harness sessionId="s1" onEnd={vi.fn()} />)
    expect(latest.bgAutoWakeSuppressed).toBe(false)

    act(() => {
      latest.syncBackgroundTasks(
        [{ id: 't1', sessionId: 's1', command: 'sleep 10', status: 'running', startedAtMs: 1, elapsedMs: 100 }],
        false,
      )
      emit({ type: 'cancelled', sessionId: 's1', autoWakeSuppressed: true })
    })
    expect(latest.bgAutoWakeSuppressed).toBe(true)

    act(() => {
      emit({ type: 'auto_continue_start', sessionId: 's1', taskIds: ['t1'] })
    })
    expect(latest.bgAutoWakeSuppressed).toBe(false)
  })

  it('invokes onStreamResync when stream_resync arrives', () => {
    const onEnd = vi.fn()
    const onStreamResync = vi.fn()
    render(<Harness sessionId="s1" onEnd={onEnd} onStreamResync={onStreamResync} />)
    act(() => {
      emit({ type: 'stream_resync', skipped: 12 })
    })
    expect(onStreamResync).toHaveBeenCalledTimes(1)
  })

  it('tracks isAutoContinuing across auto_continue_start, end, and restore', () => {
    render(<Harness sessionId="s1" onEnd={vi.fn()} />)
    expect(latest.isAutoContinuing).toBe(false)

    act(() => {
      emit({ type: 'auto_continue_start', sessionId: 's1', taskIds: ['t1'] })
    })
    expect(latest.isStreaming).toBe(true)
    expect(latest.isAutoContinuing).toBe(true)

    act(() => {
      emit({ type: 'Content', sessionId: 's1', content: 'done' })
      emit({ type: 'end', sessionId: 's1' })
    })
    expect(latest.isStreaming).toBe(false)
    expect(latest.isAutoContinuing).toBe(false)

    act(() => {
      latest.restore('partial', '', { isAutoContinue: true })
    })
    expect(latest.isStreaming).toBe(true)
    expect(latest.isAutoContinuing).toBe(true)

    act(() => {
      latest.hardReset()
    })
    expect(latest.isAutoContinuing).toBe(false)
  })

  it('syncs currentRound up to ToolCallStart.round after transient retries so subsequent thinking never inverts', async () => {
    render(<Harness sessionId="s1" onEnd={vi.fn()} />)
    act(() => latest.beginTurn())

    // Simulate transient foreshadow retries where server tool_iteration_count climbed ahead
    await act(async () => {
      emit({ type: 'Content', sessionId: 's1', content: '我先查一下。' })
      emit({ type: 'intermediate_end', sessionId: 's1', transient: true })
    })
    expect(latest.currentRound).toBe(1)

    // Tool arrives labeled round=7: hook must advance currentRound to 7, then rotate to 8
    await act(async () => {
      emit({ type: 'Content', sessionId: 's1', content: '运行脚本校验。' })
      emit({
        type: 'ToolCallStart',
        sessionId: 's1',
        tool: 'shell',
        arguments: { command: 'python3 check.py' },
        callId: 'call_r7',
        round: 7,
      })
      emit({
        type: 'ToolCallEnd',
        sessionId: 's1',
        tool: 'shell',
        result: '{"exit_code":0}',
        success: true,
        callId: 'call_r7',
        round: 7,
      })
      emit({ type: 'intermediate_end', sessionId: 's1' })
    })

    expect(latest.roundContents[7]).toBe('运行脚本校验。')
    expect(latest.currentRound).toBe(8)
  })

  it('refreshes watchdog idle clock when restore/restoreIfBehind receives detached progress', () => {
    vi.useFakeTimers()
    try {
      const onStalled = vi.fn()
      render(<Harness sessionId="s1" onStalled={onStalled} />)

      act(() => {
        latest.restore('step 1', '', { currentRound: 1 })
      })

      // Progress every 4 minutes across 12 minutes (> 10-minute STREAM_IDLE_MS):
      // restoreIfBehind -> restore refreshes lastEventAtRef so idle watchdog stays quiet.
      for (const len of [20, 40, 60]) {
        act(() => {
          vi.advanceTimersByTime(4 * 60_000)
          latest.restoreIfBehind('x'.repeat(len), '', { currentRound: 1 })
        })
      }

      expect(onStalled).not.toHaveBeenCalled()
      expect(latest.isStreaming).toBe(true)
    } finally {
      cleanup()
      vi.useRealTimers()
    }
  })

  it('tracks and clears deferredBackgroundTaskIds on auto_continue_deferred', () => {
    render(<Harness sessionId="s1" onEnd={vi.fn()} />)
    expect(latest.deferredBackgroundTaskIds).toEqual([])

    act(() => {
      emit({ type: 'auto_continue_deferred', sessionId: 's1', taskIds: ['t4'] })
    })
    expect(latest.deferredBackgroundTaskIds).toEqual(['t4'])
    expect(latest.isStreaming).toBe(false)

    act(() => {
      latest.clearDeferredBackgroundTasks()
    })
    expect(latest.deferredBackgroundTaskIds).toEqual([])
  })

  it('deduplicates reconnected live ToolCallStart matching restored callId and finishes interrupted turn', async () => {
    const onEnd = vi.fn()
    render(<Harness sessionId="s1" onEnd={onEnd} />)

    // Client refreshed and restored an in-flight tool call snapshot from /pending
    act(() => {
      latest.restore('正在执行工具', '', {
        currentRound: 2,
        toolCalls: [
          {
            id: 'tc-2-0',
            name: 'shell',
            arguments: { command: 'python3 timer.py' },
            result: null,
            round: 2,
          },
        ],
      })
    })
    expect(latest.streamingToolCalls).toHaveLength(1)

    // Reconnected WS forwards live ToolCallStart with same callId (race with /pending) + End/Content/end
    await act(async () => {
      emit({
        type: 'ToolCallStart',
        sessionId: 's1',
        tool: 'shell',
        arguments: { command: 'python3 timer.py' },
        callId: 'tc-2-0',
        round: 2,
      })
      emit({
        type: 'ToolCallEnd',
        sessionId: 's1',
        tool: 'shell',
        result: '{"status":"running","task_id":"t1"}',
        success: true,
        callId: 'tc-2-0',
        round: 2,
      })
      emit({ type: 'Content', sessionId: 's1', content: '已进入后台运行。' })
      await nextFrame()
      emit({ type: 'end', sessionId: 's1' })
    })

    expect(onEnd).toHaveBeenCalledTimes(1)
    const result = onEnd.mock.calls[0][0] as StreamEndResult
    expect(result.toolCalls).toHaveLength(1)
    expect(result.toolCalls[0].id).toBe('tc-2-0')
    expect(result.toolCalls[0].result).toContain('t1')
    expect(result.content).toContain('已进入后台运行')
    expect(result.interrupted).toBe(true)
  })

  it('resets stale non-auto turn when auto_continue_start arrives while streaming so fresh tc-1-0 is accepted', async () => {
    render(<Harness sessionId="s1" onEnd={vi.fn()} />)
    act(() => {
      latest.beginTurn('stale-turn')
    })

    await act(async () => {
      emit({
        type: 'ToolCallStart',
        sessionId: 's1',
        tool: 'shell',
        arguments: { command: 'python3 old.py' },
        callId: 'tc-1-0',
        round: 1,
      })
    })
    expect(latest.streamingToolCalls).toHaveLength(1)
    expect(latest.streamingToolCalls[0].arguments.command).toBe('python3 old.py')

    // Client still considers itself streaming (e.g. missed `end`), then auto_continue_start arrives.
    await act(async () => {
      emit({ type: 'auto_continue_start', sessionId: 's1', taskIds: ['t1'] })
      emit({
        type: 'ToolCallStart',
        sessionId: 's1',
        tool: 'shell',
        arguments: { command: 'python3 new.py' },
        callId: 'tc-1-0',
        round: 1,
      })
    })

    expect(latest.isAutoContinuing).toBe(true)
    expect(latest.streamingToolCalls).toHaveLength(1)
    expect(latest.streamingToolCalls[0].arguments.command).toBe('python3 new.py')
  })

  it('batches ToolOutputDelta updates until animation frame flush', async () => {
    render(<Harness sessionId="s1" onEnd={vi.fn()} />)
    act(() => {
      latest.beginTurn()
    })

    await act(async () => {
      emit({
        type: 'ToolCallStart',
        sessionId: 's1',
        tool: 'shell',
        arguments: { command: 'python3 log.py' },
        callId: 'tc-1-0',
        round: 1,
      })
      emit({
        type: 'ToolOutputDelta',
        sessionId: 's1',
        callId: 'tc-1-0',
        tool: 'shell',
        stream: 'stdout',
        chunk: 'line 1\n',
        round: 1,
      })
      emit({
        type: 'ToolOutputDelta',
        sessionId: 's1',
        callId: 'tc-1-0',
        tool: 'shell',
        stream: 'stdout',
        chunk: 'line 2\n',
        round: 1,
      })
    })
    // Before RAF flush, React state should still hold pre-delta call without liveOutput.
    expect(latest.streamingToolCalls[0].liveOutput).toBeUndefined()

    await act(async () => {
      await nextFrame()
    })
    expect(latest.streamingToolCalls[0].liveOutput?.stdout).toBe('line 1\nline 2\n')
  })

  it('useLiveElapsed clears its interval timer on unmount', () => {
    vi.useFakeTimers()
    const clearSpy = vi.spyOn(window, 'clearInterval')
    try {
      const TimerHarness = () => {
        const val = useLiveElapsed(Date.now() - 2000, true)
        return <span>{val}</span>
      }
      const { unmount } = render(<TimerHarness />)
      unmount()
      expect(clearSpy).toHaveBeenCalled()
    } finally {
      clearSpy.mockRestore()
      vi.useRealTimers()
    }
  })

  it('useLiveElapsed does not start interval when startedAt is undefined', () => {
    vi.useFakeTimers()
    const setSpy = vi.spyOn(window, 'setInterval')
    try {
      const TimerHarness = () => {
        const val = useLiveElapsed(undefined, true)
        return <span>{val}</span>
      }
      const { container } = render(<TimerHarness />)
      expect(setSpy).not.toHaveBeenCalled()
      expect(container.textContent).toBe('')
    } finally {
      setSpy.mockRestore()
      vi.useRealTimers()
    }
  })

  it('suppresses late in-flight chunks after markCancelRequested and keeps deferred tasks across failed beginTurn', () => {
    render(<Harness sessionId="s1" onEnd={vi.fn()} />)
    act(() => {
      emit({ type: 'auto_continue_deferred', sessionId: 's1', taskIds: ['t9'] })
      latest.beginTurn()
    })
    // Deferred task IDs survive beginTurn until server ACK confirms acceptance.
    expect(latest.deferredBackgroundTaskIds).toEqual(['t9'])

    act(() => {
      emit({ type: 'Content', sessionId: 's1', content: 'hello ' })
      latest.markCancelRequested()
      latest.hardReset()
      emit({ type: 'Content', sessionId: 's1', content: 'stale trailing chunk' })
      emit({ type: 'Thinking', sessionId: 's1', content: 'stale thinking' })
    })
    expect(latest.isStreaming).toBe(false)
    expect(latest.streamingContent).toBe('')

    // Trailing chunks emitted AFTER cancelled arrives must NOT resurrect streaming;
    // a subsequent beginTurn() re-arms the stream for the next turn.
    act(() => {
      emit({ type: 'cancelled', sessionId: 's1', autoWakeSuppressed: true })
      emit({ type: 'Content', sessionId: 's1', content: 'post-cancel trailing chunk' })
      emit({ type: 'Thinking', sessionId: 's1', content: 'post-cancel trailing thinking' })
      emit({
        type: 'ToolCallStart',
        sessionId: 's1',
        tool: 'shell',
        arguments: { command: 'ls' },
        callId: 'tc-late',
        round: 1,
      })
    })
    expect(latest.isStreaming).toBe(false)
    expect(latest.streamingContent).toBe('')
    expect(latest.streamingThinking).toBe('')
    expect(latest.streamingToolCalls).toHaveLength(0)

    act(() => {
      latest.beginTurn()
      emit({ type: 'Content', sessionId: 's1', content: 'fresh turn' })
    })
    expect(latest.isStreaming).toBe(true)
  })
})
