import {
  useCallback,
  type Dispatch,
  type MutableRefObject,
  type RefObject,
  type SetStateAction,
} from "react"
import type { NavigateFunction } from "react-router-dom"
import { useTranslation } from "react-i18next"
import { useStore } from "@/store"
import { useToast } from "@/hooks/use-toast"
import type { ErrorHandlerOptions } from "@/hooks/useErrorHandler"
import type { StandardError } from "@/lib/errors"
import { focusChatComposer } from "@/hooks/useReuseUserMessage"
import { generateId } from "@/lib/id"
import { ws } from "@/lib/websocket"
import { mentionKey, resolveMentions } from "@/lib/api/mentions"
import {
  canHydrateDraftIntoEditor,
  clearSessionDraft,
  markDraftForRetry,
  saveSessionDraft,
  sessionUnchangedAfterAwait,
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
import type { PendingBulkDeleteConfirm } from "@/components/chat/BulkDeleteConfirmCard"
import type { ContextActionState } from "@/components/chat/ContextActionStatus"
import type {
  AuthorizeNewOperationRequest,
  ChatContentNode,
  ChatImage,
  ChatReference,
  Message,
} from "@/types"
import type { SkillSummary } from "@/types/skill"
import type { ChatComposerDraftSnapshot } from "./chatHelpers"

interface UseChatSendOptions {
  urlSessionId: string | undefined
  urlSessionIdRef: MutableRefObject<string | undefined>
  sessionId: string | null
  isWelcomeMode: boolean
  input: string
  setInput: Dispatch<SetStateAction<string>>
  attachedImages: ChatImage[]
  setAttachedImages: Dispatch<SetStateAction<ChatImage[]>>
  chatReferences: ChatReference[]
  setChatReferences: Dispatch<SetStateAction<ChatReference[]>>
  chatContentNodes: ChatContentNode[]
  setChatContentNodes: Dispatch<SetStateAction<ChatContentNode[]>>
  selectedSkill: SkillSummary | null
  setSelectedSkill: Dispatch<SetStateAction<SkillSummary | null>>
  setInvalidRefs: Dispatch<SetStateAction<Record<string, string>>>
  composerDraftRef: MutableRefObject<ChatComposerDraftSnapshot>
  inputRef: RefObject<HTMLTextAreaElement | null>
  editorHostRef: RefObject<HTMLElement | null>
  isPinnedToBottomRef: MutableRefObject<boolean>
  setShowScrollPill: Dispatch<SetStateAction<boolean>>
  isStreaming: boolean
  isLoadingSession: boolean
  isCompacting: boolean
  setIsCompacting: Dispatch<SetStateAction<boolean>>
  setContextAction: Dispatch<SetStateAction<ContextActionState | null>>
  imagesAllowed: boolean
  createSession: () => Promise<string | null>
  addMessage: (message: Message) => void
  beginTurn: (messageId?: string, boundSessionId?: string) => void
  hardReset: () => void
  clearDeferredBackgroundTasks?: () => void
  pendingAuthorizeConfirms: AuthorizeNewOperationConfirm[]
  dismissAuthorizeConfirm: (requestId: string) => void
  dismissBulkDeleteConfirm: () => void
  cancelPendingReuse: () => void
  navigate: NavigateFunction
  handleError: (error: StandardError, options?: ErrorHandlerOptions) => void
}

export function useChatSend({
  urlSessionId,
  urlSessionIdRef,
  sessionId,
  isWelcomeMode,
  input,
  setInput,
  attachedImages,
  setAttachedImages,
  chatReferences,
  setChatReferences,
  chatContentNodes,
  setChatContentNodes,
  selectedSkill,
  setSelectedSkill,
  setInvalidRefs,
  composerDraftRef,
  inputRef,
  editorHostRef,
  isPinnedToBottomRef,
  setShowScrollPill,
  isStreaming,
  isLoadingSession,
  isCompacting,
  setIsCompacting,
  setContextAction,
  imagesAllowed,
  createSession,
  addMessage,
  beginTurn,
  hardReset,
  clearDeferredBackgroundTasks,
  pendingAuthorizeConfirms,
  dismissAuthorizeConfirm,
  dismissBulkDeleteConfirm,
  cancelPendingReuse,
  navigate,
  handleError,
}: UseChatSendOptions) {
  const { t, i18n } = useTranslation(["common", "chat"])
  const { toast } = useToast()

  const handleSend = useCallback(async (
    _e?: React.MouseEvent | React.KeyboardEvent,
    overrides?: {
      message?: string
      authorizeNewOperation?: AuthorizeNewOperationRequest
    },
  ): Promise<boolean> => {
    const trimmedInput = (overrides?.message ?? input).trim()
    const isOverrideSend = overrides?.message !== undefined
    const activeSkill = !isOverrideSend ? selectedSkill : null
    if ((!trimmedInput && attachedImages.length === 0 && !activeSkill) || isStreaming || isLoadingSession || isCompacting) return false
    const draftSession = urlSessionId ?? "new"

    if (!isOverrideSend && attachedImages.length > 0 && !imagesAllowed) {
      toast({ title: t("chat:model.visionError"), variant: "destructive" })
      return false
    }

    const hasInlineRefs = !isOverrideSend && chatContentNodes.some((n) => n.kind === "reference")
    const skillPayload = applySelectedSkillToSendPayload({
      skill: activeSkill,
      trimmedInput,
      contentNodes: hasInlineRefs ? [...chatContentNodes] : undefined,
      isZh: Boolean(i18n.language?.toLowerCase().startsWith("zh")),
    })
    const nodesToValidate = skillPayload.contentNodes ?? chatContentNodes

    if (!isOverrideSend && nodesToValidate.some((n) => n.kind === "reference")) {
      const capCode = validateSendContent(nodesToValidate)
      if (capCode) {
        saveSessionDraft({
          sessionId: draftSession,
          message: input,
          references: chatReferences,
          contentNodes: chatContentNodes.length > 0 ? chatContentNodes : undefined,
          selectedSkill: activeSkill ?? undefined,
          updatedAt: Date.now(),
        })
        toast({ title: t("chat:mention.contentOverLimit"), variant: "destructive" })
        return false
      }
    }

    if (!isOverrideSend && chatReferences.length > 0) {
      try {
        const resolved = await resolveMentions(chatReferences)
        if (!sessionUnchangedAfterAwait(draftSession, urlSessionIdRef.current)) {
          return false
        }
        if (!resolved.ok) {
          const next: Record<string, string> = {}
          for (const r of resolved.resolutions) {
            if (!r.ok) next[mentionKey(r.type, r.id)] = r.detail
          }
          setInvalidRefs(next)
          saveSessionDraft({
            sessionId: draftSession,
            message: input,
            references: chatReferences,
            contentNodes: chatContentNodes.length > 0 ? chatContentNodes : undefined,
            selectedSkill: activeSkill ?? undefined,
            updatedAt: Date.now(),
          })
          toast({
            title: t("chat:mention.invalidSend", "部分引用无效，请修正后重发"),
            variant: "destructive",
          })
          return false
        }
        setInvalidRefs({})
      } catch {
        if (!sessionUnchangedAfterAwait(draftSession, urlSessionIdRef.current)) {
          return false
        }
        setInvalidRefs({})
      }
    } else if (!isOverrideSend) {
      setInvalidRefs({})
    }

    let targetSessionId = sessionId
    if (isWelcomeMode) {
      const newSessionId = await createSession()
      if (!sessionUnchangedAfterAwait(draftSession, urlSessionIdRef.current)) {
        return false
      }
      if (!newSessionId) {
        handleError(new Error("Failed to create session"), { operation: "Create session", showToast: false })
        return false
      }
      targetSessionId = newSessionId
      clearSessionDraft("new")
      useStore.getState().setPendingTurnHint(newSessionId)
      navigate(`/chat/${newSessionId}`)
    }

    cancelPendingReuse()

    const sentImages = !isOverrideSend && attachedImages.length > 0 ? [...attachedImages] : undefined
    const sentReferences = !isOverrideSend && chatReferences.length > 0 ? [...chatReferences] : undefined
    const outboundMessage = skillPayload.message
    const messageContent = outboundMessage || (attachedImages.length > 0 ? "[Image]" : "")
    const sentContentNodes = skillPayload.contentNodes
    const userMessage: Message = {
      id: generateId(),
      role: "user",
      content: messageContent,
      timestamp: Date.now(),
      images: sentImages,
      contentNodes: sentContentNodes,
    }
    addMessage(userMessage)

    isPinnedToBottomRef.current = true
    setShowScrollPill(false)

    const draftStash = !isOverrideSend
      ? {
          message: input,
          references: chatReferences,
          contentNodes: chatContentNodes.length > 0 ? chatContentNodes : undefined,
          images: attachedImages,
          selectedSkill,
        }
      : null

    if (!isOverrideSend) {
      composerDraftRef.current = {
        input: "",
        references: [],
        nodes: [],
        images: [],
        selectedSkill: null,
      }
      setInput("")
      setAttachedImages([])
      setChatReferences([])
      setChatContentNodes([])
      setSelectedSkill(null)
      setInvalidRefs({})

      if (inputRef.current) {
        inputRef.current.style.height = "40px"
      }
    }

    if (!targetSessionId) {
      if (draftStash) {
        setInput(draftStash.message)
        setAttachedImages(draftStash.images)
        setChatReferences(draftStash.references)
        setChatContentNodes(draftStash.contentNodes ?? [])
        setSelectedSkill(draftStash.selectedSkill)
        markDraftForRetry(draftSession, {
          message: draftStash.message,
          references: draftStash.references,
          contentNodes: draftStash.contentNodes,
          selectedSkill: draftStash.selectedSkill ?? undefined,
        })
      }
      handleError(new Error("No valid session ID"), { operation: "Send message", showToast: false })
      return false
    }

    ws.setSessionId(targetSessionId)
    beginTurn(undefined, targetSessionId)

    const authorizeNewOperation =
      overrides?.authorizeNewOperation ??
      resolveAuthorizeNewOperationForSend(trimmedInput, pendingAuthorizeConfirms) ??
      undefined
    const sentSkills = isOverrideSend ? undefined : (activeSkill ? [activeSkill.id] : [])
    const { wireOk, requestId } = ws.sendMessage(
      outboundMessage,
      sentImages,
      sentSkills,
      undefined,
      sentReferences,
      sentContentNodes,
      authorizeNewOperation,
    )

    const stashSession = targetSessionId || draftSession
    if (!isOverrideSend && draftStash) {
      stashPendingDraft(requestId, stashSession, draftStash)
    }
    if (!wireOk) {
      hardReset()
      useStore.setState((s) => ({
        messages: s.messages.filter((m) => m.id !== userMessage.id),
      }))
      if (!isOverrideSend && draftStash) {
        settlePendingDraft(requestId, "failed")
        setInput(draftStash.message)
        setAttachedImages(draftStash.images)
        setChatReferences(draftStash.references)
        setChatContentNodes(draftStash.contentNodes ?? [])
        setSelectedSkill(draftStash.selectedSkill)
      }
      toast({ title: t("chat:errors.sendMessage"), variant: "destructive" })
      focusChatComposer(editorHostRef, inputRef)
      return false
    } else {
      void ws.waitForReceiveAck(requestId).then((ack) => {
        if (ack.status === "accepted") {
          clearDeferredBackgroundTasks?.()
          if (!isOverrideSend && draftStash) {
            settlePendingDraft(requestId, "accepted")
          }
          return
        }
        hardReset()
        ws.dropPendingByRequestId(requestId)
        useStore.setState((s) => ({
          messages: s.messages.filter((m) => m.id !== userMessage.id),
        }))
        if (!isOverrideSend && draftStash) {
          const restored = settlePendingDraft(requestId, "failed")
          if (restored) {
            const live = composerDraftRef.current
            const currentSession = urlSessionIdRef.current ?? "new"
            if (
              canHydrateDraftIntoEditor(restored.sessionId, currentSession, {
                message: live.input,
                references: live.references,
                contentNodes: live.nodes,
                images: live.images,
                selectedSkill: live.selectedSkill,
              })
            ) {
              setInput(restored.message)
              setAttachedImages(restored.images ?? [])
              setChatReferences(restored.references)
              setChatContentNodes(restored.contentNodes ?? [])
              setSelectedSkill(restored.selectedSkill ?? null)
            }
          }
        }
        const isCompactingReject =
          ack.status === "rejected" && ack.reason === "session_compacting"
        if (isCompactingReject) {
          setIsCompacting(true)
          setContextAction((prev) => prev ?? { phase: "running" })
          toast({ title: t("chat:errors.sessionCompacting") })
        } else {
          toast({ title: t("chat:errors.sendMessage"), variant: "destructive" })
        }
      })
    }

    focusChatComposer(editorHostRef, inputRef)
    return true
  }, [
    input,
    selectedSkill,
    attachedImages,
    isStreaming,
    isLoadingSession,
    isCompacting,
    urlSessionId,
    urlSessionIdRef,
    imagesAllowed,
    chatContentNodes,
    chatReferences,
    i18n.language,
    toast,
    t,
    sessionId,
    isWelcomeMode,
    createSession,
    handleError,
    navigate,
    cancelPendingReuse,
    addMessage,
    isPinnedToBottomRef,
    setShowScrollPill,
    composerDraftRef,
    setInput,
    setAttachedImages,
    setChatReferences,
    setChatContentNodes,
    setSelectedSkill,
    setInvalidRefs,
    inputRef,
    editorHostRef,
    beginTurn,
    clearDeferredBackgroundTasks,
    pendingAuthorizeConfirms,
    hardReset,
    setIsCompacting,
    setContextAction,
  ])

  const handleConfirmAuthorize = useCallback((confirm: AuthorizeNewOperationConfirm) => {
    const phrase = i18n.language?.startsWith("zh") ? "确认重跑" : "confirm re-run"
    dismissAuthorizeConfirm(confirm.requestId)
    void handleSend(undefined, {
      message: phrase,
      authorizeNewOperation: toAuthorizeRequest(confirm),
    })
  }, [dismissAuthorizeConfirm, handleSend, i18n.language])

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
    void handleSend(undefined, { message: phrase })
  }, [dismissBulkDeleteConfirm, handleSend, i18n.language, t])

  const handleCancelBulkDelete = useCallback(() => {
    const phrase = i18n.language?.startsWith("zh") ? "取消删除" : "Cancel deletion"
    dismissBulkDeleteConfirm()
    void handleSend(undefined, { message: phrase })
  }, [dismissBulkDeleteConfirm, handleSend, i18n.language])

  const handleKeyDown = useCallback((e: React.KeyboardEvent) => {
    if (e.key === "Enter" && !e.shiftKey) {
      if (
        e.nativeEvent.isComposing ||
        (e.nativeEvent as KeyboardEvent).keyCode === 229
      ) {
        return
      }
      e.preventDefault()
      void handleSend()
    }
  }, [handleSend])

  return {
    handleSend,
    handleConfirmAuthorize,
    handleConfirmBulkDelete,
    handleCancelBulkDelete,
    handleKeyDown,
  }
}
