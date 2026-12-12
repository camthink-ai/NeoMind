import { useCallback, useEffect, useRef, type RefObject } from "react"
import {
  contentNodesToComposerFields,
  normalizeContentNodes,
  saveSessionDraft,
} from "@/lib/chat/contentProtocol"
import {
  extractLeadingSkillFromContentNodes,
  parseLeadingSlashSkillPrefix,
} from "@/lib/chat/slashSkill"
import {
  getCachedSlashSkillsById,
  loadSlashSkillsCatalog,
} from "@/lib/chat/slashSkillCatalog"
import type { ChatContentNode, ChatReference, Message } from "@/types"
import type { SkillSummary } from "@/types/skill"

export interface AppliedUserMessageFields {
  message: string
  references: ChatReference[]
  contentNodes: ChatContentNode[]
  skill: SkillSummary | null
}

export interface UseReuseUserMessageOptions {
  /** Returns the current session token used to guard async skill catalog loads. */
  getGuardSessionKey: () => string | null
  /** Returns the session ID for persisting drafts, or null/undefined to skip saving. */
  getDraftSessionId: () => string | null | undefined
  /** Applies the extracted composer fields to local state. */
  onApplyFields: (fields: AppliedUserMessageFields) => void
  editorHostRef: RefObject<HTMLElement | null>
  inputRef: RefObject<HTMLTextAreaElement | null>
}

export function focusChatComposer(
  editorHostRef: RefObject<HTMLElement | null>,
  inputRef: RefObject<HTMLTextAreaElement | null>,
): void {
  requestAnimationFrame(() => {
    const pm = editorHostRef.current?.querySelector<HTMLElement>(".ProseMirror")
    if (pm) pm.focus()
    else inputRef.current?.focus()
  })
}

/**
 * Shared "reuse user message" hook for ChatPage and PanelChatView.
 * Restores ordered contentNodes, @-references, and leading /skill chip,
 * refreshing the skill catalog when a leading /skill-id is not yet cached.
 */
export function useReuseUserMessage(options: UseReuseUserMessageOptions) {
  const isMountedRef = useRef(true)
  const reuseSeqRef = useRef(0)
  const optionsRef = useRef(options)
  optionsRef.current = options

  useEffect(() => {
    isMountedRef.current = true
    return () => {
      isMountedRef.current = false
    }
  }, [])

  const cancelPendingReuse = useCallback(() => {
    reuseSeqRef.current += 1
  }, [])

  const handleReuseUserMessage = useCallback((message: Message) => {
    const nodes =
      normalizeContentNodes(message.contentNodes) ??
      (message.content ? [{ kind: "text" as const, text: message.content }] : [])

    const applyFields = (skillsById: ReadonlyMap<string, SkillSummary>) => {
      const current = optionsRef.current
      const extracted = extractLeadingSkillFromContentNodes(nodes, skillsById)
      const fields = contentNodesToComposerFields(extracted.nodes)
      current.onApplyFields({
        message: fields.message,
        references: fields.references,
        contentNodes: fields.contentNodes,
        skill: extracted.skill,
      })
      const draftSession = current.getDraftSessionId()
      if (draftSession) {
        saveSessionDraft({
          sessionId: draftSession,
          message: fields.message,
          references: fields.references,
          contentNodes: fields.contentNodes,
          selectedSkill: extracted.skill ?? undefined,
          updatedAt: Date.now(),
        })
      }
      focusChatComposer(current.editorHostRef, current.inputRef)
    }

    const seq = ++reuseSeqRef.current
    const requestSession = optionsRef.current.getGuardSessionKey()
    const cached = getCachedSlashSkillsById()
    const parsedPrefix =
      nodes[0]?.kind === "text" ? parseLeadingSlashSkillPrefix(nodes[0].text) : null

    if (parsedPrefix && !cached.has(parsedPrefix.skillId)) {
      void loadSlashSkillsCatalog(true).then(() => {
        if (
          !isMountedRef.current ||
          reuseSeqRef.current !== seq ||
          optionsRef.current.getGuardSessionKey() !== requestSession
        ) {
          return
        }
        applyFields(getCachedSlashSkillsById())
      })
      return
    }

    applyFields(cached)
  }, [])

  return {
    handleReuseUserMessage,
    cancelPendingReuse,
  }
}
