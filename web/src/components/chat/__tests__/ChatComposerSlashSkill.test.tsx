import { useState } from 'react'
import { describe, it, expect, vi, beforeEach } from 'vitest'
import { render, screen, fireEvent, waitFor } from '@testing-library/react'
import type { ChatContentNode, ChatReference } from '@/types'
import type { SkillSummary } from '@/types/skill'
import { ChatComposer } from '../ChatComposer'

const mockListSkills = vi.fn()

vi.mock('@/lib/api', () => ({
  api: {
    listSkills: (...args: unknown[]) => mockListSkills(...args),
  },
}))

vi.mock('react-i18next', async (importOriginal) => {
  const actual = await importOriginal<typeof import('react-i18next')>()
  return {
    ...actual,
    useTranslation: () => ({
      t: (_k: string, d?: string | { defaultValue?: string; name?: string }) => {
        if (typeof d === 'string') return d
        if (d && typeof d === 'object' && d.defaultValue) {
          return d.defaultValue.replace('{{name}}', d.name ?? '')
        }
        return _k
      },
      i18n: { language: 'zh-CN' },
    }),
  }
})

const mockSkills: SkillSummary[] = [
  {
    id: 'device-onboarding',
    name: 'Device Onboarding Guide',
    description: 'Register devices and verify telemetry arrival.',
    summary: '设备接入与指令排查引导',
    aliases: ['device'],
    category: 'device',
    origin: 'builtin',
    priority: 100,
    token_budget: 1400,
    keywords: ['device'],
    body_length: 400,
  },
  {
    id: 'daily-inspection',
    name: '每日巡检指南',
    description: '按流程检查离线设备与最近告警',
    summary: '设备离线与告警每日巡检 SOP',
    aliases: ['inspection'],
    category: 'device',
    origin: 'user',
    priority: 80,
    token_budget: 1200,
    keywords: ['巡检'],
    body_length: 180,
  },
]

function ControlledComposer({
  onSendSpy = vi.fn(),
  withMentions = false,
}: {
  onSendSpy?: () => void
  withMentions?: boolean
}) {
  const [value, setValue] = useState('')
  const [selectedSkill, setSelectedSkill] = useState<SkillSummary | null>(null)
  const [references, setReferences] = useState<ChatReference[]>([])
  const [contentNodes, setContentNodes] = useState<ChatContentNode[]>([])

  return (
    <ChatComposer
      value={value}
      onChange={setValue}
      onSend={onSendSpy}
      selectedSkill={selectedSkill}
      onSelectedSkillChange={setSelectedSkill}
      references={withMentions ? references : undefined}
      onReferencesChange={withMentions ? setReferences : undefined}
      contentNodes={withMentions ? contentNodes : undefined}
      onContentNodesChange={withMentions ? setContentNodes : undefined}
    />
  )
}

