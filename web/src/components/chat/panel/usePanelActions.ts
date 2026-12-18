import {
  useCallback,
  type Dispatch,
  type MutableRefObject,
  type SetStateAction,
} from "react"
import { useTranslation } from "react-i18next"
import { useToast } from "@/hooks/use-toast"
import { generateId } from "@/lib/id"
import { ws } from "@/lib/websocket"
import { api } from "@/lib/api"
import type { ContextTokenUsage } from "@/lib/contextUsage"
import type { BackgroundTaskInfo, ChatContentNode, ChatImage, ChatReference, Message } from "@/types"
import type { SkillSummary } from "@/types/skill"
import { panelSessionKey } from "../pageAssistant"
import type { ContextActionState } from "../ContextActionStatus"
import {
  EMPTY_PANEL_COMPOSER,
  PANEL_UNBOUND,
  parkPanelDraft,
  type PanelComposerState,
} from "./panelTypes"

interface UsePanelActionsOptions {
  panelSessionIdRef: MutableRefObject<string | null>
  panelDraftSessionRef: MutableRefObject<string | null>
  currentPageKeyRef: MutableRefObject<string>
  suppressPanelDraftSyncRef: MutableRefObject<boolean>
  panelComposerRef: MutableRefObject<PanelComposerState>
  sendInProgressRef: MutableRefObject<boolean>
  isPinnedRef: MutableRefObject<boolean>
  isStreaming: boolean
  isCompacting: boolean
  setIsCompacting: Dispatch<SetStateAction<boolean>>
  setContextAction: Dispatch<SetStateAction<ContextActionState | null>>
  setContextTokens: Dispatch<SetStateAction<ContextTokenUsage | null>>
  setShowScrollPill: Dispatch<SetStateAction<boolean>>
  setPanelMessages: Dispatch<SetStateAction<Message[]>>
  addPanelMessage: (msg: Message) => void
  setInput: Dispatch<SetStateAction<string>>
  setPanelReferences: Dispatch<SetStateAction<ChatReference[]>>
  setPanelContentNodes: Dispatch<SetStateAction<ChatContentNode[]>>
  setAttachedImages: Dispatch<SetStateAction<ChatImage[]>>
  setSelectedSkill: Dispatch<SetStateAction<SkillSummary | null>>
  setResumedPendingPanel: Dispatch<SetStateAction<string | null>>
  markCancelRequested?: () => void
  hardReset: () => void
  dismissBulkDeleteConfirm: () => void
  createPanelSession: () => Promise<string | null>
  bindFilterSession?: (sid: string) => void
  syncBackgroundTasks?: (tasks?: BackgroundTaskInfo[], autoWakeSuppressed?: boolean) => void
  clearDeferredBackgroundTasks?: () => void
  bumpHistorySyncEpoch?: () => number
}

