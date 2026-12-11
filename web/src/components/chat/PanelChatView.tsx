import { contextUsageSnapshot, type ContextTokenUsage } from '@/lib/contextUsage'
/**
 * PanelChatView - Independent chat interface for the global side panel
 *
 * Has its own session and messages, completely independent from the main chat page.
 * Handles WebSocket streaming, message rendering, and input.
 * Renders through the shared ChatMessages + ChatComposer — same design as the
 * chat page (model selector and image upload included; no skill selector or
 * session history).
 */

import { useState, useRef, useEffect, useCallback, useMemo } from "react"
import { useTranslation } from "react-i18next"
import { useStore } from "@/store"
import { BuiltinModelWizard } from "@/components/llm/BuiltinModelWizard"
import { generateId } from "@/lib/id"
import { ws } from "@/lib/websocket"
import { api } from "@/lib/api"
import type {
  AuthorizeNewOperationRequest,
  ChatContentNode,
  ChatImage,
  ChatReference,
  Message,
} from "@/types"
import { filterPartialMessages, mergeMessagesForDisplay as mergeAssistantMessages } from "@/lib/messageUtils"
import { useChatStream } from "@/hooks/useChatStream"
import {
  selectLlmBackendState,
  selectChatActions,
} from "@/store/selectors"
import { useToast } from "@/hooks/use-toast"
import type { SkillSummary } from "@/types/skill"
import {
  applySelectedSkillToSendPayload,
  extractLeadingSkillFromContentNodes,
  parseLeadingSlashSkillPrefix,
} from "@/lib/chat/slashSkill"
import {
  getCachedSlashSkillsById,
  loadSlashSkillsCatalog,
  seedSlashSkillsCatalog,
} from "@/lib/chat/slashSkillCatalog"
import { pickPageAssistant, panelSessionKey, profileFingerprint, readStoredPanelSession, writeStoredPanelSession } from "./pageAssistant"
import { useLocation } from "react-router-dom"
import { ChatMessages } from "./ChatMessages"
import { ChatComposer } from "./ChatComposer"
import { ContextActionStatus, type ContextActionState } from "./ContextActionStatus"
import {
  clearSessionDraft,
  contentNodesToComposerFields,
  hasPendingDraftForSession,
  loadSessionDraft,
  markDraftForRetry,
  normalizeContentNodes,
  saveSessionDraft,
  canHydrateDraftIntoEditor,
  composerReplaceTextOnly,
  settlePendingDraft,
  stashPendingDraft,
  validateSendContent,
} from "@/lib/chat/contentProtocol"
import {
  resolveAuthorizeNewOperationForSend,
  toAuthorizeRequest,
  type AuthorizeNewOperationConfirm,
} from "@/lib/chat/authorizeNewOperation"
import { AuthorizeConfirmBar } from "./AuthorizeConfirmBar"
import {
  BulkDeleteConfirmCard,
  type PendingBulkDeleteConfirm,
} from "./BulkDeleteConfirmCard"
import { ChatScrollPill } from "./ChatScrollPill"
import { X, Minimize2, Bot, Plus, Settings, Cpu, Download } from "lucide-react"
import { Button } from "@/components/ui/button"

/** Pin at most this many page-matched skills per send (prompt-budget guard). */
const MAX_PINNED_SKILLS = 5

/** Match installed skills against a page's domain keywords (name/category/keywords). */
function matchSkills(skills: SkillSummary[], keywords: string[]): string[] {
  if (keywords.length === 0) return []
  const kw = keywords.map((k) => k.toLowerCase())
  return skills
    .filter((s) => {
      const hay = [s.name, s.category, ...(s.keywords || [])].join(" ").toLowerCase()
      return kw.some((k) => hay.includes(k))
    })
    .slice(0, MAX_PINNED_SKILLS)
    .map((s) => s.id)
}

interface PanelChatViewProps {
  onClose: () => void
  onStreamingChange: (streaming: boolean) => void
  showMinimize?: boolean
  onNavigateToSettings?: () => void
}

