/// Runtime smoke for the api.ts split (2026-09): the barrel composes 16
/// domain modules; static checks (tsc + member-conservation script) cover
/// types, this guards the RUNTIME composition — every expected member is a
/// function on the composed object, and the legacy helper exports still
/// resolve from "@/lib/api".
import { describe, it, expect } from 'vitest'
import {
  api,
  fetchAPI,
  getApiBase,
  isTauriEnv,
  setApiBase,
  getApiKey,
  setApiKey,
  clearApiKey,
  tokenManager,
} from '@/lib/api'

describe('api surface (post-split composition)', () => {
  it('exposes the full member set — spot-check across every domain module', () => {
    // One representative member per split module (17; system has two blocks)
    const expected = [
      'get', 'post', // http
      'login', // auth
      'getDevices', // devices
      'getDraftDevices', 'getMessageChain', 'markMessageFalsePositive', // onboarding (the message API lives here)
      'listMessageChannels', // channels
      'listLlmBackends', 'runLlmDecision', // llm
      'listImBridges', // imBridges
      'getMqttStatus', // brokers
      'listSessions', // sessions
      'getDeviceTelemetrySummary', // telemetry
      'checkServerUpgrade', 'bulkAcknowledgeMessages', // system (two blocks)
      'getRule', // automation
      'listExtensionTypes', // extensions
      'listAgents', 'exportAllMemory', // agents & system memory
      'createPushTarget', // dataPush
    ]
    for (const key of expected) {
      expect(typeof (api as Record<string, unknown>)[key], `api.${key}`).toBe('function')
    }
  })

  it('keeps the legacy helper exports importable from "@/lib/api"', () => {
    expect(typeof fetchAPI).toBe('function')
    expect(typeof getApiBase).toBe('function')
    expect(typeof isTauriEnv).toBe('function')
    expect(typeof setApiBase).toBe('function')
    expect(typeof getApiKey).toBe('function')
    expect(typeof setApiKey).toBe('function')
    expect(typeof clearApiKey).toBe('function')
    expect(tokenManager).toBeTruthy()
  })

  // A ratchet, not a snapshot. The split had to conserve the pre-split member
  // set exactly, and every later addition to the surface has to be
  // acknowledged here. 266 -> 267 when the agent editor's dry-run added
  // `testAgentPreview` (bcd026fe); 267 -> 268 when the alert detail added
  // `getMessageChain` (M2-5); 268 -> 269 when the feedback loop added
  // `markMessageFalsePositive`; 269 -> 270 when the About tab added
  // `refreshDataDirUsage`, the manual recompute behind the data-directory
  // footprint — real, called members, not surface bloat. 270 -> 272 when
  // the context-card actions added `compactSession` and `clearSessionHistory`
  // (manual compaction endpoints backing the usage ring). 272 -> 273 when
  // multi-model coexistence added `switchBuiltinModel` (restart?model=, the
  // instant switch to a downloaded builtin model). 273 -> 282 when the
  // standalone llama.cpp runtime upgrade added five members (getBuiltinRuntime,
  // checkBuiltinRuntimeUpdate, upgradeBuiltinRuntime, revertBuiltinRuntime,
  // setBuiltinRuntimeVariant), the mirror layer two (getLlmSources,
  // putLlmSource), and the offline model paths two (importBuiltinModelLocal,
  // uploadBuiltinModel) — all consumed by the LLM tab / runtime dialog.
  // 282 -> 283 when the deliberate engine stop added `stopBuiltinLlm`
  // (POST /api/builtin-llm/stop, backed by the persisted stop flag).
  // 283 -> 284 when Rule detail gained `getRuleExplain`
  // (GET /api/rules/:id/explain, why-not-triggered UI).
  // 284 -> 285 when MQTT association-exception confirm landed
  // (`confirmAssociationDraft`, POST .../confirm-association).
  // 285 -> 286 when AI enable split from run enable
  // (`setExtensionAiEnabled`, PATCH /extensions/:id/ai-enabled).
  // 286 -> 287 when clean-slate Editor V2 added `planPreviewV2`
  // (POST /api/agents/v2/plan-preview).
  // 287 -> 289 when V1 purge tip1 added `createAgentV2` + `updateAgentV2`
  // (POST/PUT /api/agents/v2).
  // 289 -> 290 when edit load switched to `getAgentV2` (GET /api/agents/v2/:id).
  // 290 -> 287 when V1 agent remnants were removed and `/api/agents/*` unified
  // (`getAgent`/`createAgent`/`updateAgent`/`planPreview` replace `*V2`).
  // 287 -> 289 when AgentDetailPanel added `explainLastAgent` and `latestExecution`.
  // 289 -> 291 when Chat file preview added `previewChatFile` and `downloadChatFile`.
  // 291 -> 292 when Cloud AI capability preview added `lookupModelCapabilities`.
  // 292 -> 294 when Phase 5 Skills workflow added `matchSkills` and `validateSkill`.
  // 294 -> 284 when 1.5.2 cleanup removed legacy memoryApi (5) and legacy unrouted memory file aliases in agentsApi (5).
  // 284 -> 285 when System One decision API added `runLlmDecision` (POST /api/llm/decision).
  // 285 -> 286 when builtin decision companion added `switchDecisionCompanion` (POST /api/builtin-llm/restart?decision_only=true&decision_model=).
  // 286 -> 287 when System One observability added `getSystemOneStats` (GET /api/stats/systemone).
  // 287 -> 288 when DecisionGateway added `updateSystemOnePolicy` (PUT /api/stats/systemone).
  it('member count grows only by deliberate additions (288)', () => {
    const keys = Object.keys(api)
    expect(keys.length).toBe(288)
  })
})

