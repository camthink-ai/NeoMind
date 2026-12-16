/// Tests for chat message utilities — tool-call JSON stripping must remove
/// embedded CALLS without eating DATA the model quoted for the user.
import { describe, it, expect } from 'vitest'
import { cleanToolCallJson, dedupeContentConcat, dropInFlightAutoContinue, mergeMessagesForDisplay } from '../messageUtils'
import type { Message } from '@/types'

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

describe('auto-continue bubble splitting and dedupeContentConcat', () => {
  it('separates distinct paragraphs with a newline break in dedupeContentConcat', () => {
    expect(dedupeContentConcat('已转入后台运行。', '后台任务已完成。')).toBe(
      '已转入后台运行。\n\n后台任务已完成。',
    )
  })

  it('splits auto-continue background result into its own bubble after prior reply', () => {
    const raw: Message[] = [
      { id: 'u1', role: 'user', content: '扫描局域网', timestamp: 1000 },
      {
        id: 'a1-tools',
        role: 'assistant',
        content: '',
        tool_calls: [{ name: 'shell', id: 'call_1', arguments: { command: 'python3 scan.py' }, result: { background: true, task_id: 't1', status: 'running' }, round: 1 }],
        timestamp: 1001,
      },
      { id: 'a1-reply', role: 'assistant', content: '已转入后台 t1 运行。', timestamp: 1002 },
      {
        id: 'bg-tools',
        role: 'assistant',
        content: '',
        tool_calls: [{ name: 'shell', id: 'bg_t1', arguments: { task_id: 't1', task_action: 'result', command: 'python3 scan.py' }, result: { exit_code: 0, stdout: '192.168.93.14' }, round: 1 }],
        timestamp: 1020,
      },
      { id: 'bg-reply', role: 'assistant', content: '扫描完成，发现 192.168.93.14。', timestamp: 1025 },
    ]
    const merged = mergeMessagesForDisplay(raw)
    expect(merged).toHaveLength(3)
    expect(merged[0].role).toBe('user')
    expect(merged[1].content).toBe('已转入后台 t1 运行。')
    expect(merged[1].tool_calls?.[0].id).toBe('call_1')
    expect(merged[2].content).toBe('扫描完成，发现 192.168.93.14。')
    expect(merged[2].tool_calls?.[0].id).toBe('bg_t1')

    // In-flight auto-continue: dropInFlightAutoContinue keeps Turn 1's finished bubble
    // while removing only the trailing empty-content bg fragment.
    const inFlight = mergeMessagesForDisplay(raw.slice(0, 4))
    const filtered = dropInFlightAutoContinue(inFlight)
    expect(filtered).toHaveLength(2)
    expect(filtered[1].content).toBe('已转入后台 t1 运行。')
  })

  it('drops multi-round in-flight auto-continue that added follow-up tools or intermediate text', () => {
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
    const merged = mergeMessagesForDisplay(raw)
    expect(merged).toHaveLength(3)
    expect(merged[2].tool_calls?.map(tc => tc.id)).toEqual(['bg_t1', 'call_99'])
    expect(merged[2].content).toBe('正在创建设备...')

    // Reconnect case: streaming bubble holds overlapping bg_t1 call_id -> drop the fragment cleanly.
    const droppedWithOverlap = dropInFlightAutoContinue(merged, [
      { name: 'shell', id: 'bg_t1', arguments: { task_id: 't1', task_action: 'result' }, round: 1 },
      { name: 'shell', id: 'call_99', arguments: { command: 'neomind device create' }, round: 2 },
    ])
    expect(droppedWithOverlap).toHaveLength(2)
    expect(droppedWithOverlap[1].content).toBe('已转入后台 t1 运行。')

    // Standalone empty-content multi-round fragment without streamingToolCalls is also dropped.
    const rawNoText = raw.map((m, idx) => (idx === 3 ? { ...m, content: '' } : m))
    const droppedNoText = dropInFlightAutoContinue(mergeMessagesForDisplay(rawNoText))
    expect(droppedNoText).toHaveLength(2)

    // Completed earlier auto-continue (no overlap with newer bg_t2) must be preserved.
    const completedAuto: Message[] = [
      ...raw.slice(0, 3),
      { id: 'bg-done', role: 'assistant', content: 't1 已完成。', timestamp: 1025 },
    ]
    const preserved = dropInFlightAutoContinue(mergeMessagesForDisplay(completedAuto), [
      { name: 'shell', id: 'bg_t2', arguments: { task_id: 't2', task_action: 'result' }, round: 1 },
    ])
    expect(preserved).toHaveLength(3)
    expect(preserved[2].content).toBe('t1 已完成。')
  })

  it('keeps live-assembled auto-continue with follow-up tools separate from assembled Turn 1 while merging Path C', () => {
    // Live WS onEnd stores already-assembled bubbles (both tool_calls and final content on one message)
    const liveAssembled: Message[] = [
      { id: 'u1', role: 'user', content: '扫描局域网并接入', timestamp: 1000 },
      {
        id: 'turn1-live',
        role: 'assistant',
        content: '已转入后台 t1 运行。',
        tool_calls: [{ name: 'shell', id: 'call_1', arguments: { command: 'python3 scan.py' }, result: { background: true, task_id: 't1', status: 'running' }, round: 1 }],
        endReason: 'normal',
        timestamp: 1002,
      },
      {
        id: 'auto-live',
        role: 'assistant',
        content: '扫描完成，已接入设备。',
        tool_calls: [
          { name: 'shell', id: 'bg_t1', arguments: { task_id: 't1', task_action: 'result', command: 'python3 scan.py' }, result: { exit_code: 0 }, round: 1 },
          { name: 'shell', id: 'call_99', arguments: { command: 'neomind device create' }, result: { exit_code: 0 }, round: 2 },
        ],
        endReason: 'normal',
        timestamp: 1025,
      },
    ]
    const split = mergeMessagesForDisplay(liveAssembled)
    expect(split).toHaveLength(3)
    expect(split[1].content).toBe('已转入后台 t1 运行。')
    expect(split[1].tool_calls?.map(tc => tc.id)).toEqual(['call_1'])
    expect(split[2].content).toBe('扫描完成，已接入设备。')
    expect(split[2].tool_calls?.map(tc => tc.id)).toEqual(['bg_t1', 'call_99'])

    // Path C mid-turn injection (round >= 2, no terminal metadata) must stay in the same bubble
    const midTurnPathC: Message[] = [
      { id: 'u2', role: 'user', content: '查状态并扫描', timestamp: 2000 },
      {
        id: 'r1-tools',
        role: 'assistant',
        content: '',
        tool_calls: [{ name: 'shell', id: 'call_a', arguments: { command: 'neomind health' }, result: { exit_code: 0 }, round: 1 }],
        timestamp: 2001,
      },
      {
        id: 'r2-bg',
        role: 'assistant',
        content: '',
        tool_calls: [{ name: 'shell', id: 'bg_t1', arguments: { task_id: 't1', task_action: 'result', command: 'scan.py' }, result: { exit_code: 0 }, round: 2 }],
        timestamp: 2003,
      },
      { id: 'r2-final', role: 'assistant', content: '全部完成。', timestamp: 2005 },
    ]
    const pathCMerged = mergeMessagesForDisplay(midTurnPathC)
    expect(pathCMerged).toHaveLength(2)
    expect(pathCMerged[1].tool_calls?.map(tc => tc.id)).toEqual(['call_a', 'bg_t1'])
    expect(pathCMerged[1].content).toBe('全部完成。')
  })

  it('merges new schema-valid task bg_* auto-continue records identically to legacy records', () => {
    const raw: Message[] = [
      { id: 'u1', role: 'user', content: 'run monitor', timestamp: 1000 },
      {
        id: 'a1-tools',
        role: 'assistant',
        content: '',
        tool_calls: [{ name: 'shell', id: 'call_1', arguments: { command: 'python3 mon.py' }, result: { background: true, task_id: 't1', status: 'running' }, round: 1 }],
        timestamp: 1001,
      },
      { id: 'a1-reply', role: 'assistant', content: 'Started in background.', timestamp: 1002 },
      {
        id: 'bg-tools',
        role: 'assistant',
        content: '',
        tool_calls: [{ name: 'task', id: 'bg_t1_1700', arguments: { action: 'status', task_id: 't1' }, result: { task_id: 't1', command: 'python3 mon.py', exit_code: 0, stdout: 'DONE', background_result: true }, round: 1 }],
        timestamp: 1020,
      },
      { id: 'bg-reply', role: 'assistant', content: 'Monitor finished.', timestamp: 1025 },
    ]
    const merged = mergeMessagesForDisplay(raw)
    expect(merged).toHaveLength(3)
    expect(merged[2].content).toBe('Monitor finished.')
    expect(merged[2].tool_calls?.[0].name).toBe('task')

    const inFlight = mergeMessagesForDisplay(raw.slice(0, 4))
    const filtered = dropInFlightAutoContinue(inFlight)
    expect(filtered).toHaveLength(2)
    expect(filtered[1].content).toBe('Started in background.')
  })
})
