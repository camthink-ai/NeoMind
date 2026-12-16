/// Tests for chat message utilities — tool-call JSON stripping must remove
/// embedded CALLS without eating DATA the model quoted for the user.
import { describe, it, expect } from 'vitest'
import {
  cleanToolCallJson,
  dedupeContentConcat,
  dropInFlightAutoContinue,
  mergeMessagesForDisplay,
  mergePriorTurnWithStreaming,
  stripInFlightAutoContinueRaw,
} from '../messageUtils'
import type { ChatAttachment, Message } from '@/types'

describe('cleanToolCallJson', () => {
  it('strips fenced tool-call arrays (name + arguments)', () => {
    const content = '调用如下：\n```json\n[{"name":"shell","arguments":{"command":"ls"}}]\n```\n完成。'
    const cleaned = cleanToolCallJson(content)
    expect(cleaned).not.toContain('shell')
    expect(cleaned).toContain('完成。')
  })

  it('strips bare tool-call arrays', () => {
    const content = '好的[{"name":"echo","arguments":{"msg":"hi"}}]'
    expect(cleanToolCallJson(content)).not.toContain('echo')
  })

  it('strips bare tool-call objects (name + arguments)', () => {
    const content = '{"name":"list_devices","arguments":{"type":"sensor"}}'
    expect(cleanToolCallJson(content).trim()).toBe('')
  })

  // Regression: a fenced DATA block (device list) has "name" fields but no
  // "arguments". The old name-only pattern deleted the whole block from the
  // reply — the frontend mirror of the backend cleanup bug.
  it('preserves fenced data arrays that merely contain name fields', () => {
    const content =
      '设备列表：\n```json\n[{"id":"demo-001","name":"Demo","online":true}]\n```\n以上共 1 台。'
    const cleaned = cleanToolCallJson(content)
    expect(cleaned).toContain('demo-001')
    expect(cleaned).toContain('Demo')
    expect(cleaned).toContain('以上共 1 台。')
  })

  it('preserves data objects without arguments', () => {
    const content = '推送目标 {"name":"obs-target","url":"https://example.com/hook"} 尚未收到数据。'
    const cleaned = cleanToolCallJson(content)
    expect(cleaned).toContain('obs-target')
    expect(cleaned).toContain('尚未收到数据。')
  })

  it('leaves plain prose untouched', () => {
    const content = '设备在线，温度 23.5°C。'
    expect(cleanToolCallJson(content)).toBe(content)
  })
})

describe('mergeMessagesForDisplay contentNodes', () => {
  it('keeps and normalizes user contentNodes for history chip redraw', () => {
    const raw = [
      {
        id: 'u1',
        role: 'user',
        content: '检查设备',
        timestamp: 1_700_000_000, // seconds — also exercises ms normalize
        content_nodes: [
          { kind: 'text', text: '检查 ' },
          { kind: 'reference', type: 'device', id: 's1', label_snapshot: '传感器' },
        ],
      },
    ] as unknown as Message[]
    const merged = mergeMessagesForDisplay(raw)
    expect(merged).toHaveLength(1)
    expect(merged[0].contentNodes).toEqual([
      { kind: 'text', text: '检查 ' },
      { kind: 'reference', type: 'device', id: 's1', labelSnapshot: '传感器' },
    ])
    expect(merged[0].timestamp).toBe(1_700_000_000_000)
  })
})