export function PanelChatView({ onClose, onStreamingChange, showMinimize, onNavigateToSettings }: PanelChatViewProps) {
  const { t } = useTranslation(["chat", "common"])
  const { toast } = useToast()

  // Only read LLM backend state from global store (read-only, never affects chat page)
  const { llmBackends, llmBackendLoading } = useStore(selectLlmBackendState)
  const { loadBackends } = useStore(selectChatActions)
  const activeBackendId = useStore((s) => s.activeBackendId)
  const activateBackend = useStore((s) => s.activateBackend)
  const pendingChatAttachment = useStore((s) => s.pendingChatAttachment)
  const consumePendingChatAttachment = useStore((s) => s.consumePendingChatAttachment)
  const [panelWizardOpen, setPanelWizardOpen] = useState(false)
  const user = useStore((s) => s.user)

  // Sync the active backend to the WS singleton — the same effect the chat
  // page runs. Without it, switching models from the panel updates the store
  // and server, but outgoing frames keep the stale ws backendId and the next
  // message still runs on the old model (the server only reconfigures the
  // session agent when an explicit backendId rides the request).
  useEffect(() => {
    ws.setActiveBackend(activeBackendId)
  }, [activeBackendId])

  // Independent panel state — does NOT touch global messages/sessionId
  const [panelMessages, setPanelMessages] = useState<Message[]>([])
  const [isHistoryLoading, setIsHistoryLoading] = useState(true)
  /** Session id whose detached turn this panel resumed — drives the poll.
   *  The panel has no recovery dialog; restore is automatic. */
  const [resumedPendingPanel, setResumedPendingPanel] = useState<string | null>(null)
  const [attachedImages, setAttachedImages] = useState<ChatImage[]>([])
  const panelSessionIdRef = useRef<string | null>(null)
  // Session-filter binding for useChatStream. Unlike panelSessionIdRef this
  // is NEVER nulled on page change: while a page switch finds the next
  // session, the PREVIOUS page's turn may still be streaming on the shared
  // socket — binding to the stale id keeps those events filtered out
  // (null/undefined would mean "accept everything" and drive a phantom bubble).
  // Start with a non-matching sentinel (same idea as chat page WELCOME_DETACHED).
  const PANEL_UNBOUND = "\u0000__panel_unbound__"
  const filterSessionIdRef = useRef<string>(PANEL_UNBOUND)

  // Shared stream state machine (the same one the chat page uses) — the
  // panel's view-specific behavior rides the callbacks: local-message
  // persistence (seconds-precision timestamps), reset-on-error, and the
  // post-end reconciliation against the server's canonical history.
  const [contextTokens, setContextTokens] = useState<ContextTokenUsage | null>(null)
  const [isCompacting, setIsCompacting] = useState(false)
  const isCompactingRef = useRef(false)
  isCompactingRef.current = isCompacting
  const [contextAction, setContextAction] = useState<ContextActionState | null>(null)

  const panelMountedRef = useRef(true)
  const panelReuseSeqRef = useRef(0)
  useEffect(() => {
    panelMountedRef.current = true
    return () => {
      panelMountedRef.current = false
    }
  }, [])
  useEffect(() => {
    if (contextAction?.phase !== "done" && contextAction?.phase !== "failed") return
    const timer = window.setTimeout(() => setContextAction(null), 3200)
    return () => window.clearTimeout(timer)
  }, [contextAction])

  const {
    isStreaming,
    hasReceivedEvent,
    isStreamingRef,
    streamingMessageId,
    streamingContent,
    streamingThinking,
    streamingToolCalls,
    pendingAuthorizeConfirms,
    pendingBulkDeleteConfirm,
    roundContents,
    streamingRoundThinking,
    currentRound,
    beginTurn,
    hardReset,
    restore,
    restoreIfBehind,
    dismissAuthorizeConfirm,
    dismissBulkDeleteConfirm,
  } = useChatStream({
    onContextCompacting: () => {
      setIsCompacting(true)
      setContextAction({ phase: "running" })
    },
    onContextCompacted: (count, _sid, failed) => {
      // Post-compact tokenUsage is applied via onTokenUsage when present.
      setIsCompacting(false)
      if (failed) {
        setContextAction({ phase: "failed" })
      } else if (count > 0) {
        setContextAction({ phase: "done", summarizedCount: count })
      } else {
        setContextAction(null)
      }
    },
    onTokenUsage: (usage) => setContextTokens(usage),
    // Drop events from other sessions — the chat page shares this socket.
    // See filterSessionIdRef: intentionally never cleared on page change.
    sessionId: filterSessionIdRef.current,
    onCancelled: () => {
      // Cross-view cancel: stop the pending-poll before its next 3s tick
      // resurrects a ghost stream from a deleted snapshot.
      setResumedPendingPanel(null)
    },
    onEnd: (result) => {
      setResumedPendingPanel(null)
      if (result.interrupted) {
        // The accumulator was reset mid-turn — the local assembly holds a
        // tail only. Skip it and force-adopt the server's full message
        // (the reconcile below skips when lengths match, which they would
        // for a truncated single message — hence this dedicated path).
        const sid = panelSessionIdRef.current
        if (sid) {
          api.getSessionHistory(sid, undefined, { skipErrorToast: true }).then(r => {
            if (isStreamingRef.current) return
            setPanelMessages(mergeAssistantMessages(r.messages || []))
          }).catch(() => {})
        }
        return
      }
      addPanelMessage({
        id: result.id,
        role: "assistant",
        content: result.content,
        timestamp: Math.floor(Date.now() / 1000),
        thinking: result.thinking,
        tool_calls: result.toolCalls.length > 0 ? result.toolCalls : undefined,
        round_contents: result.roundContents,
        systemNotes: result.systemNotes,
        goalStatus: result.goalStatus,
        endReason: result.endReason,
        round_thinking: result.roundThinking,
        attachments: result.attachments,
      })
      // Reconcile with the server's canonical history. The live assembly
      // above can diverge from what the server persisted (interleaved
      // turns, replayed round events, mid-stream remounts) — reloading
      // converges the panel to exactly what /chat renders.
      const sid = panelSessionIdRef.current
      if (sid) {
        api.getSessionHistory(sid, undefined, { skipErrorToast: true }).then(r => {
          // A new stream started while the fetch was in flight — keep
          // the live state; the next end reconciles again.
          if (isStreamingRef.current) return
          const merged = mergeAssistantMessages(r.messages || [])
          setPanelMessages(prev =>
            // Same turn count → the live assembly is already correct AND
            // holds stable local ids. Adopting server ids here would
            // change every React key and remount the whole list (the
            // visible "snap to one message" at completion). Only take
            // server truth when it actually diverges.
            merged.length === prev.length ? prev : merged
          )
        }).catch(() => { /* keep the live assembly */ })
      }
    },
    onError: (message) => {
      addPanelMessage({
        id: generateId(),
        role: "assistant",
        content: `**${t("errors.llmError")}**\n\n${message}`,
        timestamp: Math.floor(Date.now() / 1000),
      })
      hardReset()
    },
  })

  const [input, setInput] = useState("")
  const [panelReferences, setPanelReferences] = useState<ChatReference[]>([])
  const [panelContentNodes, setPanelContentNodes] = useState<ChatContentNode[]>([])
  const [selectedSkill, setSelectedSkill] = useState<SkillSummary | null>(null)
  const panelDraftSessionRef = useRef<string | null>(null)
  const suppressPanelDraftSyncRef = useRef(false)
  /** Latest composer state — the page-change draft restore reads it without
   *  re-running on every keystroke (E15). */
  const panelComposerRef = useRef({
    input,
    references: panelReferences,
    nodes: panelContentNodes,
    images: attachedImages,
    selectedSkill,
  })
  panelComposerRef.current = {
    input,
    references: panelReferences,
    nodes: panelContentNodes,
    images: attachedImages,
    selectedSkill,
  }
  const inputRef = useRef<HTMLTextAreaElement>(null)
  const editorHostRef = useRef<HTMLElement | null>(null)
  const [sendPhase, setSendPhase] = useState<"idle" | "preparing" | "waiting">("idle")
  const [sendElapsedSeconds, setSendElapsedSeconds] = useState(0)
  const sendInProgressRef = useRef(false)
  const sendEpochRef = useRef(0)
  const sendStartedAtRef = useRef<number | null>(null)
  const pendingAssistantMessageIdRef = useRef<string | null>(null)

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
  }, [sendPhase])

  useEffect(() => {
    if (sendPhase === "waiting" && !isStreaming) {
      setSendPhase("idle")
      sendInProgressRef.current = false
    }
  }, [isStreaming, sendPhase])

  // Page context — reactive, only read when sending first message.
  // The page-scoped assistant specializes the panel per route: its
  // systemPromptSuffix is baked into the session's REAL system prompt at
  // creation (sessionConfig), its tool list becomes the session allowlist,
  // and matching skills get pinned on every send.
  const location = useLocation()
  const { i18n } = useTranslation()
  const dashboards = useStore((s) => s.dashboards)

  // Base profile — derived from URL + language ONLY. This is the fingerprint
  // source: the fingerprint decides whether a stored session is still valid,
  // so anything store-derived must stay out of it. (The dashboard component
  // snapshot below used to ride the fingerprint — editing the dashboard via
  // the panel, or the dashboards store not having loaded yet at restore
  // time, both flipped it and readStoredPanelSession DELETED the pointer.
  // Conversations on dashboard pages were lost on every refresh.)
  const baseAssistant = useMemo(
    () => pickPageAssistant(location.pathname, i18n.language),
    [location.pathname, i18n.language]
  )
  const sessionFingerprint = useMemo(() => profileFingerprint(baseAssistant), [baseAssistant])

  const assistant = useMemo(() => {
    if (!baseAssistant) return null
    // Unified dashboard domain bucket (`visual-dashboard`) across both
    // `/visual-dashboard` and `/visual-dashboard/:id`, so creating, switching,
    // or deleting all dashboards never drops or resets the floating chat
    // session. When on `/visual-dashboard/:id`, enrich the creation-time
    // system prompt suffix with the open dashboard snapshot.
    const m = location.pathname.match(/^\/visual-dashboard\/([^/]+)/)
    if (baseAssistant.key === "visual-dashboard" && m) {
      const dash = dashboards.find((d) => d.id === m[1])
      if (!dash) {
        return baseAssistant
      }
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
  // Current page bucket ('devices' | 'visual-dashboard' | 'default') — drives
  // the per-page session key. Derived outside effects so intra-domain route
  // transitions (/visual-dashboard/:id <-> /visual-dashboard) preserve the session.
  const pageKey = assistant?.key ?? "default"
  const currentPageKeyRef = useRef(pageKey)
  // Skill ids matched for the current page (refreshed on page change)
  const matchedSkillIdsRef = useRef<string[]>([])

  // Refs
  const messagesEndRef = useRef<HTMLDivElement>(null)
  const scrollContainerRef = useRef<HTMLDivElement>(null)
  const isPinnedRef = useRef(true)
  const [showScrollPill, setShowScrollPill] = useState(false)
  const onStreamingChangeRef = useRef(onStreamingChange)
  useEffect(() => { onStreamingChangeRef.current = onStreamingChange }, [onStreamingChange])

  // Sync streaming state to parent
  useEffect(() => {
    onStreamingChangeRef.current(isStreaming || sendPhase !== "idle")
  }, [isStreaming, sendPhase])

  const handlePanelScroll = useCallback(() => {
    const el = scrollContainerRef.current
    if (!el) return
    const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight
    isPinnedRef.current = distanceFromBottom < 80
    setShowScrollPill(distanceFromBottom > 120)
  }, [])

  const scrollPanelToBottom = useCallback(() => {
    isPinnedRef.current = true
    setShowScrollPill(false)
    messagesEndRef.current?.scrollIntoView({ behavior: "smooth" })
  }, [])

  // Auto-scroll — same pinning rule as the chat page: once the user scrolls
  // up to read, streaming updates must not yank them back to the bottom.
  useEffect(() => {
    if (!isPinnedRef.current) return
    messagesEndRef.current?.scrollIntoView({
      behavior: isStreaming ? "smooth" : "instant",
    })
  }, [panelMessages, streamingContent, isStreaming])

  // Add message to local panel state (NOT global store)
  const addPanelMessage = useCallback((msg: Message) => {
    setPanelMessages(prev => [...prev, msg])
  }, [])

  // Detached-turn poll for a resumed panel turn: adopt the server snapshot
  // when ahead; when pending clears the turn finished server-side — reload
  // the panel history and clear the restored display.
  useEffect(() => {
    if (!resumedPendingPanel) return
    // Only poll while this is still the panel's active session (page
    // switches swap it — see the init effect's reset block).
    if (panelSessionIdRef.current !== resumedPendingPanel) {
      setResumedPendingPanel(null)
      return
    }
    let stopped = false
    let lastLen = -1
    let stallTicks = 0
    const timer = setInterval(() => {
      if (stopped) return
      api.getPendingStream(resumedPendingPanel).then(result => {
        if (stopped || panelSessionIdRef.current !== resumedPendingPanel) return
        if (result?.hasPending) {
          // Stall guard: 60s without snapshot growth = server died mid-turn.
          // Tool-call COUNT is part of the signature (slow tools grow no text).
          const len = (result.content || "").length + (result.thinking || "").length
            + (result.toolCalls?.length ?? 0)
            + Object.values(result.roundContents || {}).reduce((a, b) => a + b.length, 0)
          // Stall = 60s with no growth across SUCCESSFUL polls. (A previous
          // "resultless last call ⇒ 10-minute cap" branch was dead code: the
          // server emits a tool batch's Start/End back-to-back after
          // execution completes, so an EXECUTING tool never appears
          // resultless in a snapshot.)
          if (len > lastLen) { lastLen = len; stallTicks = 0 }
          else stallTicks += 1
          restoreIfBehind(result.content || "", result.thinking || "",
            { toolCalls: result.toolCalls, roundContents: result.roundContents, currentRound: result.currentRound })
          if (stallTicks >= 20) {
            setResumedPendingPanel(null)
            hardReset()
          }
        } else {
          setResumedPendingPanel(null)
          hardReset()
          api.getSessionHistory(resumedPendingPanel, undefined, { skipErrorToast: true })
            .then(r => {
              if (isStreamingRef.current) return
              setPanelMessages(mergeAssistantMessages(r.messages || []))
            }).catch(() => {})
        }
      }).catch(() => {
        // Transient blip OR a dead server — both count toward the stall
        // cap (a dead server rejects every poll; the old catch-branch
        // polled forever). A blip resets on the next successful poll.
        if (stopped) return
        stallTicks += 1
        if (stallTicks >= 20) {
          setResumedPendingPanel(null)
          hardReset()
        }
      })
    }, 3000)
    return () => { stopped = true; clearInterval(timer) }
  }, [resumedPendingPanel, restoreIfBehind, hardReset, isStreamingRef])

  // Create a new panel session for the current page. The page profile
  // (system-prompt suffix + tool allowlist) rides the creation request —
  // the backend honors sessionConfig only at this moment. The stored
  // fingerprint is the BASE profile's (never the dashboard snapshot) — see
  // the baseAssistant comment.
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
        filterSessionIdRef.current = result.sessionId
        writeStoredPanelSession(currentPageKeyRef.current, result.sessionId, profileFingerprint(baseAssistant))
        ws.setSessionId(result.sessionId)
        isPinnedRef.current = true
        setShowScrollPill(false)
        setIsHistoryLoading(false)
        return result.sessionId as string
      }
    } catch { /* handled by the caller; the panel can retry on the next send */ }
    setIsHistoryLoading(false)
    return null
  }, [assistant, baseAssistant])

  // Initialize/re-init the panel ONLY when switching domain buckets (`pageKey`)
  // or base profile fingerprint (e.g. language change). Intra-domain route
  // transitions (/visual-dashboard/:id <-> /visual-dashboard) keep the active
  // conversation uninterrupted.
  useEffect(() => {
    loadBackends()

    currentPageKeyRef.current = pageKey
    matchedSkillIdsRef.current = []

    // Park previous page's draft before switching away.
    const prevDraftSession = panelDraftSessionRef.current
    if (prevDraftSession) {
      const cur = panelComposerRef.current
      const isBareAtOnly = cur.input.trim() === "@" && cur.references.length === 0 && !cur.selectedSkill
      if (!isBareAtOnly && (cur.input !== "" || cur.references.length > 0 || cur.nodes.length > 0 || cur.selectedSkill != null)) {
        saveSessionDraft({
          sessionId: prevDraftSession,
          message: cur.input,
          references: cur.references,
          contentNodes: cur.nodes.length > 0 ? cur.nodes : undefined,
          selectedSkill: cur.selectedSkill ?? undefined,
          updatedAt: Date.now(),
        })
      } else if (!hasPendingDraftForSession(prevDraftSession)) {
        clearSessionDraft(prevDraftSession)
      }
    }

    // Reset transient state from the previous page's conversation —
    // including a resumed poll: keyed to the OLD page's session, it would
    // re-inject that conversation's content into the new page's panel.
    panelSessionIdRef.current = null
    panelDraftSessionRef.current = null
    suppressPanelDraftSyncRef.current = true
    panelComposerRef.current = {
      input: "",
      references: [],
      nodes: [],
      images: [],
      selectedSkill: null,
    }
    setContextTokens(null)
    sendEpochRef.current += 1
    panelReuseSeqRef.current += 1
    sendInProgressRef.current = false
    setSendPhase("idle")
    isPinnedRef.current = true
    setShowScrollPill(false)
    setPanelMessages([])
    setIsCompacting(false)
    setContextAction(null)
    setInput("")
    setPanelReferences([])
    setPanelContentNodes([])
    setSelectedSkill(null)
    setIsHistoryLoading(true)
    setResumedPendingPanel(null)
    hardReset()

    // Fingerprint-aware: a session whose creation-time profile (prompt
    // suffix / tool allowlist / language) no longer matches is dropped —
    // reusing it would silently keep the OLD specialization forever.
    // sessionFingerprint comes from the URL/i18n-derived base profile, so
    // neither dashboard edits nor store load timing can flip it.
    // Async-chain cancellation: a fast page switch re-runs this effect
    // (the reset block above runs synchronously), but the OLD chain's late
    // callbacks used to still fire — stomping panelSessionIdRef with the
    // previous page's id, restoring ITS stream, and pinning the poll key.
    // The poll guard only cleared the key, never the restored stream state.
    let initCancelled = false
    const persistedId = readStoredPanelSession(pageKey, sessionFingerprint)
    panelDraftSessionRef.current = persistedId ?? null
    if (persistedId) {
      // Draft lifecycle (E15): entering this page's conversation with an
      // EMPTY composer restores its persisted draft (failed-send / refresh
      // recovery). In-progress typing is never clobbered; a successful send
      // clears the key (handleSend).
      const cur = panelComposerRef.current
      if (
        !hasPendingDraftForSession(persistedId) &&
        cur.input === "" &&
        cur.references.length === 0 &&
        cur.nodes.length === 0 &&
        cur.selectedSkill == null
      ) {
        const draft = loadSessionDraft(persistedId)
        if (draft && (draft.message || draft.references.length > 0 || draft.selectedSkill)) {
          suppressPanelDraftSyncRef.current = true
          setInput(draft.message)
          setPanelReferences(draft.references)
          setPanelContentNodes(draft.contentNodes ?? [])
          setSelectedSkill(draft.selectedSkill ?? null)
        }
      }
      // Load history for this page's persisted session
      api.getSessionHistory(persistedId, undefined, { skipErrorToast: true }).then(result => {
        if (initCancelled) return
        panelSessionIdRef.current = persistedId
        panelDraftSessionRef.current = persistedId
        setContextTokens(null)
        filterSessionIdRef.current = persistedId
        ws.setSessionId(persistedId)
        const merged = mergeAssistantMessages(result.messages || [])
        setPanelMessages(merged)
        setIsHistoryLoading(false)
        // A turn that was generating when the page unmounted/refreshed is
        // still running server-side; its events went to a dead socket. The
        // panel has no recovery dialog — restore the partial answer and let
        // the poll below carry it to completion.
        api.getPendingStream(persistedId).then(p => {
          if (initCancelled) return
          if (p?.hasPending) {
            restore(p.content || "", p.thinking || "",
              { toolCalls: p.toolCalls, roundContents: p.roundContents, currentRound: p.currentRound })
            setResumedPendingPanel(persistedId)
          }
        }).catch(() => {})
        api.getSession(persistedId).then(res => {
          if (!initCancelled && res?.isCompacting === true) {
            setIsCompacting(true)
            setContextAction(prev => prev ?? { phase: "running" })
          }
        }).catch(() => {})
      }).catch(() => {
        if (initCancelled) return
        // Session no longer exists — clear the bucket; a fresh one (with the
        // page profile) is created lazily on first send.
        localStorage.removeItem(panelSessionKey(pageKey))
        panelDraftSessionRef.current = null
        setIsHistoryLoading(false)
      })
    } else {
      // Lazy creation on first send — the profile must be fresh at that point
      setIsHistoryLoading(false)
    }

    // Best-effort skill matching for this page's domain
    if (assistant && assistant.skillKeywords.length > 0) {
      api.listSkills(1, 100).then(res => {
        if (initCancelled) return
        const skills = res.skills || []
        seedSlashSkillsCatalog(skills)
        matchedSkillIdsRef.current = matchSkills(skills, assistant.skillKeywords)
      }).catch(() => { /* skills stay unpinned */ })
    }
    return () => { initCancelled = true }
  }, [pageKey, sessionFingerprint]) // eslint-disable-line react-hooks/exhaustive-deps

  // Live-sync panel composer draft & selectedSkill into localStorage so refresh
  // preserves them and dismissing a restored `/` skill clears the stored draft.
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
  }, [pageKey, input, panelReferences, panelContentNodes, selectedSkill, isStreaming, isHistoryLoading])

  // Consume attachments/prompts queued when opening the panel from another view
  // (e.g., Dashboard toolbar "Send to AI" screenshot). Runs after page-init so
  // session draft restore cannot overwrite the newly attached screenshot.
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
        const additions = draft.references!.filter(
          (r) => !existingKeys.has(`${r.type}:${r.id}`),
        )
        return additions.length > 0 ? [...prev, ...additions] : prev
      })
    }
    if (draft.prompt && panelComposerRef.current.input.trim() === '') {
      setInput(draft.prompt)
    }

    requestAnimationFrame(() => {
      const pm = editorHostRef.current?.querySelector<HTMLElement>('.ProseMirror')
      if (pm) pm.focus()
      else inputRef.current?.focus()
    })
  }, [pendingChatAttachment, consumePendingChatAttachment])

  // New conversation handler — resets the CURRENT page's bucket
  const handleNewConversation = useCallback(async () => {
    if (isStreaming || isCompacting || sendInProgressRef.current) return
    const prevSession = panelSessionIdRef.current ?? panelDraftSessionRef.current
    if (prevSession) {
      const cur = panelComposerRef.current
      const isBareAtOnly = cur.input.trim() === "@" && cur.references.length === 0 && !cur.selectedSkill
      if (!isBareAtOnly && (cur.input !== "" || cur.references.length > 0 || cur.nodes.length > 0 || cur.selectedSkill != null)) {
        saveSessionDraft({
          sessionId: prevSession,
          message: cur.input,
          references: cur.references,
          contentNodes: cur.nodes.length > 0 ? cur.nodes : undefined,
          selectedSkill: cur.selectedSkill ?? undefined,
          updatedAt: Date.now(),
        })
      } else if (!hasPendingDraftForSession(prevSession)) {
        clearSessionDraft(prevSession)
      }
    }
    localStorage.removeItem(panelSessionKey(currentPageKeyRef.current))
    panelSessionIdRef.current = null
    panelDraftSessionRef.current = null
    suppressPanelDraftSyncRef.current = true
    panelComposerRef.current = {
      input: "",
      references: [],
      nodes: [],
      images: [],
      selectedSkill: null,
    }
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
    hardReset()
    await createPanelSession()
  }, [isStreaming, isCompacting, createPanelSession, hardReset])

  // Surface connection failures that would otherwise leave the streaming
  // bubble spinning forever. With server-side detached delivery the turn
  // keeps running and lands in history — say that, don't imply the answer
  // is lost. Two guards against FALSE kills:
  // - the subscription's immediate callback replays STALE state (a remount
  //   while a long-dead error lingers) — skip the first invocation;
  // - a 2-second network blip mid-reconnect must not end the stream UI
  //   while the message is safely queued and the turn still runs — require
  //   the bad state to PERSIST for 3s (cleared the moment we reconnect).
  useEffect(() => {
    let firstInvocation = true
    let killTimer: ReturnType<typeof setTimeout> | null = null
    const clearKillTimer = () => {
      if (killTimer) { clearTimeout(killTimer); killTimer = null }
    }
    const unsubscribe = ws.onStateChange((state) => {
      if (firstInvocation) {
        firstInvocation = false
        return
      }
      if (!isStreamingRef.current) return
      const bad = state.status === 'error' || state.status === 'disconnected' || state.status === 'reconnecting'
      if (!bad) {
        clearKillTimer()
        return
      }
      if (killTimer) return // already counting down
      killTimer = setTimeout(() => {
        killTimer = null
        if (!isStreamingRef.current) return
        hardReset()
        const content = state.errorMessage
          ? `**${t("chat:connection.authFailed")}**\n\n${state.errorMessage}`
          : t("chat:connection.interruptedSaved")
        addPanelMessage({
          id: generateId(),
          role: "assistant",
          content,
          timestamp: Math.floor(Date.now() / 1000),
        })
      }, 3000)
    })
    return () => {
      clearKillTimer()
      void unsubscribe()
    }
  }, [addPanelMessage, t, hardReset, isStreamingRef])

  // Recovery & safety guard for panel `isCompacting`: clear via 180s cap or
  // `GET /api/sessions/:id` when WS reconnects or stays disconnected.
  useEffect(() => {
    if (!isCompacting) return
    let cancelled = false
    const safetyTimer = window.setTimeout(() => {
      if (cancelled) return
      setIsCompacting(false)
      setContextAction((prev) => (prev?.phase === "running" ? { phase: "failed" } : prev))
    }, 180_000)

    const reconcile = () => {
      const sid = panelSessionIdRef.current
      if (!sid || cancelled || !isCompactingRef.current) return
      api.getSession(sid).then((res) => {
        if (cancelled) return
        if (res && res.isCompacting === false) {
          setIsCompacting(false)
          setContextAction((prev) => (prev?.phase === "running" ? null : prev))
          api.getSessionHistory(sid, undefined, { skipErrorToast: true }).then(r => {
            if (!cancelled && !isStreamingRef.current && panelSessionIdRef.current === sid) {
              setPanelMessages(mergeAssistantMessages(r.messages || []))
            }
          }).catch(() => {})
        }
      }).catch(() => {})
    }

    let firstInvocation = true
    let pollTimer: number | null = null
    const unsubscribe = ws.onStateChange((state) => {
      if (firstInvocation) {
        firstInvocation = false
        if (state.status !== 'connected') {
          if (pollTimer === null) pollTimer = window.setInterval(reconcile, 4000)
        }
        return
      }
      if (state.status === 'connected') {
        if (pollTimer !== null) {
          window.clearInterval(pollTimer)
          pollTimer = null
        }
        reconcile()
      } else if (pollTimer === null) {
        pollTimer = window.setInterval(reconcile, 4000)
      }
    })
    return () => {
      cancelled = true
      window.clearTimeout(safetyTimer)
      if (pollTimer !== null) window.clearInterval(pollTimer)
      void unsubscribe()
    }
  }, [isCompacting, isStreamingRef])

  // Multimodal gate — mirrors the chat page's composer input
  const activeBackend = llmBackends.find(b => b.id === activeBackendId)
  const supportsMultimodal = activeBackend?.capabilities?.supports_multimodal ?? false

  // Vision companion: same delegation rule as the main chat page — a
  // running local VLM unlocks image upload for a text-only active model.
  // 8s + refresh-on-focus; the poll only runs while the active model is
  // text-only (a multimodal model passes the gate on its own).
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
    if (!needCompanionPoll) return () => { alive = false }
    const timer = window.setInterval(check, 8000)
    window.addEventListener('focus', check)
    return () => {
      alive = false
      window.clearInterval(timer)
      window.removeEventListener('focus', check)
    }
  }, [needCompanionPoll])
  const imagesAllowed = supportsMultimodal || companionRunning
  const visionDelegate = !supportsMultimodal && companionRunning

  // Send message — ensure session is ready before sending
  const handleSend = useCallback(async (overrides?: {
    message?: string
    authorizeNewOperation?: AuthorizeNewOperationRequest
  }) => {
    const text = (overrides?.message ?? input).trim()
    const isOverrideSend = overrides?.message !== undefined
    const activeSkill = !isOverrideSend ? selectedSkill : null
    if ((!text && attachedImages.length === 0 && !activeSkill) || isStreaming || isCompacting || sendInProgressRef.current || isHistoryLoading) return

    // Images need a vision-capable backend
    if (!isOverrideSend && attachedImages.length > 0 && !imagesAllowed) {
      toast({ title: t("model.visionError"), variant: "destructive" })
      return
    }

    const hasInlineRefs = !isOverrideSend && panelContentNodes.some((n) => n.kind === "reference")
    const skillPayload = applySelectedSkillToSendPayload({
      skill: activeSkill,
      trimmedInput: text,
      contentNodes: hasInlineRefs ? [...panelContentNodes] : undefined,
      isZh: Boolean(i18n.language?.toLowerCase().startsWith("zh")),
    })
    const nodesToValidate = skillPayload.contentNodes ?? panelContentNodes

    // Client mirror of the server's content-node caps (E14): validate AFTER
    // prepending `/skill-id ` so boundary drafts cannot pass client checks,
    // clear the composer, and then 400 on the server.
    if (!isOverrideSend && nodesToValidate.some((n) => n.kind === "reference")) {
      const capCode = validateSendContent(nodesToValidate)
      if (capCode) {
        // Keep editable draft for fix-and-resend — only under a real panel
        // session (the session-less "new" bucket belongs to the chat page).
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
        return
      }
    }

    // Echo the user's message immediately. Session setup happens in the
    // background, with a streaming placeholder shown until the request starts.
    const pendingUserMessageId = generateId()
    const pendingAssistantMessageId = generateId()
    pendingAssistantMessageIdRef.current = pendingAssistantMessageId
    panelReuseSeqRef.current += 1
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

    // Draft key captured BEFORE createPanelSession mints a new id — the
    // persisted draft lives under the session the draft was saved under.
    // Stash until wire ack so a failed send can restore (authorize-confirm
    // never touches the user's draft).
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

    // Ensure we have a session before sending. This await used to happen
    // before any UI feedback, making the first message feel unresponsive.
    let sessionId = panelSessionIdRef.current
    if (!sessionId) sessionId = await createPanelSession()
    if (sendEpoch !== sendEpochRef.current) return
    if (!sessionId) {
      setPanelMessages(prev => prev.filter(message => message.id !== pendingUserMessageId))
      if (draftStash) {
        // Failed send: restore the FULL composer state and persist for
        // refresh recovery (E15). Session-less buckets are not persisted —
        // the "new" draft key belongs to the chat page's welcome composer.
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
      return
    }

    beginTurn(pendingAssistantMessageId)
    setSendPhase("waiting")
    // Page-matched skills + slash-selected skill ride every send (backend pins
    // them per message); passing [] clears any previous slash-only pin while
    // keeping pageAssistant's own matched skills intact.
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
    const { wireOk, requestId } = ws.sendMessage(
      outboundText,
      sentImages,
      skillIds,
      undefined,
      sentReferences,
      sentContentNodes,
      authorizeNewOperation,
    )
    const stashSession = sessionId || draftSession
    const hasDraftStash = Boolean(!isOverrideSend && draftStash && stashSession)
    if (hasDraftStash && draftStash && stashSession) {
      // Keep draft by request id until server MessageReceived.
      stashPendingDraft(requestId, stashSession, draftStash)
    }
    if (!wireOk) {
      // beginTurn already armed streaming — terminal-reset even for override sends
      // (BulkDeleteConfirmCard / AuthorizeConfirmBar) and fresh panel sessions.
      hardReset()
      setPanelMessages(prev => prev.filter(message => message.id !== pendingUserMessageId))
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
      return
    }
    void ws.waitForReceiveAck(requestId).then((ack) => {
      if (ack.status === "accepted") {
        if (hasDraftStash) {
          settlePendingDraft(requestId, "accepted")
        }
        return
      }
      // rejected / timeout / queue_drop: settle draft for persistence before
      // bailing on page switches so a newer page's turn is never aborted.
      ws.dropPendingByRequestId(requestId)
      const restored = hasDraftStash ? settlePendingDraft(requestId, "failed") : null
      if (sendEpoch !== sendEpochRef.current) return
      hardReset()
      setSendPhase("idle")
      sendInProgressRef.current = false
      setPanelMessages(prev => prev.filter(message => message.id !== pendingUserMessageId))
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
        setContextAction(prev => prev ?? { phase: "running" })
        toast({ title: t("chat:errors.sessionCompacting") })
      } else {
        toast({ title: t("errors.sendMessage"), variant: "destructive" })
      }
    })
    requestAnimationFrame(() => {
      const pm = editorHostRef.current?.querySelector<HTMLElement>(".ProseMirror")
      if (pm) pm.focus()
      else inputRef.current?.focus()
    })
  }, [input, attachedImages, panelReferences, panelContentNodes, selectedSkill, isStreaming, isCompacting, isHistoryLoading, addPanelMessage, createPanelSession, imagesAllowed, toast, t, i18n.language, beginTurn, hardReset, pendingAuthorizeConfirms])

  const handleConfirmAuthorize = useCallback((confirm: AuthorizeNewOperationConfirm) => {
    const phrase = i18n.language?.startsWith('zh') ? '确认重跑' : 'confirm re-run'
    dismissAuthorizeConfirm(confirm.requestId)
    void handleSend({
      message: phrase,
      authorizeNewOperation: toAuthorizeRequest(confirm),
    })
  }, [handleSend, i18n.language, dismissAuthorizeConfirm])

  const handleConfirmBulkDelete = useCallback((pending: PendingBulkDeleteConfirm) => {
    const ids = pending.targets.join(', ')
    const isZh = i18n.language?.startsWith('zh')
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
    const phrase = i18n.language?.startsWith('zh') ? '取消删除' : 'Cancel deletion'
    dismissBulkDeleteConfirm()
    void handleSend({ message: phrase })
  }, [handleSend, i18n.language, dismissBulkDeleteConfirm])

  const filteredMessages = useMemo(() => filterPartialMessages(panelMessages), [panelMessages])

  // Use the same per-request measurements as the full chat page.
  // Stored UI history includes rounds omitted/compacted by the server.
  const contextUsage = useMemo(() => {
    if (filteredMessages.length === 0) return null
    return contextUsageSnapshot(contextTokens, activeBackend?.capabilities?.max_context, panelMessages.length)
  }, [filteredMessages.length, panelMessages, activeBackend, contextTokens])

  // Manual context compaction / clear — same contract as the chat page's
  // usage-card actions (the panel shares ChatComposer).
  const handleCompact = useCallback(async () => {
    const sid = panelSessionIdRef.current
    if (!sid || isCompacting || isStreaming) return
    setIsCompacting(true)
    setContextAction({ phase: "running" })
    let keepCompacting = false
    try {
      const r = await api.compactSession(sid)
      if (r.summarizedMessages > 0) {
        if (r.tokenUsage && Number.isFinite(r.tokenUsage.promptTokens)) {
          setContextTokens(r.tokenUsage)
        }
        // Keep prior meter when API omits tokenUsage — clearing paints empty ring.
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
  }, [isCompacting, isStreaming, toast, t])

  const handleClearContext = useCallback(async () => {
    const sid = panelSessionIdRef.current
    if (!sid || isCompacting || isStreaming) return
    try {
      await api.clearSessionHistory(sid)
      setPanelMessages([])
      toast({ description: t("chat:context.clearDone") })
    } catch {
      toast({ title: t("chat:context.clearFailed"), variant: "destructive" })
    }
  }, [isCompacting, isStreaming, t, toast])

  // Cancel the in-flight request (same channel the chat page uses)
  const handleCancelRequest = useCallback(() => {
    if (!isStreaming) return
    ws.sendMessage("__CANCEL__", undefined)
    dismissBulkDeleteConfirm()
    hardReset()
    // Drop the pending-poll key with the stream state (the server deletes
    // the snapshot on __CANCEL__; a lingering key would revive a ghost).
    setResumedPendingPanel(null)
    addPanelMessage({
      id: generateId(),
      role: "assistant",
      content: t("chat:message.cancelledByUser"),
      timestamp: Math.floor(Date.now() / 1000),
    })
  }, [isStreaming, addPanelMessage, dismissBulkDeleteConfirm, hardReset, t])

  return (
    <div className="flex flex-col h-full bg-background">
      {/* Header */}
      <div className="flex items-center justify-between px-5 py-3.5 border-b border-glass-border flex-shrink-0">
        <div className="flex items-center gap-2.5">
          <div className="w-8 h-8 rounded-lg bg-info-light flex items-center justify-center">
            <Bot className="h-4 w-4 text-info" />
          </div>
          <div className="flex min-w-0 flex-col gap-0.5">
            <span className="text-sm font-semibold leading-tight">{t("panelTitle")}</span>
            {(sendPhase !== "idle" || isStreaming) && (
              <span className="inline-flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground" role="status" aria-live="polite">
                <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-info animate-pulse" />
                {(sendPhase === "preparing" || hasReceivedEvent) && (
                  <span className="truncate">
                    {sendPhase === "preparing"
                      ? t("panelStatus.preparing")
                      : t("panelStatus.responding")}
                  </span>
                )}
                {sendPhase !== "idle" && !hasReceivedEvent && (
                  <span className="shrink-0" aria-hidden="true">· {sendElapsedSeconds}s</span>
                )}
              </span>
            )}
          </div>
        </div>
        <div className="flex items-center gap-1">
          <Button
            variant="ghost"
            size="icon"
            onClick={handleNewConversation}
            disabled={isStreaming || sendPhase !== "idle"}
            className="h-8 w-8 rounded-lg text-muted-foreground hover:text-foreground sm:h-8 sm:w-8"
            aria-label={t("newChat", "New conversation")}
          >
            <Plus className="h-4 w-4" />
          </Button>
          <Button
            variant="ghost"
            size="icon"
            onClick={onClose}
            className="h-8 w-8 rounded-lg text-muted-foreground hover:text-foreground sm:h-8 sm:w-8"
            aria-label={t("closePanel")}
          >
            {showMinimize ? <Minimize2 className="h-4 w-4" /> : <X className="h-4 w-4" />}
          </Button>
        </div>
      </div>

      {/* Messages */}
      <div className="relative flex-1 min-h-0">
        <div
          ref={scrollContainerRef}
          onScroll={handlePanelScroll}
          className="h-full min-w-0 overflow-x-hidden overflow-y-auto px-5 py-5 sm:px-6"
        >
        {!llmBackendLoading && (!llmBackends || llmBackends.length === 0) ? (
            <div className="flex flex-col items-center justify-center h-full gap-3 px-4">
              <div className="w-14 h-14 rounded-xl bg-primary-light text-primary flex items-center justify-center">
                <Cpu className="h-7 w-7" />
              </div>
              <h3 className="text-sm font-semibold mt-1">{t("notConfigured.title")}</h3>
              <p className="text-xs text-muted-foreground text-center leading-relaxed">
                {t("notConfigured.description")}
              </p>
              <div className="w-full max-w-xs space-y-2">
                <Button
                  size="sm"
                  className="w-full gap-1.5"
                  onClick={() => setPanelWizardOpen(true)}
                >
                  <Download className="h-3.5 w-3.5" />
                  {t("common:llmGuide.builtinShort")}
                </Button>
                <Button
                  variant="outline"
                  size="sm"
                  className="w-full gap-1.5"
                  onClick={() => {
                    onClose()
                    onNavigateToSettings?.()
                  }}
                >
                  <Settings className="h-3.5 w-3.5" />
                  {t("common:llmGuide.ownShort")}
                </Button>
              </div>
              <BuiltinModelWizard
                open={panelWizardOpen}
                onOpenChange={setPanelWizardOpen}
                onActivated={() => { setPanelWizardOpen(false); loadBackends() }}
              />
            </div>
          ) : isHistoryLoading ? (
            <div className="flex flex-col justify-end h-full">
              <div className="space-y-4">
                {/* Skeleton - assistant bubble */}
                <div className="flex gap-3 justify-start animate-pulse">
                  <div className="flex-shrink-0 w-8 h-8 rounded-lg bg-muted" />
                  <div className="max-w-[80%]">
                    <div className="rounded-lg px-4 py-3 bg-muted">
                      <div className="space-y-2">
                        <div className="h-3.5 w-full bg-muted-foreground rounded" />
                        <div className="h-3.5 w-3/4 bg-muted-foreground rounded" />
                      </div>
                    </div>
                  </div>
                </div>
                {/* Skeleton - user bubble */}
                <div className="flex gap-3 justify-end animate-pulse">
                  <div className="max-w-[70%]">
                    <div className="rounded-lg px-4 py-2.5 bg-muted">
                      <div className="h-3.5 w-32 bg-muted-foreground rounded" />
                    </div>
                  </div>
                </div>
                {/* Skeleton - assistant bubble */}
                <div className="flex gap-3 justify-start animate-pulse">
                  <div className="flex-shrink-0 w-8 h-8 rounded-lg bg-muted" />
                  <div className="max-w-[80%]">
                    <div className="rounded-lg px-4 py-3 bg-muted">
                      <div className="space-y-2">
                        <div className="h-3.5 w-full bg-muted-foreground rounded" />
                        <div className="h-3.5 w-2/3 bg-muted-foreground rounded" />
                        <div className="h-3.5 w-1/2 bg-muted-foreground rounded" />
                      </div>
                    </div>
                  </div>
                </div>
              </div>
            </div>
          ) : filteredMessages.length === 0 && !isStreaming ? (
            <div className="flex flex-col items-center justify-center h-full gap-3 px-2">
              <div className="w-12 h-12 rounded-xl bg-muted flex items-center justify-center">
                <Bot className="h-6 w-6 text-foreground" />
              </div>
              <p className="text-sm text-muted-foreground text-center">
                {assistant?.greeting || t("input.startNewConversation")}
              </p>
              {assistant && assistant.quickActions.length > 0 && (
                <div className="flex flex-col items-stretch gap-1.5 w-full max-w-[260px]">
                  {assistant.quickActions.map((qa) => (
                    <button
                      key={qa.label}
                      type="button"
                      onClick={() => {
                        const next = composerReplaceTextOnly(qa.prompt)
                        setInput(next.message)
                        setPanelReferences(next.references)
                        setPanelContentNodes(next.contentNodes)
                        requestAnimationFrame(() => inputRef.current?.focus())
                      }}
                      className="text-left text-xs rounded-lg border border-border bg-card px-3 py-2 text-muted-foreground transition-colors hover:text-foreground hover:bg-muted-50"
                    >
                      {qa.label}
                    </button>
                  ))}
                </div>
              )}
            </div>
          ) : (
            <ChatMessages
              messages={filteredMessages}
              user={user}
              isStreaming={(isStreaming || sendPhase !== "idle") && !(streamingMessageId && filteredMessages.some(m => m.id === streamingMessageId))}
              streamingContent={streamingContent}
              streamingThinking={streamingThinking}
              streamingRoundThinking={streamingRoundThinking}
              streamingToolCalls={streamingToolCalls}
              roundContents={roundContents}
              currentRound={currentRound}
              streamingMessageId={pendingAssistantMessageIdRef.current || streamingMessageId}
              streamingPlaceholder={sendPhase === "preparing" ? t("panelStatus.preparing") : undefined}
              endRef={messagesEndRef}
              onReuseUserMessage={(message) => {
                const nodes =
                  normalizeContentNodes(message.contentNodes) ??
                  (message.content ? [{ kind: "text" as const, text: message.content }] : [])

                const applyFields = (skillsById: ReadonlyMap<string, SkillSummary>) => {
                  const extracted = extractLeadingSkillFromContentNodes(nodes, skillsById)
                  const fields = contentNodesToComposerFields(extracted.nodes)
                  setInput(fields.message)
                  setPanelReferences(fields.references)
                  setPanelContentNodes(fields.contentNodes)
                  setSelectedSkill(extracted.skill)
                  // Draft persistence is session-scoped by design — the panel
                  // never writes the shared welcome-mode "new" bucket (chat
                  // welcome restore reads it; a panel reuse draft surfacing
                  // there would be cross-context bleed). Skip when sessionless.
                  if (panelSessionIdRef.current) {
                    saveSessionDraft({
                      sessionId: panelSessionIdRef.current,
                      message: fields.message,
                      references: fields.references,
                      contentNodes: fields.contentNodes,
                      selectedSkill: extracted.skill ?? undefined,
                      updatedAt: Date.now(),
                    })
                  }
                  requestAnimationFrame(() => {
                    const pm = editorHostRef.current?.querySelector<HTMLElement>(".ProseMirror")
                    if (pm) pm.focus()
                    else inputRef.current?.focus()
                  })
                }

                const seq = ++panelReuseSeqRef.current
                const requestSession = panelSessionIdRef.current
                const cached = getCachedSlashSkillsById()
                const parsedPrefix =
                  nodes[0]?.kind === "text" ? parseLeadingSlashSkillPrefix(nodes[0].text) : null
                if (parsedPrefix && !cached.has(parsedPrefix.skillId)) {
                  void loadSlashSkillsCatalog(true).then(() => {
                    if (
                      !panelMountedRef.current ||
                      panelReuseSeqRef.current !== seq ||
                      panelSessionIdRef.current !== requestSession
                    ) {
                      return
                    }
                    applyFields(getCachedSlashSkillsById())
                  })
                  return
                }
                applyFields(cached)
              }}
              onAttachReference={(ref) => {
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
                    selectedSkill: panelComposerRef.current.selectedSkill ?? undefined,
                    updatedAt: Date.now(),
                  })
                }
                requestAnimationFrame(() => {
                  const pm = editorHostRef.current?.querySelector<HTMLElement>(".ProseMirror")
                  if (pm) pm.focus()
                  else inputRef.current?.focus()
                })
              }}
            />
          )}

          {/* Scroll anchor */}
          <div ref={messagesEndRef} />
        </div>
        <ChatScrollPill
          visible={showScrollPill}
          hasNewContent={isStreaming || sendPhase !== "idle"}
          onClick={scrollPanelToBottom}
        />
      </div>

      {/* Input area — the shared ChatComposer, same design as the chat page */}
      <div className="px-3 pt-3 pb-4 flex-shrink-0">
        <ContextActionStatus action={contextAction} />
        <AuthorizeConfirmBar
          pending={pendingAuthorizeConfirms}
          disabled={isStreaming || isHistoryLoading || sendPhase !== "idle"}
          onConfirm={handleConfirmAuthorize}
        />
        {pendingBulkDeleteConfirm && !isStreaming && !isHistoryLoading && sendPhase === "idle" && (
          <BulkDeleteConfirmCard
            pending={pendingBulkDeleteConfirm}
            onConfirm={handleConfirmBulkDelete}
            onCancel={handleCancelBulkDelete}
          />
        )}
        <ChatComposer
          value={input}
          onChange={setInput}
          onSend={() => { void handleSend() }}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault()
              handleSend()
            }
            if (e.key === "Escape") onClose()
          }}
          textareaRef={inputRef}
          editorHostRef={editorHostRef}
          placeholder={t("input.placeholder")}
          isStreaming={isStreaming}
          disabled={isHistoryLoading || sendPhase !== "idle"}
          onCancel={handleCancelRequest}
          attachments={attachedImages}
          onAttachmentsChange={setAttachedImages}
          references={panelReferences}
          onReferencesChange={setPanelReferences}
          contentNodes={panelContentNodes}
          onContentNodesChange={setPanelContentNodes}
          supportsMultimodal={imagesAllowed}
          visionDelegate={visionDelegate}
          backends={llmBackends}
          activeBackendId={activeBackendId}
          onActivateBackend={activateBackend}
          onRefreshBackends={() => { void loadBackends({ minIntervalMs: 2_000, silent: true }) }}
          contextUsage={contextUsage}
          onCompact={handleCompact}
          onClearContext={handleClearContext}
          compacting={isCompacting}
          selectedSkill={selectedSkill}
          onSelectedSkillChange={setSelectedSkill}
          maxHeight={128}
        />
      </div>
    </div>
  )
}
