import {
  useEffect,
  useRef,
  type Dispatch,
  type MutableRefObject,
  type RefObject,
  type SetStateAction,
} from "react"
import type { SetURLSearchParams } from "react-router-dom"
import {
  clearSessionDraft,
  hasPendingDraftForSession,
  loadSessionDraft,
  pruneSessionDrafts,
  saveSessionDraft,
} from "@/lib/chat/contentProtocol"
import type { ChatContentNode, ChatImage, ChatReference } from "@/types"
import type { SkillSummary } from "@/types/skill"
import { parkChatDraft, type ChatComposerDraftSnapshot } from "./chatHelpers"

interface UseChatDraftLifecycleOptions {
  urlSessionId: string | undefined
  urlSessionIdRef: MutableRefObject<string | undefined>
  searchParams: URLSearchParams
  setSearchParams: SetURLSearchParams
  input: string
  setInput: Dispatch<SetStateAction<string>>
  chatReferences: ChatReference[]
  setChatReferences: Dispatch<SetStateAction<ChatReference[]>>
  chatContentNodes: ChatContentNode[]
  setChatContentNodes: Dispatch<SetStateAction<ChatContentNode[]>>
  attachedImages: ChatImage[]
  selectedSkill: SkillSummary | null
  setSelectedSkill: Dispatch<SetStateAction<SkillSummary | null>>
  setIsCompacting: Dispatch<SetStateAction<boolean>>
  isStreaming: boolean
  isLoadingSession: boolean
  inputRef: RefObject<HTMLTextAreaElement | null>
  cancelPendingReuse: () => void
}

export function useChatDraftLifecycle({
  urlSessionId,
  urlSessionIdRef,
  searchParams,
  setSearchParams,
  input,
  setInput,
  chatReferences,
  setChatReferences,
  chatContentNodes,
  setChatContentNodes,
  attachedImages,
  selectedSkill,
  setSelectedSkill,
  setIsCompacting,
  isStreaming,
  isLoadingSession,
  inputRef,
  cancelPendingReuse,
}: UseChatDraftLifecycleOptions) {
  const composerDraftRef = useRef<ChatComposerDraftSnapshot>({
    input: "",
    references: [],
    nodes: [],
    images: [],
    selectedSkill: null,
  })
  composerDraftRef.current = {
    input,
    references: chatReferences,
    nodes: chatContentNodes,
    images: attachedImages,
    selectedSkill,
  }

  const prevDraftSessionRef = useRef<string | null>(null)
  const suppressDraftSyncRef = useRef(false)

  const switchDepsRef = useRef({
    searchParams,
    cancelPendingReuse,
    setInput,
    setChatReferences,
    setChatContentNodes,
    setSelectedSkill,
    setIsCompacting,
  })
  switchDepsRef.current = {
    searchParams,
    cancelPendingReuse,
    setInput,
    setChatReferences,
    setChatContentNodes,
    setSelectedSkill,
    setIsCompacting,
  }

  useEffect(() => {
    pruneSessionDrafts()
  }, [])

  // Switch-session draft park and restore
  useEffect(() => {
    const d = switchDepsRef.current
    const target = urlSessionId ?? "new"
    const prev = prevDraftSessionRef.current
    prevDraftSessionRef.current = target
    if (prev === target) return
    d.cancelPendingReuse()
    if (prev !== null) {
      parkChatDraft(prev, composerDraftRef.current)
      suppressDraftSyncRef.current = true
      d.setInput("")
      d.setChatReferences([])
      d.setChatContentNodes([])
      d.setSelectedSkill(null)
      d.setIsCompacting(false)
    }
    if (d.searchParams.get("q")) {
      suppressDraftSyncRef.current = true
      return
    }
    if (hasPendingDraftForSession(target)) return
    const draft = loadSessionDraft(target)
    if (
      !draft ||
      (!draft.message && draft.references.length === 0 && !draft.selectedSkill) ||
      (draft.message.trim() === "@" && draft.references.length === 0 && !draft.selectedSkill)
    ) {
      return
    }
    if (prev !== null) {
      suppressDraftSyncRef.current = true
      d.setInput(draft.message)
      d.setChatReferences(draft.references)
      d.setChatContentNodes(draft.contentNodes ?? [])
      d.setSelectedSkill(draft.selectedSkill ?? null)
    } else {
      const cur = composerDraftRef.current
      if (cur.input !== "" || cur.references.length > 0 || cur.nodes.length > 0 || cur.selectedSkill != null) return
      suppressDraftSyncRef.current = true
      d.setInput(draft.message)
      d.setChatReferences(draft.references)
      d.setChatContentNodes(draft.contentNodes ?? [])
      d.setSelectedSkill(draft.selectedSkill ?? null)
    }
  }, [urlSessionId])

  // Live-sync draft & selectedSkill into localStorage
  useEffect(() => {
    if (suppressDraftSyncRef.current) {
      suppressDraftSyncRef.current = false
      return
    }
    if (isStreaming || isLoadingSession) return
    const key = urlSessionId ?? "new"
    if (prevDraftSessionRef.current !== key) return
    const isBareAtOnly = input.trim() === "@" && chatReferences.length === 0 && !selectedSkill
    if (!isBareAtOnly && (input !== "" || chatReferences.length > 0 || chatContentNodes.length > 0 || selectedSkill != null)) {
      saveSessionDraft({
        sessionId: key,
        message: input,
        references: chatReferences,
        contentNodes: chatContentNodes.length > 0 ? chatContentNodes : undefined,
        selectedSkill: selectedSkill ?? undefined,
        updatedAt: Date.now(),
      })
    } else if (
      input === "" &&
      chatReferences.length === 0 &&
      chatContentNodes.length === 0 &&
      selectedSkill == null &&
      !hasPendingDraftForSession(key)
    ) {
      clearSessionDraft(key)
    }
  }, [urlSessionId, input, chatReferences, chatContentNodes, selectedSkill, isStreaming, isLoadingSession])

  // Park/clear draft on unmount across /chat <-> /chat/:id remounts
  useEffect(() => {
    const liveUrlSessionRef = urlSessionIdRef
    return () => {
      const cur = composerDraftRef.current
      const key = prevDraftSessionRef.current ?? liveUrlSessionRef.current ?? "new"
      if (cur.input === "" && cur.references.length === 0 && cur.nodes.length === 0 && cur.selectedSkill == null) {
        if (!hasPendingDraftForSession(key)) {
          clearSessionDraft(key)
        }
        return
      }
      saveSessionDraft({
        sessionId: key,
        message: cur.input,
        references: cur.references,
        contentNodes: cur.nodes.length > 0 ? cur.nodes : undefined,
        selectedSkill: cur.selectedSkill ?? undefined,
        updatedAt: Date.now(),
      })
    }
  }, [urlSessionIdRef])

  // Pre-fill input from ?q= URL param (e.g. onboarding prompt navigation)
  useEffect(() => {
    const q = searchParams.get("q")
    if (q) {
      if (composerDraftRef.current.input !== q) {
        suppressDraftSyncRef.current = true
        setInput(q)
      }
      setSearchParams({}, { replace: true })
      inputRef.current?.focus()
    }
  }, [searchParams, setSearchParams, setInput, inputRef])

  return {
    composerDraftRef,
    suppressDraftSyncRef,
  }
}
