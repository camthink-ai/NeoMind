import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  type Dispatch,
  type MutableRefObject,
  type RefObject,
  type SetStateAction,
} from "react"
import { useLocation } from "react-router-dom"
import { useTranslation } from "react-i18next"
import { useStore } from "@/store"
import { ws } from "@/lib/websocket"
import { api } from "@/lib/api"
import { mergeMessagesForDisplay as mergeAssistantMessages } from "@/lib/messageUtils"
import type { ContextTokenUsage } from "@/lib/contextUsage"
import {
  clearSessionDraft,
  hasPendingDraftForSession,
  loadSessionDraft,
  saveSessionDraft,
} from "@/lib/chat/contentProtocol"
import { seedSlashSkillsCatalog } from "@/lib/chat/slashSkillCatalog"
import { useExtensionPages } from "@/hooks/useExtensionPages"
import type { RestoreExtras } from "@/hooks/useChatStream"
import type { BackgroundTaskInfo, ChatContentNode, ChatImage, ChatReference, Message } from "@/types"
import type { SkillSummary } from "@/types/skill"
import {
  panelSessionKey,
  pickPageAssistant,
  profileFingerprint,
  readStoredPanelSession,
  writeStoredPanelSession,
} from "../pageAssistant"
import type { ContextActionState } from "../ContextActionStatus"
import {
  EMPTY_PANEL_COMPOSER,
  PANEL_UNBOUND,
  matchSkills,
  parkPanelDraft,
  type PanelComposerState,
  type PanelSendPhase,
} from "./panelTypes"

interface UsePanelSessionOptions {
  loadBackends: () => void
  panelSessionIdRef: MutableRefObject<string | null>
  filterSessionIdRef: MutableRefObject<string>
  bindFilterSession?: (sid: string) => void
  panelDraftSessionRef: MutableRefObject<string | null>
  suppressPanelDraftSyncRef: MutableRefObject<boolean>
  panelComposerRef: MutableRefObject<PanelComposerState>
  input: string
  setInput: Dispatch<SetStateAction<string>>
  panelReferences: ChatReference[]
  setPanelReferences: Dispatch<SetStateAction<ChatReference[]>>
  panelContentNodes: ChatContentNode[]
  setPanelContentNodes: Dispatch<SetStateAction<ChatContentNode[]>>
  setAttachedImages: Dispatch<SetStateAction<ChatImage[]>>
  selectedSkill: SkillSummary | null
  setSelectedSkill: Dispatch<SetStateAction<SkillSummary | null>>
  editorHostRef: RefObject<HTMLElement | null>
  inputRef: RefObject<HTMLTextAreaElement | null>
  sendEpochRef: MutableRefObject<number>
  sendInProgressRef: MutableRefObject<boolean>
  setSendPhase: Dispatch<SetStateAction<PanelSendPhase>>
  isPinnedRef: MutableRefObject<boolean>
  setShowScrollPill: Dispatch<SetStateAction<boolean>>
  cancelPendingReuse: () => void
  isStreaming: boolean
  hardReset: () => void
  restore: (content: string, thinking: string, extras?: RestoreExtras) => void
  setPanelMessages: Dispatch<SetStateAction<Message[]>>
  isHistoryLoading: boolean
  setIsHistoryLoading: Dispatch<SetStateAction<boolean>>
  setIsCompacting: Dispatch<SetStateAction<boolean>>
  setContextAction: Dispatch<SetStateAction<ContextActionState | null>>
  setContextTokens: Dispatch<SetStateAction<ContextTokenUsage | null>>
  setResumedPendingPanel: Dispatch<SetStateAction<string | null>>
  syncBackgroundTasks: (tasks?: BackgroundTaskInfo[], autoWakeSuppressed?: boolean) => void
  clearDeferredBackgroundTasks?: () => void
  bumpHistorySyncEpoch?: () => number
}

