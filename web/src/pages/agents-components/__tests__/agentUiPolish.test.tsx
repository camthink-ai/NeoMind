import { describe, it, expect, vi, beforeEach } from 'vitest'
import { render, screen, waitFor } from '@testing-library/react'
import { visualCharWidth } from '../structuredOutputUtils'
import { AgentDetailPanel } from '../AgentDetailPanel'
import { ExecutionDetailDialog } from '../ExecutionDetailDialog'
import { specToDraft } from '@/components/agents/editor/defaults'
import type { AiAgentDetail } from '@/types'

const mockGetExecution = vi.fn()

vi.mock('@/hooks/useErrorHandler', () => ({
  useErrorHandler: () => ({ handleError: vi.fn() }),
}))

vi.mock('@/hooks/useMobile', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/hooks/useMobile')>()
  return {
    ...actual,
    useIsMobile: () => false,
    useSafeAreaInsets: () => ({ top: 0, bottom: 0, left: 0, right: 0 }),
  }
})

vi.mock('@/hooks/useEvents', () => ({
  useEvents: () => ({ isConnected: true, events: [], clearEvents: vi.fn(), reconnect: vi.fn(), getEventsByType: () => [] }),
}))

vi.mock('@/lib/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/lib/api')>()
  return {
    ...actual,
    api: {
      ...actual.api,
      getAgentExecutions: vi.fn().mockResolvedValue({ executions: [] }),
      getAgentMemory: vi.fn().mockResolvedValue(null),
      explainLastAgent: vi.fn().mockResolvedValue({ explanation: null }),
      listLlmBackends: vi.fn().mockResolvedValue({ backends: [] }),
      getMessages: vi.fn().mockResolvedValue({ messages: [], total: 0 }),
      getAgentMessages: vi.fn().mockResolvedValue({ messages: [], total: 0 }),
      listAgentMessages: vi.fn().mockResolvedValue({ messages: [] }),
      getExecution: (...args: unknown[]) => mockGetExecution(...args),
    },
  }
})

beforeEach(() => {
  mockGetExecution.mockReset()
})

