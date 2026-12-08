import type { ChatContentNode } from '@/types'
import type { SkillSummary } from '@/types/skill'

export const CREATE_SKILL_COMMAND_ID = 'create-skill'

export type SlashSkillOriginFilter = 'all' | 'user' | 'builtin'

export function isBuiltinSkill(skill: Pick<SkillSummary, 'origin'>): boolean {
  return skill.origin === 'builtin'
}

export function filterSlashSkillsByOrigin(
  skills: SkillSummary[],
  filter: SlashSkillOriginFilter,
): SkillSummary[] {
  if (filter === 'all') return skills
  if (filter === 'builtin') return skills.filter(isBuiltinSkill)
  return skills.filter((s) => !isBuiltinSkill(s))
}

export function sortSlashSkills(skills: SkillSummary[]): SkillSummary[] {
  const custom: SkillSummary[] = []
  const builtin: SkillSummary[] = []
  for (const s of skills) {
    if (isBuiltinSkill(s)) builtin.push(s)
    else custom.push(s)
  }
  return [...custom, ...builtin]
}

const LEADING_SLASH_REGEX = /^\s*\/([^\s/]*)$/

/**
 * Extract the leading `/query` token when a slash skill workflow picker should
 * be triggered. Strictly matches start-of-message single tokens without
 * nested `/` or whitespace so file paths (`/Users/a/b.png`, `/api/devices`)
 * and mid-sentence slashes (`3/5`) never trigger the menu.
 */
export function parseLeadingSlashQuery(
  text: string,
  hasReferences: boolean,
  hasSelectedSkill: boolean,
): string | null {
  if (hasReferences || hasSelectedSkill) return null
  const match = LEADING_SLASH_REGEX.exec(text)
  return match ? match[1] : null
}

/**
 * Case-insensitive substring filter over a user skill's searchable metadata.
 */
export function filterSlashSkills(
  skills: SkillSummary[],
  query: string,
): SkillSummary[] {
  const q = query.trim().toLowerCase()
  if (!q) return skills
  return skills.filter((s) => {
    if (s.id.toLowerCase().includes(q)) return true
    if (s.name.toLowerCase().includes(q)) return true
    if (s.summary?.toLowerCase().includes(q)) return true
    if (s.description?.toLowerCase().includes(q)) return true
    if (s.aliases?.some((a) => a.toLowerCase().includes(q))) return true
    if (s.keywords?.some((k) => k.toLowerCase().includes(q))) return true
    return false
  })
}

const CREATE_SKILL_MATCH_TOKENS = [
  'create-skill',
  'create',
  'skill',
  '创建',
  '新建',
  '技能',
]

export function matchesCreateSkillAction(query: string): boolean {
  const q = query.trim().toLowerCase()
  if (!q) return true
  return CREATE_SKILL_MATCH_TOKENS.some((tok) => tok.includes(q))
}

export function buildCreateSkillStarterPrompt(isZh: boolean): string {
  return isZh
    ? '帮我创建一个自定义技能（Skill）：'
    : 'Help me create a custom Skill: '
}

export function applySelectedSkillToSendPayload({
  skill,
  trimmedInput,
  contentNodes,
  isZh,
}: {
  skill: SkillSummary | null
  trimmedInput: string
  contentNodes?: ChatContentNode[]
  isZh: boolean
}): {
  message: string
  contentNodes?: ChatContentNode[]
} {
  if (!skill) {
    return { message: trimmedInput, contentNodes }
  }

  if (trimmedInput.length > 0) {
    const prefix = `/${skill.id} `
    let nextNodes = contentNodes
    if (contentNodes && contentNodes.length > 0) {
      const first = contentNodes[0]
      nextNodes =
        first.kind === 'text'
          ? [{ kind: 'text' as const, text: `${prefix}${first.text}` }, ...contentNodes.slice(1)]
          : [{ kind: 'text' as const, text: prefix }, ...contentNodes]
    }
    return {
      message: `${prefix}${trimmedInput}`,
      contentNodes: nextNodes,
    }
  }

  return {
    message: isZh
      ? `/${skill.id} 请按「${skill.name}」技能执行`
      : `/${skill.id} Run the "${skill.name}" skill`,
    contentNodes: undefined,
  }
}
