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
import type { ServerMessage } from '@/types'

// ── ws singleton mock: capture the subscriber the hook registers ──
type Listener = (data: ServerMessage) => void
const listeners = new Set<Listener>()
vi.mock('@/lib/websocket', () => ({
  ws: {
    onMessage: (fn: Listener) => {
      listeners.add(fn)
      return () => listeners.delete(fn)
    },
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
          level: 'config_success',
          task_complete_ok: false,
          physical_ok: false,
        },
      } as ServerMessage)
    })
    expect(onEnd).toHaveBeenCalledTimes(1)
    const result = onEnd.mock.calls[0][0] as StreamEndResult
    expect(result.content).toBe('模型说已成功')
    expect(result.goalStatus).toEqual({
      status: 'incomplete',
      reason: 'need command_dispatched',
      level: 'config_success',
      task_complete_ok: false,
      physical_ok: false,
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
    expect(result.goalStatus?.status).not.toBe('completed')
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
})