describe('AI Agent UI Polish', () => {
  it('visualCharWidth counts CJK characters as width 2 and ASCII as width 1', () => {
    expect(visualCharWidth('ok')).toBe(2)
    expect(visualCharWidth('正常')).toBe(4)
    expect(visualCharWidth('Temp正常')).toBe(8)
  })

  it('AgentDetailPanel separates output field description from the name/value row and aligns Trigger & Model card spacing', () => {
    const fakeAgent: AiAgentDetail = {
      id: 'agent-1',
      name: 'Thermal Guard',
      status: 'Active',
      user_prompt: 'Monitor cabinet temperature',
      created_at: 0,
      updated_at: 0,
      last_execution_at: null,
      execution_count: 3,
      success_count: 3,
      error_count: 0,
      avg_duration_ms: 420,
      trigger: { kind: 'interval', every_secs: 60 },
      pacing: { min_interval_secs: 30 },
      tool_policy: 'disabled',
      output: {
        publish: true,
        fields: [
          {
            name: 'risk_level',
            description: 'Thermal anomaly assessment',
          },
        ],
      },
      latest_output: {
        risk_level: 'low',
      },
    }

    const { container } = render(
      <AgentDetailPanel
        agent={fakeAgent}
        onEdit={vi.fn()}
        onExecute={vi.fn()}
        onViewExecutionDetail={vi.fn()}
        onRefresh={vi.fn()}
      />
    )

    const fieldName = screen.getByText('risk_level')
    const fieldValue = screen.getByText('low')
    const fieldDesc = screen.getByText('Thermal anomaly assessment')

    // Name & value share the same horizontal justify-between header row;
    // description is rendered on its own <p> element underneath, not inline between them.
    expect(fieldName.parentElement).toBe(fieldValue.parentElement)
    expect(fieldName.parentElement?.className).toContain('justify-between')
    expect(fieldDesc.tagName).toBe('P')
    expect(fieldDesc.parentElement).not.toBe(fieldName.parentElement)

    // Both Trigger & Pacing and Model & Tool Policy cards have a single space-y-0.5 body container (no split pt-1.5 div)
    const triggerTitle = screen.getByText('agents:detailZones.triggerAndPacing')
    const modelTitle = screen.getByText('agents:detailZones.modelAndTools')
    const triggerCard = triggerTitle.closest('div')!
    const modelCard = modelTitle.closest('div')!
    expect(triggerCard.querySelectorAll('.space-y-0\\.5').length).toBe(1)
    expect(modelCard.querySelectorAll('.space-y-0\\.5').length).toBe(1)
    expect(container.querySelectorAll('[data-zone="active-contract"] .pt-1\\.5').length).toBe(0)
  })

  it('ExecutionDetailDialog keeps short structured values single-line and stacks long CJK text cleanly', async () => {
    const longCjk = '当前设备运行温度偏高，建议立即检查散热风扇状态并清理滤网'
    mockGetExecution.mockResolvedValue({
      id: 'exec-1',
      status: 'Completed',
      trigger_type: 'manual',
      timestamp: Math.floor(Date.now() / 1000),
      duration_ms: 120,
      structured_result: {
        status: 'ok',
        summary: longCjk,
      },
    })

    render(
      <ExecutionDetailDialog
        open
        onOpenChange={vi.fn()}
        agentId="agent-1"
        executionId="exec-1"
      />
    )

    await waitFor(() => {
      expect(screen.getByText('ok')).toBeInTheDocument()
      expect(screen.getByText(longCjk)).toBeInTheDocument()
    })

    const shortVal = screen.getByText('ok')
    const longVal = screen.getByText(longCjk)
    expect(shortVal.className).toContain('whitespace-nowrap')
    expect(longVal.className).toContain('whitespace-pre-wrap')
    expect(longVal.className).not.toContain('text-right')
  })

  it('renders output field write_targets badges in AgentDetailPanel and preserves them in normalizeAgentDraft', () => {
    const fakeAgent: AiAgentDetail & { created_at: number; updated_at: number } = {
      id: 'agent-write',
      name: 'Zone Counter',
      status: 'Active',
      user_prompt: 'Analyze zones and write metrics back to devices',
      created_at: 0,
      updated_at: 0,
      last_execution_at: null,
      execution_count: 1,
      success_count: 1,
      error_count: 0,
      trigger: { kind: 'interval', every_secs: 60 },
      pacing: { min_interval_secs: 30 },
      tool_policy: 'disabled',
      output: {
        publish: true,
        fields: [
          {
            name: 'zone_a_people',
            description: 'People in zone A',
            write_targets: [
              {
                target: { kind: 'device', device_id: 'cam-a' },
                metric: 'person_count',
                unit: '人',
              },
            ],
          },
          {
            name: 'risk_level',
            write_targets: [{ target: { kind: 'trigger_device' } }],
          },
        ],
      },
      latest_output: { zone_a_people: 3, risk_level: 'low' },
    }

    render(
      <AgentDetailPanel
        agent={fakeAgent}
        onEdit={vi.fn()}
        onExecute={vi.fn()}
        onViewExecutionDetail={vi.fn()}
        onRefresh={vi.fn()}
      />
    )

    expect(screen.getByText('cam-a')).toBeInTheDocument()
    expect(screen.getByText('person_count')).toBeInTheDocument()
    expect(screen.getByText('agents:detail.triggerDevice')).toBeInTheDocument()

    const draft = specToDraft(fakeAgent)
    expect(draft.output?.fields[0].write_targets).toEqual([
      {
        target: { kind: 'device', device_id: 'cam-a' },
        metric: 'person_count',
        unit: '人',
      },
    ])
    expect(draft.output?.fields[1].write_targets).toEqual([
      { target: { kind: 'trigger_device' } },
    ])
  })
})
