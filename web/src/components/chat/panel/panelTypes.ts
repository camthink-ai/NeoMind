import {
  clearSessionDraft,
  hasPendingDraftForSession,
  saveSessionDraft,
} from "@/lib/chat/contentProtocol"
import type { ChatContentNode, ChatImage, ChatReference } from "@/types"
import type { SkillSummary } from "@/types/skill"

/** Pin at most this many page-matched skills per send (prompt-budget guard). */
export const MAX_PINNED_SKILLS = 5

/** Non-matching sentinel for useChatStream session filter before a panel session binds. */
export const PANEL_UNBOUND = "\u0000__panel_unbound__"

export type PanelSendPhase = "idle" | "preparing" | "waiting"

export interface PanelComposerState {
  input: string
  references: ChatReference[]
  nodes: ChatContentNode[]
  images: ChatImage[]
  selectedSkill: SkillSummary | null
}

export const EMPTY_PANEL_COMPOSER: PanelComposerState = {
  input: "",
  references: [],
  nodes: [],
  images: [],
  selectedSkill: null,
}

/** Match installed skills against an exact extension ID and/or page domain keywords. */
export function matchSkills(
  skills: SkillSummary[],
  keywords: string[],
  extensionId?: string,
): string[] {
  const picked: string[] = []
  const seen = new Set<string>()
  const add = (id: string) => {
    if (seen.has(id) || picked.length >= MAX_PINNED_SKILLS) return
    seen.add(id)
    picked.push(id)
  }

  if (extensionId) {
    for (const s of skills) {
      if (s.source_extension_id === extensionId || s.id === extensionId) {
        add(s.id)
      }
    }
  }

  if (keywords.length > 0 && picked.length < MAX_PINNED_SKILLS) {
    const kw = keywords.map((k) => k.toLowerCase())
    for (const s of skills) {
      if (seen.has(s.id)) continue
      const hay = [
        s.id,
        s.name,
        s.category,
        s.source_extension_id || "",
        ...(s.keywords || []),
      ]
        .join(" ")
        .toLowerCase()
      if (kw.some((k) => hay.includes(k))) {
        add(s.id)
      }
    }
  }

  return picked
}

/** Persist or clear a panel session draft when leaving/resetting a conversation. */
export function parkPanelDraft(sessionId: string | null, cur: PanelComposerState): void {
  if (!sessionId) return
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
