/**
 * ChatComposer — the unified chat input shared by the chat page and the
 * global chat panel. One container: textarea on top, toolbar below
 * (image upload / model selector / context usage / send-or-cancel).
 *
 * The parent owns the text value, attachments list, streaming state, and
 * backend selection — this component owns the box's layout and the
 * file→compressed-image upload pipeline.
 */

import { useEffect, useRef, useState, type RefObject } from "react"
import { useTranslation } from "react-i18next"
import {
  Archive,
  ArrowUp,
  AtSign,
  BookOpen,
  Box,
  Check,
  ChevronDown,
  Image as ImageIcon,
  LayoutGrid,
  Loader2,
  Plus,
  Sparkles,
  Trash2,
  Workflow,
  X,
  Zap,
} from "lucide-react"
import { Button } from "@/components/ui/button"
import { useConfirm } from "@/components/ui/use-confirm"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { Sheet, SheetContent, SheetTitle } from "@/components/ui/sheet"
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/components/ui/tooltip"
import { useToast } from "@/hooks/use-toast"
import { useIsMobile } from "@/hooks/useMobile"
import type { ChatContentNode, ChatImage, ChatReference, LlmBackendInstance } from "@/types"
import type { SkillSummary } from "@/types/skill"
import { api } from "@/lib/api"
import { cn } from "@/lib/utils"
import {
  buildCreateSkillStarterPrompt,
  filterSlashSkills,
  filterSlashSkillsByOrigin,
  isBuiltinSkill,
  matchesCreateSkillAction,
  parseLeadingSlashQuery,
  sortSlashSkills,
  type SlashSkillOriginFilter,
} from "@/lib/chat/slashSkill"
import { seedSlashSkillsCatalog } from "@/lib/chat/slashSkillCatalog"
import {
  MAX_REFERENCES,
  mentionKey,
  searchMentions,
  type MentionOption,
  type MentionType,
} from "@/lib/api/mentions"
import {
  compressImage,
  MAX_ORIGINAL_IMAGE_MB,
  COMPRESSED_IMAGE_MB,
  MAX_ATTACHED_IMAGES,
} from "@/lib/image"
import {
  InlineMentionEditor,
  type MentionSuggestionApi,
} from "@/components/chat/inline-mention"

const MENTION_TYPE_META: Record<
  MentionType,
  { icon: typeof Box }
> = {
  device: { icon: Box },
  rule: { icon: Zap },
  transform: { icon: Workflow },
  agent: { icon: Sparkles },
  dashboard: { icon: LayoutGrid },
}

/** Shared model row for desktop dropdown (compact single-line) + mobile sheet (`showMeta`).
 *  Left: 6px online/offline/untested dot + display name (+ inline provider only when
 *  duplicate names need disambiguation, + offline badge when unhealthy, + optional subtitle).
 *  Right: quiet Vision tag (when multimodal) + fixed-width check slot. */
function ModelOptionBody({
  backend,
  active,
  disambiguate = false,
  showMeta = false,
}: {
  backend: LlmBackendInstance
  active: boolean
  disambiguate?: boolean
  showMeta?: boolean
}) {
  const { t } = useTranslation()
  const provider = t(`common:llm.providers.${backend.backend_type}`, {
    defaultValue: backend.backend_type,
  })
  const displayName = (backend.name || backend.model || "").trim()
  const modelId = (backend.model || "").trim()
  const showModelId = Boolean(modelId) && modelId.toLowerCase() !== displayName.toLowerCase()
  const subtitle = showMeta
    ? [disambiguate ? null : provider, showModelId ? modelId : null].filter(Boolean).join(" · ")
    : ""

  return (
    <>
      <span className="flex min-w-0 flex-1 items-center gap-2">
        <span
          className={cn(
            "h-1.5 w-1.5 shrink-0 rounded-full",
            backend.healthy === true
              ? "bg-success"
              : backend.healthy === false
                ? "bg-error"
                : "border border-muted-foreground opacity-50",
          )}
          aria-hidden="true"
        />
        <span className="min-w-0 flex-1">
          <span className="flex min-w-0 items-center gap-1.5">
            <span
              className={cn(
                "truncate text-[13px] leading-5 text-foreground",
                active && "font-medium",
              )}
            >
              {displayName}
            </span>
            {disambiguate && provider && (
              <span className="shrink-0 text-mini text-muted-foreground">
                {provider}
              </span>
            )}
            {backend.healthy === false && (
              <span className="shrink-0 rounded bg-error-light px-1.5 py-px text-nano font-medium text-error">
                {t("common:offline")}
              </span>
            )}
          </span>
          {subtitle && (
            <span className="mt-0.5 block truncate text-mini text-muted-foreground">
              {subtitle}
            </span>
          )}
        </span>
      </span>
      <span className="flex shrink-0 items-center gap-2">
        {backend.capabilities?.supports_multimodal && (
          <span
            className={cn(
              "shrink-0 rounded px-1.5 py-0.5 text-nano font-medium leading-none text-muted-foreground",
              active ? "border border-border bg-background" : "bg-muted-30",
            )}
          >
            {t("chat:capability.vision", { defaultValue: "Vision" })}
          </span>
        )}
        <span
          className="flex h-4 w-4 shrink-0 items-center justify-center"
          aria-hidden="true"
        >
          {active ? <Check className="!h-3.5 !w-3.5 text-primary" strokeWidth={2.25} /> : null}
        </span>
      </span>
    </>
  )
}

interface ChatComposerProps {
  value: string
  onChange: (value: string) => void
  onSend: () => void
  onKeyDown?: (e: React.KeyboardEvent<HTMLTextAreaElement>) => void
  textareaRef?: RefObject<HTMLTextAreaElement>
  placeholder?: string
  /** Swaps in while streaming (e.g. "请等待..."). */
  streamingPlaceholder?: string
  isStreaming?: boolean
  /** Extra gate on top of isStreaming (e.g. panel disables input mid-stream). */
  disabled?: boolean
  /** Shown in place of Send while streaming. */
  onCancel?: () => void
  // Attachments — pass onAttachmentsChange to enable the upload button.
  attachments?: ChatImage[]
  onAttachmentsChange?: (images: ChatImage[]) => void
  // Structured @-references — pass onReferencesChange to enable TipTap
  // inline mentions. Ordered contentNodes preserve in-sentence position;
  // references stay as the unique legacy projection for preflight.
  references?: ChatReference[]
  onReferencesChange?: (refs: ChatReference[]) => void
  contentNodes?: ChatContentNode[]
  onContentNodesChange?: (nodes: ChatContentNode[]) => void
  /** `type:id` → error detail for invalid/stale references (preflight). */
  invalidRefs?: Record<string, string>
  /**
   * Focus host for TipTap (contenteditable). When mentions are enabled the
   * classic textareaRef is unused; parents may still pass either.
   */
  editorHostRef?: RefObject<HTMLElement | null>
  supportsMultimodal?: boolean
  /** Image support comes from the vision companion, not the active model. */
  visionDelegate?: boolean
  // Model selector — hidden when no backends are passed.
  backends?: LlmBackendInstance[]
  activeBackendId?: string | null
  onActivateBackend?: (id: string) => void
  onRefreshBackends?: () => void
  // Context usage indicator — null hides it. The breakdown powers the hover
  // card; parts are undefined while only a character estimate is available.
  contextUsage?: {
    pending?: boolean
    used: number
    max: number
    system?: number
    tools?: number
    history?: number
    estimated?: boolean
    messageCount?: number
  } | null
  // Manual context actions, shown in the usage card when provided (main
  // chat page wires them; hosts without a session id omit them).
  onCompact?: () => void
  onClearContext?: () => void
  compacting?: boolean
  // Slash skill workflow — pass onSelectedSkillChange to enable `/` skill trigger.
  selectedSkill?: SkillSummary | null
  onSelectedSkillChange?: (skill: SkillSummary | null) => void
  /** Textarea max height in px (default 100, chat desktop uses 160). */
  maxHeight?: number
  /** Textarea resting height in px. Welcome hosts raise it so the input
      reads as the page's primary action; conversation keeps the compact
      single-line default (44). */
  minHeight?: number
}

