import type { LlmBackendInstance, SystemOneStatsResponse } from '@/types'

export interface SysOnePillarMeta {
  key: string
  labelKey: string
  minThreshold: number
  maxThreshold: number
}

export const SYSONE_PILLAR_META: ReadonlyArray<SysOnePillarMeta> = [
  { key: 'alert_triage', labelKey: 'plugins:llm.pillarAlertTriage', minThreshold: 0.5, maxThreshold: 0.95 },
  { key: 'patrol_gate', labelKey: 'plugins:llm.pillarPatrolGate', minThreshold: 0.05, maxThreshold: 0.6 },
  { key: 'injection_guard', labelKey: 'plugins:llm.pillarInjectionGuard', minThreshold: 0.25, maxThreshold: 0.95 },
  { key: 'skill_routing', labelKey: 'plugins:llm.pillarSkillRouting', minThreshold: 0.35, maxThreshold: 0.95 },
  { key: 'stop_gate', labelKey: 'plugins:llm.pillarStopGate', minThreshold: 0.5, maxThreshold: 0.99 },
  { key: 'device_discovery', labelKey: 'plugins:llm.pillarDeviceDiscovery', minThreshold: 0.35, maxThreshold: 0.95 },
  { key: 'memory_gate', labelKey: 'plugins:llm.pillarMemoryGate', minThreshold: 0.2, maxThreshold: 0.85 },
  { key: 'confirm_intent', labelKey: 'plugins:llm.pillarConfirmIntent', minThreshold: 0.7, maxThreshold: 0.99 },
  { key: 'im_agent_routing', labelKey: 'plugins:llm.pillarImAgentRouting', minThreshold: 0.3, maxThreshold: 0.95 },
  { key: 'im_outreach_gate', labelKey: 'plugins:llm.pillarImOutreachGate', minThreshold: 0.35, maxThreshold: 0.95 },
  { key: 'vision_fastpath', labelKey: 'plugins:llm.pillarVisionFastpath', minThreshold: 0.1, maxThreshold: 0.95 },
]

export const PILLAR_BOUNDS_BY_KEY: Record<string, { min: number; max: number }> = Object.fromEntries(
  SYSONE_PILLAR_META.map((m) => [m.key, { min: m.minThreshold, max: m.maxThreshold }]),
)

export interface PillarDraft {
  threshold: string
  timeoutMs: string
}

export function formatThresholdDraft(value?: number | null): string {
  return typeof value === 'number' && Number.isFinite(value)
    ? String(Number(value.toFixed(3)))
    : ''
}

export function buildPillarDrafts(
  pillarsConfig?: SystemOneStatsResponse['pillars_config'],
): Record<string, PillarDraft> {
  const drafts: Record<string, PillarDraft> = {}
  if (!pillarsConfig) return drafts
  for (const [k, cfg] of Object.entries(pillarsConfig)) {
    drafts[k] = {
      threshold: formatThresholdDraft(cfg.threshold),
      timeoutMs: String(cfg.timeout_ms ?? ''),
    }
  }
  return drafts
}

export function isNotFoundError(err: unknown): boolean {
  if (!err || typeof err !== 'object') return false
  const e = err as { status?: number; statusCode?: number; message?: string }
  if (e.status === 404 || e.statusCode === 404) return true
  return typeof e.message === 'string' && /\b404\b|not found/i.test(e.message)
}

/**
 * Pick the default external decision backend matching backend
 * `LlmBackendInstanceManager::resolve_decision_runtime(None)`:
 * non-builtin instances with `capabilities.decision`, sorted by `id` ascending.
 */
export function selectDefaultExternalDecisionInstance(
  instances: LlmBackendInstance[],
): LlmBackendInstance | null {
  const candidates = instances
    .filter((i) => !i.is_builtin && Boolean(i.capabilities?.decision))
    .sort((a, b) => a.id.localeCompare(b.id))
  return candidates[0] ?? null
}
