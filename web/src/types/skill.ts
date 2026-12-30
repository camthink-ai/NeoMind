export interface SkillSummary {
  id: string
  name: string
  description?: string
  summary?: string
  aliases?: string[]
  category: string
  origin: string
  source_extension_id?: string | null
  priority: number
  token_budget: number
  keywords: string[]
  body_length: number
  hit_count?: number
  last_used_at?: number | null
}

export interface SkillDetail extends SkillSummary {
  not_for?: string[]
  tool_targets: ToolTargetInfo[]
  anti_trigger_keywords: string[]
  body: string
}

export interface ToolTargetInfo {
  tool: string
  actions: string[]
}

export interface SkillListResponse {
  skills: SkillSummary[]
  total: number
}

export interface SkillLintIssue {
  code: string
  severity: 'error' | 'warning' | string
  message: string
}

export interface MatchResult {
  skill_id: string
  skill_name: string
  origin: string
  score: number
  bm25_score: number
  matched_keywords: string[]
  matched_phrases: string[]
  anti_triggered_keywords: string[]
  included_in_budget: boolean
  body_preview: string
  reranked_by_sysone?: boolean
}

export interface MatchTestResponse {
  query: string
  matches: MatchResult[]
  excluded_by_anti_trigger: MatchResult[]
}

export interface ValidateSkillResponse {
  valid: boolean
  parse_error: string | null
  issues: SkillLintIssue[]
  warnings: string[]
  metadata: SkillSummary | null
}

export interface CreateSkillRequest {
  content: string
}