export function ChatComposer({
  value,
  onChange,
  onSend,
  onKeyDown,
  textareaRef,
  placeholder,
  streamingPlaceholder,
  isStreaming = false,
  disabled = false,
  onCancel,
  attachments = [],
  onAttachmentsChange,
  references = [],
  onReferencesChange,
  contentNodes,
  onContentNodesChange,
  invalidRefs = {},
  editorHostRef,
  supportsMultimodal = false,
  visionDelegate,
  backends,
  activeBackendId,
  onActivateBackend,
  onRefreshBackends,
  contextUsage,
  onCompact,
  onClearContext,
  compacting = false,
  selectedSkill = null,
  onSelectedSkillChange,
  maxHeight = 100,
  minHeight = 44,
}: ChatComposerProps) {
  const { i18n, t } = useTranslation(["chat", "common"])
  const isZh = i18n.language?.toLowerCase().startsWith("zh")
  const { toast } = useToast()
  const { confirm } = useConfirm()
  const isMobile = useIsMobile()
  const fileInputRef = useRef<HTMLInputElement>(null)
  const internalTextareaRef = useRef<HTMLTextAreaElement>(null)
  const activeTextareaRef = textareaRef ?? internalTextareaRef
  const internalEditorHostRef = useRef<HTMLElement | null>(null)
  const activeEditorHostRef = editorHostRef ?? internalEditorHostRef
  const [isUploadingImage, setIsUploadingImage] = useState(false)
  const [modelSheetOpen, setModelSheetOpen] = useState(false)
  const [hoveredBackendId, setHoveredBackendId] = useState<string | null>(null)
  const [mobileExpanded, setMobileExpanded] = useState(false)

  // ---- @-mention picker (server search + pagination) ----
  const [mentionQuery, setMentionQuery] = useState<string | null>(null)
  const [mentionTypeFilter, setMentionTypeFilter] = useState<MentionType | "all">("all")
  const [mentionOptions, setMentionOptions] = useState<MentionOption[]>([])
  const [mentionActive, setMentionActive] = useState(0)
  const [mentionLoading, setMentionLoading] = useState(false)
  const [mentionHasMore, setMentionHasMore] = useState(false)
  const [mentionNextOffset, setMentionNextOffset] = useState<number | null>(null)
  const [mentionTypeErrors, setMentionTypeErrors] = useState<string[]>([])
  const [mentionSearchFailed, setMentionSearchFailed] = useState(false)
  const [openMentionRequest, setOpenMentionRequest] = useState(0)
  const mentionCommandRef = useRef<MentionSuggestionApi["command"] | null>(null)
  /** Legacy textarea path only (hosts without onReferencesChange). */
  const mentionTrigger = useRef<{ start: number } | null>(null)
  /** Suppress TipTap onExit→close while an option pointerdown is selecting. */
  const suppressMentionExitClose = useRef(false)
  /**
   * Mobile scroll-vs-tap: pointerdown on an option used to preventDefault +
   * select immediately, so any scroll gesture that started on a row became a
   * mistaken pick. Track movement; only select on pointerup within slop.
   */
  const mentionGestureRef = useRef<{
    pointerId: number
    x: number
    y: number
    opt: MentionOption
    index: number
    moved: boolean
  } | null>(null)
  const canMention = !!onReferencesChange
  const canSlashSkill = !!onSelectedSkillChange
  const canAttach = !!onAttachmentsChange
  const inputDisabled = disabled || isStreaming || compacting

  // ---- / slash skill workflow picker ----
  const [slashForceOpen, setSlashForceOpen] = useState(false)
  const [slashDismissedText, setSlashDismissedText] = useState<string | null>(null)
  const [slashSkills, setSlashSkills] = useState<SkillSummary[]>([])
  const [slashOriginFilter, setSlashOriginFilter] = useState<SlashSkillOriginFilter>("all")
  const [slashLoading, setSlashLoading] = useState(false)
  const [slashLoadFailed, setSlashLoadFailed] = useState(false)
  const [slashActive, setSlashActive] = useState(0)
  const slashOpenRef = useRef(false)

  const leadingSlashQuery =
    canSlashSkill && mentionQuery === null && !inputDisabled
      ? parseLeadingSlashQuery(value, references.length > 0, false)
      : null
  const slashOpen =
    canSlashSkill &&
    mentionQuery === null &&
    !inputDisabled &&
    (slashForceOpen || (leadingSlashQuery !== null && slashDismissedText !== value))
  const slashQuery = leadingSlashQuery ?? ""

  const sortedSlashSkills = canSlashSkill ? sortSlashSkills(slashSkills) : []
  const filteredSlashSkills = canSlashSkill
    ? filterSlashSkills(
        filterSlashSkillsByOrigin(sortedSlashSkills, slashOriginFilter),
        slashQuery,
      )
    : []
  const showCreateSkillOption =
    canSlashSkill &&
    slashOriginFilter !== "builtin" &&
    matchesCreateSkillAction(slashQuery)
  type SlashOption =
    | { type: "skill"; skill: SkillSummary }
    | { type: "create-skill" }
  const slashOptions: SlashOption[] = [
    ...filteredSlashSkills.map((skill) => ({ type: "skill" as const, skill })),
    ...(showCreateSkillOption ? [{ type: "create-skill" as const }] : []),
  ]
  const safeSlashActive = Math.min(slashActive, Math.max(slashOptions.length - 1, 0))
  const effectivePlaceholder = compacting
    ? t('chat:context.compacting', 'Compacting…')
    : isStreaming && streamingPlaceholder
      ? streamingPlaceholder
      : placeholder

  // Auto-grow: desktop always; mobile starts at 2 lines (collapsed stays 2 lines, expanded grows to maxHeight).
  // Cap ~4–6 lines then the field scrolls internally (TipTap host / textarea).
  const MOBILE_TWO_LINE_MIN_HEIGHT = 60
  const growMinHeight = isMobile ? MOBILE_TWO_LINE_MIN_HEIGHT : minHeight
  const growMaxHeight = isMobile
    ? (mobileExpanded ? Math.max(maxHeight, MOBILE_TWO_LINE_MIN_HEIGHT) : growMinHeight)
    : maxHeight

  const syncTextareaHeight = () => {
    const el = activeTextareaRef.current
    if (!el) return
    el.style.height = "auto"
    el.style.height = `${Math.max(growMinHeight, Math.min(el.scrollHeight, growMaxHeight))}px`
  }

  useEffect(() => {
    if (canMention) return
    syncTextareaHeight()
    // eslint-disable-next-line react-hooks/exhaustive-deps -- grow bounds + value
  }, [value, growMinHeight, growMaxHeight, mobileExpanded, canMention])

  // IME composition (Chinese/Japanese input): intermediate text must not
  // open the picker — only post-composition changes count.
  const isComposing = useRef(false)
  const mentionOpenRef = useRef(false)
  const modelSheetOpenRef = useRef(false)
  /** Delayed mobile collapse — touch blurs often report null relatedTarget. */
  const mobileCollapseTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const MENTION_TAP_SLOP_PX = 12

  useEffect(() => {
    mentionOpenRef.current = mentionQuery !== null
  }, [mentionQuery])

  useEffect(() => {
    slashOpenRef.current = slashOpen
  }, [slashOpen])

  useEffect(() => {
    if (mentionQuery !== null || inputDisabled) {
      setSlashForceOpen(false)
    }
  }, [mentionQuery, inputDisabled])

  useEffect(() => {
    setSlashActive(0)
  }, [slashQuery, slashOpen, slashOriginFilter])

  useEffect(() => {
    if (!slashOpen) {
      setSlashOriginFilter("all")
      return
    }
    let cancelled = false
    setSlashLoading(true)
    setSlashLoadFailed(false)
    api
      .listSkills(1, 100, undefined, { skipErrorToast: true })
      .then((res) => {
        if (cancelled) return
        const skills = res?.skills ?? []
        setSlashSkills(skills)
        seedSlashSkillsCatalog(skills)
      })
      .catch(() => {
        if (cancelled) return
        setSlashSkills([])
        setSlashLoadFailed(true)
      })
      .finally(() => {
        if (!cancelled) setSlashLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [slashOpen])

  /** Latest mention search context (query + type filter). loadMoreMentions
   *  snapshots it at request time and discards its own response when the
   *  context moved on (retyped query / switched filter / closed picker) — a
   *  stale page must not merge into the new list or stomp its pagination /
   *  loading state (E17). */
  const mentionSearchCtxRef = useRef<{ query: string | null; filter: MentionType | "all" }>({
    query: null,
    filter: "all",
  })
  useEffect(() => {
    mentionSearchCtxRef.current = { query: mentionQuery, filter: mentionTypeFilter }
  }, [mentionQuery, mentionTypeFilter])

  useEffect(() => {
    modelSheetOpenRef.current = modelSheetOpen
  }, [modelSheetOpen])

  useEffect(() => {
    return () => {
      if (mobileCollapseTimerRef.current) clearTimeout(mobileCollapseTimerRef.current)
    }
  }, [])

  useEffect(() => {
    if (mentionQuery === null) return
    const ac = new AbortController()
    setMentionLoading(true)
    setMentionSearchFailed(false)
    const timer = setTimeout(async () => {
      try {
        if (!canMention) {
          setMentionOptions([])
          setMentionHasMore(false)
          setMentionNextOffset(null)
          setMentionTypeErrors([])
          return
        }
        const result = await searchMentions({
          query: mentionQuery,
          types: mentionTypeFilter === "all" ? "all" : [mentionTypeFilter],
          limit: 20,
          offset: 0,
          signal: ac.signal,
        })
        setMentionOptions(result.items)
        setMentionActive(0)
        setMentionHasMore(result.hasMore)
        setMentionNextOffset(result.nextOffset)
        setMentionTypeErrors(
          Object.entries(result.typeErrors)
            .filter(([, msg]) => !!msg)
            .map(([type, msg]) => `${type}: ${msg}`),
        )
      } catch (err) {
        if (ac.signal.aborted) return
        setMentionOptions([])
        setMentionHasMore(false)
        setMentionNextOffset(null)
        setMentionSearchFailed(true)
      } finally {
        if (!ac.signal.aborted) setMentionLoading(false)
      }
    }, 180)
    return () => {
      ac.abort()
      clearTimeout(timer)
    }
  }, [mentionQuery, canMention, mentionTypeFilter])

  const loadMoreMentions = async () => {
    if (mentionQuery === null || mentionNextOffset == null || mentionLoading) return
    // Snapshot the search context at request time — the response must land
    // in the list it was requested for, never in a newer query's (E17).
    const ctx = { query: mentionQuery, filter: mentionTypeFilter }
    const isStale = () =>
      mentionSearchCtxRef.current.query !== ctx.query ||
      mentionSearchCtxRef.current.filter !== ctx.filter
    setMentionLoading(true)
    try {
      const result = await searchMentions({
        query: ctx.query,
        types: ctx.filter === "all" ? "all" : [ctx.filter],
        limit: 20,
        offset: mentionNextOffset,
      })
      if (isStale()) return
      setMentionOptions((prev) => {
        const seen = new Set(prev.map((o) => mentionKey(o.type, o.id)))
        const merged = [...prev]
        for (const item of result.items) {
          const k = mentionKey(item.type, item.id)
          if (!seen.has(k)) {
            seen.add(k)
            merged.push(item)
          }
        }
        return merged
      })
      setMentionHasMore(result.hasMore)
      setMentionNextOffset(result.nextOffset)
    } catch {
      // keep existing page
    } finally {
      // A newer context owns the loading flag (its own effect set it); only
      // clear it when still current, or when the picker closed and nobody
      // else will.
      if (!isStale() || mentionSearchCtxRef.current.query === null) setMentionLoading(false)
    }
  }

  const closeMention = () => {
    mentionOpenRef.current = false
    mentionTrigger.current = null
    mentionCommandRef.current = null
    setMentionQuery(null)
    setMentionOptions([])
    setMentionHasMore(false)
    setMentionNextOffset(null)
    setMentionTypeErrors([])
    setMentionSearchFailed(false)
  }

  const handleSuggestionStart = (api: MentionSuggestionApi) => {
    if (inputDisabled) return
    if (references.length >= MAX_REFERENCES) return
    mentionCommandRef.current = api.command
    // Eager flag — Sheet/blur races used to read a stale false before useEffect.
    mentionOpenRef.current = true
    setMentionQuery(api.query)
  }

  const handleSuggestionUpdate = (api: MentionSuggestionApi) => {
    if (inputDisabled) {
      closeMention()
      return
    }
    // Same cap as handleSuggestionStart: without it the picker opens at the
    // reference cap and a pick silently closes with no feedback.
    if (references.length >= MAX_REFERENCES) {
      closeMention()
      return
    }
    mentionCommandRef.current = api.command
    mentionOpenRef.current = true
    setMentionQuery(api.query)
  }

  const handleTipTapPayload = (payload: {
    message: string
    references: ChatReference[]
    contentNodes: ChatContentNode[]
  }) => {
    onChange(payload.message)
    onReferencesChange?.(payload.references)
    onContentNodesChange?.(payload.contentNodes)
  }

  /** Scan caret-left text for an @ trigger — legacy textarea hosts only. */
  const scanMentionTrigger = (next: string, caretOverride?: number) => {
    if (!canMention || inputDisabled) return
    if (references.length >= MAX_REFERENCES) return
    const ta = activeTextareaRef.current
    const caret =
      typeof caretOverride === "number"
        ? caretOverride
        : ta && typeof ta.selectionStart === "number"
          ? ta.selectionStart
          : next.length
    const before = next.slice(0, caret)
    const m = /(^|[^@\w])@([^@\n]{0,40})$/.exec(before)
    if (m) {
      mentionTrigger.current = { start: caret - m[2].length - 1 }
      mentionOpenRef.current = true
      setMentionQuery(m[2])
    } else {
      closeMention()
    }
  }

  const handleChange = (next: string) => {
    onChange(next)
    if (isComposing.current) return
    scanMentionTrigger(next)
  }

  const handleSuggestionExit = (meta?: { editorFocused: boolean }) => {
    if (suppressMentionExitClose.current) return
    // Mobile option taps blur the editor; TipTap reports editorFocused=false
    // while the host menu is still open for a deferred pointerup select.
    // Keep the stored command alive until the gesture finishes / the user
    // dismisses the menu another way.
    if (meta && meta.editorFocused === false && mentionQuery !== null) {
      return
    }
    // Anchored picker (desktop + mobile) keeps editor focus, so TipTap exit
    // means the `@` match is gone — close the host menu.
    closeMention()
  }

  const selectMention = (opt: MentionOption) => {
    // TipTap path: insert an in-sentence mention atom (duplicates allowed).
    if (mentionCommandRef.current) {
      if (references.length >= MAX_REFERENCES) {
        closeMention()
        return
      }
      suppressMentionExitClose.current = true
      try {
        mentionCommandRef.current({
          id: opt.id,
          label: opt.label,
          entityType: opt.type,
          typeLabel: t(`chat:mention.${opt.type}`, opt.type),
        })
      } finally {
        suppressMentionExitClose.current = false
      }
      closeMention()
      return
    }
    // TipTap path lost its command (exit raced a deferred mobile select) —
    // close the host menu instead of silently no-op'ing while still visible.
    if (mentionQuery !== null && !mentionTrigger.current) {
      closeMention()
      return
    }
    // Legacy textarea + chip path (no TipTap).
    const trig = mentionTrigger.current
    const ta = activeTextareaRef.current
    if (!trig) return
    const caret = ta ? ta.selectionStart : value.length
    const next = value.slice(0, trig.start) + value.slice(caret)
    onChange(next)
    if (references.some((r) => r.type === opt.type && r.id === opt.id)) {
      closeMention()
      requestAnimationFrame(() => {
        ta?.focus()
        try {
          ta?.setSelectionRange(trig.start, trig.start)
        } catch {
          // selection restore is best-effort
        }
      })
      return
    }
    if (references.length >= MAX_REFERENCES) {
      closeMention()
      return
    }
    onReferencesChange?.([
      ...references,
      { type: opt.type, id: opt.id, label: opt.label },
    ])
    closeMention()
    requestAnimationFrame(() => {
      ta?.focus()
      try {
        ta?.setSelectionRange(trig.start, trig.start)
      } catch {
        // selection restore is best-effort
      }
    })
  }

  const removeReference = (index: number) => {
    onReferencesChange?.(references.filter((_, i) => i !== index))
  }

  const focusComposerInput = () => {
    requestAnimationFrame(() => {
      if (canMention) {
        activeEditorHostRef.current
          ?.querySelector<HTMLElement>(".ProseMirror")
          ?.focus({ preventScroll: true })
      } else {
        activeTextareaRef.current?.focus({ preventScroll: true })
      }
    })
  }

  const closeSlashMenu = () => {
    slashOpenRef.current = false
    setSlashForceOpen(false)
    if (leadingSlashQuery !== null) {
      setSlashDismissedText(value)
    }
  }

  const selectSlashOption = (opt: SlashOption) => {
    setSlashForceOpen(false)
    setSlashDismissedText(null)
    slashOpenRef.current = false
    if (opt.type === "skill") {
      if (leadingSlashQuery !== null) {
        onChange("")
        if (contentNodes && contentNodes.length > 0) {
          onContentNodesChange?.([])
        }
      }
      onSelectedSkillChange?.(opt.skill)
      focusComposerInput()
      return
    }
    onSelectedSkillChange?.(null)
    onChange(buildCreateSkillStarterPrompt(isZh))
    if (contentNodes && contentNodes.length > 0) {
      onContentNodesChange?.([])
    }
    if (references.length > 0) {
      onReferencesChange?.([])
    }
    focusComposerInput()
  }

  const handleSlashNavKeys = (e: {
    key: string
    preventDefault: () => void
  }): boolean => {
    if (!slashOpenRef.current) return false
    if (e.key === "ArrowDown") {
      e.preventDefault()
      setSlashActive((i) => Math.min(i + 1, Math.max(slashOptions.length - 1, 0)))
      return true
    }
    if (e.key === "ArrowUp") {
      e.preventDefault()
      setSlashActive((i) => Math.max(i - 1, 0))
      return true
    }
    if ((e.key === "Enter" || e.key === "Tab") && slashOptions[safeSlashActive]) {
      e.preventDefault()
      selectSlashOption(slashOptions[safeSlashActive])
      return true
    }
    if (e.key === "Escape") {
      e.preventDefault()
      closeSlashMenu()
      return true
    }
    return false
  }

  const handleMentionNavKeys = (e: {
    key: string
    preventDefault: () => void
  }): boolean => {
    if (mentionQuery === null) return false
    if (e.key === "ArrowDown") {
      e.preventDefault()
      setMentionActive((i) => Math.min(i + 1, Math.max(mentionOptions.length - 1, 0)))
      return true
    }
    if (e.key === "ArrowUp") {
      e.preventDefault()
      setMentionActive((i) => Math.max(i - 1, 0))
      return true
    }
    if ((e.key === "Enter" || e.key === "Tab") && mentionOptions[mentionActive]) {
      e.preventDefault()
      selectMention(mentionOptions[mentionActive])
      return true
    }
    if (e.key === "Escape") {
      e.preventDefault()
      closeMention()
      return true
    }
    return false
  }

  const handleKeyDownInternal = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    const ime =
      isComposing.current ||
      e.nativeEvent.isComposing ||
      (e.nativeEvent as KeyboardEvent).keyCode === 229
    if (ime) {
      return
    }
    if (handleMentionNavKeys(e)) return
    if (handleSlashNavKeys(e)) return
    if (
      e.key === "Backspace" &&
      value === "" &&
      references.length > 0 &&
      canMention
    ) {
      e.preventDefault()
      removeReference(references.length - 1)
      return
    }
    if (
      e.key === "Backspace" &&
      value === "" &&
      references.length === 0 &&
      !slashOpenRef.current &&
      selectedSkill &&
      canSlashSkill
    ) {
      e.preventDefault()
      onSelectedSkillChange?.(null)
      return
    }
    onKeyDown?.(e)
  }

  /** TipTap Enter/IME: claim keys so ProseMirror does not insert a paragraph. */
  const handleTipTapKeyDown = (event: KeyboardEvent): boolean => {
    const ime =
      isComposing.current ||
      event.isComposing ||
      event.keyCode === 229
    // While the picker is open, IME Enter must not select a mention/skill or send.
    if (ime) {
      if (
        (mentionOpenRef.current || slashOpenRef.current) &&
        (event.key === "Enter" || event.key === "Tab")
      ) {
        event.preventDefault()
        return true
      }
      return false
    }
    if (handleMentionNavKeys(event)) return true
    if (handleSlashNavKeys(event)) return true
    if (
      event.key === "Backspace" &&
      value === "" &&
      references.length === 0 &&
      !slashOpenRef.current &&
      !mentionOpenRef.current &&
      selectedSkill &&
      canSlashSkill
    ) {
      event.preventDefault()
      onSelectedSkillChange?.(null)
      return true
    }
    if (event.key === "Enter" && !event.shiftKey) {
      // Let the host send handler run via a synthetic React key path.
      const synthetic = {
        key: "Enter",
        shiftKey: false,
        preventDefault: () => event.preventDefault(),
        nativeEvent: event,
        stopPropagation: () => event.stopPropagation(),
      } as unknown as React.KeyboardEvent<HTMLTextAreaElement>
      onKeyDown?.(synthetic)
      event.preventDefault()
      return true
    }
    return false
  }

  // Both actions rewrite what the session remembers (compact swaps older
  // history for a summary, clear deletes it outright) — guard them with the
  // Confirmer so a misclick can't silently alter the conversation. Wrapped
  // here so every host (chat page, panel) gets the guard for free.
  const confirmCompact = async () => {
    if (!onCompact) return
    const yes = await confirm({
      title: t("chat:context.compactConfirmTitle", "Compact context?"),
      description: t("chat:context.compactConfirmDesc", "Earlier messages are replaced by a summary to free context space. History stays visible in the UI; only later requests are affected."),
      confirmText: t("chat:context.compact", "Compact"),
    })
    if (yes) onCompact()
  }

  const confirmClear = async () => {
    if (!onClearContext) return
    const yes = await confirm({
      title: t("chat:context.clearConfirmTitle", "Clear conversation history?"),
      description: t("chat:context.clearConfirmDesc", "All messages in this session will be deleted. This cannot be undone."),
      confirmText: t("chat:context.clear", "Clear"),
      variant: "destructive",
    })
    if (yes) onClearContext()
  }

  // Compress and append selected image files (mirrors the chat page pipeline).
  const handleImageSelect = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const files = e.target.files
    if (!files || files.length === 0) return

    const remainingSlots = Math.max(0, MAX_ATTACHED_IMAGES - attachments.length)
    let skippedNonImage = false
    let reachedLimit = false

    setIsUploadingImage(true)
    try {
      const newImages: ChatImage[] = []
      for (let i = 0; i < files.length; i++) {
        const file = files[i]
        if (!file.type.startsWith("image/")) {
          skippedNonImage = true
          continue
        }

        if (newImages.length >= remainingSlots) {
          reachedLimit = true
          continue
        }

        if (file.size > MAX_ORIGINAL_IMAGE_MB * 1024 * 1024) {
          toast({
            title: t("chat:image.tooLarge", { name: file.name, max: MAX_ORIGINAL_IMAGE_MB }),
            variant: "destructive",
          })
          continue
        }

        const dataUrl = await compressImage(file, COMPRESSED_IMAGE_MB)
        newImages.push({
          data: dataUrl,
          mimeType: "image/jpeg", // Compressed images are always JPEG
        })
      }

      if (skippedNonImage) {
        toast({ title: t("chat:image.onlyImagesSupported"), variant: "destructive" })
      }
      if (reachedLimit) {
        toast({
          title: t("chat:image.maxCountReached", { max: MAX_ATTACHED_IMAGES }),
          variant: "destructive",
        })
      }
      if (newImages.length > 0) {
        onAttachmentsChange?.([...attachments, ...newImages])
      }
    } catch {
      toast({ title: t("common:imageProcessFailed"), variant: "destructive" })
    } finally {
      setIsUploadingImage(false)
      if (fileInputRef.current) {
        fileInputRef.current.value = ""
      }
    }
  }

  const removeAttachment = (index: number) => {
    onAttachmentsChange?.(attachments.filter((_, i) => i !== index))
  }

  const hasAttachments = attachments.length > 0
  const atImageLimit = attachments.length >= MAX_ATTACHED_IMAGES
  const uploadDisabled = inputDisabled || !supportsMultimodal || isUploadingImage || atImageLimit
  const uploadTooltip = !supportsMultimodal
    ? t("chat:model.notSupportImage")
    : atImageLimit
      ? t("chat:image.maxCountReached", { max: MAX_ATTACHED_IMAGES })
      : visionDelegate
        ? t("chat:model.visionViaCompanion")
        : t("chat:model.addImage")
  const canSend =
    (value.trim().length > 0 || hasAttachments || Boolean(selectedSkill)) &&
    !inputDisabled

  const pickMentionOption = (opt: MentionOption) => {
    // Select while the stored TipTap command is still valid (may outlive blur
    // when suppressMentionExitClose kept the host menu open).
    selectMention(opt)
  }

  const releaseMentionSuppress = () => {
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        suppressMentionExitClose.current = false
      })
    })
  }

  const clearMentionGesture = (pointerId?: number) => {
    const g = mentionGestureRef.current
    if (!g) return
    if (pointerId != null && g.pointerId !== pointerId) return
    mentionGestureRef.current = null
    releaseMentionSuppress()
  }

  const finishMentionGesture = (pointerId: number) => {
    const g = mentionGestureRef.current
    if (!g || g.pointerId !== pointerId) return
    const shouldSelect = !g.moved
    const { opt, index } = g
    mentionGestureRef.current = null
    if (shouldSelect) {
      setMentionActive(index)
      pickMentionOption(opt)
    }
    releaseMentionSuppress()
  }

  const startMobileMentionGesture = (
    e: { pointerId: number; clientX: number; clientY: number },
    opt: MentionOption,
    index: number,
  ) => {
    // jsdom's fireEvent may omit pointerId (MouseEvent fallback); default to 1.
    const pointerId = typeof e.pointerId === "number" ? e.pointerId : 1
    suppressMentionExitClose.current = true
    mentionGestureRef.current = {
      pointerId,
      x: e.clientX,
      y: e.clientY,
      opt,
      index,
      moved: false,
    }
    // Window listeners survive when the finger leaves the row while scrolling.
    const onMove = (ev: PointerEvent) => {
      const g = mentionGestureRef.current
      if (!g || g.pointerId !== pointerId || g.moved) return
      const x = typeof ev.clientX === "number" ? ev.clientX : 0
      const y = typeof ev.clientY === "number" ? ev.clientY : 0
      if (Math.hypot(x - g.x, y - g.y) > MENTION_TAP_SLOP_PX) {
        g.moved = true
      }
    }
    const onEnd = (ev: PointerEvent) => {
      const endId = typeof ev.pointerId === "number" ? ev.pointerId : pointerId
      if (endId !== pointerId) return
      window.removeEventListener("pointermove", onMove)
      window.removeEventListener("pointerup", onEnd)
      window.removeEventListener("pointercancel", onEnd)
      if (ev.type === "pointercancel") clearMentionGesture(pointerId)
      else finishMentionGesture(pointerId)
    }
    window.addEventListener("pointermove", onMove)
    window.addEventListener("pointerup", onEnd)
    window.addEventListener("pointercancel", onEnd)
  }

  const renderMentionPickerBody = () => (
    <>
      <div
        className={cn(
          "flex shrink-0 items-center gap-1 overflow-x-auto border-b border-border bg-muted-20",
          isMobile ? "px-2.5 py-2" : "px-2 py-1.5",
        )}
        role="tablist"
        aria-label={t("chat:mention.filterTypes", "按类型筛选")}
      >
        {(["all", "device", "rule", "transform", "agent", "dashboard"] as const).map((tab) => {
          const selected = mentionTypeFilter === tab
          return (
            <button
              key={tab}
              type="button"
              role="tab"
              aria-selected={selected}
              className={cn(
                "inline-flex h-6 shrink-0 items-center rounded-lg border px-2 text-xs transition-all",
                selected
                  ? "border-border bg-card font-medium text-foreground shadow-xs"
                  : "border-transparent text-muted-foreground hover:bg-muted-30 hover:text-foreground",
              )}
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => setMentionTypeFilter(tab)}
            >
              {tab === "all"
                ? t("chat:mention.filterAll", "全部")
                : t(`chat:mention.${tab}`, tab)}
            </button>
          )
        })}
      </div>
      {mentionTypeErrors.length > 0 && (
        <div className="shrink-0 border-b border-border px-3 py-2 text-nano text-warning" role="status">
          {t("chat:mention.partialFailure", "部分类型加载失败")}
          {": "}
          {mentionTypeErrors.join("; ")}
        </div>
      )}
      <div
        className={cn(
          "min-h-0 flex-1 overflow-y-auto overscroll-contain p-1.5",
          isMobile ? "touch-pan-y" : "max-h-64",
        )}
        data-mention-scroll
      >
        {mentionLoading && mentionOptions.length === 0 ? (
          <div className="flex items-center justify-center gap-2 px-3 py-6 text-xs text-muted-foreground" role="status">
            <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
            {t("chat:mention.searching", "搜索中…")}
          </div>
        ) : mentionSearchFailed ? (
          <div className="px-3 py-5 text-center text-xs text-error" role="alert">
            {t("chat:mention.searchFailed", "搜索失败，请重试")}
          </div>
        ) : mentionOptions.length === 0 ? (
          <div className="px-3 py-6 text-center text-xs text-muted-foreground" role="status">
            {t("chat:mention.noResults", "没有匹配的对象")}
          </div>
        ) : (
          <div className="space-y-0.5">
            {mentionOptions.map((opt, i) => {
              const meta = MENTION_TYPE_META[opt.type]
              const TypeIcon = meta.icon
              const active = i === mentionActive
              const typeLabel = t(`chat:mention.${opt.type}`, opt.type)
              const disambiguation = [
                opt.duplicateName ? opt.shortId || opt.id.slice(0, 8) : null,
                opt.hint || null,
                !opt.duplicateName && !opt.hint ? opt.shortId || opt.id.slice(0, 8) : null,
              ].filter(Boolean)
              return (
                <button
                  key={mentionKey(opt.type, opt.id)}
                  id={`chat-mention-opt-${i}`}
                  type="button"
                  role="option"
                  aria-selected={active}
                  aria-label={[typeLabel, opt.label, ...disambiguation]
                    .filter(Boolean)
                    .join(" ")}
                  onMouseEnter={() => {
                    if (!isMobile) setMentionActive(i)
                  }}
                  onPointerDown={(e) => {
                    if (isMobile) {
                      // Do NOT preventDefault — that blocks native list scrolling.
                      startMobileMentionGesture(e, opt, i)
                      return
                    }
                    // Desktop: keep editor focus and select immediately.
                    suppressMentionExitClose.current = true
                    e.preventDefault()
                    setMentionActive(i)
                    pickMentionOption(opt)
                  }}
                  className={cn(
                    "flex w-full items-center gap-2.5 rounded-xl px-2.5 text-left transition-colors",
                    isMobile ? "min-h-11 py-2" : "py-2",
                    active ? "bg-muted" : "hover:bg-muted-30",
                  )}
                >
                  <span
                    className={cn(
                      "flex h-7 w-7 shrink-0 items-center justify-center rounded-lg border transition-colors",
                      active
                        ? "border-border bg-card text-foreground shadow-xs"
                        : "border-transparent bg-muted-30 text-muted-foreground",
                    )}
                    aria-hidden="true"
                  >
                    <TypeIcon className="h-3.5 w-3.5" />
                  </span>
                  <span className="min-w-0 flex-1">
                    <span className="block truncate text-[13px] font-medium leading-tight text-foreground">
                      {opt.label}
                    </span>
                    <span className="mt-0.5 flex min-w-0 items-center gap-1.5 text-[11px] leading-tight text-muted-foreground">
                      <span className="shrink-0">{typeLabel}</span>
                      {disambiguation.length > 0 && (
                        <span className="min-w-0 truncate font-mono opacity-80">
                          · {disambiguation.join(" · ")}
                        </span>
                      )}
                    </span>
                  </span>
                  {!isMobile && active && (
                    <span
                      aria-hidden="true"
                      className="shrink-0 rounded border border-border bg-card px-1.5 py-0.5 font-mono text-[10px] leading-none text-muted-foreground"
                    >
                      ↵
                    </span>
                  )}
                </button>
              )
            })}
            {mentionHasMore && (
              <button
                type="button"
                className="mt-1 flex w-full items-center justify-center gap-1 rounded-lg border border-dashed border-border px-3 py-2 text-xs text-muted-foreground transition-colors hover:bg-muted-30 hover:text-foreground"
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => void loadMoreMentions()}
                disabled={mentionLoading}
              >
                {mentionLoading && (
                  <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                )}
                {t("chat:mention.loadMore", "加载更多")}
              </button>
            )}
          </div>
        )}
      </div>
      {!isMobile && mentionOptions.length > 0 && (
        <div className="flex shrink-0 items-center justify-between border-t border-border bg-muted-20 px-3 py-1.5 text-[11px] text-muted-foreground">
          <span>↑↓ {t("chat:mention.navigateHint", "切换")}</span>
          <span>↵ {t("chat:mention.selectHint", "选择")} · Esc</span>
        </div>
      )}
    </>
  )

  // Single root: hosts apply `space-y-*` to their direct children, which
  // would otherwise insert a gap between the preview strip and the box.
  return (
    <div data-chat-composer className="relative">
      {/* Image previews */}
      {hasAttachments && (
        <div className="flex flex-wrap gap-1.5 mb-1">
          {attachments.map((image, index) => (
            <div key={index} className="relative group">
              <img
                src={image.data}
                alt={`Attached ${index + 1}`}
                className="h-8 w-8 sm:h-9 sm:w-9 object-cover rounded-md border border-border"
              />
              <button
                type="button"
                aria-label={`Remove attachment ${index + 1}`}
                className={cn(
                  // 10px hover-only was untouchable; mobile gets a always-on,
                  // thumb-sized target, desktop keeps the hover-reveal dot.
                  "absolute -top-1 -right-1 rounded-full bg-destructive text-destructive-foreground flex items-center justify-center transition-opacity p-0 ring-1 ring-background",
                  isMobile ? "h-4 w-4 opacity-100" : "h-3 w-3 opacity-0 group-hover:opacity-100"
                )}
                onClick={() => removeAttachment(index)}
              >
                <X className={isMobile ? "h-2.5 w-2.5" : "h-2 w-2"} />
              </button>
            </div>
          ))}
        </div>
      )}

      {/* Single unified input box — everything inside one container.
          Mobile: radius + shadow live on this same node; avoid overflow:hidden
          here (it squares the soft shadow). Prefer an upward-biased shadow so
          ancestors that clip the bottom edge don't leave hard corner ledges. */}
      {/* @-mention picker — anchored above the input on desktop AND mobile.
          Do NOT use a focus-trapping Sheet here: on phones it dismisses the
          soft keyboard and Radix often closes on the same gesture that typed
          `@`, so the composer flickers with no visible menu. */}
      {mentionQuery !== null && (
        <div
          role="listbox"
          id="chat-mention-listbox"
          aria-label={t("chat:mention.title", "选择要引用的对象")}
          aria-busy={mentionLoading || undefined}
          aria-activedescendant={
            mentionOptions[mentionActive]
              ? `chat-mention-opt-${mentionActive}`
              : undefined
          }
          data-mention-menu
          onPointerDown={() => {
            // Touching the menu blurs the editor; keep the TipTap suggestion
            // command alive so a later tap can still insert. Self-release on
            // the next frames — a stuck-true flag would permanently block
            // handleSuggestionExit (desktop picks bubble into this handler
            // AFTER selectMention's finally has already reset the flag, so
            // without the release the menu can never close again).
            //
            // Mobile options start a gesture here (select deferred to
            // pointerup); releasing suppress while the finger is still down
            // re-opens the exit race and drops the pick. Keep suppress armed
            // for the whole gesture.
            suppressMentionExitClose.current = true
            if (!mentionGestureRef.current) {
              releaseMentionSuppress()
            }
          }}
          className={cn(
            "absolute bottom-full left-0 z-[200] mb-2 flex flex-col overflow-hidden rounded-2xl border border-border bg-popover shadow-xl",
            isMobile
              ? "right-0 max-h-[min(36dvh,15rem)]"
              : "w-full max-w-[380px] max-h-72",
          )}
        >
          {isMobile && (
            <div className="flex shrink-0 items-center gap-2 border-b border-border px-3 py-2">
              <AtSign className="h-4 w-4 text-muted-foreground" aria-hidden="true" />
              <span className="text-sm font-medium text-foreground">
                {t("chat:mention.title", "选择要引用的对象")}
              </span>
            </div>
          )}
          {renderMentionPickerBody()}
        </div>
      )}
      {/* / slash skill workflow picker */}
      {slashOpen && (
        <div
          role="listbox"
          id="chat-slash-listbox"
          aria-label={t("chat:slashSkill.title", "技能工作流")}
          aria-busy={slashLoading || undefined}
          aria-activedescendant={
            slashOptions[safeSlashActive]
              ? `chat-slash-opt-${safeSlashActive}`
              : undefined
          }
          data-slash-menu
          onMouseDown={(e) => {
            if (!isMobile) e.preventDefault()
          }}
          className={cn(
            "absolute bottom-full left-0 z-[200] mb-2 flex flex-col overflow-hidden rounded-2xl border border-border bg-popover shadow-xl",
            isMobile
              ? "right-0 max-h-[min(36dvh,15rem)]"
              : "w-full max-w-[380px] max-h-72",
          )}
        >
          <div className="flex shrink-0 items-center justify-between border-b border-border bg-muted-20 px-3 py-2">
            <span className="inline-flex items-center gap-1.5 text-xs font-medium text-foreground">
              <BookOpen className="h-3.5 w-3.5 text-muted-foreground" aria-hidden="true" />
              {t("chat:slashSkill.mySkills", "技能工作流")}
            </span>
            {slashQuery && (
              <span className="truncate font-mono text-[11px] text-muted-foreground">
                /{slashQuery}
              </span>
            )}
          </div>
          <div
            className={cn(
              "flex shrink-0 items-center gap-1 overflow-x-auto border-b border-border bg-muted-20",
              isMobile ? "px-2.5 py-2" : "px-2 py-1.5",
            )}
            role="tablist"
            aria-label={t("chat:mention.filterTypes", "按类型筛选")}
          >
            {(["all", "user", "builtin"] as const).map((tab) => {
              const selected = slashOriginFilter === tab
              const label =
                tab === "all"
                  ? t("chat:slashSkill.filterAll", "全部")
                  : tab === "user"
                    ? t("chat:slashSkill.filterUser", "我的")
                    : t("chat:slashSkill.filterBuiltin", "系统")
              return (
                <button
                  key={tab}
                  type="button"
                  role="tab"
                  aria-selected={selected}
                  className={cn(
                    "inline-flex h-6 shrink-0 items-center rounded-lg border px-2 text-xs transition-all",
                    selected
                      ? "border-border bg-card font-medium text-foreground shadow-xs"
                      : "border-transparent text-muted-foreground hover:bg-muted-30 hover:text-foreground",
                  )}
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => setSlashOriginFilter(tab)}
                >
                  {label}
                </button>
              )
            })}
          </div>
          <div className="min-h-0 flex-1 overflow-y-auto overscroll-contain p-1.5">
            {slashLoading && slashSkills.length === 0 ? (
              <div className="flex items-center justify-center gap-2 px-3 py-5 text-xs text-muted-foreground" role="status">
                <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                {t("chat:slashSkill.loading", "正在加载技能…")}
              </div>
            ) : slashLoadFailed ? (
              <div className="px-3 py-4 text-center text-xs text-error" role="alert">
                {t("chat:slashSkill.loadFailed", "技能列表加载失败")}
              </div>
            ) : (
              <div className="space-y-0.5">
                {filteredSlashSkills.length === 0 && (
                  <div className="px-3 py-3 text-center text-xs text-muted-foreground" role="status">
                    {slashOriginFilter === "user" && !slashQuery
                      ? t(
                          "chat:slashSkill.emptyUser",
                          "暂无自定义技能，可点击下方创建或切换至「系统」使用内置技能",
                        )
                      : t("chat:slashSkill.noResults", "没有匹配的技能")}
                  </div>
                )}
                {filteredSlashSkills.map((sk, i) => {
                  const active = i === safeSlashActive
                  const builtin = isBuiltinSkill(sk)
                  const isExt = sk.origin === "extension"
                  const originText = builtin
                    ? t("chat:slashSkill.originBuiltin", "系统")
                    : isExt
                      ? t("chat:slashSkill.originExtension", "扩展")
                      : t("chat:slashSkill.originUser", "自定义")
                  const subtitle = sk.summary?.trim() || sk.description?.trim() || sk.category
                  return (
                    <button
                      key={sk.id}
                      id={`chat-slash-opt-${i}`}
                      type="button"
                      role="option"
                      aria-selected={active}
                      onMouseEnter={() => {
                        if (!isMobile) setSlashActive(i)
                      }}
                      onClick={() => selectSlashOption({ type: "skill", skill: sk })}
                      className={cn(
                        "flex w-full items-center gap-2.5 rounded-xl px-2.5 text-left transition-colors",
                        isMobile ? "min-h-11 py-2" : "py-2",
                        active ? "bg-muted" : "hover:bg-muted-30",
                      )}
                    >
                      <span
                        className={cn(
                          "flex h-7 w-7 shrink-0 items-center justify-center rounded-lg border transition-colors",
                          active
                            ? "border-border bg-card text-foreground shadow-xs"
                            : "border-transparent bg-muted-30 text-muted-foreground",
                        )}
                        aria-hidden="true"
                      >
                        <BookOpen className="h-3.5 w-3.5" />
                      </span>
                      <span className="min-w-0 flex-1">
                        <span className="flex min-w-0 items-center gap-1.5">
                          <span className="truncate text-[13px] font-medium leading-tight text-foreground">
                            {sk.name}
                          </span>
                          <span className="inline-flex shrink-0 items-center gap-1 rounded border border-border bg-muted-20 px-1.5 py-0.5 text-[10px] leading-none text-muted-foreground">
                            <span
                              className={cn(
                                "h-1.5 w-1.5 rounded-full",
                                builtin
                                  ? "bg-muted-foreground"
                                  : isExt
                                    ? "bg-info"
                                    : "bg-success",
                              )}
                              aria-hidden="true"
                            />
                            {originText}
                          </span>
                        </span>
                        <span className="mt-0.5 flex min-w-0 items-center gap-1.5 text-[11px] leading-tight text-muted-foreground">
                          <span className="shrink-0 font-mono opacity-80">/{sk.id}</span>
                          {subtitle && (
                            <span className="min-w-0 truncate">· {subtitle}</span>
                          )}
                        </span>
                      </span>
                      {!isMobile && active && (
                        <span
                          aria-hidden="true"
                          className="shrink-0 rounded border border-border bg-card px-1.5 py-0.5 font-mono text-[10px] leading-none text-muted-foreground"
                        >
                          ↵
                        </span>
                      )}
                    </button>
                  )
                })}
                {showCreateSkillOption && (() => {
                  const createIndex = filteredSlashSkills.length
                  const active = createIndex === safeSlashActive
                  return (
                    <div className={cn(filteredSlashSkills.length > 0 && "mt-1 border-t border-border pt-1")}>
                      <button
                        id={`chat-slash-opt-${createIndex}`}
                        type="button"
                        role="option"
                        aria-selected={active}
                        onMouseEnter={() => {
                          if (!isMobile) setSlashActive(createIndex)
                        }}
                        onClick={() => selectSlashOption({ type: "create-skill" })}
                        className={cn(
                          "flex w-full items-center gap-2.5 rounded-xl px-2.5 text-left transition-colors",
                          isMobile ? "min-h-11 py-2" : "py-2",
                          active ? "bg-muted" : "hover:bg-muted-30",
                        )}
                      >
                        <span
                          className={cn(
                            "flex h-7 w-7 shrink-0 items-center justify-center rounded-lg border transition-colors",
                            active
                              ? "border-border bg-card text-foreground shadow-xs"
                              : "border-transparent bg-muted-30 text-muted-foreground",
                          )}
                          aria-hidden="true"
                        >
                          <Plus className="h-3.5 w-3.5" />
                        </span>
                        <span className="min-w-0 flex-1">
                          <span className="block truncate text-[13px] font-medium leading-tight text-foreground">
                            {t("chat:slashSkill.createTitle", "创建新技能")}
                          </span>
                          <span className="mt-0.5 flex min-w-0 items-center gap-1.5 text-[11px] leading-tight text-muted-foreground">
                            <span className="shrink-0 font-mono opacity-80">/create-skill</span>
                            <span className="min-w-0 truncate">
                              · {t("chat:slashSkill.createDesc", "让 AI 帮你编写并保存自定义 Skill")}
                            </span>
                          </span>
                        </span>
                        {!isMobile && active && (
                          <span
                            aria-hidden="true"
                            className="shrink-0 rounded border border-border bg-card px-1.5 py-0.5 font-mono text-[10px] leading-none text-muted-foreground"
                          >
                            ↵
                          </span>
                        )}
                      </button>
                    </div>
                  )
                })()}
              </div>
            )}
          </div>
          {!isMobile && slashOptions.length > 0 && (
            <div className="flex shrink-0 items-center justify-between border-t border-border bg-muted-20 px-3 py-1.5 text-[11px] text-muted-foreground">
              <span>↑↓ {t("chat:mention.navigateHint", "切换")}</span>
              <span>↵ {t("chat:mention.selectHint", "选择")} · Esc</span>
            </div>
          )}
        </div>
      )}
      <div className={cn(
        "rounded-lg border border-input bg-card shadow-sm transition-colors",
        isMobile && "flex flex-col rounded-[1.4rem] border-glass-border bg-card p-1.5 shadow-[0_-1px_2px_oklch(0_0_0/4%),0_2px_8px_-2px_oklch(0_0_0/10%)]",
      )}
      data-chat-composer-surface
      onClick={(event) => {
        if (!isMobile || inputDisabled) return
        const target = event.target as HTMLElement
        if (target.closest('button, input, textarea, [role="button"], .ProseMirror')) return
        if (canMention) {
          activeEditorHostRef.current
            ?.querySelector<HTMLElement>(".ProseMirror")
            ?.focus({ preventScroll: true })
        } else {
          activeTextareaRef.current?.focus({ preventScroll: true })
        }
      }}
      onBlur={(event) => {
        if (!isMobile) return
        // Keep expanded while the mention / slash menu / model sheet is open —
        // otherwise a tap collapses the composer mid-gesture and drops the click.
        if (mentionOpenRef.current || slashOpenRef.current || modelSheetOpenRef.current) return
        const next = event.relatedTarget as Node | null
        if (next && event.currentTarget.contains(next)) return
        // Touch taps on the action row often blur with relatedTarget=null
        // before click. Collapse only after the gesture finishes so the
        // toolbar does not reflow out from under the finger.
        const surface = event.currentTarget
        if (mobileCollapseTimerRef.current) clearTimeout(mobileCollapseTimerRef.current)
        mobileCollapseTimerRef.current = setTimeout(() => {
          mobileCollapseTimerRef.current = null
          if (mentionOpenRef.current || slashOpenRef.current || modelSheetOpenRef.current) return
          if (surface.contains(document.activeElement)) return
          setMobileExpanded(false)
        }, 0)
      }}>
        {/* Selected /slash skill pill */}
        {selectedSkill && canSlashSkill && (
          <div className="flex items-center gap-1.5 px-3 pt-2.5">
            <span
              data-testid="selected-skill-pill"
              className="inline-flex max-w-full items-center gap-1.5 rounded-lg border border-border bg-muted-30 px-2 py-1 text-xs font-medium text-foreground"
            >
              <BookOpen className="h-3.5 w-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
              <span className="truncate">/{selectedSkill.name}</span>
              <span className="inline-flex shrink-0 items-center gap-1 rounded border border-border bg-card px-1 py-0.5 text-[10px] font-normal leading-none text-muted-foreground">
                <span
                  className={cn(
                    "h-1.5 w-1.5 rounded-full",
                    isBuiltinSkill(selectedSkill)
                      ? "bg-muted-foreground"
                      : selectedSkill.origin === "extension"
                        ? "bg-info"
                        : "bg-success",
                  )}
                  aria-hidden="true"
                />
                {isBuiltinSkill(selectedSkill)
                  ? t("chat:slashSkill.originBuiltin", "系统")
                  : selectedSkill.origin === "extension"
                    ? t("chat:slashSkill.originExtension", "扩展")
                    : t("chat:slashSkill.originUser", "自定义")}
              </span>
              <span className="hidden font-mono text-[11px] font-normal text-muted-foreground sm:inline">
                {selectedSkill.id}
              </span>
              <button
                type="button"
                onClick={() => {
                  onSelectedSkillChange?.(null)
                  focusComposerInput()
                }}
                disabled={inputDisabled}
                aria-label={t("chat:slashSkill.remove", {
                  defaultValue: "移除技能 {{name}}",
                  name: selectedSkill.name,
                })}
                className="ml-0.5 inline-flex h-4 w-4 shrink-0 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-muted-50 hover:text-foreground"
              >
                <X className="h-3 w-3" aria-hidden="true" />
              </button>
            </span>
          </div>
        )}
        {canMention ? (
          <InlineMentionEditor
            value={value}
            contentNodes={contentNodes}
            placeholder={effectivePlaceholder}
            disabled={inputDisabled}
            collapsedLines={isMobile && !mobileExpanded ? 2 : undefined}
            minHeight={growMinHeight}
            maxHeight={growMaxHeight}
            listboxId="chat-mention-listbox"
            mentionOpen={mentionQuery !== null}
            invalidRefs={invalidRefs}
            editorHostRef={activeEditorHostRef}
            openMentionRequest={openMentionRequest}
            onPayloadChange={handleTipTapPayload}
            onSuggestionStart={handleSuggestionStart}
            onSuggestionUpdate={handleSuggestionUpdate}
            onSuggestionExit={handleSuggestionExit}
            onSuggestionKeyDown={(props) => handleMentionNavKeys(props.event)}
            onKeyDown={handleTipTapKeyDown}
            onCompositionChange={(composing) => {
              isComposing.current = composing
            }}
            onFocus={() => {
              if (!isMobile) return
              if (mobileCollapseTimerRef.current) {
                clearTimeout(mobileCollapseTimerRef.current)
                mobileCollapseTimerRef.current = null
              }
              setMobileExpanded(true)
            }}
            className={cn(
              isMobile && "min-w-0 px-3 pb-1.5 pt-2.5",
            )}
          />
        ) : (
          <textarea
            ref={activeTextareaRef}
            value={value}
            onChange={(e) => handleChange(e.target.value)}
            onCompositionStart={() => { isComposing.current = true }}
            onCompositionEnd={(e) => {
              isComposing.current = false
              const el = e.currentTarget
              const caret =
                typeof el.selectionStart === "number" && el.selectionStart > 0
                  ? el.selectionStart
                  : el.value.length
              scanMentionTrigger(el.value, caret)
            }}
            onFocus={() => {
              if (!isMobile) return
              if (mobileCollapseTimerRef.current) {
                clearTimeout(mobileCollapseTimerRef.current)
                mobileCollapseTimerRef.current = null
              }
              setMobileExpanded(true)
            }}
            onKeyDown={handleKeyDownInternal}
            role="textbox"
            placeholder={effectivePlaceholder}
            rows={isMobile ? 2 : 1}
            disabled={inputDisabled}
            className={cn(
              "block w-full resize-none bg-transparent px-4 pb-1 pt-3 text-base leading-5 sm:text-sm",
              isMobile && "min-w-0 px-3 pb-1.5 pt-2.5",
              isMobile && !mobileExpanded && "overflow-hidden",
              "placeholder:text-muted-foreground",
              "cursor-text caret-foreground focus:outline-none",
              "scroll-mb-32",
              "disabled:opacity-60"
            )}
            style={{
              minHeight: `${growMinHeight}px`,
              maxHeight: `${growMaxHeight}px`,
              overflowY: isMobile && !mobileExpanded ? "hidden" : "auto",
            }}
            onInput={() => syncTextareaHeight()}
          />
        )}

        {/* Bottom toolbar — left: image + model + context, right: send */}
        <div
          className={isMobile
            ? "flex w-full items-center gap-0.5 px-0.5 pb-0.5"
            : "flex items-center gap-1 px-2 pb-2"
          }
          onPointerDown={(event) => {
            // Keep the editor focused while tapping actions so the expanded
            // layout does not collapse between pointerdown and click.
            if (!isMobile) return
            const target = event.target as HTMLElement
            if (!event.currentTarget.contains(target)) return
            if (target.closest("button, [role='button'], input, label")) {
              event.preventDefault()
            }
          }}
        >
          {/* @ mention toolbar — TipTap inserts trigger at caret */}
          {canMention && (
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              disabled={inputDisabled || references.length >= MAX_REFERENCES}
              className={cn(
                "rounded-lg flex-shrink-0 text-muted-foreground hover:text-foreground",
                isMobile && "h-10 w-10 rounded-full p-0",
              )}
              title={t("chat:mention.insert")}
              aria-label={t("chat:mention.insert")}
              onClick={() => setOpenMentionRequest((n) => n + 1)}
            >
              <AtSign className="h-4 w-4" aria-hidden="true" />
            </Button>
          )}
          {/* / slash skill workflow trigger */}
          {canSlashSkill && (
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              disabled={inputDisabled}
              className={cn(
                "rounded-lg flex-shrink-0 text-muted-foreground hover:text-foreground",
                (slashOpen || selectedSkill) && "bg-muted-30 text-foreground",
                isMobile && "h-10 w-10 rounded-full p-0",
              )}
              title={t("chat:slashSkill.insert", "调用技能 (/)")}
              aria-label={t("chat:slashSkill.insert", "调用技能 (/)")}
              aria-expanded={slashOpen}
              onClick={() => {
                if (slashOpen) {
                  closeSlashMenu()
                } else {
                  setSlashDismissedText(null)
                  setSlashForceOpen(true)
                }
              }}
            >
              <BookOpen className="h-4 w-4" aria-hidden="true" />
            </Button>
          )}
          {/* Image upload */}
          {canAttach && (
            <>
              <input
                ref={fileInputRef}
                type="file"
                accept="image/*"
                multiple
                className="hidden"
                onChange={handleImageSelect}
                disabled={uploadDisabled}
              />
              <span
                className={cn("inline-flex shrink-0", isMobile && "order-[-1]")}
                title={uploadTooltip}
              >
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  onClick={() => fileInputRef.current?.click()}
                  disabled={uploadDisabled}
                  className={cn(
                    "rounded-lg flex-shrink-0 text-muted-foreground hover:text-foreground",
                    isMobile && "h-10 w-10 rounded-full p-0",
                    (!supportsMultimodal || atImageLimit) && "opacity-50"
                  )}
                  aria-label={uploadTooltip}
                >
                  {isUploadingImage ? (
                    <Loader2 className="h-4 w-4 animate-spin" aria-hidden="true" />
                  ) : hasAttachments ? (
                    <div className="relative">
                      <ImageIcon className="h-4 w-4" aria-hidden="true" />
                      <span className="absolute -top-1 -right-1 bg-primary text-primary-foreground text-nano rounded-full h-4 w-4 flex items-center justify-center font-semibold tabular-nums">
                        {attachments.length}
                      </span>
                    </div>
                  ) : (
                    <ImageIcon className="h-4 w-4" aria-hidden="true" />
                  )}
                </Button>
              </span>
            </>
          )}

          {/* Model selector */}
          {backends && backends.length > 0 && (!isMobile || backends.length > 1) && (() => {
            const activeBackend = backends.find((b) => b.id === activeBackendId)
            const activeModelLabel =
              activeBackend?.name || activeBackend?.model || t("chat:input.selectModel")
            const activeModelTitle =
              activeBackend?.model &&
              activeBackend?.name &&
              activeBackend.model.toLowerCase() !== activeBackend.name.toLowerCase()
                ? `${activeBackend.name} (${activeBackend.model})`
                : activeModelLabel
            const nameCounts = new Map<string, number>()
            for (const b of backends) {
              const key = (b.name || b.model || "").trim().toLowerCase()
              nameCounts.set(key, (nameCounts.get(key) ?? 0) + 1)
            }
            const isDuplicateName = (b: LlmBackendInstance) =>
              (nameCounts.get((b.name || b.model || "").trim().toLowerCase()) ?? 0) > 1
            const rowTitle = (b: LlmBackendInstance) => {
              const provider = t(`common:llm.providers.${b.backend_type}`, {
                defaultValue: b.backend_type,
              })
              return [provider, b.model].filter(Boolean).join(" · ")
            }

            return isMobile ? (
              <>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  onClick={() => {
                    onRefreshBackends?.()
                    setModelSheetOpen(true)
                  }}
                  className="relative h-10 w-10 shrink-0 rounded-full p-0 text-muted-foreground sm:h-10 sm:w-10"
                  aria-label={`${t("chat:input.selectLLMModel")}: ${activeModelLabel}`}
                  title={activeModelTitle}
                >
                  <Sparkles className="h-[18px] w-[18px]" aria-hidden="true" />
                </Button>
                <Sheet open={modelSheetOpen} onOpenChange={setModelSheetOpen}>
                  <SheetContent
                    side="bottom"
                    className="max-h-[70dvh] rounded-t-[1.75rem] border-t border-border px-0 pb-[calc(1rem+env(safe-area-inset-bottom,0px))] pt-3 [&>button]:hidden"
                  >
                    <div className="mx-auto mb-4 h-1 w-10 rounded-full bg-border" aria-hidden="true" />
                    <div className="px-5 pb-3">
                      <SheetTitle className="text-left text-xl font-semibold">
                        {t("chat:input.selectLLMModel")}
                      </SheetTitle>
                    </div>
                    <div className="space-y-1 overflow-y-auto px-3 pb-1">
                      {backends.map((backend) => {
                        const active = backend.id === activeBackendId
                        return (
                          <button
                            key={backend.id}
                            type="button"
                            onClick={() => {
                              onActivateBackend?.(backend.id)
                              setModelSheetOpen(false)
                            }}
                            className={cn(
                              "flex min-h-11 w-full items-center gap-2 rounded-xl px-3 py-2 text-left transition-colors",
                              active ? "bg-muted" : "active:bg-muted-30",
                              backend.healthy === false && "opacity-70",
                            )}
                          >
                            <ModelOptionBody
                              backend={backend}
                              active={active}
                              disambiguate={isDuplicateName(backend)}
                              showMeta
                            />
                          </button>
                        )
                      })}
                    </div>
                  </SheetContent>
                </Sheet>
              </>
            ) : (() => {
              const inspectedBackend =
                backends.find((b) => b.id === (hoveredBackendId ?? activeBackendId)) ??
                backends[0]

              return (
                <DropdownMenu
                  onOpenChange={(open) => {
                    if (open) onRefreshBackends?.()
                    else setHoveredBackendId(null)
                  }}
                >
                  <DropdownMenuTrigger asChild>
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      aria-label={`${t("chat:input.selectLLMModel")}: ${activeModelLabel}`}
                      title={activeModelTitle}
                      className="group h-8 max-w-[180px] gap-1.5 rounded-lg px-2.5 text-xs font-medium text-muted-foreground transition-colors active:scale-100 hover:bg-muted-30 hover:text-foreground data-[state=open]:bg-muted-30 data-[state=open]:text-foreground sm:h-8 sm:max-w-[220px]"
                    >
                      {activeBackend?.healthy != null && (
                        <span
                          className={cn(
                            "h-1.5 w-1.5 shrink-0 rounded-full",
                            activeBackend.healthy ? "bg-success" : "bg-error",
                          )}
                          aria-hidden="true"
                        />
                      )}
                      <span className="truncate">{activeModelLabel}</span>
                      <ChevronDown
                        className="h-3.5 w-3.5 shrink-0 opacity-60 transition-transform duration-150 group-data-[state=open]:rotate-180"
                        aria-hidden="true"
                      />
                    </Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent
                    side="top"
                    align="start"
                    sideOffset={8}
                    onCloseAutoFocus={(e) => e.preventDefault()}
                    className="w-[min(19rem,calc(100vw-2rem))] overflow-hidden p-0 data-[state=open]:animate-none data-[state=closed]:animate-none"
                  >
                    <div className="border-b border-border bg-muted-20 px-3 py-2">
                      <div className="text-xs font-medium text-foreground">
                        {t("chat:input.selectLLMModel")}
                      </div>
                      {inspectedBackend && (
                        <div
                          data-testid="model-option-detail"
                          className="mt-0.5 flex items-center justify-between gap-2 text-[11px] leading-4 text-muted-foreground"
                        >
                          <span className="truncate">{rowTitle(inspectedBackend)}</span>
                          <span
                            className={cn(
                              "shrink-0 font-medium",
                              inspectedBackend.healthy === true
                                ? "text-success"
                                : inspectedBackend.healthy === false
                                  ? "text-error"
                                  : "text-muted-foreground",
                            )}
                          >
                            {inspectedBackend.healthy === true
                              ? t("common:online")
                              : inspectedBackend.healthy === false
                                ? t("common:offline")
                                : t("chat:model.untested", { defaultValue: "Untested" })}
                          </span>
                        </div>
                      )}
                    </div>
                    <div className="max-h-[min(17rem,45vh)] space-y-0.5 overflow-y-auto overscroll-contain p-1.5">
                      {backends.map((backend) => {
                        const isActive = backend.id === activeBackendId
                        return (
                          <DropdownMenuItem
                            key={backend.id}
                            onMouseEnter={() => setHoveredBackendId(backend.id)}
                            onFocus={() => setHoveredBackendId(backend.id)}
                            onClick={() => onActivateBackend?.(backend.id)}
                            className={cn(
                              "my-0 flex h-9 min-h-0 cursor-pointer items-center gap-2 rounded-lg px-2.5 py-1.5 focus:bg-muted focus:text-foreground sm:min-h-0 sm:py-1.5",
                              isActive ? "bg-muted" : "hover:bg-muted-30",
                              backend.healthy === false && "opacity-70",
                            )}
                          >
                            <ModelOptionBody
                              backend={backend}
                              active={isActive}
                              disambiguate={isDuplicateName(backend)}
                            />
                          </DropdownMenuItem>
                        )
                      })}
                    </div>
                  </DropdownMenuContent>
                </DropdownMenu>
              )
            })()
          })()}

          {/* Context usage — progress ring; hover for the breakdown card */}
          {contextUsage && (() => {
            const pending = !!contextUsage.pending
            // Pending must not look like an empty/broken ring — show a soft
            // indeterminate arc. Measured overrun clamps to a full ring.
            const ratio = pending ? 0.28 : Math.min(1, contextUsage.used / Math.max(contextUsage.max, 1))
            const color = pending
              ? 'var(--muted-foreground)'
              : ratio > 0.9 ? 'var(--error)' : ratio > 0.7 ? 'var(--warning)' : 'var(--muted-foreground)'
            const R = 7
            const C = 2 * Math.PI * R
            // One unit per card, decided by the window size — mixing raw
            // tokens and K-formatted values in the same card reads as noise.
            const useK = contextUsage.max >= 1000
            const fmt = (n: number) => {
              if (!useK) return String(Math.round(n))
              if (n === 0) return '0'
              const k = n / 1000
              return `${k >= 10 ? k.toFixed(1) : k.toFixed(2)}K`
            }
            const pct = pending ? null : Math.round(Math.min(1, contextUsage.used / Math.max(contextUsage.max, 1)) * 100)
            const rows: Array<{ label: string; value?: number; color: string; suffix?: string }> = [
              { label: t('chat:context.systemPrompt', 'System prompt'), value: contextUsage.system, color: 'var(--primary)' },
              { label: t('chat:context.toolDefs', 'Tool definitions'), value: contextUsage.tools, color: 'var(--accent-cyan)' },
              { label: t('chat:context.history', 'Conversation history'), value: contextUsage.history, color: 'var(--muted-foreground)', suffix: contextUsage.messageCount != null ? t('chat:context.msgCount', { defaultValue: ' · {{count}} msgs', count: contextUsage.messageCount }) : undefined },
            ]
            const availableRows = rows.filter(
              (r): r is { label: string; value: number; color: string; suffix?: string } => r.value != null,
            )
            return (
              <div className="max-sm:hidden">
              <TooltipProvider delayDuration={150}>
                <Tooltip>
                  <TooltipTrigger asChild>
                    <button
                      type="button"
                      className="shrink-0 h-8 flex items-center gap-1.5 text-muted-foreground hover:text-foreground transition-colors"
                      aria-label={`${t('chat:context.title', 'Context usage')}: ${pending ? t('chat:context.awaitingMeasurement', 'Waiting for request context measurement') : `${pct}%`}`}
                    >
                      <svg width="20" height="20" viewBox="0 0 20 20" className={cn("-rotate-90", compacting ? "motion-safe:animate-spin" : pending && "animate-pulse")}>
                        <circle cx="10" cy="10" r={R} fill="none" stroke="var(--border)" strokeWidth="2.5" />
                        <circle
                          cx="10" cy="10" r={R} fill="none"
                          stroke={color} strokeWidth="2.5" strokeLinecap="round"
                          strokeDasharray={pending || compacting ? `${C * 0.25} ${C * 0.75}` : C}
                          strokeDashoffset={pending || compacting ? C * 0.05 : C * (1 - ratio)}
                          className="transition-all duration-500"
                        />
                      </svg>
                      {/* No lone "—" / "…" when measurement is missing — ring alone is enough. */}
                      {!pending && (
                        <span className={cn(
                          "text-xs tabular-nums",
                          pct != null && pct > 90 ? "text-error" : pct != null && pct > 70 ? "text-warning" : "text-muted-foreground",
                        )}>
                          {fmt(contextUsage.used)}
                        </span>
                      )}
                    </button>
                  </TooltipTrigger>
                  <TooltipContent side="top" align="end" className="w-72 max-w-[calc(100vw-1rem)] rounded-xl border border-border p-4 shadow-lg">
                    <div className="mb-3 flex items-start justify-between gap-3">
                      <div>
                        <p className="text-xs font-semibold text-foreground">{t('chat:context.title', 'Context usage')}</p>
                        <p className="mt-1 text-lg font-semibold tabular-nums leading-none text-foreground">
                          {pending ? "…" : fmt(contextUsage.used)}
                          <span className="text-xs font-normal text-muted-foreground"> / {fmt(contextUsage.max)}</span>
                        </p>
                      </div>
                      <span className="rounded-full bg-muted px-2 py-0.5 text-xs font-medium tabular-nums text-foreground">
                        {pending ? "…" : `${pct}%`}
                      </span>
                    </div>
                    <div className="mb-3 h-1.5 overflow-hidden rounded-full bg-muted" role="progressbar" aria-valuenow={pending ? 0 : (pct ?? 0)} aria-valuemin={0} aria-valuemax={100}>
                      <div className="h-full rounded-full transition-[width] duration-500" style={{ width: `${pending ? 28 : (pct ?? 0)}%`, backgroundColor: color }} />
                    </div>
                    {availableRows.length > 0 ? <div className="space-y-2 pt-1">
                      {availableRows.map(r => (
                        <div key={r.label} className="flex items-center gap-2">
                          <span className="h-1.5 w-1.5 rounded-full shrink-0" style={{ backgroundColor: r.color }} />
                          <span className="min-w-0 flex-1 truncate text-xs text-muted-foreground">{r.label}</span>
                          <span className="shrink-0 text-xs font-medium tabular-nums text-foreground">{fmt(r.value) + (r.suffix ?? '')}</span>
                        </div>
                      ))}
                    </div> : <p className="text-xs text-muted-foreground">{t('chat:context.breakdownUnavailable')}</p>}
                    {contextUsage.estimated && (
                      <p className="mt-3 text-nano leading-relaxed text-muted-foreground">
                        {contextUsage.pending
                          ? t('chat:context.awaitingMeasurement', 'Waiting for request context measurement')
                          : t('chat:context.estimatedHint', 'Character-based estimate — updates after the next reply')}
                      </p>
                    )}
                    {!contextUsage.estimated && (
                      <p className="mt-3 text-nano leading-relaxed text-muted-foreground">
                        {t('chat:context.measuredHint', 'Last measured model request; excludes accumulated execution output')}
                      </p>
                    )}
                    {(onCompact || onClearContext) && (
                      <div className="mt-3 flex items-center gap-2 border-t border-border pt-3">
                        {onCompact && (
                          <Button
                            type="button"
                            variant="outline"
                            size="xs"
                            onClick={confirmCompact}
                            disabled={compacting || isStreaming}
                            className="h-8 flex-1 gap-1.5 rounded-lg"
                          >
                            {compacting
                              ? <Loader2 className="h-3.5 w-3.5 animate-spin" />
                              : <Archive className="h-3.5 w-3.5" />}
                            {compacting
                              ? t('chat:context.compacting', 'Compacting…')
                              : t('chat:context.compact', 'Compact')}
                          </Button>
                        )}
                        {onClearContext && (
                          <Button
                            type="button"
                            variant="outline"
                            size="xs"
                            onClick={confirmClear}
                            disabled={compacting || isStreaming}
                            className="h-8 flex-1 gap-1.5 rounded-lg text-muted-foreground hover:bg-destructive-light hover:text-destructive"
                          >
                            <Trash2 className="h-3.5 w-3.5" />
                            {t('chat:context.clear', 'Clear')}
                          </Button>
                        )}
                      </div>
                    )}
                  </TooltipContent>
                </Tooltip>
              </TooltipProvider>
              </div>
            )
          })()}

          <div className="flex-1" />

          {/* Send or Cancel button — size=icon-sm so default px/sm:h don't ovalize h-8 w-8 */}
          {isStreaming ? (
            <Button
              type="button"
              onClick={onCancel}
              variant="outline"
              size="icon-sm"
              className="h-8 w-8 sm:h-8 sm:w-8 shrink-0 rounded-full p-0 border-border text-muted-foreground hover:bg-muted-30 hover:text-foreground"
              title={t("chat:input.cancel")}
              aria-label={t("chat:input.cancel")}
            >
              <Loader2 className="h-3.5 w-3.5 animate-spin text-primary" />
            </Button>
          ) : (
            <Button
              type="button"
              onClick={onSend}
              disabled={!canSend}
              size="icon-sm"
              className={cn(
                "h-8 w-8 sm:h-8 sm:w-8 shrink-0 rounded-full p-0 transition-all",
                !canSend
                  ? "bg-muted text-muted-foreground"
                  : "bg-primary hover:bg-primary-hover text-primary-foreground"
              )}
            >
              <ArrowUp className="h-3.5 w-3.5" />
            </Button>
          )}
        </div>
      </div>
    </div>
  )
}
