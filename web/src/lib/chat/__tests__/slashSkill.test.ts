import { describe, it, expect } from 'vitest'
import type { SkillSummary } from '@/types/skill'
import {
  applySelectedSkillToSendPayload,
  buildCreateSkillStarterPrompt,
  extractLeadingSkillFromContentNodes,
  filterSlashSkills,
  filterSlashSkillsByOrigin,
  matchesCreateSkillAction,
  parseLeadingSlashQuery,
  parseLeadingSlashSkillPrefix,
  sortSlashSkills,
} from '../slashSkill'

function makeSkill(overrides: Partial<SkillSummary> = {}): SkillSummary {
  return {
    id: 'daily-inspection',
    name: '每日巡检指南',
    description: '按流程检查离线设备与最近告警',
    summary: '设备离线与告警每日巡检 SOP',
    aliases: ['inspection-sop'],
    category: 'device',
    origin: 'user',
    priority: 80,
    token_budget: 1200,
    keywords: ['巡检', '离线'],
    body_length: 200,
    ...overrides,
  }
}

describe('parseLeadingSlashQuery', () => {
  it('matches start-of-message slash tokens including leading spaces', () => {
    expect(parseLeadingSlashQuery('/', false, false)).toBe('')
    expect(parseLeadingSlashQuery('/daily', false, false)).toBe('daily')
    expect(parseLeadingSlashQuery('/巡检', false, false)).toBe('巡检')
    expect(parseLeadingSlashQuery('  /daily-inspection', false, false)).toBe(
      'daily-inspection',
    )
  })

  it('rejects file paths, mid-sentence slashes, and spaced arguments', () => {
    expect(parseLeadingSlashQuery('/Users/a/b.png', false, false)).toBeNull()
    expect(parseLeadingSlashQuery('/api/devices', false, false)).toBeNull()
    expect(parseLeadingSlashQuery('http://127.0.0.1/api', false, false)).toBeNull()
    expect(parseLeadingSlashQuery('比例 3/5 完成', false, false)).toBeNull()
    expect(parseLeadingSlashQuery('/daily extra args', false, false)).toBeNull()
  })

  it('returns null when references already exist, but allows switching when a skill is selected', () => {
    expect(parseLeadingSlashQuery('/daily', true, false)).toBeNull()
    expect(parseLeadingSlashQuery('/daily', false, true)).toBe('daily')
    expect(parseLeadingSlashQuery('/', false, true)).toBe('')
  })
})

describe('filterSlashSkills', () => {
  const skills = [
    makeSkill(),
    makeSkill({
      id: 'rule-audit',
      name: '规则误报排查',
      summary: '检查规则条件阈值和历史触发记录',
      description: '排查频繁告警',
      aliases: ['audit'],
      keywords: ['误报'],
    }),
  ]

  it('matches case-insensitively by id, name, alias, summary, and keyword', () => {
    expect(filterSlashSkills(skills, '')).toHaveLength(2)
    expect(filterSlashSkills(skills, 'DAILY')).toHaveLength(1)
    expect(filterSlashSkills(skills, '误报')).toHaveLength(1)
    expect(filterSlashSkills(skills, 'inspection-sop')).toHaveLength(1)
    expect(filterSlashSkills(skills, 'threshold')).toHaveLength(0)
    expect(filterSlashSkills(skills, '阈值')).toHaveLength(1)
  })

  it('sorts user skills before builtin skills and filters by origin', () => {
    const sys = makeSkill({ id: 'device-onboarding', name: '设备接入', origin: 'builtin' })
    const usr = makeSkill({ id: 'daily-inspection', name: '每日巡检', origin: 'user' })
    const sorted = sortSlashSkills([sys, usr])
    expect(sorted.map((s) => s.id)).toEqual(['daily-inspection', 'device-onboarding'])
    expect(filterSlashSkillsByOrigin(sorted, 'all')).toHaveLength(2)
    expect(filterSlashSkillsByOrigin(sorted, 'user').map((s) => s.id)).toEqual(['daily-inspection'])
    expect(filterSlashSkillsByOrigin(sorted, 'builtin').map((s) => s.id)).toEqual(['device-onboarding'])
  })
})

describe('matchesCreateSkillAction & starter', () => {
  it('matches create keywords in Chinese and English', () => {
    expect(matchesCreateSkillAction('')).toBe(true)
    expect(matchesCreateSkillAction('create')).toBe(true)
    expect(matchesCreateSkillAction('创建')).toBe(true)
    expect(matchesCreateSkillAction('技能')).toBe(true)
    expect(matchesCreateSkillAction('daily')).toBe(false)
    expect(buildCreateSkillStarterPrompt(true)).toContain('Skill')
  })
})