describe('ChatComposer slash skill workflow', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    mockListSkills.mockResolvedValue({
      skills: mockSkills,
      total: mockSkills.length,
      page: 1,
      page_size: 100,
      total_pages: 1,
    })
  })

  it('opens slash skill listbox on leading / with both custom and system skills and ignores file paths', async () => {
    render(<ControlledComposer />)
    const ta = screen.getByRole('textbox') as HTMLTextAreaElement

    fireEvent.change(ta, { target: { value: '/' } })

    await waitFor(() => {
      expect(screen.getByRole('listbox', { name: '技能工作流' })).toBeTruthy()
    })
    expect(mockListSkills).toHaveBeenCalledWith(1, 100, undefined, {
      skipErrorToast: true,
    })
    // User skill sorts before system skill and both badges render
    const options = screen.getAllByRole('option')
    expect(options[0].textContent).toContain('每日巡检指南')
    expect(options[0].textContent).toContain('自定义')
    expect(options[1].textContent).toContain('Device Onboarding Guide')
    expect(options[1].textContent).toContain('系统')
    expect(screen.getByText('创建新技能')).toBeTruthy()

    // Filter tabs switch cleanly between 系统 and 我的
    fireEvent.click(screen.getByRole('tab', { name: '系统' }))
    expect(screen.queryByText('每日巡检指南')).toBeNull()
    expect(screen.getByText('Device Onboarding Guide')).toBeTruthy()
    expect(screen.queryByText('创建新技能')).toBeNull()

    fireEvent.click(screen.getByRole('tab', { name: '我的' }))
    expect(screen.getByText('每日巡检指南')).toBeTruthy()
    expect(screen.queryByText('Device Onboarding Guide')).toBeNull()
    expect(screen.getByText('创建新技能')).toBeTruthy()

    // Typing a filesystem path must close and not stay in slash menu
    fireEvent.change(ta, { target: { value: '/Users/a/b.png' } })
    await waitFor(() => {
      expect(screen.queryByRole('listbox', { name: '技能工作流' })).toBeNull()
    })
  })

  it('selects a system skill into a pill marked 系统', async () => {
    render(<ControlledComposer />)
    fireEvent.click(screen.getByLabelText('调用技能 (/)'))
    await waitFor(() => {
      expect(screen.getByText('Device Onboarding Guide')).toBeTruthy()
    })
    fireEvent.click(screen.getByText('Device Onboarding Guide'))

    const pill = await waitFor(() => screen.getByTestId('selected-skill-pill'))
    expect(pill.textContent).toContain('/Device Onboarding Guide')
    expect(pill.textContent).toContain('系统')
  })

  it('selects a skill into a pill, enables send on empty text, and removes via Backspace/X', async () => {
    const onSend = vi.fn()
    const { container } = render(<ControlledComposer onSendSpy={onSend} />)
    const ta = screen.getByRole('textbox') as HTMLTextAreaElement

    fireEvent.change(ta, { target: { value: '/daily' } })
    await waitFor(() => {
      expect(screen.getByText('每日巡检指南')).toBeTruthy()
    })

    fireEvent.click(screen.getByText('每日巡检指南'))

    await waitFor(() => {
      expect(screen.getByTestId('selected-skill-pill')).toBeTruthy()
    })
    expect(ta.value).toBe('')

    // Send button is enabled when skill pill is active even with empty text
    const sendBtns = Array.from(container.querySelectorAll('button'))
    const sendBtn = sendBtns[sendBtns.length - 1]
    expect(sendBtn.disabled).toBe(false)
    fireEvent.click(sendBtn)
    expect(onSend).toHaveBeenCalledTimes(1)

    // Backspace on empty input removes the skill pill
    fireEvent.keyDown(ta, { key: 'Backspace' })
    expect(screen.queryByTestId('selected-skill-pill')).toBeNull()

    // Re-select via toolbar button and remove via X button
    fireEvent.click(screen.getByLabelText('调用技能 (/)'))
    await waitFor(() => {
      expect(screen.getByText('每日巡检指南')).toBeTruthy()
    })
    fireEvent.click(screen.getByText('每日巡检指南'))
    await waitFor(() => {
      expect(screen.getByTestId('selected-skill-pill')).toBeTruthy()
    })
    fireEvent.click(screen.getByLabelText('移除技能 每日巡检指南'))
    expect(screen.queryByTestId('selected-skill-pill')).toBeNull()
  })

  it('populates create-skill starter prompt when selecting /create-skill', async () => {
    render(<ControlledComposer />)
    const ta = screen.getByRole('textbox') as HTMLTextAreaElement

    fireEvent.change(ta, { target: { value: '/' } })
    await waitFor(() => {
      expect(screen.getByText('创建新技能')).toBeTruthy()
    })

    fireEvent.click(screen.getByText('创建新技能'))

    await waitFor(() => {
      expect(ta.value).toBe('帮我创建一个自定义技能（Skill）：')
    })
    expect(screen.queryByTestId('selected-skill-pill')).toBeNull()
  })

  it('works cleanly with TipTap InlineMentionEditor enabled', async () => {
    render(<ControlledComposer withMentions={true} />)
    const editor = await waitFor(() => screen.getByRole('textbox'))

    // Simulate opening via toolbar in TipTap mode
    fireEvent.click(screen.getByLabelText('调用技能 (/)'))
    await waitFor(() => {
      expect(screen.getByRole('listbox', { name: '技能工作流' })).toBeTruthy()
    })

    fireEvent.click(screen.getByText('每日巡检指南'))
    await waitFor(() => {
      expect(screen.getByTestId('selected-skill-pill')).toBeTruthy()
    })
    expect(editor).toBeTruthy()
  })

  it('allows switching an already-selected skill via / toolbar button or leading / query', async () => {
    render(<ControlledComposer />)
    const ta = screen.getByRole('textbox') as HTMLTextAreaElement

    fireEvent.click(screen.getByLabelText('调用技能 (/)'))
    await waitFor(() => expect(screen.getByText('每日巡检指南')).toBeTruthy())
    fireEvent.click(screen.getByText('每日巡检指南'))

    const pill1 = await waitFor(() => screen.getByTestId('selected-skill-pill'))
    expect(pill1.textContent).toContain('/每日巡检指南')

    // Toolbar / button stays enabled so user can switch directly while keeping typed text
    fireEvent.change(ta, { target: { value: '检查设备离线' } })
    const slashBtn = screen.getByLabelText('调用技能 (/)') as HTMLButtonElement
    expect(slashBtn.disabled).toBe(false)
    fireEvent.click(slashBtn)
    await waitFor(() => expect(screen.getByText('Device Onboarding Guide')).toBeTruthy())
    fireEvent.click(screen.getByText('Device Onboarding Guide'))

    const pill2 = await waitFor(() => screen.getByTestId('selected-skill-pill'))
    expect(pill2.textContent).toContain('/Device Onboarding Guide')
    expect(ta.value).toBe('检查设备离线')

    // Typing /daily directly when a skill is already selected also opens the switcher
    fireEvent.change(ta, { target: { value: '/daily' } })
    await waitFor(() => expect(screen.getByText('每日巡检指南')).toBeTruthy())
    fireEvent.click(screen.getByText('每日巡检指南'))

    const pill3 = await waitFor(() => screen.getByTestId('selected-skill-pill'))
    expect(pill3.textContent).toContain('/每日巡检指南')
    expect(ta.value).toBe('')
  })

  it('keeps selected skill pill visible and removable on mobile even when composer is collapsed', async () => {
    const previousWidth = window.innerWidth
    Object.defineProperty(window, 'innerWidth', { configurable: true, value: 390 })
    try {
      render(<ControlledComposer />)
      fireEvent.click(screen.getByLabelText('调用技能 (/)'))
      await waitFor(() => expect(screen.getByText('每日巡检指南')).toBeTruthy())
      fireEvent.click(screen.getByText('每日巡检指南'))

      const pill = await waitFor(() => screen.getByTestId('selected-skill-pill'))
      expect(pill.parentElement?.classList.contains('hidden')).toBe(false)
      expect(pill.textContent).toContain('/每日巡检指南')

      fireEvent.click(screen.getByLabelText('移除技能 每日巡检指南'))
      expect(screen.queryByTestId('selected-skill-pill')).toBeNull()
    } finally {
      Object.defineProperty(window, 'innerWidth', { configurable: true, value: previousWidth })
    }
  })

  it('renders selected skill pill above editor inside mobile flex-col stack and keeps + image first in bottom toolbar', () => {
    const previousWidth = window.innerWidth
    Object.defineProperty(window, 'innerWidth', { configurable: true, value: 390 })
    try {
      render(
        <ChatComposer
          value=""
          onChange={vi.fn()}
          onSend={vi.fn()}
          selectedSkill={mockSkills[1]}
          onSelectedSkillChange={vi.fn()}
          attachments={[]}
          onAttachmentsChange={vi.fn()}
          supportsMultimodal={true}
        />,
      )
      const pill = screen.getByTestId('selected-skill-pill')
      const surface = pill.closest('[data-chat-composer-surface]') as HTMLElement
      expect(surface.className).toContain('flex-col')
      expect(surface.firstElementChild).toBe(pill.parentElement)
      const addImageBtn = screen.getByTitle('chat:model.addImage')
      expect(addImageBtn.className).toContain('order-[-1]')
      expect(addImageBtn.className).not.toContain('order-first')
    } finally {
      Object.defineProperty(window, 'innerWidth', { configurable: true, value: previousWidth })
    }
  })

  it('clears orphaned @references when choosing create-skill from the / toolbar menu', async () => {
    const onReferencesChange = vi.fn()
    const onContentNodesChange = vi.fn()
    const onChange = vi.fn()
    render(
      <ChatComposer
        value="看看 @温室"
        onChange={onChange}
        onSend={vi.fn()}
        selectedSkill={null}
        onSelectedSkillChange={vi.fn()}
        references={[{ type: 'device', id: 'dev-1', label: '温室' }]}
        onReferencesChange={onReferencesChange}
        contentNodes={[
          { kind: 'text', text: '看看 ' },
          { kind: 'reference', type: 'device', id: 'dev-1', labelSnapshot: '温室' },
        ]}
        onContentNodesChange={onContentNodesChange}
      />,
    )

    fireEvent.click(screen.getByLabelText('调用技能 (/)'))
    await waitFor(() => {
      expect(screen.getByText('创建新技能')).toBeTruthy()
    })
    fireEvent.click(screen.getByText('创建新技能'))

    expect(onChange).toHaveBeenCalled()
    expect(onContentNodesChange).toHaveBeenCalledWith([])
    expect(onReferencesChange).toHaveBeenCalledWith([])
  })
})