export function usePanelSession({
  loadBackends,
  panelSessionIdRef,
  filterSessionIdRef,
  bindFilterSession,
  panelDraftSessionRef,
  suppressPanelDraftSyncRef,
  panelComposerRef,
  input,
  setInput,
  panelReferences,
  setPanelReferences,
  panelContentNodes,
  setPanelContentNodes,
  setAttachedImages,
  selectedSkill,
  setSelectedSkill,
  editorHostRef,
  inputRef,
  sendEpochRef,
  sendInProgressRef,
  setSendPhase,
  isPinnedRef,
  setShowScrollPill,
  cancelPendingReuse,
  isStreaming,
  hardReset,
  restore,
  setPanelMessages,
  isHistoryLoading,
  setIsHistoryLoading,
  setIsCompacting,
  setContextAction,
  setContextTokens,
  setResumedPendingPanel,
  syncBackgroundTasks,
  clearDeferredBackgroundTasks,
  bumpHistorySyncEpoch,
}: UsePanelSessionOptions) {
  const { i18n } = useTranslation(["chat", "common"])
  const location = useLocation()
  const dashboards = useStore((s) => s.dashboards)
  const pendingChatAttachment = useStore((s) => s.pendingChatAttachment)
  const consumePendingChatAttachment = useStore((s) => s.consumePendingChatAttachment)

  const { pages: extensionPages, loading: extensionPagesLoading } = useExtensionPages({
    autoSync: false,
  })

  const baseAssistant = useMemo(
    () => pickPageAssistant(location.pathname, i18n.language, extensionPages),
    [location.pathname, i18n.language, extensionPages],
  )
  const waitingForExtensionPages = extensionPagesLoading && !baseAssistant
  const sessionFingerprint = useMemo(() => profileFingerprint(baseAssistant), [baseAssistant])

  const assistant = useMemo(() => {
    if (!baseAssistant) return null
    const m = location.pathname.match(/^\/visual-dashboard\/([^/]+)/)
    if (baseAssistant.key === "visual-dashboard" && m) {
      const dash = dashboards.find((d) => d.id === m[1])
      if (!dash) return baseAssistant
      const comps = dash.components
        .slice(0, 12)
        .map((c) => `- ${c.id}: ${c.title || "(untitled)"} (${c.type})`)
        .join("\n")
      return {
        ...baseAssistant,
        systemPromptSuffix:
          baseAssistant.systemPromptSuffix +
          `\n\n## 当前打开的看板\n「${dash.name}」(id: ${dash.id}),${dash.components.length} 个组件:\n${comps}\n组件清单是会话建立时的快照——操作前先用 \`neomind dashboard get ${dash.id}\` 获取实时状态。用户说「这个看板/这里」时指的就是它。`,
      }
    }
    return baseAssistant
  }, [baseAssistant, location.pathname, dashboards])

  const fallbackPageContext = useMemo(() => {
    if (assistant) return undefined
    const path = location.pathname
    if (!path || path === "/" || path.startsWith("/chat")) return undefined
    return i18n.language.startsWith("zh")
      ? `[当前页面路径: ${path}]`
      : `[Current page route: ${path}]`
  }, [assistant, location.pathname, i18n.language])

  const pageKey = assistant?.key ?? "default"
  const currentPageKeyRef = useRef(pageKey)
  const matchedSkillIdsRef = useRef<string[]>([])

  const createPanelSession = useCallback(async () => {
    try {
      const cfg = assistant
        ? { systemPromptSuffix: assistant.systemPromptSuffix, allowedTools: assistant.tools }
        : undefined
      const result = await api.createSession(cfg)
      if (result?.sessionId) {
        panelSessionIdRef.current = result.sessionId
        panelDraftSessionRef.current = result.sessionId
        setContextTokens(null)
        if (bindFilterSession) {
          bindFilterSession(result.sessionId)
        } else {
          filterSessionIdRef.current = result.sessionId
        }
        writeStoredPanelSession(currentPageKeyRef.current, result.sessionId, profileFingerprint(baseAssistant))
        ws.setSessionId(result.sessionId)
        isPinnedRef.current = true
        setShowScrollPill(false)
        setIsHistoryLoading(false)
        return result.sessionId as string
      }
    } catch {
      /* handled by the caller; the panel can retry on the next send */
    }
    setIsHistoryLoading(false)
    return null
  }, [
    assistant,
    baseAssistant,
    filterSessionIdRef,
    bindFilterSession,
    isPinnedRef,
    panelDraftSessionRef,
    panelSessionIdRef,
    setContextTokens,
    setIsHistoryLoading,
    setShowScrollPill,
  ])

  const initDepsRef = useRef({
    loadBackends,
    assistant,
    hardReset,
    restore,
    cancelPendingReuse,
    panelSessionIdRef,
    filterSessionIdRef,
    bindFilterSession,
    panelDraftSessionRef,
    suppressPanelDraftSyncRef,
    panelComposerRef,
    sendEpochRef,
    sendInProgressRef,
    setSendPhase,
    isPinnedRef,
    setShowScrollPill,
    setContextTokens,
    setPanelMessages,
    setIsCompacting,
    setContextAction,
    setInput,
    setPanelReferences,
    setPanelContentNodes,
    setSelectedSkill,
    setIsHistoryLoading,
    setResumedPendingPanel,
    syncBackgroundTasks,
    clearDeferredBackgroundTasks,
    bumpHistorySyncEpoch,
  })
  initDepsRef.current = {
    loadBackends,
    assistant,
    hardReset,
    restore,
    cancelPendingReuse,
    panelSessionIdRef,
    filterSessionIdRef,
    bindFilterSession,
    panelDraftSessionRef,
    suppressPanelDraftSyncRef,
    panelComposerRef,
    sendEpochRef,
    sendInProgressRef,
    setSendPhase,
    isPinnedRef,
    setShowScrollPill,
    setContextTokens,
    setPanelMessages,
    setIsCompacting,
    setContextAction,
    setInput,
    setPanelReferences,
    setPanelContentNodes,
    setSelectedSkill,
    setIsHistoryLoading,
    setResumedPendingPanel,
    syncBackgroundTasks,
    clearDeferredBackgroundTasks,
    bumpHistorySyncEpoch,
  }

  useEffect(() => {
    const d = initDepsRef.current
    if (waitingForExtensionPages) {
      d.setIsHistoryLoading(true)
      return
    }
    d.bumpHistorySyncEpoch?.()
    d.loadBackends()
    currentPageKeyRef.current = pageKey
    matchedSkillIdsRef.current = []

    parkPanelDraft(d.panelDraftSessionRef.current, d.panelComposerRef.current)

    const persistedId = readStoredPanelSession(pageKey, sessionFingerprint)
    d.panelSessionIdRef.current = null
    d.panelDraftSessionRef.current = null
    if (d.bindFilterSession) {
      d.bindFilterSession(persistedId ?? PANEL_UNBOUND)
    } else {
      d.filterSessionIdRef.current = persistedId ?? PANEL_UNBOUND
    }
    d.suppressPanelDraftSyncRef.current = true
    d.panelComposerRef.current = { ...EMPTY_PANEL_COMPOSER }
    d.setContextTokens(null)
    d.sendEpochRef.current += 1
    d.cancelPendingReuse()
    d.sendInProgressRef.current = false
    d.setSendPhase("idle")
    d.isPinnedRef.current = true
    d.setShowScrollPill(false)
    d.setPanelMessages([])
    d.setIsCompacting(false)
    d.setContextAction(null)
    d.setInput("")
    d.setPanelReferences([])
    d.setPanelContentNodes([])
    d.setSelectedSkill(null)
    d.setIsHistoryLoading(true)
    d.setResumedPendingPanel(null)
    d.hardReset()
    d.syncBackgroundTasks([])
    d.clearDeferredBackgroundTasks?.()

    let initCancelled = false
    d.panelDraftSessionRef.current = persistedId ?? null
    if (persistedId) {
      const cur = d.panelComposerRef.current
      if (
        !hasPendingDraftForSession(persistedId) &&
        cur.input === "" &&
        cur.references.length === 0 &&
        cur.nodes.length === 0 &&
        cur.selectedSkill == null
      ) {
        const draft = loadSessionDraft(persistedId)
        if (draft && (draft.message || draft.references.length > 0 || draft.selectedSkill)) {
          d.suppressPanelDraftSyncRef.current = true
          d.setInput(draft.message)
          d.setPanelReferences(draft.references)
          d.setPanelContentNodes(draft.contentNodes ?? [])
          d.setSelectedSkill(draft.selectedSkill ?? null)
        }
      }
      api.getSessionHistory(persistedId, undefined, { skipErrorToast: true }).then((result) => {
        if (initCancelled) return
        d.panelSessionIdRef.current = persistedId
        d.panelDraftSessionRef.current = persistedId
        d.setContextTokens(null)
        if (d.bindFilterSession) {
          d.bindFilterSession(persistedId)
        } else {
          d.filterSessionIdRef.current = persistedId
        }
        ws.setSessionId(persistedId)
        const merged = mergeAssistantMessages(result.messages || [])
        d.setPanelMessages(merged)
        d.setIsHistoryLoading(false)
        api.getPendingStream(persistedId).then((p) => {
          if (initCancelled) return
          d.syncBackgroundTasks(p?.runningBackgroundTasks, p?.autoWakeSuppressed)
          if (p?.hasPending) {
            d.restore(p.content || "", p.thinking || "", {
              toolCalls: p.toolCalls,
              roundContents: p.roundContents,
              currentRound: p.currentRound,
              isAutoContinue: p.isAutoContinue,
            })
            d.setResumedPendingPanel(persistedId)
          }
        }).catch(() => {})
        api.getSession(persistedId).then((res) => {
          if (!initCancelled && res?.isCompacting === true) {
            d.setIsCompacting(true)
            d.setContextAction((prev) => prev ?? { phase: "running" })
          }
        }).catch(() => {})
      }).catch(() => {
        if (initCancelled) return
        localStorage.removeItem(panelSessionKey(pageKey))
        d.panelDraftSessionRef.current = null
        if (d.bindFilterSession) {
          d.bindFilterSession(PANEL_UNBOUND)
        } else {
          d.filterSessionIdRef.current = PANEL_UNBOUND
        }
        d.syncBackgroundTasks([])
        d.clearDeferredBackgroundTasks?.()
        d.setIsHistoryLoading(false)
      })
    } else {
      d.setIsHistoryLoading(false)
    }

    if (d.assistant && (d.assistant.extensionId || d.assistant.skillKeywords.length > 0)) {
      const keywords = d.assistant.skillKeywords
      const extensionId = d.assistant.extensionId
      api.listSkills(1, 100).then((res) => {
        if (initCancelled) return
        const skills = res.skills || []
        seedSlashSkillsCatalog(skills)
        matchedSkillIdsRef.current = matchSkills(skills, keywords, extensionId)
      }).catch(() => {})
    }
    return () => {
      initCancelled = true
    }
  }, [pageKey, sessionFingerprint, waitingForExtensionPages])

  useEffect(() => {
    if (suppressPanelDraftSyncRef.current) {
      suppressPanelDraftSyncRef.current = false
      return
    }
    if (isStreaming || isHistoryLoading) return
    const key = panelSessionIdRef.current ?? panelDraftSessionRef.current
    if (!key) return
    const isBareAtOnly = input.trim() === "@" && panelReferences.length === 0 && !selectedSkill
    if (!isBareAtOnly && (input !== "" || panelReferences.length > 0 || panelContentNodes.length > 0 || selectedSkill != null)) {
      saveSessionDraft({
        sessionId: key,
        message: input,
        references: panelReferences,
        contentNodes: panelContentNodes.length > 0 ? panelContentNodes : undefined,
        selectedSkill: selectedSkill ?? undefined,
        updatedAt: Date.now(),
      })
    } else if (
      input === "" &&
      panelReferences.length === 0 &&
      panelContentNodes.length === 0 &&
      selectedSkill == null &&
      !hasPendingDraftForSession(key)
    ) {
      clearSessionDraft(key)
    }
  }, [
    pageKey,
    input,
    panelReferences,
    panelContentNodes,
    selectedSkill,
    isStreaming,
    isHistoryLoading,
    panelDraftSessionRef,
    panelSessionIdRef,
    suppressPanelDraftSyncRef,
  ])

  useEffect(() => {
    if (!pendingChatAttachment) return
    const draft = consumePendingChatAttachment()
    if (!draft) return

    if (draft.images && draft.images.length > 0) {
      setAttachedImages((prev) => [...prev, ...draft.images!])
    }
    if (draft.references && draft.references.length > 0) {
      setPanelReferences((prev) => {
        const existingKeys = new Set(prev.map((r) => `${r.type}:${r.id}`))
        const additions = draft.references!.filter((r) => !existingKeys.has(`${r.type}:${r.id}`))
        return additions.length > 0 ? [...prev, ...additions] : prev
      })
    }
    if (draft.prompt && panelComposerRef.current.input.trim() === "") {
      setInput(draft.prompt)
    }

    requestAnimationFrame(() => {
      const pm = editorHostRef.current?.querySelector<HTMLElement>(".ProseMirror")
      if (pm) pm.focus()
      else inputRef.current?.focus()
    })
  }, [
    pendingChatAttachment,
    consumePendingChatAttachment,
    editorHostRef,
    inputRef,
    panelComposerRef,
    setAttachedImages,
    setInput,
    setPanelReferences,
  ])

  return {
    assistant,
    fallbackPageContext,
    currentPageKeyRef,
    matchedSkillIdsRef,
    createPanelSession,
  }
}
