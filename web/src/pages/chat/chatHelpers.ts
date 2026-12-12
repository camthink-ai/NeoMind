import { useEffect, useState } from "react"
import { api } from "@/lib/api"
import {
  clearSessionDraft,
  hasPendingDraftForSession,
  saveSessionDraft,
} from "@/lib/chat/contentProtocol"
import type { ChatContentNode, ChatImage, ChatReference } from "@/types"
import type { LlmBackendInstance } from "@/types/llm-backend"
import type { SkillSummary } from "@/types/skill"

/** Welcome-mode stream binding: matches no real session id. */
export const WELCOME_DETACHED = "\u0000__welcome_detached__"

export interface TokenUsageSnapshot {
  promptTokens: number
  systemPromptTokens?: number
  toolTokens?: number
  maxContextTokens?: number
}

export interface ChatComposerDraftSnapshot {
  input: string
  references: ChatReference[]
  nodes: ChatContentNode[]
  images: ChatImage[]
  selectedSkill: SkillSummary | null
}

/** Detect desktop breakpoint — md: 768px, matching the app-wide breakpoint. */
export function useIsDesktop(): boolean {
  const [isDesktop, setIsDesktop] = useState(() => {
    if (typeof window === "undefined") return false
    return window.innerWidth >= 768
  })

  useEffect(() => {
    const checkIsDesktop = () => setIsDesktop(window.innerWidth >= 768)
    window.addEventListener("resize", checkIsDesktop)
    return () => window.removeEventListener("resize", checkIsDesktop)
  }, [])

  return isDesktop
}

/** Check if active backend supports multimodal input. */
export function getActiveBackendSupportsMultimodal(
  llmBackends: LlmBackendInstance[],
  activeBackendId: string | null,
): boolean {
  if (!activeBackendId) return false
  const activeBackend = llmBackends.find((b) => b.id === activeBackendId)
  return activeBackend?.capabilities?.supports_multimodal ?? false
}

export function tokenUsageKey(sid: string): string {
  return `neomind:tokenUsage:${sid}`
}

export function readStoredTokenUsage(sid: string | undefined): TokenUsageSnapshot | null {
  if (!sid) return null
  try {
    const raw = localStorage.getItem(tokenUsageKey(sid))
    return raw ? (JSON.parse(raw) as TokenUsageSnapshot) : null
  } catch {
    return null
  }
}

export function persistTokenUsage(
  sid: string | undefined,
  usage: TokenUsageSnapshot | null,
): void {
  if (!sid) return
  try {
    if (usage) localStorage.setItem(tokenUsageKey(sid), JSON.stringify(usage))
    else localStorage.removeItem(tokenUsageKey(sid))
  } catch {
    /* storage unavailable */
  }
}

/** Persist or clear a chat page session draft when switching or unmounting. */
export function parkChatDraft(sessionId: string, cur: ChatComposerDraftSnapshot): void {
  const isBareAtOnly = cur.input.trim() === "@" && cur.references.length === 0 && !cur.selectedSkill
  if (
    !isBareAtOnly &&
    (cur.input !== "" || cur.references.length > 0 || cur.nodes.length > 0 || cur.selectedSkill != null)
  ) {
    saveSessionDraft({
      sessionId,
      message: cur.input,
      references: cur.references,
      contentNodes: cur.nodes.length > 0 ? cur.nodes : undefined,
      selectedSkill: cur.selectedSkill ?? undefined,
      updatedAt: Date.now(),
    })
  } else if (!hasPendingDraftForSession(sessionId)) {
    clearSessionDraft(sessionId)
  }
}

/**
 * Vision companion poll: a running local VLM lets a text-only active model
 * accept images (the session layer delegates the descriptions to it).
 */
export function useVisionCompanion(supportsMultimodal: boolean) {
  const needCompanionPoll = !supportsMultimodal
  const [companionRunning, setCompanionRunning] = useState(false)

  useEffect(() => {
    let alive = true
    const check = () =>
      api
        .getBuiltinLlmStatus()
        .then((s) => {
          if (alive) setCompanionRunning(s?.companion?.running === true)
        })
        .catch(() => {})
    check()
    if (!needCompanionPoll) {
      return () => {
        alive = false
      }
    }
    const timer = window.setInterval(check, 8000)
    window.addEventListener("focus", check)
    return () => {
      alive = false
      window.clearInterval(timer)
      window.removeEventListener("focus", check)
    }
  }, [needCompanionPoll])

  return {
    companionRunning,
    imagesAllowed: supportsMultimodal || companionRunning,
    visionDelegate: !supportsMultimodal && companionRunning,
  }
}
