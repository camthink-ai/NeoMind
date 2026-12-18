import {
  useCallback,
  type Dispatch,
  type MutableRefObject,
  type RefObject,
  type SetStateAction,
} from "react"
import { useTranslation } from "react-i18next"
import { useToast } from "@/hooks/use-toast"
import { focusChatComposer } from "@/hooks/useReuseUserMessage"
import { generateId } from "@/lib/id"
import { ws } from "@/lib/websocket"
import { api } from "@/lib/api"
import {
  composerReplaceTextOnly,
  contentNodesToComposerFields,
  saveSessionDraft,
} from "@/lib/chat/contentProtocol"
import type { ContextActionState } from "@/components/chat/ContextActionStatus"
import type { ChatAttachment, ChatContentNode, ChatReference, Message } from "@/types"
import {
  persistTokenUsage,
  type ChatComposerDraftSnapshot,
  type TokenUsageSnapshot,
} from "./chatHelpers"

interface UseChatActionsOptions {
  sessionId: string | null
  isStreaming: boolean
  isCompacting: boolean
  setIsCompacting: Dispatch<SetStateAction<boolean>>
  setContextAction: Dispatch<SetStateAction<ContextActionState | null>>
  setLastTokenUsage: Dispatch<SetStateAction<TokenUsageSnapshot | null>>
  setInspectedAttachment: Dispatch<SetStateAction<ChatAttachment | null>>
  setResumedPendingStream: Dispatch<SetStateAction<string | null>>
  clearMessages: () => void
  addMessage: (message: Message) => void
  markCancelRequested?: () => void
  hardReset: () => void
  dismissBulkDeleteConfirm: () => void
  clearDeferredBackgroundTasks?: () => void
  composerDraftRef: MutableRefObject<ChatComposerDraftSnapshot>
  setInput: Dispatch<SetStateAction<string>>
  setChatReferences: Dispatch<SetStateAction<ChatReference[]>>
  setChatContentNodes: Dispatch<SetStateAction<ChatContentNode[]>>
  setInvalidRefs: Dispatch<SetStateAction<Record<string, string>>>
  inputRef: RefObject<HTMLTextAreaElement | null>
  editorHostRef: RefObject<HTMLElement | null>
}

export function useChatActions({
  sessionId,
  isStreaming,
  isCompacting,
  setIsCompacting,
  setContextAction,
  setLastTokenUsage,
  setInspectedAttachment,
  setResumedPendingStream,
  clearMessages,
  addMessage,
  markCancelRequested,
  hardReset,
  dismissBulkDeleteConfirm,
  clearDeferredBackgroundTasks,
  composerDraftRef,
  setInput,
  setChatReferences,
  setChatContentNodes,
  setInvalidRefs,
  inputRef,
  editorHostRef,
}: UseChatActionsOptions) {
  const { t } = useTranslation(["common", "chat"])
  const { toast } = useToast()

  const handleQuickAction = useCallback((prompt: string) => {
    const next = composerReplaceTextOnly(prompt)
    setInput(next.message)
    setChatReferences(next.references)
    setChatContentNodes(next.contentNodes)
    setInvalidRefs({})
    inputRef.current?.focus()
  }, [inputRef, setChatContentNodes, setChatReferences, setInput, setInvalidRefs])

  const handleCancelRequest = useCallback(() => {
    if (!isStreaming) return
    markCancelRequested?.()
    if (sessionId) ws.setSessionId(sessionId)
    ws.sendMessage("__CANCEL__", undefined)
    dismissBulkDeleteConfirm()
    hardReset()
    setResumedPendingStream(null)
    addMessage({
      id: generateId(),
      role: "assistant",
      content: t("chat:message.cancelledByUser"),
      endReason: "cancelled",
      timestamp: Date.now(),
    })
  }, [addMessage, dismissBulkDeleteConfirm, hardReset, isStreaming, markCancelRequested, sessionId, setResumedPendingStream, t])

  const handleCompact = useCallback(async () => {
    if (!sessionId || isCompacting || isStreaming) return
    setIsCompacting(true)
    setContextAction({ phase: "running" })
    let keepCompacting = false
    try {
      const r = await api.compactSession(sessionId)
      if (r.summarizedMessages > 0 && r.tokenUsage && Number.isFinite(r.tokenUsage.promptTokens)) {
        setLastTokenUsage(r.tokenUsage)
        persistTokenUsage(sessionId, r.tokenUsage)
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
  }, [isCompacting, isStreaming, sessionId, setContextAction, setIsCompacting, setLastTokenUsage, t, toast])

  const handleClearContext = useCallback(async () => {
    if (!sessionId || isCompacting || isStreaming) return
    try {
      await api.clearSessionHistory(sessionId)
      clearDeferredBackgroundTasks?.()
      clearMessages()
      setInspectedAttachment(null)
      setLastTokenUsage(null)
      persistTokenUsage(sessionId, null)
      toast({ description: t("chat:context.clearDone") })
    } catch {
      toast({ title: t("chat:context.clearFailed"), variant: "destructive" })
    }
  }, [clearMessages, clearDeferredBackgroundTasks, isCompacting, isStreaming, sessionId, setInspectedAttachment, setLastTokenUsage, t, toast])

  const handleAttachReference = useCallback((ref: ChatReference) => {
    const cur = composerDraftRef.current
    const existingNodes: ChatContentNode[] =
      cur.nodes.length > 0
        ? [...cur.nodes]
        : cur.input
          ? [{ kind: "text", text: cur.input }]
          : []
    const last = existingNodes[existingNodes.length - 1]
    if (last && !(last.kind === "text" && /\s$/.test(last.text))) {
      existingNodes.push({ kind: "text", text: " " })
    }
    existingNodes.push({
      kind: "reference",
      type: ref.type,
      id: ref.id,
      labelSnapshot: (ref.label || ref.id).slice(0, 128),
    })
    existingNodes.push({ kind: "text", text: " " })
    const fields = contentNodesToComposerFields(existingNodes)
    setInput(fields.message)
    setChatReferences(fields.references)
    setChatContentNodes(fields.contentNodes)
    setInvalidRefs({})
    const draftSession = sessionId || "new"
    saveSessionDraft({
      sessionId: draftSession,
      message: fields.message,
      references: fields.references,
      contentNodes: fields.contentNodes,
      selectedSkill: cur.selectedSkill ?? undefined,
      updatedAt: Date.now(),
    })
    focusChatComposer(editorHostRef, inputRef)
  }, [composerDraftRef, editorHostRef, inputRef, sessionId, setChatContentNodes, setChatReferences, setInput, setInvalidRefs])

  return {
    handleQuickAction,
    handleCancelRequest,
    handleCompact,
    handleClearContext,
    handleAttachReference,
  }
}
