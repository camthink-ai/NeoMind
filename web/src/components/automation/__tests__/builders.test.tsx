/// Rendering smoke tests for the two large automation builders — the highest
/// regression-cost forms in the app (user data entry). These assert the
/// builders mount cleanly with minimal props and expose their primary
/// affordances; deep field-level behavior stays with manual QA.
import { describe, it, expect, vi } from 'vitest'
import { render, screen, fireEvent, waitFor, within } from '@testing-library/react'
import { api } from '@/lib/api'
import { SimpleRuleBuilderSplit } from '../SimpleRuleBuilderSplit'
import { TransformBuilder as TransformBuilderSplit } from '../TransformBuilderSplit'

const noop = () => {}
const noopAsync = async () => {}

describe('SimpleRuleBuilderSplit', () => {
  it('renders with the create-rule affordances when open', () => {
    render(
      <SimpleRuleBuilderSplit
        open
        onOpenChange={noop}
        onSave={noopAsync}
        resources={{
          devices: [
            {
              id: 'dev-1',
              name: '温度传感器',
              device_type: 'sensor',
              metrics: [{ name: 'temperature', data_type: 'number', unit: '°C' }],
              commands: [],
              online: true,
            },
          ],
          deviceTypes: [],
          extensions: [],
          extensionDataSources: [],
          transformDataSources: [],
          messageChannels: [],
        }}
      />,
    )
    // FullScreenDialog portals a fixed overlay with an h1 title; without an
    // i18n provider t() returns the key — assert on the key text.
    const heading = screen.getByRole('heading', { level: 1 })
    expect(heading.textContent).toContain('newRule')
  })

  it('returns to the condition type cards after the chosen type is removed', () => {
    render(
      <SimpleRuleBuilderSplit
        open
        onOpenChange={noop}
        onSave={noopAsync}
        resources={{ devices: [], deviceTypes: [], extensions: [], extensionDataSources: [], transformDataSources: [], messageChannels: [] }}
      />,
    )
    const overlay = document.querySelector('.fixed.inset-0') as HTMLElement
    const typeCard = within(overlay).getByRole('button', { name: /simpleCondition/ })
    fireEvent.click(typeCard)
    expect(within(overlay).queryByRole('button', { name: /simpleCondition/ })).not.toBeInTheDocument()

    fireEvent.click(within(overlay).getByRole('button', { name: /removeCondition/ }))
    expect(within(overlay).getByRole('button', { name: /simpleCondition/ })).toBeInTheDocument()
  })

  it('renders nothing visible when closed', () => {
    render(<SimpleRuleBuilderSplit open={false} onOpenChange={noop} onSave={noopAsync} />)
    const overlay = document.querySelector('.fixed.inset-0')
    expect(overlay).toBeTruthy() // portal exists
    expect(overlay!.classList.contains('hidden')).toBe(true) // but is hidden
  })

  it('edit mode: prefill restores state and save carries id + updated name', async () => {
    // Prefill is the only Radix-free path to a fully-valid form (the create
    // default's data_change trigger requires a condition built through
    // Selects, which the FullScreenDialog focus trap keeps closed in jsdom).
    // This pins the EDIT save contract: id preserved, trigger restored,
    // name editable, actions composed.
    const onSave = vi.fn().mockResolvedValue(undefined)
    render(
      <SimpleRuleBuilderSplit
        open
        onOpenChange={noop}
        onSave={onSave}
        rule={{
          id: 'r-1',
          name: '旧名称',
          enabled: true,
          trigger: { trigger_type: 'manual' },
          actions: [{ type: 'notify', message: 'Rule triggered', severity: 'info' }],
        } as never}
        resources={{
          devices: [],
          deviceTypes: [],
          extensions: [],
          extensionDataSources: [],
          transformDataSources: [],
          messageChannels: [],
        }}
      />,
    )
    const overlay = document.querySelector('.fixed.inset-0') as HTMLElement
    const nameInput = overlay.querySelector('#rule-name') as HTMLInputElement
    await waitFor(() => expect(nameInput.value).toBe('旧名称')) // restore ran
    fireEvent.change(nameInput, { target: { value: '高温告警' } })

    fireEvent.click(screen.getByRole('button', { name: /save/ }))
    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1))
    const rule = onSave.mock.calls[0][0]
    expect(rule.id).toBe('r-1') // edit, not accidental create
    expect(rule.name).toBe('高温告警')
    expect(rule.trigger).toEqual({ trigger_type: 'manual' })
    expect(rule.actions).toEqual([
      { type: 'notify', message: 'Rule triggered', severity: 'info' },
    ])
  })

  it('an action this editor does not know survives an edit and save', async () => {
    // The editor used to fold every unrecognised action type onto a hardcoded
    // notify ("Rule triggered"). A rule created through the API/CLI — e.g. one
    // carrying the M2-4 `run_operator` action, which this builder has no form
    // for — was therefore rewritten the moment it was opened, and saving
    // destroyed the original action. Preserve what we cannot render.
    const onSave = vi.fn().mockResolvedValue(undefined)
    const operatorAction = { type: 'run_operator', agent_id: 'cam01-view' }
    render(
      <SimpleRuleBuilderSplit
        open
        onOpenChange={noop}
        onSave={onSave}
        rule={{
          id: 'r-9',
          name: '运行算子',
          enabled: true,
          trigger: { trigger_type: 'manual' },
          actions: [operatorAction],
        } as never}
        resources={{
          devices: [],
          deviceTypes: [],
          extensions: [],
          extensionDataSources: [],
          transformDataSources: [],
          messageChannels: [],
        }}
      />,
    )
    const overlay = document.querySelector('.fixed.inset-0') as HTMLElement
    const nameInput = overlay.querySelector('#rule-name') as HTMLInputElement
    await waitFor(() => expect(nameInput.value).toBe('运行算子')) // restore ran

    fireEvent.click(screen.getByRole('button', { name: /save/ }))
    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1))

    expect(onSave.mock.calls[0][0].actions).toEqual([operatorAction])
  })

  it('round-trips system, ai, transport_connected, and extension __online rule conditions cleanly', async () => {
    const onSave = vi.fn().mockResolvedValue(undefined)
    render(
      <SimpleRuleBuilderSplit
        open
        onOpenChange={noop}
        onSave={onSave}
        rule={{
          id: 'r-sys',
          name: '复合状态规则',
          enabled: true,
          cooldown: 0,
          trigger: { trigger_type: 'data_change' },
          condition: {
            condition_type: 'logical',
            operator: 'and',
            conditions: [
              { condition_type: 'comparison', source: 'system:host:cpu_usage', operator: '>', threshold: 85 },
              { condition_type: 'comparison', source: 'ai:agent-1:risk_score', operator: '>', threshold: 0.7 },
              { condition_type: 'comparison', source: 'device:dev-1:__transport_connected', operator: '==', threshold: 0 },
              { condition_type: 'comparison', source: 'extension:ext-1:__online', operator: '==', threshold: 0 },
            ],
          },
          actions: [{ type: 'notify', message: 'Alert', severity: 'warning' }],
        } as never}
        resources={{
          devices: [{ id: 'dev-1', name: 'Sensor 1', device_type: 'sensor', metrics: [], commands: [], online: true }],
          deviceTypes: [],
          extensions: [{ id: 'ext-1', name: 'Weather Ext', metrics: [], commands: [] } as never],
          extensionDataSources: [],
          transformDataSources: [],
          systemDataSources: [
            { id: 'system:host:cpu_usage', source_type: 'system', source_name: 'host', source_display_name: 'Host System', field: 'cpu_usage', field_display_name: 'CPU Usage', data_type: 'float', unit: '%' },
          ],
          aiDataSources: [
            { id: 'ai:agent-1:risk_score', source_type: 'ai', source_name: 'agent-1', source_display_name: 'Inspector', field: 'risk_score', field_display_name: 'risk_score', data_type: 'float' },
          ],
          messageChannels: [],
        }}
      />,
    )
    const overlay = document.querySelector('.fixed.inset-0') as HTMLElement
    const nameInput = overlay.querySelector('#rule-name') as HTMLInputElement
    await waitFor(() => expect(nameInput.value).toBe('复合状态规则'))

    fireEvent.click(screen.getByRole('button', { name: /save/ }))
    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1))

    const saved = onSave.mock.calls[0][0]
    expect(saved.condition).toEqual({
      condition_type: 'logical',
      operator: 'and',
      conditions: [
        { condition_type: 'comparison', source: 'system:host:cpu_usage', operator: '>', threshold: 85 },
        { condition_type: 'comparison', source: 'ai:agent-1:risk_score', operator: '>', threshold: 0.7 },
        { condition_type: 'comparison', source: 'device:dev-1:__transport_connected', operator: '==', threshold: 0 },
        { condition_type: 'comparison', source: 'extension:ext-1:__online', operator: '==', threshold: 0 },
      ],
    })
  })

  it('edit mode keeps system and ai conditions visible and intact when resources have not loaded yet', async () => {
    const onSave = vi.fn().mockResolvedValue(undefined)
    render(
      <SimpleRuleBuilderSplit
        open
        onOpenChange={noop}
        onSave={onSave}
        rule={{
          id: 'r-pending-res',
          name: '延迟加载条件',
          enabled: true,
          trigger: { trigger_type: 'data_change' },
          condition: {
            condition_type: 'logical',
            operator: 'and',
            conditions: [
              { condition_type: 'comparison', source: 'system:host:cpu_usage', operator: '>', threshold: 90 },
              { condition_type: 'comparison', source: 'ai:deleted-agent:score', operator: '<', threshold: 0.3 },
            ],
          },
          actions: [{ type: 'notify', message: 'Alert', severity: 'info' }],
        } as never}
        resources={{
          devices: [],
          deviceTypes: [],
          extensions: [],
          extensionDataSources: [],
          transformDataSources: [],
          systemDataSources: [],
          aiDataSources: [],
          messageChannels: [],
        }}
      />,
    )
    const overlay = document.querySelector('.fixed.inset-0') as HTMLElement
    const nameInput = overlay.querySelector('#rule-name') as HTMLInputElement
    await waitFor(() => expect(nameInput.value).toBe('延迟加载条件'))

    expect(within(overlay).queryByText('selectSystemFirst')).not.toBeInTheDocument()
    expect(within(overlay).queryByText('selectAiAgentFirst')).not.toBeInTheDocument()
    expect(within(overlay).getAllByText('cpu_usage').length).toBeGreaterThan(0)
    expect(within(overlay).getAllByText('score').length).toBeGreaterThan(0)

    fireEvent.click(screen.getByRole('button', { name: /save/ }))
    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1))
    expect(onSave.mock.calls[0][0].condition).toEqual({
      condition_type: 'logical',
      operator: 'and',
      conditions: [
        { condition_type: 'comparison', source: 'system:host:cpu_usage', operator: '>', threshold: 90 },
        { condition_type: 'comparison', source: 'ai:deleted-agent:score', operator: '<', threshold: 0.3 },
      ],
    })
  })

  it('clears stale threshold_value when editing a numeric condition threshold', async () => {
    const onSave = vi.fn().mockResolvedValue(undefined)
    render(
      <SimpleRuleBuilderSplit
        open
        onOpenChange={noop}
        onSave={onSave}
        rule={{
          id: 'r-stale-tv',
          name: '数值阈值编辑',
          enabled: true,
          trigger: { trigger_type: 'data_change' },
          condition: {
            condition_type: 'comparison',
            source: 'system:host:cpu_usage',
            operator: '>',
            threshold: 50,
            threshold_value: 'stale-text',
          },
          actions: [{ type: 'notify', message: 'Alert', severity: 'info' }],
        } as never}
        resources={{
          devices: [],
          deviceTypes: [],
          extensions: [],
          extensionDataSources: [],
          transformDataSources: [],
          systemDataSources: [
            { id: 'system:host:cpu_usage', source_type: 'system', source_name: 'host', source_display_name: 'Host', field: 'cpu_usage', field_display_name: 'CPU Usage', data_type: 'float' },
          ],
          aiDataSources: [],
          messageChannels: [],
        }}
      />,
    )
    const overlay = document.querySelector('.fixed.inset-0') as HTMLElement
    const nameInput = overlay.querySelector('#rule-name') as HTMLInputElement
    await waitFor(() => expect(nameInput.value).toBe('数值阈值编辑'))

    const thresholdInput = Array.from(overlay.querySelectorAll('input[type="number"]'))
      .find(el => (el as HTMLInputElement).value === '50') as HTMLInputElement
    expect(thresholdInput).toBeTruthy()
    fireEvent.change(thresholdInput, { target: { value: '75' } })

    fireEvent.click(screen.getByRole('button', { name: /save/ }))
    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1))
    expect(onSave.mock.calls[0][0].condition).toEqual({
      condition_type: 'comparison',
      source: 'system:host:cpu_usage',
      operator: '>',
      threshold: 75,
    })
  })

  it('renders the device command parameter form for an execute action', async () => {
    render(
      <SimpleRuleBuilderSplit
        open
        onOpenChange={noop}
        onSave={noopAsync}
        rule={{
          id: 'r-cmd',
          name: '抓拍',
          enabled: true,
          trigger: { trigger_type: 'manual' },
          actions: [{
            type: 'execute',
            target: 'cam-1',
            target_type: 'device',
            command: 'capture',
            params: { mode: 'manual', exposure: 5 },
          }],
        } as never}
        resources={{
          devices: [{
            id: 'cam-1',
            name: '门口相机',
            device_type: 'ne301',
            commands: [{ name: 'capture', description: 'Capture' }],
            online: true,
          }],
          deviceTypes: [{
            device_type: 'ne301',
            name: 'NE301',
            description: '',
            categories: [],
            commands: [{
              name: 'capture',
              display_name: '抓拍',
              parameters: [
                {
                  name: 'mode',
                  display_name: '拍摄模式',
                  data_type: { enum: ['auto', 'manual'] },
                  required: true,
                  help_text: '选择曝光模式',
                },
                {
                  name: 'exposure',
                  display_name: '曝光时间',
                  data_type: 'integer',
                  min: 1,
                  max: 30,
                  unit: 's',
                  required: true,
                },
              ],
            }],
          }] as never,
          extensions: [],
          extensionDataSources: [],
          transformDataSources: [],
          messageChannels: [],
        }}
      />,
    )
    const overlay = document.querySelector('.fixed.inset-0') as HTMLElement
    await waitFor(() => expect(within(overlay).getByText('拍摄模式')).toBeInTheDocument())
    expect(within(overlay).getByText('曝光时间')).toBeInTheDocument()
    expect(within(overlay).getByText('选择曝光模式')).toBeInTheDocument()
    expect(within(overlay).getByPlaceholderText('1 ~ 30 s')).toHaveValue(5)
  })
})