export function usePanelActions({
  panelSessionIdRef,
  panelDraftSessionRef,
  currentPageKeyRef,
  suppressPanelDraftSyncRef,
  panelComposerRef,
  sendInProgressRef,
  isPinnedRef,
  isStreaming,
  isCompacting,
  setIsCompacting,
  setContextAction,
  setContextTokens,
  setShowScrollPill,
  setPanelMessages,
  addPanelMessage,
  setInput,
  setPanelReferences,
  setPanelContentNodes,
  setAttachedImages,
  setSelectedSkill,
  setResumedPendingPanel,
  markCancelRequested,
  hardReset,
  dismissBulkDeleteConfirm,
  createPanelSession,
  bindFilterSession,
  syncBackgroundTasks,
  clearDeferredBackgroundTasks,
  bumpHistorySyncEpoch,
}: UsePanelActionsOptions) {
  const { t } = useTranslation(["chat", "common"])
  const { toast } = useToast()

  const handleNewConversation = useCallback(async () => {
    if (isStreaming || isCompacting || sendInProgressRef.current) return
    bumpHistorySyncEpoch?.()
    const prevSession = panelSessionIdRef.current ?? panelDraftSessionRef.current
    parkPanelDraft(prevSession, panelComposerRef.current)
    localStorage.removeItem(panelSessionKey(currentPageKeyRef.current))
    panelSessionIdRef.current = null
    panelDraftSessionRef.current = null
    suppressPanelDraftSyncRef.current = true
    panelComposerRef.current = { ...EMPTY_PANEL_COMPOSER }
    setContextTokens(null)
    isPinnedRef.current = true
    setShowScrollPill(false)
    setPanelMessages([])
    setIsCompacting(false)
    setContextAction(null)
    setInput("")
    setPanelReferences([])
    setPanelContentNodes([])
    setAttachedImages([])
    setSelectedSkill(null)
    bindFilterSession?.(PANEL_UNBOUND)
    syncBackgroundTasks?.([])
    clearDeferredBackgroundTasks?.()
    hardReset()
    await createPanelSession()
  }, [
    isStreaming,
    isCompacting,
    sendInProgressRef,
    panelSessionIdRef,
    panelDraftSessionRef,
    currentPageKeyRef,
    panelComposerRef,
    suppressPanelDraftSyncRef,
    setContextTokens,
    isPinnedRef,
    setShowScrollPill,
    setPanelMessages,
    setIsCompacting,
    setContextAction,
    setInput,
    setPanelReferences,
    setPanelContentNodes,
    setAttachedImages,
    setSelectedSkill,
    bindFilterSession,
    syncBackgroundTasks,
    clearDeferredBackgroundTasks,
    bumpHistorySyncEpoch,
    hardReset,
    createPanelSession,
  ])

  const handleCompact = useCallback(async () => {
    const sid = panelSessionIdRef.current
    if (!sid || isCompacting || isStreaming) return
    setIsCompacting(true)
    setContextAction({ phase: "running" })
    let keepCompacting = false
    try {
      const r = await api.compactSession(sid)
      if (r.summarizedMessages > 0 && r.tokenUsage && Number.isFinite(r.tokenUsage.promptTokens)) {
        setContextTokens(r.tokenUsage)
      }
      setContextAction({
        phase: "done",
        summarizedCount: r.summarizedMessages,
      })
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e)
      if (msg.includes("SESSION_COMPACTING")) {
        keepCompacting = true
        toast({ title: t("chat:errors.sessionCompacting") })
      } else {
        setContextAction({ phase: "failed" })
        if (msg.includes("SESSION_STREAMING")) {
          toast({ title: t("chat:errors.sessionStreaming"), variant: "destructive" })
        }
      }
    } finally {
      if (!keepCompacting) {
        setIsCompacting(false)
      }
    }
  }, [isCompacting, isStreaming, panelSessionIdRef, setContextAction, setContextTokens, setIsCompacting, toast, t])

  const handleClearContext = useCallback(async () => {
    const sid = panelSessionIdRef.current
    if (!sid || isCompacting || isStreaming) return
    try {
      await api.clearSessionHistory(sid)
      bumpHistorySyncEpoch?.()
      clearDeferredBackgroundTasks?.()
      setPanelMessages([])
      toast({ description: t("chat:context.clearDone") })
    } catch {
      toast({ title: t("chat:context.clearFailed"), variant: "destructive" })
    }
  }, [isCompacting, isStreaming, panelSessionIdRef, bumpHistorySyncEpoch, clearDeferredBackgroundTasks, setPanelMessages, t, toast])

  const handleCancelRequest = useCallback(() => {
    if (!isStreaming) return
    markCancelRequested?.()
    const sid = panelSessionIdRef.current
    if (sid) ws.setSessionId(sid)
    ws.sendMessage("__CANCEL__", undefined)
    dismissBulkDeleteConfirm()
    hardReset()
    setResumedPendingPanel(null)
    addPanelMessage({
      id: generateId(),
      role: "assistant",
      content: t("chat:message.cancelledByUser"),
      endReason: "cancelled",
      timestamp: Math.floor(Date.now() / 1000),
    })
  }, [isStreaming, addPanelMessage, dismissBulkDeleteConfirm, hardReset, markCancelRequested, panelSessionIdRef, setResumedPendingPanel, t])

  return {
    handleNewConversation,
    handleCompact,
    handleClearContext,
    handleCancelRequest,
  }
}
