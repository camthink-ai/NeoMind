import { describe, it, expect, beforeEach } from 'vitest'
import { render, screen } from '@testing-library/react'
import type { SkillSummary } from '@/types/skill'
import { UserMessageContent } from '../UserMessageContent'
import { resetSlashSkillsCatalogForTests } from '@/lib/chat/slashSkillCatalog'

const mockSkills: SkillSummary[] = [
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

const skillsById = new Map<string, SkillSummary>(mockSkills.map((s) => [s.id, s]))

describe('UserMessageContent slash skill chip rendering', () => {
  beforeEach(() => {
    resetSlashSkillsCatalogForTests()
  })

  it('renders a skill chip and remaining text for /skill-id messages', () => {
    render(
      <UserMessageContent
        content="/daily-inspection 查看离线设备"
        skillsById={skillsById}
      />,
    )
    const chip = screen.getByTestId('user-message-skill-chip')
    expect(chip.getAttribute('data-skill-id')).toBe('daily-inspection')
    expect(chip.textContent).toContain('/每日巡检指南')
    expect(screen.getByText('查看离线设备')).toBeTruthy()
    expect(screen.queryByText('/daily-inspection 查看离线设备')).toBeNull()
  })

  it('renders both skill chip and inline @ mention chips when contentNodes contain references', () => {
    render(
      <UserMessageContent
        content="/daily-inspection @温室传感器 异常检查"
        contentNodes={[
          { kind: 'text', text: '/daily-inspection ' },
          {
            kind: 'reference',
            type: 'device',
            id: 'dev-1',
            labelSnapshot: '温室传感器',
          },
          { kind: 'text', text: ' 异常检查' },
        ]}
        skillsById={skillsById}
      />,
    )
    const chip = screen.getByTestId('user-message-skill-chip')
    expect(chip.textContent).toContain('/每日巡检指南')
    expect(screen.getByText('温室传感器')).toBeTruthy()
    expect(screen.getByText(/异常检查/)).toBeTruthy()
  })

  it('falls back to plain markdown for unknown /commands and filesystem paths', () => {
    const { rerender } = render(
      <UserMessageContent
        content="/unknown-cmd hello"
        skillsById={skillsById}
      />,
    )
    expect(screen.queryByTestId('user-message-skill-chip')).toBeNull()
    expect(screen.getByText('/unknown-cmd hello')).toBeTruthy()

    rerender(
      <UserMessageContent
        content="/Users/shenmingming/test.txt"
        skillsById={skillsById}
      />,
    )
    expect(screen.queryByTestId('user-message-skill-chip')).toBeNull()
    expect(screen.getByText('/Users/shenmingming/test.txt')).toBeTruthy()
  })
})
