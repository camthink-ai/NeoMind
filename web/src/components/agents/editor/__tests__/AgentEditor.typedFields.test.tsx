import { describe, expect, it, vi, beforeEach } from 'vitest'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import type { AgentSpec } from '@/types'
import { AgentEditor } from '../AgentEditor'
import { specToDraft } from '../defaults'

const mockTestAgentPreview = vi.fn()
const mockGetSystemOneStats = vi.fn()
const mockConfirm = vi.fn(async (_opts?: unknown) => true)

vi.mock('@/hooks/useMobile', () => ({
  useIsMobile: () => false,
  useSafeAreaInsets: () => ({ top: 0, bottom: 0, left: 0, right: 0 }),
}))

vi.mock('@/hooks/use-toast', () => ({
  useToast: () => ({ toast: vi.fn() }),
}))

vi.mock('@/hooks/use-confirm', () => ({
  confirm: (opts?: unknown) => mockConfirm(opts),
}))

vi.mock('@/lib/api', () => ({
  api: {
    listLlmBackends: vi.fn(async () => ({ backends: [] })),
    getDevices: vi.fn(async () => ({ devices: [], count: 0 })),
    getDeviceTypes: vi.fn(async () => ({ device_types: [], count: 0 })),
    listExtensions: vi.fn(async () => []),
    listAgents: vi.fn(async () => ({ agents: [], count: 0 })),
    getAgentTools: vi.fn(async () => ({ tools: [], count: 0 })),
    getSystemOneStats: (...args: unknown[]) => mockGetSystemOneStats(...args),
    testAgentPreview: (...args: unknown[]) => mockTestAgentPreview(...args),
  },
}))

vi.mock('@/lib/api/agents', () => ({
  agentsApi: {
    planPreview: vi.fn(async () => ({
      effective_plan: {
        agent_id: 'preview',
        config_version: 0,
        trigger_summary: 'manual',
        authorized_reads: [],
        tool_policy: 'disabled',
        notify: { channels: [], on_failure: true },
        controlled_actions: [],
        warnings: [],
        external_read_counts: { weather: 0, tariff: 0, other: 0 },
      },
      dry_run: false,
    })),
  },
}))

vi.mock('@/lib/api/channels', () => ({
  channelsApi: {
    listMessageChannels: vi.fn(async () => ({ channels: [] })),
  },
}))

vi.mock('react-i18next', async (importOriginal) => {
  const actual = await importOriginal<typeof import('react-i18next')>()
  return {
    ...actual,
    useTranslation: () => ({
      t: (key: string, opts?: string | Record<string, unknown>) => {
        if (typeof opts === 'string') return opts
        if (opts && typeof opts === 'object' && typeof opts.defaultValue === 'string') {
          return opts.defaultValue
        }
        return key
      },
      i18n: { language: 'en' },
    }),
  }
})

