import {
  useCallback,
  useEffect,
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
import {
  canHydrateDraftIntoEditor,
  contentNodesToComposerFields,
  markDraftForRetry,
  saveSessionDraft,
  settlePendingDraft,
  stashPendingDraft,
  validateSendContent,
} from "@/lib/chat/contentProtocol"
import { applySelectedSkillToSendPayload } from "@/lib/chat/slashSkill"
import {
  resolveAuthorizeNewOperationForSend,
  toAuthorizeRequest,
  type AuthorizeNewOperationConfirm,
} from "@/lib/chat/authorizeNewOperation"
import type {
  AuthorizeNewOperationRequest,
  ChatContentNode,
  ChatImage,
  ChatReference,
  Message,
} from "@/types"
import type { SkillSummary } from "@/types/skill"
import type { PendingBulkDeleteConfirm } from "../BulkDeleteConfirmCard"
import type { ContextActionState } from "../ContextActionStatus"
import type { PanelComposerState, PanelSendPhase } from "./panelTypes"

interface UsePanelSendOptions {
  input: string
  setInput: Dispatch<SetStateAction<string>>
  attachedImages: ChatImage[]
  setAttachedImages: Dispatch<SetStateAction<ChatImage[]>>
  panelReferences: ChatReference[]
  setPanelReferences: Dispatch<SetStateAction<ChatReference[]>>
  panelContentNodes: ChatContentNode[]
  setPanelContentNodes: Dispatch<SetStateAction<ChatContentNode[]>>
  selectedSkill: SkillSummary | null
  setSelectedSkill: Dispatch<SetStateAction<SkillSummary | null>>
  panelComposerRef: MutableRefObject<PanelComposerState>
  panelSessionIdRef: MutableRefObject<string | null>
  matchedSkillIdsRef: MutableRefObject<string[]>
  fallbackPageContext?: string
  editorHostRef: RefObject<HTMLElement | null>
  inputRef: RefObject<HTMLTextAreaElement | null>
  isStreaming: boolean
  isCompacting: boolean
  isHistoryLoading: boolean
  imagesAllowed: boolean
  sendPhase: PanelSendPhase
  setSendPhase: Dispatch<SetStateAction<PanelSendPhase>>
  setSendElapsedSeconds: Dispatch<SetStateAction<number>>
  sendInProgressRef: MutableRefObject<boolean>
  sendEpochRef: MutableRefObject<number>
  sendStartedAtRef: MutableRefObject<number | null>
  pendingAssistantMessageIdRef: MutableRefObject<string | null>
  cancelPendingReuse: () => void
  addPanelMessage: (msg: Message) => void
  setPanelMessages: Dispatch<SetStateAction<Message[]>>
  createPanelSession: () => Promise<string | null>
  beginTurn: (messageId?: string, boundSessionId?: string) => void
  hardReset: () => void
  clearDeferredBackgroundTasks?: () => void
  bumpHistorySyncEpoch?: () => number
  setIsCompacting: Dispatch<SetStateAction<boolean>>
  setContextAction: Dispatch<SetStateAction<ContextActionState | null>>
  pendingAuthorizeConfirms: AuthorizeNewOperationConfirm[]
  dismissAuthorizeConfirm: (requestId: string) => void
  dismissBulkDeleteConfirm: () => void
}

export function usePanelSend({
  input,
  setInput,
  attachedImages,
  setAttachedImages,
  panelReferences,
  setPanelReferences,
  panelContentNodes,
  setPanelContentNodes,
  selectedSkill,
  setSelectedSkill,
  panelComposerRef,
  panelSessionIdRef,
  matchedSkillIdsRef,
  fallbackPageContext,
  editorHostRef,
  inputRef,
  isStreaming,
  isCompacting,
  isHistoryLoading,
  imagesAllowed,
  sendPhase,
  setSendPhase,
  setSendElapsedSeconds,
  sendInProgressRef,
  sendEpochRef,
  sendStartedAtRef,
  pendingAssistantMessageIdRef,
  cancelPendingReuse,
  addPanelMessage,
  setPanelMessages,
  createPanelSession,
  beginTurn,
  hardReset,
  clearDeferredBackgroundTasks,
  bumpHistorySyncEpoch,
  setIsCompacting,
  setContextAction,
  pendingAuthorizeConfirms,
  dismissAuthorizeConfirm,
  dismissBulkDeleteConfirm,
}: UsePanelSendOptions) {
  const { t, i18n } = useTranslation(["chat", "common"])
  const { toast } = useToast()

  useEffect(() => {
    if (sendPhase === "idle") {
      setSendElapsedSeconds(0)
      sendStartedAtRef.current = null
      pendingAssistantMessageIdRef.current = null
      return
    }
    const timer = window.setInterval(() => {
      if (sendStartedAtRef.current !== null) {
        setSendElapsedSeconds(Math.floor((Date.now() - sendStartedAtRef.current) / 1000))
      }
    }, 1000)
    return () => window.clearInterval(timer)
  }, [sendPhase, setSendElapsedSeconds, sendStartedAtRef, pendingAssistantMessageIdRef])

  useEffect(() => {
    if (sendPhase === "waiting" && !isStreaming) {
      setSendPhase("idle")
      sendInProgressRef.current = false
    }
  }, [isStreaming, sendPhase, setSendPhase, sendInProgressRef])

  const handleSend = useCallback(async (overrides?: {
    message?: string
    authorizeNewOperation?: AuthorizeNewOperationRequest
  }): Promise<boolean> => {
    const text = (overrides?.message ?? input).trim()
    const isOverrideSend = overrides?.message !== undefined
    const activeSkill = !isOverrideSend ? selectedSkill : null
    if ((!text && attachedImages.length === 0 && !activeSkill) || isStreaming || isCompacting || sendInProgressRef.current || isHistoryLoading) return false

    if (!isOverrideSend && attachedImages.length > 0 && !imagesAllowed) {
      toast({ title: t("model.visionError"), variant: "destructive" })
      return false
    }

    const hasInlineRefs = !isOverrideSend && panelContentNodes.some((n) => n.kind === "reference")
    const skillPayload = applySelectedSkillToSendPayload({
      skill: activeSkill,
      trimmedInput: text,
      contentNodes: hasInlineRefs ? [...panelContentNodes] : undefined,
      isZh: Boolean(i18n.language?.toLowerCase().startsWith("zh")),
    })
    const nodesToValidate = skillPayload.contentNodes ?? panelContentNodes

    if (!isOverrideSend && nodesToValidate.some((n) => n.kind === "reference")) {
      const capCode = validateSendContent(nodesToValidate)
      if (capCode) {
        if (panelSessionIdRef.current) {
          saveSessionDraft({
            sessionId: panelSessionIdRef.current,
            message: input,
            references: panelReferences,
            contentNodes: panelContentNodes.length > 0 ? panelContentNodes : undefined,
            selectedSkill: activeSkill ?? undefined,
            updatedAt: Date.now(),
          })
        }
        toast({ title: t("mention.contentOverLimit"), variant: "destructive" })
        return false
      }
    }

    const pendingUserMessageId = generateId()
    const pendingAssistantMessageId = generateId()
    pendingAssistantMessageIdRef.current = pendingAssistantMessageId
    cancelPendingReuse()
    bumpHistorySyncEpoch?.()
    const sendEpoch = sendEpochRef.current
    const sentImages = !isOverrideSend && attachedImages.length > 0 ? [...attachedImages] : undefined
    sendInProgressRef.current = true
    sendStartedAtRef.current = Date.now()
    setSendElapsedSeconds(0)
    setSendPhase("preparing")
    const sentReferences = !isOverrideSend && panelReferences.length > 0 ? [...panelReferences] : undefined
    const outboundText = skillPayload.message
    const sentContentNodes = skillPayload.contentNodes
    addPanelMessage({
      id: pendingUserMessageId,
      role: "user",
      content: outboundText || "[Image]",
      timestamp: Math.floor(Date.now() / 1000),
      images: sentImages,
      contentNodes: sentContentNodes,
    })

    const draftSession = panelSessionIdRef.current
    const draftStash = !isOverrideSend
      ? {
          message: input,
          references: panelReferences,
          contentNodes: panelContentNodes.length > 0 ? panelContentNodes : undefined,
          images: attachedImages,
          selectedSkill,
        }
      : null
    if (!isOverrideSend) {
      panelComposerRef.current = {
        input: "",
        references: [],
        nodes: [],
        images: [],
        selectedSkill: null,
      }
      setAttachedImages([])
      setInput("")
      setPanelReferences([])
      setPanelContentNodes([])
      setSelectedSkill(null)
      if (inputRef.current) inputRef.current.style.height = "auto"
    }

    let sessionId = panelSessionIdRef.current
    if (!sessionId) sessionId = await createPanelSession()
    if (sendEpoch !== sendEpochRef.current) return false
    if (!sessionId) {
      setPanelMessages((prev) => prev.filter((message) => message.id !== pendingUserMessageId))
      if (draftStash) {
        setInput(draftStash.message)
        setAttachedImages(draftStash.images)
        setPanelReferences(draftStash.references)
        setPanelContentNodes(draftStash.contentNodes ?? [])
        setSelectedSkill(draftStash.selectedSkill)
        if (draftSession) {
          markDraftForRetry(draftSession, {
            message: draftStash.message,
            references: draftStash.references,
            contentNodes: draftStash.contentNodes,
            selectedSkill: draftStash.selectedSkill ?? undefined,
          })
        }
      }
      setSendPhase("idle")
      sendInProgressRef.current = false
      toast({ title: t("errors.sendMessage"), variant: "destructive" })
      return false
    }

    beginTurn(pendingAssistantMessageId, sessionId)
    setSendPhase("waiting")
    const mergedSkillIds = Array.from(
      new Set([
        ...matchedSkillIdsRef.current,
        ...(activeSkill ? [activeSkill.id] : []),
      ]),
    )
    const skillIds = isOverrideSend ? undefined : mergedSkillIds
    const authorizeNewOperation =
      overrides?.authorizeNewOperation ??
      resolveAuthorizeNewOperationForSend(text, pendingAuthorizeConfirms) ??
      undefined
    if (sessionId) ws.setSessionId(sessionId)
    const { wireOk, requestId } = ws.sendMessage(
      outboundText,
      sentImages,
      skillIds,
      fallbackPageContext,
      sentReferences,
      sentContentNodes,
      authorizeNewOperation,
    )
    const stashSession = sessionId || draftSession
    const hasDraftStash = Boolean(!isOverrideSend && draftStash && stashSession)
    if (hasDraftStash && draftStash && stashSession) {
      stashPendingDraft(requestId, stashSession, draftStash)
    }
    if (!wireOk) {
      hardReset()
      setPanelMessages((prev) => prev.filter((message) => message.id !== pendingUserMessageId))
      if (hasDraftStash && draftStash) {
        settlePendingDraft(requestId, "failed")
        setInput(draftStash.message)
        setAttachedImages(draftStash.images)
        setPanelReferences(draftStash.references)
        setPanelContentNodes(draftStash.contentNodes ?? [])
        setSelectedSkill(draftStash.selectedSkill)
      }
      setSendPhase("idle")
      sendInProgressRef.current = false
      toast({ title: t("errors.sendMessage"), variant: "destructive" })
      focusChatComposer(editorHostRef, inputRef)
      return false
    }
    void ws.waitForReceiveAck(requestId).then((ack) => {
      if (ack.status === "accepted") {
        clearDeferredBackgroundTasks?.()
        if (hasDraftStash) {
          settlePendingDraft(requestId, "accepted")
        }
        return
      }
      ws.dropPendingByRequestId(requestId)
      const restored = hasDraftStash ? settlePendingDraft(requestId, "failed") : null
      if (sendEpoch !== sendEpochRef.current) return
      hardReset()
      setSendPhase("idle")
      sendInProgressRef.current = false
      setPanelMessages((prev) => prev.filter((message) => message.id !== pendingUserMessageId))
      if (restored) {
        const live = panelComposerRef.current
        const currentSession = panelSessionIdRef.current
        const mayHydrate =
          currentSession != null &&
          canHydrateDraftIntoEditor(restored.sessionId, currentSession, {
            message: live.input,
            references: live.references,
            contentNodes: live.nodes,
            images: live.images,
            selectedSkill: live.selectedSkill,
          })
        if (mayHydrate) {
          setInput(restored.message)
          setAttachedImages(restored.images ?? [])
          setPanelReferences(restored.references)
          setPanelContentNodes(restored.contentNodes ?? [])
          setSelectedSkill(restored.selectedSkill ?? null)
        }
      }
      const isCompactingReject =
        ack.status === "rejected" && ack.reason === "session_compacting"
      if (isCompactingReject) {
        setIsCompacting(true)
        setContextAction((prev) => prev ?? { phase: "running" })
        toast({ title: t("chat:errors.sessionCompacting") })
      } else {
        toast({ title: t("errors.sendMessage"), variant: "destructive" })
      }
    })
    focusChatComposer(editorHostRef, inputRef)
    return true
  }, [
    input,
    attachedImages,
    panelReferences,
    panelContentNodes,
    selectedSkill,
    isStreaming,
    isCompacting,
    isHistoryLoading,
    imagesAllowed,
    toast,
    t,
    i18n.language,
    addPanelMessage,
    createPanelSession,
    beginTurn,
    hardReset,
    clearDeferredBackgroundTasks,
    bumpHistorySyncEpoch,
    pendingAuthorizeConfirms,
    cancelPendingReuse,
    editorHostRef,
    inputRef,
    matchedSkillIdsRef,
    fallbackPageContext,
    panelComposerRef,
    panelSessionIdRef,
    pendingAssistantMessageIdRef,
    sendEpochRef,
    sendInProgressRef,
    sendStartedAtRef,
    setAttachedImages,
    setContextAction,
    setInput,
    setIsCompacting,
    setPanelContentNodes,
    setPanelMessages,
    setPanelReferences,
    setSelectedSkill,
    setSendElapsedSeconds,
    setSendPhase,
  ])

  const handleConfirmAuthorize = useCallback((confirm: AuthorizeNewOperationConfirm) => {
    const phrase = i18n.language?.startsWith("zh") ? "确认重跑" : "confirm re-run"
    dismissAuthorizeConfirm(confirm.requestId)
    void handleSend({
      message: phrase,
      authorizeNewOperation: toAuthorizeRequest(confirm),
    })
  }, [handleSend, i18n.language, dismissAuthorizeConfirm])

  const handleConfirmBulkDelete = useCallback((pending: PendingBulkDeleteConfirm) => {
    const ids = pending.targets.join(", ")
    const isZh = i18n.language?.startsWith("zh")
    const domainLabel = t(`chat:bulkDeleteConfirm.domains.${pending.domain}`, {
      defaultValue: pending.domain,
    })
    const phrase = isZh
      ? ids
        ? `确认删除以下 ${pending.targets.length} 个${domainLabel}：${ids}`
        : `确认删除以上${domainLabel}`
      : ids
        ? `Confirm delete ${pending.targets.length} ${domainLabel}: ${ids}`
        : `Confirm delete ${domainLabel}`
    dismissBulkDeleteConfirm()
    void handleSend({ message: phrase })
  }, [handleSend, i18n.language, t, dismissBulkDeleteConfirm])

  const handleCancelBulkDelete = useCallback(() => {
    const phrase = i18n.language?.startsWith("zh") ? "取消删除" : "Cancel deletion"
    dismissBulkDeleteConfirm()
    void handleSend({ message: phrase })
  }, [handleSend, i18n.language, dismissBulkDeleteConfirm])

  const handleAttachReference = useCallback((ref: ChatReference) => {
    const cur = panelComposerRef.current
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
    setPanelReferences(fields.references)
    setPanelContentNodes(fields.contentNodes)
    if (panelSessionIdRef.current) {
      saveSessionDraft({
        sessionId: panelSessionIdRef.current,
        message: fields.message,
        references: fields.references,
        contentNodes: fields.contentNodes,
        selectedSkill: cur.selectedSkill ?? undefined,
        updatedAt: Date.now(),
      })
    }
    focusChatComposer(editorHostRef, inputRef)
    return true
  }, [editorHostRef, inputRef, panelComposerRef, panelSessionIdRef, setInput, setPanelContentNodes, setPanelReferences])

  return {
    handleSend,
    handleConfirmAuthorize,
    handleConfirmBulkDelete,
    handleCancelBulkDelete,
    handleAttachReference,
  }
}
