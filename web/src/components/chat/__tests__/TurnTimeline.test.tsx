/// Tests for the round-based execution timeline: collapsed-when-done header,
/// muted inline intermediate notes, and scannable tool rows (no R1/Rn chrome).
import { describe, it, expect, vi, afterEach } from 'vitest'
import * as reactI18next from 'react-i18next'
import { render, screen, fireEvent } from '@testing-library/react'
import { TurnTimeline } from '../TurnTimeline'
import type { ToolCall } from '@/types'

const toolCalls: ToolCall[] = [
  {
    id: 't1',
    name: 'shell',
    arguments: { command: 'neomind device list', description: '读取 INK 的设备信息' },
    result: 'ok',
    round: 1,
    durationMs: 36,
  },
  {
    id: 't2',
    name: 'device.query_temperature',
    arguments: { device: 'temp-sensor-03', window: '1h' },
    result: 'ok',
    round: 2,
  },
]

describe('TurnTimeline', () => {
  it('expands into collapsed thinking, inline notes, and tool rows without R labels', () => {
    render(
      <TurnTimeline
        toolCalls={toolCalls}
        roundThinking={{ 1: '第一轮思考内容较长一些', 2: '第二轮思考' }}
        roundContents={{ 1: '我接下来会检查设备' }}
      />
    )
    expect(screen.getByText(/chat:timeline\.title/)).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: /chat:timeline\.title/ }))
    expect(screen.queryByText('R1')).toBeNull()
    expect(screen.queryByText('R2')).toBeNull()
    expect(screen.queryByTestId('round-label-1')).toBeNull()
    // Thinking stays collapsed by default — body not visible, summary is.
    expect(screen.queryByText('第一轮思考内容较长一些')).toBeNull()
    expect(screen.getAllByText(/thinking\.inlineTitle/).length).toBeGreaterThanOrEqual(1)
    // Intermediate notes render directly (muted), not behind a disclosure.
    expect(screen.getByText('我接下来会检查设备')).toBeTruthy()
    expect(screen.getByTestId('round-intermediate').className).toContain('text-muted-foreground')
    expect(screen.queryByText('toolCall.intermediate')).toBeNull()
    // Tool rows prefer the readable description.
    expect(screen.getByText('读取 INK 的设备信息')).toBeTruthy()
    expect(screen.getByText('device.query_temperature')).toBeTruthy()
  })

  it('keeps a completed process collapsed and expands it from its summary header', () => {
    render(<TurnTimeline toolCalls={toolCalls} />)
    expect(screen.queryByText('读取 INK 的设备信息')).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: /chat:timeline\.title/ }))
    expect(screen.getByText('读取 INK 的设备信息')).toBeTruthy()
  })

  it('auto-collapses when streaming finishes', () => {
    const { rerender } = render(
      <TurnTimeline
        toolCalls={[{ ...toolCalls[0], result: null }]}
        isStreaming
        currentRound={1}
      />
    )
    expect(screen.getByText('toolCall.status.running')).toBeTruthy()
    rerender(
      <TurnTimeline
        toolCalls={toolCalls}
        isStreaming={false}
      />
    )
    expect(screen.queryByText('读取 INK 的设备信息')).toBeNull()
  })

  it('shows a short failure reason on the tool row when available', () => {
    render(
      <TurnTimeline
        toolCalls={[
          {
            ...toolCalls[0],
            success: false,
            result: { error: 'device offline' },
          },
        ]}
      />
    )
    fireEvent.click(screen.getByRole('button', { name: /chat:timeline\.title/ }))
    expect(screen.getByText('device offline')).toBeTruthy()
  })

  it('shows structured delivery subtitle only when delivery fields exist', () => {
    render(
      <TurnTimeline
        toolCalls={[
          {
            id: 't-ctrl',
            name: 'shell',
            arguments: {
              command: 'neomind device control INK render_text',
              description: '向 INK 下发显示指令',
            },
            result: {
              exit_code: 0,
              stdout: JSON.stringify({
                sent: true,
                delivery: 'adapter_accepted',
                delivery_note: 'broker publish; device acknowledgment: none',
              }),
            },
            round: 1,
            durationMs: 120,
          },
        ]}
      />
    )
    fireEvent.click(screen.getByRole('button', { name: /chat:timeline\.title/ }))
    expect(screen.getByTestId('tool-delivery-subtitle')).toBeTruthy()
    expect(screen.getByText('devices:commandDelivery.summaryAdapter')).toBeTruthy()
  })

  it('does not invent a delivery subtitle from bare success', () => {
    render(
      <TurnTimeline
        toolCalls={[
          {
            id: 't-ok',
            name: 'shell',
            arguments: { command: 'neomind device list' },
            result: { exit_code: 0, stdout: '[]' },
            round: 1,
          },
        ]}
      />
    )
    fireEvent.click(screen.getByRole('button', { name: /chat:timeline\.title/ }))
    expect(screen.queryByTestId('tool-delivery-subtitle')).toBeNull()
  })

  it('caps expanded JSON blocks so long base64 values cannot grow the timeline', () => {
    render(
      <TurnTimeline
        toolCalls={[
          {
            id: 't-long',
            name: 'vision.inspect',
            arguments: { image: `data:image/jpeg;base64,${'A'.repeat(2000)}` },
            result: 'ok',
            round: 1,
          },
        ]}
      />
    )
    fireEvent.click(screen.getByRole('button', { name: /chat:timeline\.title/ }))
    const toolButton = screen
      .getAllByText('vision.inspect')
      .map((el) => el.closest('button'))
      .find((btn) => /toggleDetails|Toggle details|展开\/收起详情/i.test(btn?.getAttribute('aria-label') || ''))
    expect(toolButton).toBeTruthy()
    fireEvent.click(toolButton!)
    const blocks = document.querySelectorAll('pre')
    expect(blocks).toHaveLength(2)
    blocks.forEach((pre) => {
      expect(pre.className).toContain('max-h-40')
      expect(pre.className).toContain('overflow-y-auto')
      expect(pre.className).toContain('[overflow-wrap:anywhere]')
      expect(pre.className).not.toContain('break-words')
    })
  })

  it('shows the running status in the active streaming round', () => {
    render(
      <TurnTimeline
        toolCalls={[{ ...toolCalls[0], result: null }]}
        isStreaming
        currentRound={1}
      />
    )
    expect(screen.getByText('toolCall.status.running')).toBeTruthy()
  })

  it('does not echo the final answer as an intermediate round output', () => {
    render(
      <TurnTimeline
        toolCalls={toolCalls}
        roundContents={{ 1: '最终回答' }}
        finalContent="最终回答"
      />
    )
    fireEvent.click(screen.getByRole('button', { name: /chat:timeline\.title/ }))
    expect(screen.queryByText(/最终回答/)).toBeNull()
    expect(screen.queryByTestId('round-intermediate')).toBeNull()
  })

  it('formats sub-50ms duration in ms instead of rounding to 0 s and renders ShellTerminalView on timeout', () => {
    render(
      <TurnTimeline
        toolCalls={[
          {
            id: 'tc-fast',
            name: 'shell',
            arguments: { command: 'ip -br addr' },
            result: { exit_code: 0, stdout: 'eth0 UP 192.168.93.6/24', stderr: '', timed_out: false },
            round: 1,
            durationMs: 24,
          },
          {
            id: 'tc-timeout',
            name: 'shell',
            arguments: { command: 'python3 tmp/scan_lan.py' },
            result: {
              exit_code: null,
              stdout: '192.168.93.14 -> 80, 8123 OPEN',
              stderr: 'Command timed out after 20s',
              timed_out: true,
            },
            round: 1,
            durationMs: 20000,
          },
        ]}
      />
    )
    expect(screen.queryByText(/0 s/)).toBeNull()
    expect(screen.getByText(/20\.0s/)).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: /chat:timeline\.title/ }))
    expect(screen.getByText('24ms')).toBeTruthy()
    const timeoutBtn = screen
      .getByText('python3 tmp/scan_lan.py')
      .closest('button')!
    fireEvent.click(timeoutBtn)
    expect(screen.getByTestId('shell-terminal-view')).toBeTruthy()
    expect(screen.getByText(/192\.168\.93\.14 -> 80, 8123 OPEN/)).toBeTruthy()
  })

  it('renders live output tail while streaming shell call', () => {
    render(
      <TurnTimeline
        isStreaming
        currentRound={1}
        toolCalls={[
          {
            id: 'tc-live',
            name: 'shell',
            arguments: { command: 'python3 tmp/scan_lan.py' },
            result: null,
            round: 1,
            startedAt: Date.now() - 2500,
            liveOutput: { stdout: '[00:01] eth0 up\n', stderr: '' },
          },
        ]}
      />
    )
    expect(screen.getByTestId('shell-live-tail')).toBeTruthy()
    expect(screen.getByText(/\[00:01\] eth0 up/)).toBeTruthy()
  })

  it('places shell failure reason on a clean subtitle line and expands plain-string errors in ShellTerminalView', () => {
    render(
      <TurnTimeline
        toolCalls={[
          {
            id: 'tc-loop',
            name: 'shell',
            arguments: { command: 'python3 /tmp/port22_listener.py --listen 22' },
            success: false,
            result: 'Tool execution failed: Execution error: LOOP BREAK: repeated failing command',
            round: 1,
          },
        ]}
      />
    )
    fireEvent.click(screen.getByRole('button', { name: /chat:timeline\.title/ }))
    const rowButton = screen
      .getByText('python3 /tmp/port22_listener.py --lis...')
      .closest('button')!
    expect(rowButton.textContent).not.toContain('LOOP BREAK')
    expect(rowButton.textContent).toContain('toolCall.status.failed')
    const subtitle = screen.getByTestId('tool-failure-subtitle')
    expect(subtitle.textContent).toBe('LOOP BREAK: repeated failing command')

    fireEvent.click(rowButton)
    expect(screen.queryByTestId('tool-failure-subtitle')).toBeNull()
    const term = screen.getByTestId('shell-terminal-view')
    expect(term.textContent).toContain('$ python3 /tmp/port22_listener.py --listen 22')
    expect(term.textContent).toContain('Tool execution failed: Execution error: LOOP BREAK: repeated failing command')
  })

  it('renders non-shell arguments and result without duplicating the Result header', () => {
    render(
      <TurnTimeline
        toolCalls={[
          {
            id: 'tc-non-shell',
            name: 'device.query_temperature',
            arguments: { device: 'sensor-01' },
            result: { temperature: 22.5 },
            round: 1,
          },
        ]}
      />
    )
    fireEvent.click(screen.getByRole('button', { name: /chat:timeline\.title/ }))
    const btn = screen.getByText('device.query_temperature').closest('button')!
    fireEvent.click(btn)
    expect(screen.queryByTestId('shell-terminal-view')).toBeNull()
    expect(screen.getAllByText('toolCall.arguments')).toHaveLength(1)
    expect(screen.getAllByText('toolCall.result')).toHaveLength(1)
  })

  it('places pre-tool RoundContent above ToolCallItem in DOM order and collapses blank lines', () => {
    render(
      <TurnTimeline
        toolCalls={[toolCalls[0]]}
        roundThinking={{ 1: '思考一下参数' }}
        roundContents={{ 1: '\n\n第一段诊断结论。\n\n\n我来编写脚本。\n\n' }}
      />
    )
    fireEvent.click(screen.getByRole('button', { name: /chat:timeline\.title/ }))
    const roundGroup = screen.getByTestId('turn-round-1')
    const note = screen.getByTestId('round-intermediate')
    expect(note.textContent).toBe('第一段诊断结论。\n我来编写脚本。')

    const htmlOrder = Array.from(roundGroup.children)
    const noteIdx = htmlOrder.findIndex((el) => el.contains(note))
    const toolEl = screen.getByText('读取 INK 的设备信息')
    const toolIdx = htmlOrder.findIndex((el) => el.contains(toolEl))
    expect(noteIdx).toBeGreaterThanOrEqual(0)
    expect(toolIdx).toBeGreaterThan(noteIdx)
  })

  it('stops ThinkingBlock live seconds once finalContent begins streaming in the active round', () => {
    const { rerender } = render(
      <TurnTimeline
        toolCalls={[{ ...toolCalls[0], round: 1, result: 'ok' }]}
        roundThinking={{ 2: '第二轮深度思考' }}
        isStreaming
        currentRound={2}
      />
    )
    const round2 = screen.getByTestId('turn-round-2')
    expect(round2.textContent).toContain('1s')

    rerender(
      <TurnTimeline
        toolCalls={[{ ...toolCalls[0], round: 1, result: 'ok' }]}
        roundThinking={{ 2: '第二轮深度思考' }}
        isStreaming
        currentRound={2}
        finalContent="正在写入脚本..."
      />
    )
    expect(round2.textContent).toContain('chat:thinking.characters')
    expect(round2.textContent).not.toContain('1s')
  })

  it('uses concise background task header when persisted timeline only holds background completions or stops', () => {
    const { rerender } = render(
      <TurnTimeline
        toolCalls={[
          {
            id: 'bg_t1_1700000000',
            name: 'shell',
            arguments: { task_id: 't1', task_action: 'result', command: 'scan.py' },
            result: { task_id: 't1', status: 'completed', exit_code: 0, stdout: 'ok' },
            round: 1,
            durationMs: 12000,
          },
        ]}
      />
    )
    expect(screen.getByText(/chat:backgroundTask\.completedOnlyTitle/)).toBeTruthy()
    expect(screen.queryByText(/chat:timeline\.title/)).toBeNull()

    rerender(
      <TurnTimeline
        toolCalls={[
          {
            id: 'bg_t2_1700000001',
            name: 'task',
            arguments: { action: 'status', task_id: 't2' },
            result: { task_id: 't2', command: 'sleep 60', status: 'stopped', exit_code: null, background_result: true },
            round: 1,
            durationMs: 3000,
          },
        ]}
      />
    )
    expect(screen.getByText(/chat:backgroundTask\.stoppedOnlyTitle/)).toBeTruthy()
  })

  it('shows task status badge and note inside expanded ShellTerminalView for lost/matched/stopped states', () => {
    const { rerender } = render(
      <TurnTimeline
        toolCalls={[
          {
            id: 'call-lost',
            name: 'task',
            arguments: { action: 'status', task_id: 't99' },
            result: {
              task_id: 't99',
              status: 'lost',
              exit_code: null,
              stdout: '',
              stderr: '',
              timed_out: false,
              note: 'Task t99 expired after restart.',
            },
            round: 1,
          },
        ]}
      />
    )
    fireEvent.click(screen.getByRole('button', { name: /chat:timeline\.title/i }))
    fireEvent.click(screen.getByRole('button', { name: /toolCall\.toggleDetails/i }))
    expect(screen.getByTestId('shell-terminal-note').textContent).toContain('Task t99 expired after restart.')
    expect(screen.getByText('backgroundTask.lost')).toBeTruthy()

    rerender(
      <TurnTimeline
        toolCalls={[
          {
            id: 'call-matched',
            name: 'task',
            arguments: { action: 'wait', task_id: 't1', until: 'READY' },
            result: {
              task_id: 't1',
              command: 'python3 srv.py',
              status: 'running',
              exit_code: null,
              stdout: 'READY port=9000',
              stderr: '',
              timed_out: false,
              matched_pattern: true,
              until: 'READY',
            },
            round: 1,
          },
        ]}
      />
    )
    fireEvent.click(screen.getByRole('button', { name: /toolCall\.toggleDetails/i }))
    expect(screen.getByText('backgroundTask.patternMatched')).toBeTruthy()
  })

  afterEach(() => {
    vi.restoreAllMocks()
  })

  it('does not inflate header tool round count with interim bridge narration rounds', () => {
    const tSpy = vi.fn((key: string) => key)
    vi.spyOn(reactI18next, 'useTranslation').mockReturnValue({
      t: tSpy,
      i18n: { language: 'en', changeLanguage: vi.fn() },
    } as unknown as ReturnType<typeof reactI18next.useTranslation>)

    render(
      <TurnTimeline
        toolCalls={[
          {
            id: 'call_1',
            name: 'shell',
            arguments: { command: 'bash t1.sh', description: '启动后台脚本' },
            result: { background: true, task_id: 't1' },
            round: 1,
          },
          {
            id: 'bg_t1',
            name: 'task',
            arguments: { action: 'status', task_id: 't1' },
            result: { task_id: 't1', status: 'completed', exit_code: 0 },
            round: 3,
          },
        ]}
        roundContents={{ 2: 't1 已转入后台运行。' }}
        isStreaming
        currentRound={3}
      />,
    )

    expect(tSpy).toHaveBeenCalledWith('chat:toolCall.roundsCount', { count: 2 })
    expect(tSpy).not.toHaveBeenCalledWith('chat:toolCall.roundsCount', { count: 3 })
    expect(screen.getByText('t1 已转入后台运行。')).toBeTruthy()
    expect(screen.getByText('启动后台脚本')).toBeTruthy()
  })

  it('does not double wall-clock duration when bg_* completion startedAt equals exit time', () => {
    const t0 = 1_000_000
    render(
      <TurnTimeline
        toolCalls={[
          {
            id: 'call_1',
            name: 'shell',
            arguments: { command: 'bash t1.sh' },
            result: { background: true, task_id: 't1' },
            startedAt: t0,
            durationMs: 5_000,
            round: 1,
          },
          {
            id: 'bg_t1',
            name: 'task',
            arguments: { task_action: 'result', task_id: 't1' },
            result: { exit_code: 0 },
            startedAt: t0 + 65_000,
            durationMs: 65_000,
            round: 3,
          },
        ]}
        isStreaming={false}
        finalContent="Done."
      />,
    )

    // Span is [t0, t0 + 65s] -> 1m 05s (not 2m 10s).
    const header = screen.getByTestId('turn-timeline').textContent || ''
    expect(header).toContain('1m 05s')
    expect(header).not.toContain('2m 10s')
  })
})