describe('AgentEditor structured output field_type handling', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    mockGetSystemOneStats.mockResolvedValue({
      runtime: { configured: true, active: true, model: 'd1-2b', supports_vision: true },
    })
    mockTestAgentPreview.mockResolvedValue({
      dry_run: true,
      execution: {
        status: 'Completed',
        conclusion: 'Preview passed: all sensors healthy.',
        structured_result: { status: 'normal' },
        evidence: { items: [{ key: 'k1' }] },
      },
    })
  })

  it('preserves structured field_type (boolean, enum, score, bounded_int) across edit and save', async () => {
    const onSave = vi.fn().mockResolvedValue(undefined)
    const typedAgent = {
      id: 'typed-1',
      name: 'Safety Scorer',
      user_prompt: 'Score safety hazard and count workers',
      trigger: { kind: 'interval', every_secs: 300 },
      tool_policy: { disabled: true },
      input: { requirements: [] },
      output: {
        publish: true,
        fields: [
          { name: 'ok', description: 'Safe?', field_type: { type: 'boolean' }, depends_on: [] },
          {
            name: 'level',
            description: 'Severity',
            field_type: { type: 'enum', values: ['normal', 'warning', 'critical'] },
            depends_on: [],
          },
          {
            name: 'risk_score',
            description: '1-5 risk',
            field_type: { type: 'score', values: ['1: safe', '2: low', '3: high'] },
            depends_on: [],
          },
          {
            name: 'worker_count',
            description: 'People visible',
            field_type: { type: 'bounded_int', values: [0, 20] },
            depends_on: [],
          },
        ],
      },
      notify: { channels: [], on_complete: false, on_alert: true, on_failure: true },
    } as unknown as AgentSpec

    const draft = specToDraft(typedAgent)
    expect(draft.output?.fields.map((f) => f.field_type)).toEqual([
      { type: 'boolean' },
      { type: 'enum', values: ['normal', 'warning', 'critical'] },
      { type: 'score', values: ['1: safe', '2: low', '3: high'] },
      { type: 'bounded_int', values: [0, 20] },
    ])

    render(<AgentEditor open agent={typedAgent} onOpenChange={vi.fn()} onSave={onSave} />)
    expect(await screen.findByTestId('sysone-fastpath-hint')).toBeTruthy()
    fireEvent.click(screen.getByTestId('agent-editor-save'))

    await vi.waitFor(() => expect(onSave).toHaveBeenCalledTimes(1))
    const saved = onSave.mock.calls[0][0] as { output?: { fields?: Array<{ field_type?: unknown }> } }
    expect(saved.output?.fields?.map((f) => f.field_type)).toEqual([
      { type: 'boolean' },
      { type: 'enum', values: ['normal', 'warning', 'critical'] },
      { type: 'score', values: ['1: safe', '2: low', '3: high'] },
      { type: 'bounded_int', values: [0, 20] },
    ])
  })

  it('preserves OutputField field_type (boolean/enum) across edit and save, and edits enum options', async () => {
    const onSave = vi.fn(async () => ({ warnings: [] }))
    const sysoneAgent = {
      id: 'sysone-struct-1',
      name: 'Cold Room Gate',
      user_prompt: 'Check door status and temperature alert.',
      trigger: { kind: 'event', filter: {} },
      tool_policy: 'disabled',
      controlled_actions: [],
      input: { requirements: [] },
      output: {
        publish: true,
        fields: [
          {
            name: 'status',
            description: 'Door state',
            field_type: { type: 'enum', values: ['closed', 'open', 'closed', '  '] },
            depends_on: [],
          },
          {
            name: 'is_alert',
            description: 'Alert flag',
            field_type: { type: 'boolean' },
            depends_on: [],
          },
        ],
      },
      notify: {
        channels: [],
        on_complete: false,
        on_alert: true,
        alert_depends_on: [],
        on_failure: true,
        pending_confirmation: false,
      },
    } as unknown as AgentSpec

    const draft = specToDraft(sysoneAgent)
    expect(draft.output?.fields).toEqual([
      {
        name: 'status',
        description: 'Door state',
        field_type: { type: 'enum', values: ['closed', 'open'] },
        depends_on: [],
      },
      {
        name: 'is_alert',
        description: 'Alert flag',
        field_type: { type: 'boolean' },
        depends_on: [],
      },
    ])

    render(<AgentEditor open agent={sysoneAgent} onOpenChange={vi.fn()} onSave={onSave} />)

    // System One structured fast-path hint is shown for boolean/enum zero-tool schema when active.
    expect(await screen.findByTestId('sysone-fastpath-hint')).toBeTruthy()

    // Editing enum options supports Chinese commas and deduplication without losing field_type.
    const enumInput = screen.getByDisplayValue('closed, open') as HTMLInputElement
    fireEvent.change(enumInput, { target: { value: 'closed，open, ajar' } })

    fireEvent.click(screen.getByTestId('agent-editor-save'))
    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1))
    const savedDraft = (onSave.mock.calls as unknown as Array<[{ output?: { fields: unknown[] } }]>)[0][0]
    expect(savedDraft.output?.fields).toEqual([
      {
        name: 'status',
        description: 'Door state',
        field_type: { type: 'enum', values: ['closed', 'open', 'ajar'] },
        depends_on: [],
      },
      {
        name: 'is_alert',
        description: 'Alert flag',
        field_type: { type: 'boolean' },
        depends_on: [],
      },
    ])
  })

  it('preserves >12 enum options without truncating, enforces score<=10 fast-path cap, and blocks invalid bounded_int on save', async () => {
    const onSave = vi.fn(async () => {})
    const elevenLevels = Array.from({ length: 11 }, (_, i) => `L${i + 1}`)
    const thirteenOptions = Array.from({ length: 13 }, (_, i) => `opt_${i + 1}`)
    const agent = {
      id: 'a-score',
      name: 'Score & Range Agent',
      user_prompt: 'Rate severity and count objects',
      trigger: { kind: 'manual' },
      tool_policy: 'disabled',
      controlled_actions: [],
      input: { requirements: [] },
      output: {
        publish: true,
        fields: [
          {
            name: 'grade',
            description: '',
            field_type: { type: 'score', values: elevenLevels },
            depends_on: [],
          },
          {
            name: 'category',
            description: '',
            field_type: { type: 'enum', values: thirteenOptions },
            depends_on: [],
          },
          {
            name: 'count',
            description: '',
            field_type: { type: 'bounded_int', values: [10, 5] as [number, number] },
            depends_on: [],
          },
        ],
      },
      notify: {
        channels: [],
        on_complete: false,
        on_alert: false,
        alert_depends_on: [],
        on_failure: true,
        pending_confirmation: false,
      },
    } as unknown as AgentSpec

    // specToDraft must NOT silently truncate >12 enum or >10 score values.
    const draft = specToDraft(agent)
    expect(draft.output?.fields[0]?.field_type).toEqual({ type: 'score', values: elevenLevels })
    expect(draft.output?.fields[1]?.field_type).toEqual({ type: 'enum', values: thirteenOptions })

    render(<AgentEditor open agent={agent} onOpenChange={vi.fn()} onSave={onSave} />)

    // Score with 11 levels exceeds MAX_SCORE_LEVELS=10 so fast-path hint must NOT appear.
    expect(screen.queryByTestId('sysone-fastpath-hint')).toBeNull()
    expect(screen.getByText('editorV2.output.scoreFastPathCapHint')).toBeTruthy()
    expect(screen.getByText('editorV2.output.enumFastPathCapHint')).toBeTruthy()
    expect(screen.getByText('editorV2.output.boundedIntOrderError')).toBeTruthy()

    // Saving with bounded_int min >= max must be blocked before calling onSave.
    fireEvent.click(screen.getByTestId('agent-editor-save'))
    await waitFor(() => expect(onSave).not.toHaveBeenCalled())
    // Dry Run must also be blocked on invalid output fields.
    fireEvent.click(screen.getByTestId('agent-editor-dry-run'))
    await waitFor(() => expect(mockTestAgentPreview).not.toHaveBeenCalled())
  })

  it('keeps prefix-sharing enum options intact mid-keystroke and supports negative/strict bounded_int input', async () => {
    const onSave = vi.fn(async (_draft?: unknown) => {})
    const agent = {
      id: 'a-typing',
      name: 'Typing Agent',
      user_prompt: 'Classify and measure temperature',
      trigger: { kind: 'manual' },
      tool_policy: 'disabled',
      controlled_actions: [],
      input: { requirements: [] },
      output: {
        publish: true,
        fields: [
          {
            name: 'level',
            description: 'Severity',
            field_type: { type: 'enum', values: ['warn', 'ok'] },
            depends_on: [],
          },
          {
            name: 'temp_c',
            description: 'Celsius',
            field_type: { type: 'bounded_int', values: [0, 50] as [number, number] },
            depends_on: [],
          },
        ],
      },
      notify: {
        channels: [],
        on_complete: false,
        on_alert: false,
        alert_depends_on: [],
        on_failure: true,
        pending_confirmation: false,
      },
    } as unknown as AgentSpec

    render(<AgentEditor open agent={agent} onOpenChange={vi.fn()} onSave={onSave} />)

    // Typing a second option that momentarily equals an earlier option ("warn, warn" -> "warn, warning")
    // must NOT reset the input back to "warn".
    const enumInput = screen.getByDisplayValue('warn, ok') as HTMLInputElement
    fireEvent.change(enumInput, { target: { value: 'warn, warn' } })
    expect(enumInput.value).toBe('warn, warn')
    fireEvent.change(enumInput, { target: { value: 'warn, warning' } })
    expect(enumInput.value).toBe('warn, warning')

    // BoundedInt supports intermediate "-" and negative integers, and rejects "1e3" on blur.
    const minInput = screen.getByPlaceholderText('editorV2.output.rangeMin') as HTMLInputElement
    const maxInput = screen.getByPlaceholderText('editorV2.output.rangeMax') as HTMLInputElement
    fireEvent.change(minInput, { target: { value: '-' } })
    expect(minInput.value).toBe('-')
    fireEvent.change(minInput, { target: { value: '-40' } })
    expect(minInput.value).toBe('-40')
    fireEvent.change(maxInput, { target: { value: '1e3' } })
    fireEvent.blur(maxInput)
    expect(maxInput.value).toBe('50')

    fireEvent.click(screen.getByTestId('agent-editor-save'))
    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1))
    const saved = onSave.mock.calls[0][0] as { output?: { fields?: Array<{ field_type?: unknown }> } }
    expect(saved.output?.fields?.map((f) => f.field_type)).toEqual([
      { type: 'enum', values: ['warn', 'warning'] },
      { type: 'bounded_int', values: [-40, 50] },
    ])
  })

  it('shows muted fallback note instead of primary fast-path banner when System One is absent or inactive', async () => {
    mockGetSystemOneStats.mockResolvedValue({
      runtime: { configured: false, active: false, model: null, supports_vision: false },
    })
    const l0Agent = {
      id: 'no-sysone-1',
      name: 'No SysOne Scorer',
      user_prompt: 'Check status',
      trigger: { kind: 'manual' },
      tool_policy: 'disabled',
      controlled_actions: [],
      input: { requirements: [] },
      output: {
        publish: true,
        fields: [
          { name: 'ok', description: 'Safe?', field_type: { type: 'boolean' }, depends_on: [] },
        ],
      },
      notify: {
        channels: [],
        on_complete: false,
        on_alert: false,
        alert_depends_on: [],
        on_failure: true,
        pending_confirmation: false,
      },
    } as unknown as AgentSpec

    render(<AgentEditor open agent={l0Agent} onOpenChange={vi.fn()} onSave={vi.fn()} />)
    expect(await screen.findByTestId('sysone-fastpath-fallback-hint')).toBeTruthy()
    expect(screen.queryByTestId('sysone-fastpath-hint')).toBeNull()
  })
})