describe('auto-continue single-turn unification and dedupeContentConcat', () => {
  it('separates distinct paragraphs with a newline break in dedupeContentConcat', () => {
    expect(dedupeContentConcat('已转入后台运行。', '后台任务已完成。')).toBe(
      '已转入后台运行。\n\n后台任务已完成。',
    )
  })

  it('merges Phase 1 + Phase 2 + Phase 3 raw history into ONE assistant turn with monotonic rounds and idempotency', () => {
    const fileCreatedAtt: ChatAttachment = {
      id: 'file:count_to_100.py',
      version: 1,
      kind: 'file',
      action: 'created',
      display: 'card',
      entityId: 'count_to_100.py',
      title: 'count_to_100.py',
      snapshot: { size: 100, editCount: 1 },
    }
    const fileUpdatedAtt: ChatAttachment = {
      id: 'file:count_to_100.py',
      version: 1,
      kind: 'file',
      action: 'updated',
      display: 'card',
      entityId: 'count_to_100.py',
      title: 'count_to_100.py',
      snapshot: { size: 220, editCount: 2 },
    }
    const raw: Message[] = [
      { id: 'u1', role: 'user', content: '编写计时器脚本并验证', timestamp: 1_700_001_000 },
      {
        id: 'a1-tools',
        role: 'assistant',
        content: '',
        thinking: '先写两个脚本并运行',
        tool_calls: [
          { name: 'shell', id: 'call_1', arguments: { command: 'bash t1.sh' }, result: { background: true, task_id: 't1', status: 'running' }, round: 1 },
          { name: 'shell', id: 'call_2', arguments: { command: 'python3 t2.py' }, result: { background: true, task_id: 't2', status: 'running' }, round: 1 },
        ],
        attachments: [fileCreatedAtt],
        timestamp: 1_700_001_001,
      },
      { id: 'a1-reply', role: 'assistant', content: 't1 和 t2 已转入后台运行。', timestamp: 1_700_001_002 },
      {
        id: 'bg-t1-tools',
        role: 'assistant',
        content: '',
        tool_calls: [{ name: 'task', id: 'bg_t1_1001', arguments: { action: 'status', task_id: 't1' }, result: { task_id: 't1', status: 'timed_out', exit_code: null }, round: 1 }],
        timestamp: 1_700_001_020,
      },
      { id: 'bg-t1-reply', role: 'assistant', content: 't1 运行超时，继续等待 t2 完成。', timestamp: 1_700_001_025 },
      {
        id: 'bg-t2-tools',
        role: 'assistant',
        content: '',
        thinking: '修复脚本后重新跑 t3',
        tool_calls: [{ name: 'task', id: 'bg_t2_1001', arguments: { action: 'status', task_id: 't2' }, result: { task_id: 't2', status: 'failed', exit_code: 1 }, round: 1 }],
        timestamp: 1_700_001_030,
      },
      {
        id: 'bg-t2-fix',
        role: 'assistant',
        content: '正在修复并重试。',
        tool_calls: [{ name: 'shell', id: 'call_fix', arguments: { command: 'python3 t2.py' }, result: { exit_code: 0, stdout: '100' }, round: 2 }],
        attachments: [fileUpdatedAtt],
        timestamp: 1_700_001_032,
      },
      { id: 'bg-t2-reply', role: 'assistant', content: '全部验证完成！', timestamp: 1_700_001_035 },
    ]

    const merged = mergeMessagesForDisplay(raw)
    expect(merged).toHaveLength(2)
    const unified = merged[1]
    expect(unified.id).toBe('a1-tools')
    expect(unified.timestamp).toBe(1_700_001_035_000)
    expect(unified.content).toBe('全部验证完成！')
    expect(unified.tool_calls?.map(tc => [tc.id, tc.round])).toEqual([
      ['call_1', 1],
      ['call_2', 1],
      ['bg_t1_1001', 3],
      ['bg_t2_1001', 5],
      ['call_fix', 6],
    ])
    expect(unified.round_contents).toEqual({
      2: 't1 和 t2 已转入后台运行。',
      4: 't1 运行超时，继续等待 t2 完成。',
      6: '正在修复并重试。',
    })
    expect(unified.round_thinking).toEqual({
      1: '先写两个脚本并运行',
      5: '修复脚本后重新跑 t3',
    })
    expect(unified.attachments).toHaveLength(1)
    expect(unified.attachments?.[0].action).toBe('created')
    expect((unified.attachments?.[0].snapshot as Record<string, unknown>)?.size).toBe(220)

    // Full idempotency when fed back into mergeMessagesForDisplay
    expect(mergeMessagesForDisplay(merged)).toEqual(merged)

    // Stripping in-flight Phase 2 keeps Phase 1 intact
    const inFlightPhase2 = stripInFlightAutoContinueRaw(raw.slice(0, 4))
    expect(inFlightPhase2).toHaveLength(3)
    const inFlightMerged = mergeMessagesForDisplay(inFlightPhase2)
    expect(inFlightMerged).toHaveLength(2)
    expect(inFlightMerged[1].content).toBe('t1 和 t2 已转入后台运行。')
    expect(dropInFlightAutoContinue(raw.slice(0, 4))).toHaveLength(3)
  })

  it('drops multi-round in-flight auto-continue while preserving earlier completed phases', () => {
    const raw: Message[] = [
      { id: 'u1', role: 'user', content: '扫描后接入设备', timestamp: 1000 },
      { id: 'a1', role: 'assistant', content: '已转入后台 t1 运行。', timestamp: 1002 },
      {
        id: 'bg-tools',
        role: 'assistant',
        content: '',
        tool_calls: [{ name: 'shell', id: 'bg_t1', arguments: { task_id: 't1', task_action: 'result', command: 'scan.py' }, result: { exit_code: 0 }, round: 1 }],
        timestamp: 1020,
      },
      {
        id: 'bg-followup',
        role: 'assistant',
        content: '正在创建设备...',
        tool_calls: [{ name: 'shell', id: 'call_99', arguments: { command: 'neomind device create' }, result: { exit_code: 0 }, round: 2 }],
        timestamp: 1022,
      },
    ]

    const strippedWithOverlap = stripInFlightAutoContinueRaw(raw, [
      { name: 'shell', id: 'bg_t1', arguments: { task_id: 't1', task_action: 'result' }, round: 1 },
      { name: 'shell', id: 'call_99', arguments: { command: 'neomind device create' }, round: 2 },
    ])
    expect(strippedWithOverlap).toHaveLength(2)
    expect(strippedWithOverlap[1].content).toBe('已转入后台 t1 运行。')

    const rawNoText = raw.map((m, idx) => (idx === 3 ? { ...m, content: '' } : m))
    const strippedNoText = stripInFlightAutoContinueRaw(rawNoText)
    expect(strippedNoText).toHaveLength(2)

    const completedAuto: Message[] = [
      ...raw.slice(0, 3),
      { id: 'bg-done', role: 'assistant', content: 't1 已完成。', timestamp: 1025 },
    ]
    const preserved = stripInFlightAutoContinueRaw(completedAuto, [
      { name: 'shell', id: 'bg_t2', arguments: { task_id: 't2', task_action: 'result' }, round: 1 },
    ])
    expect(preserved).toHaveLength(4)
  })

  it('unifies live onEnd-assembled phases and keeps separate user turns separated', () => {
    const liveAssembled: Message[] = [
      { id: 'u1', role: 'user', content: '扫描局域网并接入', timestamp: 1000 },
      {
        id: 'turn1-live',
        role: 'assistant',
        content: '已转入后台 t1 运行。',
        tool_calls: [{ name: 'shell', id: 'call_1', arguments: { command: 'python3 scan.py' }, result: { background: true, task_id: 't1', status: 'running' }, round: 1 }],
        endReason: 'normal',
        generationMs: 500,
        timestamp: 1002,
      },
      {
        id: 'auto-live',
        role: 'assistant',
        content: '扫描完成，已接入设备。',
        tool_calls: [
          { name: 'task', id: 'bg_t1', arguments: { action: 'status', task_id: 't1' }, result: { exit_code: 0 }, round: 1 },
          { name: 'shell', id: 'call_99', arguments: { command: 'neomind device create' }, result: { exit_code: 0 }, round: 2 },
        ],
        endReason: 'normal',
        generationMs: 700,
        timestamp: 1025,
      },
      { id: 'u2', role: 'user', content: '查设备状态', timestamp: 2000 },
      { id: 'a2-live', role: 'assistant', content: '设备在线。', timestamp: 2005 },
    ]

    const unified = mergeMessagesForDisplay(liveAssembled)
    expect(unified).toHaveLength(4)
    expect(unified[1].id).toBe('turn1-live')
    expect(unified[1].content).toBe('扫描完成，已接入设备。')
    expect(unified[1].generationMs).toBe(1200)
    expect(unified[1].round_contents).toEqual({ 2: '已转入后台 t1 运行。' })
    expect(unified[1].tool_calls?.map(tc => [tc.id, tc.round])).toEqual([
      ['call_1', 1],
      ['bg_t1', 3],
      ['call_99', 4],
    ])
    expect(unified[2].id).toBe('u2')
    expect(unified[3].content).toBe('设备在线。')

    // Trailing empty/stopped bg segment keeps prior visible content
    const emptyTrailingBg: Message[] = [
      liveAssembled[0],
      liveAssembled[1],
      {
        id: 'bg-stopped',
        role: 'assistant',
        content: '',
        tool_calls: [{ name: 'task', id: 'bg_t1_stop', arguments: { action: 'status', task_id: 't1' }, result: { status: 'stopped' }, round: 1 }],
        endReason: 'normal',
        timestamp: 1030,
      },
    ]
    const fallbackUnified = mergeMessagesForDisplay(emptyTrailingBg)
    expect(fallbackUnified).toHaveLength(2)
    expect(fallbackUnified[1].content).toBe('已转入后台 t1 运行。')
    expect(fallbackUnified[1].tool_calls?.map(tc => tc.id)).toEqual(['call_1', 'bg_t1_stop'])
  })

  it('mergePriorTurnWithStreaming combines prior turn and live auto-continue cleanly without duplicating reconnect overlap', () => {
    const priorTurn: Message = {
      id: 'turn1-live',
      role: 'assistant',
      content: '已转入后台 t1 运行。',
      thinking: '先启动任务',
      tool_calls: [{ name: 'shell', id: 'call_1', arguments: { command: 'bash t1.sh' }, result: { background: true }, round: 1 }],
      timestamp: 1002,
    }
    const streamingMsg: Message = {
      id: 'stream-temp',
      role: 'assistant',
      content: '正在生成最终汇总...',
      thinking: '检查结果',
      tool_calls: [{ name: 'task', id: 'bg_t1_1001', arguments: { action: 'status', task_id: 't1' }, result: { exit_code: 0 }, round: 1 }],
      timestamp: 1020,
    }

    const { message: mergedLive, activeRound } = mergePriorTurnWithStreaming(priorTurn, streamingMsg, 1)
    expect(mergedLive.id).toBe('turn1-live')
    expect(mergedLive.content).toBe('正在生成最终汇总...')
    expect(mergedLive.round_contents).toEqual({ 2: '已转入后台 t1 运行。' })
    expect(mergedLive.round_thinking).toEqual({ 1: '先启动任务', 3: '检查结果' })
    expect(mergedLive.tool_calls?.map(tc => [tc.id, tc.round])).toEqual([
      ['call_1', 1],
      ['bg_t1_1001', 3],
    ])
    expect(activeRound).toBe(3)

    // Simulate reconnect where sessionSlice already pre-merged bg_t1_1001 from live /history
    const preMergedFromReconnect = mergeMessagesForDisplay([
      { id: 'u1', role: 'user', content: 'q', timestamp: 1000 },
      priorTurn,
      {
        id: 'bg-tools-live',
        role: 'assistant',
        content: '',
        tool_calls: [{ name: 'task', id: 'bg_t1_1001', arguments: { action: 'status', task_id: 't1' }, result: { exit_code: 0 }, round: 1 }],
        timestamp: 1020,
      },
    ])[1]
    const { message: dedupedReconnect } = mergePriorTurnWithStreaming(
      preMergedFromReconnect,
      streamingMsg,
      1,
    )
    expect(dedupedReconnect.tool_calls?.map(tc => tc.id)).toEqual(['call_1', 'bg_t1_1001'])
    expect(dedupedReconnect.round_contents).toEqual({ 2: '已转入后台 t1 运行。' })
    expect(dedupedReconnect.round_thinking).toEqual({ 1: '先启动任务', 3: '检查结果' })
  })

  it('preserves text-only Phase 1 reply across reconnect pre-merge and auto-continue stripping', () => {
    const rawFromServer: Message[] = [
      { id: 'u1', role: 'user', content: '2+2=?', timestamp: 1000 },
      { id: 'a1', role: 'assistant', content: '4.', timestamp: 1001 },
      {
        id: 'a-bg',
        role: 'assistant',
        content: '',
        tool_calls: [
          { id: 'bg_t1_1001', name: 'task', arguments: { action: 'status', task_id: 't1' }, result: { exit_code: 0 }, round: 1 },
        ],
        timestamp: 1002,
      },
    ]
    const preMerged = mergeMessagesForDisplay(rawFromServer)
    const streamingToolStub = [{ id: 'bg_t1_1001', name: 'task', arguments: {} } as Message['tool_calls'] extends (infer T)[] | undefined ? T : never]
    const stripped = stripInFlightAutoContinueRaw(preMerged, streamingToolStub)
    expect(stripped).toHaveLength(2)

    const mergedDisplay = mergeMessagesForDisplay(stripped)
    expect(mergedDisplay).toHaveLength(2)
    const { message: unified } = mergePriorTurnWithStreaming(
      mergedDisplay[1],
      {
        id: 'stream-temp',
        role: 'assistant',
        content: '',
        tool_calls: streamingToolStub,
        timestamp: 1003,
      },
      1,
    )
    expect(unified.round_contents).toEqual({ 1: '4.' })
    expect(unified.tool_calls?.map((tc) => [tc.id, tc.round])).toEqual([['bg_t1_1001', 2]])
  })

  it('isolates reconnect Phase 2 thinking without leaking onto Phase 1 Round 1 or duplicating', () => {
    const phase1NoThinking: Message = {
      id: 'a1',
      role: 'assistant',
      content: '已启动后台任务 t1。',
      tool_calls: [{ id: 'call_1', name: 'shell', arguments: { command: 'bash t1.sh' }, result: { background: true }, round: 1 }],
      timestamp: 1001,
    }
    const phase2InFlight: Message = {
      id: 'a2',
      role: 'assistant',
      content: '',
      thinking: 'Checking t1...',
      round_thinking: { 1: 'Checking t1...' },
      tool_calls: [{ id: 'bg_t1_1001', name: 'task', arguments: { action: 'status', task_id: 't1' }, result: { exit_code: 0 }, round: 1 }],
      timestamp: 1002,
    }
    const preMerged = mergeMessagesForDisplay([
      { id: 'u1', role: 'user', content: 'run', timestamp: 1000 },
      phase1NoThinking,
      phase2InFlight,
    ])[1]

    const { message: unified } = mergePriorTurnWithStreaming(
      preMerged,
      {
        id: 'stream-temp',
        role: 'assistant',
        content: 'Done.',
        thinking: 'Checking t1...',
        round_thinking: { 1: 'Checking t1...' },
        tool_calls: [{ id: 'bg_t1_1001', name: 'task', arguments: { action: 'status', task_id: 't1' }, result: { exit_code: 0 }, round: 1 }],
        timestamp: 1002,
      },
      1,
    )
    expect(unified.round_thinking?.[1]).toBeUndefined()
    expect(unified.round_thinking).toEqual({ 3: 'Checking t1...' })
    expect(unified.thinking).toBe('Checking t1...')
  })

  it('does not wipe completed bg_t1 when bg_t2 auto_continue_start arrives with empty streaming tools', () => {
    const priorWithCompletedBg1: Message = {
      id: 'a1',
      role: 'assistant',
      content: 't1 done, waiting for t2.',
      tool_calls: [
        { id: 'call_1', name: 'shell', arguments: { command: 'bash both.sh' }, result: { background: true }, round: 1 },
        { id: 'bg_t1_1001', name: 'task', arguments: { action: 'status', task_id: 't1' }, result: { exit_code: 0 }, round: 3 },
      ],
      round_contents: { 2: 't1 and t2 running.' },
      timestamp: 1005,
    }
    const { message: unified } = mergePriorTurnWithStreaming(
      priorWithCompletedBg1,
      {
        id: 'stream-temp',
        role: 'assistant',
        content: '',
        timestamp: 1006,
      },
      1,
    )
    expect(unified.tool_calls?.map((tc) => tc.id)).toEqual(['call_1', 'bg_t1_1001'])
    expect(unified.round_contents).toEqual({ 2: 't1 and t2 running.', 4: 't1 done, waiting for t2.' })
  })

  it('keeps terminated Phase 1 bubble separate from trailing standalone error/cancel notice and preserves round_contents[1]', () => {
    const raw: Message[] = [
      { id: 'u1', role: 'user', content: 'run', timestamp: 1000 },
      {
        id: 'a1',
        role: 'assistant',
        content: 'Started t1 in background.',
        tool_calls: [
          { id: 'c1', name: 'file_write', arguments: {}, result: 'ok', round: 1 },
          { id: 'c2', name: 'shell', arguments: {}, result: { background: true }, round: 2 },
        ],
        round_contents: { 1: 'Step 1 narration' },
        endReason: 'normal',
        timestamp: 1001,
      },
      {
        id: 'a-cancel',
        role: 'assistant',
        content: 'Cancelled by user',
        timestamp: 1002,
      },
    ]
    const merged = mergeMessagesForDisplay(raw)
    expect(merged).toHaveLength(3)
    expect(merged[1].content).toBe('Started t1 in background.')
    expect(merged[1].round_contents).toEqual({ 1: 'Step 1 narration' })
    expect(merged[2].content).toBe('Cancelled by user')
  })

  it('splits sequential empty-content bg phases cleanly and avoids over-stripping disjoint bg segments', () => {
    const raw: Message[] = [
      { id: 'u1', role: 'user', content: 'run all', timestamp: 1000 },
      { id: 'a1', role: 'assistant', content: 'Running t1 and t2.', timestamp: 1001 },
      {
        id: 'a-bg1',
        role: 'assistant',
        content: '',
        tool_calls: [
          { id: 'bg_t1_1001', name: 'task', arguments: { action: 'status', task_id: 't1' }, result: { exit_code: 1 }, round: 1 },
          { id: 'call_fix', name: 'shell', arguments: { command: 'echo retry' }, result: 'ok', round: 2 },
        ],
        timestamp: 1002,
      },
      {
        id: 'a-bg2',
        role: 'assistant',
        content: 't2 finished.',
        tool_calls: [
          { id: 'bg_t2_1002', name: 'task', arguments: { action: 'status', task_id: 't2' }, result: { exit_code: 0 }, round: 1 },
        ],
        timestamp: 1003,
      },
    ]
    const merged = mergeMessagesForDisplay(raw)
    expect(merged[1].tool_calls?.map((tc) => [tc.id, tc.round])).toEqual([
      ['bg_t1_1001', 2],
      ['call_fix', 3],
      ['bg_t2_1002', 4],
    ])

    // When bg_t2 is streaming, stripInFlightAutoContinueRaw must NOT strip completed empty-content bg_t1 (raw[0..3])
    const rawWithEmptyBg1 = raw.slice(0, 3)
    const stripped = stripInFlightAutoContinueRaw(rawWithEmptyBg1, [
      { id: 'bg_t2_1002', name: 'task', arguments: {} } as NonNullable<Message['tool_calls']>[number],
    ])
    expect(stripped).toHaveLength(3)
  })

  it('preserves prior segment goalStatus/endReason when trailing segment is a bare bg_* stop drain', () => {
    const incompleteStatus = {
      status: 'incomplete' as const,
      reason: 'Paused before completion',
      level: 'none' as const,
      task_complete_ok: false,
      physical_ok: false,
    }
    const raw: Message[] = [
      { id: 'u1', role: 'user', content: 'run task', timestamp: 1000 },
      { id: 'a1', role: 'assistant', content: 'Running in background.', tool_calls: [{ id: 'tc1', name: 'shell', arguments: {}, result: { background: true }, round: 1 }], goalStatus: incompleteStatus, endReason: 'timeout', timestamp: 1001 },
      { id: 'a-drain', role: 'assistant', content: '', tool_calls: [{ id: 'bg_t1', name: 'task', arguments: { action: 'status', task_id: 't1' }, result: { status: 'stopped' }, round: 1 }], timestamp: 1002 },
    ]
    const merged = mergeMessagesForDisplay(raw)
    expect(merged).toHaveLength(2)
    expect(merged[1].goalStatus).toEqual(incompleteStatus)
    expect(merged[1].endReason).toBe('timeout')

    const merged2 = mergeMessagesForDisplay([
      ...raw,
      { id: 'a-cont', role: 'assistant', content: 'All done now.', goalStatus: { status: 'completed', evidence_id: 'ev-1' }, endReason: 'normal', timestamp: 1003 },
    ])
    expect(merged2[1].goalStatus).toEqual({ status: 'completed', evidence_id: 'ev-1' })
    expect(merged2[1].endReason).toBe('normal')
  })
})