describe('applySelectedSkillToSendPayload', () => {
  const skill = makeSkill()

  it('passes through text unchanged when no skill is selected', () => {
    const out = applySelectedSkillToSendPayload({
      skill: null,
      trimmedInput: '查看设备状态',
      isZh: true,
    })
    expect(out.message).toBe('查看设备状态')
  })

  it('prefixes non-empty input and preserves inline @ contentNodes order', () => {
    const out = applySelectedSkillToSendPayload({
      skill,
      trimmedInput: '@温室传感器 重点检查离线时间',
      contentNodes: [
        {
          kind: 'reference',
          type: 'device',
          id: 'dev-1',
          labelSnapshot: '温室传感器',
        },
        { kind: 'text', text: ' 重点检查离线时间' },
      ],
      isZh: true,
    })
    expect(out.message).toBe('/daily-inspection @温室传感器 重点检查离线时间')
    expect(out.contentNodes).toEqual([
      { kind: 'text', text: '/daily-inspection ' },
      {
        kind: 'reference',
        type: 'device',
        id: 'dev-1',
        labelSnapshot: '温室传感器',
      },
      { kind: 'text', text: ' 重点检查离线时间' },
    ])
  })

  it('merges prefix into an existing leading text contentNode without adding a node', () => {
    const out = applySelectedSkillToSendPayload({
      skill,
      trimmedInput: '分析 @温室传感器 异常',
      contentNodes: [
        { kind: 'text', text: '分析 ' },
        {
          kind: 'reference',
          type: 'device',
          id: 'dev-1',
          labelSnapshot: '温室传感器',
        },
        { kind: 'text', text: ' 异常' },
      ],
      isZh: true,
    })
    expect(out.message).toBe('/daily-inspection 分析 @温室传感器 异常')
    expect(out.contentNodes).toEqual([
      { kind: 'text', text: '/daily-inspection 分析 ' },
      {
        kind: 'reference',
        type: 'device',
        id: 'dev-1',
        labelSnapshot: '温室传感器',
      },
      { kind: 'text', text: ' 异常' },
    ])
  })

  it('synthesizes a clean prompt when user sends with skill pill alone', () => {
    const out = applySelectedSkillToSendPayload({
      skill,
      trimmedInput: '',
      isZh: true,
    })
    expect(out.message).toBe('/daily-inspection 请按「每日巡检指南」技能执行')
    expect(out.contentNodes).toBeUndefined()
  })
})

describe('parseLeadingSlashSkillPrefix & extractLeadingSkillFromContentNodes', () => {
  const daily = makeSkill()
  const skillsById = new Map<string, SkillSummary>([[daily.id, daily]])

  it('parses leading /skill-id tokens and rejects filesystem paths', () => {
    expect(parseLeadingSlashSkillPrefix('/daily-inspection 检查离线设备')).toEqual({
      skillId: 'daily-inspection',
      rest: '检查离线设备',
    })
    expect(parseLeadingSlashSkillPrefix('  /daily-inspection')).toEqual({
      skillId: 'daily-inspection',
      rest: '',
    })
    expect(parseLeadingSlashSkillPrefix('/Users/a/b.png')).toBeNull()
    expect(parseLeadingSlashSkillPrefix('/api/devices')).toBeNull()
    expect(parseLeadingSlashSkillPrefix('检查 /daily-inspection')).toBeNull()
  })

  it('extracts skill binding and strips prefix from plain, mention, and default-trigger nodes', () => {
    // Plain text
    expect(
      extractLeadingSkillFromContentNodes(
        [{ kind: 'text', text: '/daily-inspection 检查离线设备' }],
        skillsById,
      ),
    ).toEqual({
      skill: daily,
      nodes: [{ kind: 'text', text: '检查离线设备' }],
    })

    // @reference preserved after stripping prefix
    expect(
      extractLeadingSkillFromContentNodes(
        [
          { kind: 'text', text: '/daily-inspection ' },
          {
            kind: 'reference',
            type: 'device',
            id: 'dev-1',
            labelSnapshot: '温室传感器',
          },
          { kind: 'text', text: ' 异常' },
        ],
        skillsById,
      ),
    ).toEqual({
      skill: daily,
      nodes: [
        {
          kind: 'reference',
          type: 'device',
          id: 'dev-1',
          labelSnapshot: '温室传感器',
        },
        { kind: 'text', text: ' 异常' },
      ],
    })

    // Default synthesized prompt restores empty input + skill pill
    expect(
      extractLeadingSkillFromContentNodes(
        [{ kind: 'text', text: '/daily-inspection 请按「每日巡检指南」技能执行' }],
        skillsById,
      ),
    ).toEqual({
      skill: daily,
      nodes: [],
    })

    // Unknown /foo leaves nodes unchanged and returns null skill
    const unknownNodes = [{ kind: 'text' as const, text: '/unknown-cmd hello' }]
    expect(extractLeadingSkillFromContentNodes(unknownNodes, skillsById)).toEqual({
      skill: null,
      nodes: unknownNodes,
    })

    // Path leaves nodes unchanged
    const pathNodes = [{ kind: 'text' as const, text: '/Users/a/b hello' }]
    expect(extractLeadingSkillFromContentNodes(pathNodes, skillsById)).toEqual({
      skill: null,
      nodes: pathNodes,
    })
  })
})