describe('TransformBuilderSplit', () => {
  const devices = [{ id: 'dev-1', name: '温度传感器', device_type: 'sensor' }]

  it('renders with the transform form when open', () => {
    render(
      <TransformBuilderSplit
        open
        onOpenChange={noop}
        transform={null}
        devices={devices}
        onSave={noop}
      />,
    )
    const heading = screen.getByRole('heading', { level: 1 })
    expect(heading.textContent).toContain('title') // tBuilder('title') key fallback
  })

  it('editing an existing transform pre-fills its name', () => {
    render(
      <TransformBuilderSplit
        open
        onOpenChange={noop}
        transform={{
          id: 't1',
          name: '温度均值',
          scope: 'global',
          js_code: 'return 1',
          output_metrics: [],
          enabled: true,
        } as never}
        devices={devices}
        onSave={noop}
      />,
    )
    const overlay = document.querySelector('.fixed.inset-0') as HTMLElement
    const input = overlay.querySelector('input') as HTMLInputElement
    expect(input?.value).toBe('温度均值')
  })

  it('switches to the extension tab without throwing React.Children.only', async () => {
    const listAllDataSourcesSpy = vi.spyOn(api, 'listAllDataSources').mockResolvedValue([])
    const listExtensionsSpy = vi.spyOn(api, 'listExtensions').mockResolvedValue([])
    try {
      render(
        <TransformBuilderSplit
          open
          onOpenChange={noop}
          transform={null}
          devices={devices}
          onSave={noop}
        />,
      )
      const overlay = document.querySelector('.fixed.inset-0') as HTMLElement
      const extensionTab = await waitFor(() =>
        within(overlay).getByRole('button', { name: /transformBuilder\.extension$/ })
      )
      fireEvent.click(extensionTab)
      expect(within(overlay).getByRole('button', { name: /selectSources/ })).toBeInTheDocument()
    } finally {
      listAllDataSourcesSpy.mockRestore()
      listExtensionsSpy.mockRestore()
    }
  })
})
