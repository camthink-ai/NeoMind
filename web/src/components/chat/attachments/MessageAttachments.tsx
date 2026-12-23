/**
 * MessageAttachments — tiered structured attachment renderer below assistant prose.
 *
 * Uses NeoMind's native Tailwind v3 CSS-variable tokens (no invalid `/20`, `/70`
 * opacity modifiers on CSS-variable colors — see tailwind.config.js):
 * - Surfaces: `bg-card`, `bg-muted-20`, `bg-muted-30`, `bg-muted-50`
 * - Borders: `border-border`, `hover:border-border-hover`
 * - Category accents: `text-accent-*` + `bg-accent-*-light`
 *
 * Three distinct visual weights:
 * 1. `media` (image): fallback thumbnails for /api/images/... not already inlined.
 * 2. `card` (created/updated/executed): compact result cards (`@md:grid-cols-2`).
 * 3. `chip` (queried/deleted): ultra-light inline pill row.
 */

import { useMemo, useState, type ReactNode } from "react"
import { useTranslation } from "react-i18next"
import {
  AtSign,
  BookOpen,
  Box,
  ChevronDown,
  Download,
  File,
  FileCode2,
  FileJson2,
  FileSpreadsheet,
  FileText,
  Files,
  Layers,
  LayoutGrid,
  Sparkles,
  Workflow,
  Zap,
} from "lucide-react"
import type { ChatAttachment, ChatAttachmentKind, ChatReference } from "@/types"
import { cn } from "@/lib/utils"
import { textNano } from "@/design-system/tokens/typography"
import { resolveImageSrc } from "@/lib/imageUtils"
import { downloadImage } from "@/lib/downloadImage"
import { ErrorBoundary } from "@/components/shared/ErrorBoundary"
import { ZoomableImage } from "@/components/shared/ZoomableImage"
import { EntityDetailDialog } from "./EntityDetailDialog"

const DEFAULT_VISIBLE_MEDIA = 4
const DEFAULT_VISIBLE_LIST_ROWS = 5
const DEFAULT_VISIBLE_CHIPS = 6

interface MessageAttachmentsProps {
  attachments: ChatAttachment[]
  /** Assistant markdown prose — used as client-side safety dedup for images. */
  content?: string
  onAttachReference?: (ref: ChatReference) => void
  /**
   * Optional host-level inspector handler (e.g. desktop /chat in-flow split
   * side pane). When omitted, clicks fall back to EntityDetailDialog (overlay
   * Sheet on desktop PanelChatView, full-screen UnifiedFormDialog on mobile).
   */
  onInspectAttachment?: (attachment: ChatAttachment) => void
  /** Currently inspected attachment ID (highlights the active card/chip). */
  activeAttachmentId?: string | null
}

const KIND_ACCENT: Record<ChatAttachmentKind, {
  text: string
  iconBg: string
  dot: string
  Icon: typeof Box
}> = {
  device: {
    text: "text-foreground",
    iconBg: "bg-muted-30 border border-border",
    dot: "bg-muted-foreground",
    Icon: Box,
  },
  rule: {
    text: "text-foreground",
    iconBg: "bg-muted-30 border border-border",
    dot: "bg-muted-foreground",
    Icon: Zap,
  },
  transform: {
    text: "text-foreground",
    iconBg: "bg-muted-30 border border-border",
    dot: "bg-muted-foreground",
    Icon: Workflow,
  },
  agent: {
    text: "text-foreground",
    iconBg: "bg-muted-30 border border-border",
    dot: "bg-muted-foreground",
    Icon: Sparkles,
  },
  dashboard: {
    text: "text-foreground",
    iconBg: "bg-muted-30 border border-border",
    dot: "bg-muted-foreground",
    Icon: LayoutGrid,
  },
  skill: {
    text: "text-foreground",
    iconBg: "bg-muted-30 border border-border",
    dot: "bg-muted-foreground",
    Icon: BookOpen,
  },
  file: {
    text: "text-foreground",
    iconBg: "bg-muted-30 border border-border",
    dot: "bg-muted-foreground",
    Icon: FileText,
  },
  image: {
    text: "text-muted-foreground",
    iconBg: "bg-muted-30 border border-border",
    dot: "bg-muted-foreground",
    Icon: Box,
  },
}

const STATUS_DOT: Record<string, string> = {
  ok: "bg-success",
  info: "bg-info",
  running: "bg-info motion-safe:animate-pulse",
  warn: "bg-warning",
  error: "bg-error",
  muted: "bg-muted-foreground",
}

function isImageAlreadyInMarkdown(url: string, content?: string): boolean {
  if (!content || !url) return false
  const imgRegex = /!\[[^\]]*\]\(\s*<?([^)\s>]+)>?/g
  let match: RegExpExecArray | null
  while ((match = imgRegex.exec(content)) !== null) {
    const rawTarget = match[1]
    const cleanTarget = rawTarget.split(/[?#]/)[0]
    if (cleanTarget === url || rawTarget === url || cleanTarget.endsWith(url)) {
      return true
    }
  }
  return false
}

function actionBadgeLabel(action: ChatAttachment["action"], isZh: boolean): string | null {
  switch (action) {
    case "created":
      return isZh ? "已创建" : "Created"
    case "updated":
      return isZh ? "已更新" : "Updated"
    case "executed":
      return isZh ? "已执行" : "Executed"
    case "deleted":
      return isZh ? "已删除" : "Deleted"
    default:
      return null
  }
}

function statusDisplayLabel(label: string, isZh: boolean): string {
  if (!isZh) return label
  switch (label.toLowerCase()) {
    case "online":
      return "在线"
    case "offline":
      return "离线"
    case "enabled":
      return "已启用"
    case "disabled":
      return "已停用"
    case "executing":
    case "running":
      return "运行中"
    case "idle":
    case "active":
    case "ready":
      return "就绪"
    case "paused":
      return "已暂停"
    case "deleted":
      return "已删除"
    case "custom":
    case "user":
      return "自定义"
    case "builtin":
      return "内置"
    case "extension":
      return "扩展"
    default:
      return label
  }
}

function isMentionableKind(kind: ChatAttachmentKind): kind is ChatReference["type"] {
  return kind !== "image" && kind !== "skill" && kind !== "file"
}

function meaningfulImageCaption(title?: string): string | null {
  if (!title) return null
  const trimmed = title.trim()
  if (!trimmed) return null
  // Hide generic boilerplate or raw UUID filenames — let the image speak for itself.
  if (/^edited image$/i.test(trimmed)) return null
  if (/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\.[a-z0-9]+$/i.test(trimmed)) {
    return null
  }
  return trimmed
}

function downloadFilenameFromUrl(url: string): string {
  const clean = url.split(/[?#]/)[0]
  return clean.split("/").pop() || "image.png"
}

function formatSubtitle(subtitle: string, isZh: boolean): string {
  if (!isZh) return subtitle
  const m = /^(\d+)\s+components?$/i.exec(subtitle.trim())
  if (m) return `${m[1]} 个组件`
  return subtitle
}

function formatAttachmentBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return ""
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}

function extractFileRowMeta(item: ChatAttachment): { dir: string | null; sizeLabel: string | null } {
  const rawPath = typeof item.snapshot?.path === "string" ? item.snapshot.path.trim() : ""
  let dir: string | null = null
  if (rawPath) {
    const slashIdx = rawPath.lastIndexOf("/")
    if (slashIdx > 0) {
      dir = rawPath.slice(0, slashIdx)
    }
  }
  const rawSize = item.snapshot?.size
  let sizeLabel = typeof rawSize === "number" ? formatAttachmentBytes(rawSize) : null

  if ((!dir || !sizeLabel) && item.subtitle) {
    const parts = item.subtitle.split(" · ").map((s) => s.trim()).filter(Boolean)
    if (parts.length >= 2) {
      if (!dir) dir = parts.slice(0, -1).join(" · ")
      if (!sizeLabel) sizeLabel = parts[parts.length - 1]
    } else if (parts.length === 1 && !sizeLabel) {
      sizeLabel = parts[0]
    }
  }

  return { dir, sizeLabel }
}

function getFileRowIcon(item: ChatAttachment): typeof FileText {
  const rawExt =
    typeof item.snapshot?.extension === "string" && item.snapshot.extension.trim()
      ? item.snapshot.extension.trim().toLowerCase()
      : item.title.includes(".")
        ? item.title.split(".").pop()?.trim().toLowerCase() ?? ""
        : ""
  const lang =
    typeof item.snapshot?.language === "string"
      ? item.snapshot.language.trim().toLowerCase()
      : ""

  const key = rawExt || lang
  switch (key) {
    case "json":
    case "jsonc":
      return FileJson2
    case "csv":
      return FileSpreadsheet
    case "md":
    case "markdown":
    case "txt":
    case "log":
    case "plaintext":
      return FileText
    case "js":
    case "jsx":
    case "mjs":
    case "cjs":
    case "javascript":
    case "ts":
    case "tsx":
    case "typescript":
    case "py":
    case "python":
    case "rs":
    case "rust":
    case "css":
    case "scss":
    case "html":
    case "htm":
    case "sh":
    case "bash":
    case "zsh":
    case "toml":
    case "yaml":
    case "yml":
    case "xml":
    case "svg":
    case "sql":
    case "ini":
    case "conf":
    case "cfg":
      return FileCode2
    default:
      return File
  }
}

function buildActionSummary(items: ChatAttachment[], isZh: boolean): string {
  let created = 0
  let updated = 0
  let executed = 0
  for (const item of items) {
    if (item.action === "created") created += 1
    else if (item.action === "executed") executed += 1
    else updated += 1
  }
  return [
    created > 0 ? (isZh ? `${created} 新建` : `${created} created`) : null,
    updated > 0 ? (isZh ? `${updated} 修改` : `${updated} updated`) : null,
    executed > 0 ? (isZh ? `${executed} 执行` : `${executed} executed`) : null,
  ]
    .filter(Boolean)
    .join(" · ")
}

interface AttachmentListCardProps {
  testId: string
  toggleTestId: string
  Icon: typeof Files
  title: string
  count: number
  summaryText: string
  open: boolean
  onToggleOpen: () => void
  totalRows: number
  rowsExpanded: boolean
  onToggleRowsExpanded: () => void
  expandLabel: string
  collapseLabel: string
  children: ReactNode
}

function AttachmentListCard({
  testId,
  toggleTestId,
  Icon,
  title,
  count,
  summaryText,
  open,
  onToggleOpen,
  totalRows,
  rowsExpanded,
  onToggleRowsExpanded,
  expandLabel,
  collapseLabel,
  children,
}: AttachmentListCardProps) {
  return (
    <div
      data-testid={testId}
      className="overflow-hidden rounded-xl border border-border bg-card shadow-sm"
    >
      <button
        type="button"
        data-testid={toggleTestId}
        aria-expanded={open}
        onClick={onToggleOpen}
        className={cn(
          "flex w-full min-h-0 min-w-0 items-center justify-between gap-2 bg-muted-20 px-3.5 py-2 text-left transition-colors hover:bg-muted-30 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring",
          open && "border-b border-border"
        )}
      >
        <div className="flex min-w-0 items-center gap-2.5">
          <Icon
            className="h-4 w-4 shrink-0 text-muted-foreground"
            strokeWidth={1.75}
            aria-hidden="true"
          />
          <span className="truncate text-xs font-medium text-foreground">{title}</span>
          <span className="shrink-0 rounded bg-muted-30 px-1.5 py-0.5 text-[11px] font-medium leading-none tabular-nums text-muted-foreground">
            {count}
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          {summaryText && (
            <span className="text-xs tabular-nums text-muted-foreground">
              {summaryText}
            </span>
          )}
          <ChevronDown
            className={cn(
              "h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform duration-normal",
              open && "rotate-180"
            )}
            aria-hidden="true"
          />
        </div>
      </button>
      {open && (
        <>
          <div className="divide-y divide-border">{children}</div>
          {totalRows > DEFAULT_VISIBLE_LIST_ROWS && (
            <button
              type="button"
              onClick={onToggleRowsExpanded}
              className="flex w-full min-h-0 min-w-0 items-center justify-center gap-1 border-t border-border bg-muted-20 py-2 text-xs text-muted-foreground transition-colors hover:bg-muted-30 hover:text-foreground"
            >
              <ChevronDown
                className={cn(
                  "h-3.5 w-3.5 transition-transform duration-normal",
                  rowsExpanded && "rotate-180"
                )}
                aria-hidden="true"
              />
              {rowsExpanded ? collapseLabel : expandLabel}
            </button>
          )}
        </>
      )}
    </div>
  )
}

function MessageAttachmentsInner({
  attachments,
  content,
  onAttachReference,
  onInspectAttachment,
  activeAttachmentId,
}: MessageAttachmentsProps) {
  const { i18n } = useTranslation("chat")
  const isZh = i18n.language?.toLowerCase().startsWith("zh")

  const [mediaExpanded, setMediaExpanded] = useState(false)
  const [entityListOpen, setEntityListOpen] = useState(true)
  const [entitiesExpanded, setEntitiesExpanded] = useState(false)
  const [fileListOpen, setFileListOpen] = useState(true)
  const [filesExpanded, setFilesExpanded] = useState(false)
  const [chipsExpanded, setChipsExpanded] = useState(false)
  const [activeEntity, setActiveEntity] = useState<ChatAttachment | null>(null)

  const handleOpenEntity = (item: ChatAttachment) => {
    if (onInspectAttachment) {
      onInspectAttachment(item)
    } else {
      setActiveEntity(item)
    }
  }

  const { media, singleCards, groupedEntityCards, groupedFileCards, chips } = useMemo(() => {
    const m: Array<{ item: ChatAttachment; src: string }> = []
    const rawCards: ChatAttachment[] = []
    const ch: ChatAttachment[] = []
    for (const item of attachments) {
      if (!item || typeof item !== "object") continue
      if (item.kind === "image" || item.display === "media") {
        if (item.imageUrl && !isImageAlreadyInMarkdown(item.imageUrl, content)) {
          const src = resolveImageSrc(item.imageUrl)
          if (src) m.push({ item, src })
        }
      } else if (item.display === "card") {
        rawCards.push(item)
      } else {
        ch.push(item)
      }
    }
    const entityCards = rawCards.filter((item) => item.kind !== "file")
    const fileCards = rawCards.filter((item) => item.kind === "file")
    const groupEntities = entityCards.length >= 2
    const groupFiles = fileCards.length >= 2
    return {
      media: m,
      singleCards: rawCards.filter((item) => (item.kind === "file" ? !groupFiles : !groupEntities)),
      groupedEntityCards: groupEntities ? entityCards : [],
      groupedFileCards: groupFiles ? fileCards : [],
      chips: ch,
    }
  }, [attachments, content])

  if (
    media.length === 0 &&
    singleCards.length === 0 &&
    groupedEntityCards.length === 0 &&
    groupedFileCards.length === 0 &&
    chips.length === 0
  ) {
    return null
  }

  const visibleMedia = mediaExpanded ? media : media.slice(0, DEFAULT_VISIBLE_MEDIA)
  const hiddenMediaCount = media.length - visibleMedia.length

  const visibleEntityRows = entitiesExpanded
    ? groupedEntityCards
    : groupedEntityCards.slice(0, DEFAULT_VISIBLE_LIST_ROWS)
  const hiddenEntityRowsCount = groupedEntityCards.length - visibleEntityRows.length
  const entitySummaryText = buildActionSummary(groupedEntityCards, isZh)

  const visibleFileRows = filesExpanded
    ? groupedFileCards
    : groupedFileCards.slice(0, DEFAULT_VISIBLE_LIST_ROWS)
  const hiddenFileRowsCount = groupedFileCards.length - visibleFileRows.length
  const fileSummaryText = buildActionSummary(groupedFileCards, isZh)

  const visibleChips = chipsExpanded ? chips : chips.slice(0, DEFAULT_VISIBLE_CHIPS)
  const hiddenChipsCount = chips.length - visibleChips.length

  const emitMention = (e: React.MouseEvent, item: ChatAttachment) => {
    e.stopPropagation()
    if (!onAttachReference || !item.entityId || !isMentionableKind(item.kind)) return
    onAttachReference({
      type: item.kind,
      id: item.entityId,
      label: item.title,
    })
  }

  return (
    <div
      className="mt-3 space-y-2.5"
      data-testid="message-attachments"
    >
      {/* 1. Fallback Image Media — frameless single image or full-width count-aware grid */}
      {media.length > 0 && (
        <div className="space-y-2" data-testid="attachments-media">
          {visibleMedia.length === 1 ? (
            (() => {
              const { item: img, src } = visibleMedia[0]
              const caption = meaningfulImageCaption(img.title)
              return (
                <div className="group/media relative inline-block max-w-full align-top">
                  <ZoomableImage
                    src={src}
                    alt={caption ?? (isZh ? "生成的图片" : "Image")}
                    fitBox={{ maxWidth: 520, maxHeight: 300 }}
                    className="my-0 block"
                  />
                  <button
                    type="button"
                    onClick={(e) => {
                      e.stopPropagation()
                      void downloadImage(src, downloadFilenameFromUrl(img.imageUrl || src))
                    }}
                    aria-label={isZh ? "下载图片" : "Download image"}
                    title={isZh ? "下载图片" : "Download image"}
                    className="absolute right-2 top-2 z-10 inline-flex h-7 w-7 items-center justify-center rounded-lg bg-black/55 text-white opacity-0 backdrop-blur-sm transition-opacity duration-fast hover:bg-black/75 focus-visible:opacity-100 group-hover/media:opacity-100"
                  >
                    <Download className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                  {caption && (
                    <span className="pointer-events-none absolute bottom-2 left-2 z-10 max-w-[80%] truncate rounded-md bg-black/55 px-2 py-0.5 text-[11px] text-white opacity-0 backdrop-blur-sm transition-opacity duration-fast group-hover/media:opacity-100">
                      {caption}
                    </span>
                  )}
                </div>
              )
            })()
          ) : (
            <div
              data-testid="attachments-media-grid"
              className={cn(
                "grid w-full gap-2",
                visibleMedia.length === 2 && "grid-cols-2",
                visibleMedia.length === 3 && "grid-cols-2 @[500px]:grid-cols-3",
                visibleMedia.length >= 4 && "grid-cols-2 @[560px]:grid-cols-4"
              )}
            >
              {visibleMedia.map(({ item: img, src }, index) => {
                const caption = meaningfulImageCaption(img.title)
                const tileAspect =
                  visibleMedia.length === 2
                    ? "aspect-[16/10]"
                    : visibleMedia.length === 3
                      ? index === 0
                        ? "col-span-2 aspect-[16/9] @[500px]:col-span-1 @[500px]:aspect-[4/3]"
                        : "aspect-[4/3]"
                      : "aspect-[4/3]"
                return (
                  <div
                    key={img.id}
                    className={cn(
                      "group/media relative overflow-hidden rounded-xl border border-border",
                      tileAspect
                    )}
                  >
                    <ZoomableImage
                      src={src}
                      alt={caption ?? (isZh ? "图片" : "Image")}
                      className="my-0 block h-full w-full rounded-none border-0"
                      imgClassName="block h-full w-full max-h-none object-cover"
                    />
                    <button
                      type="button"
                      onClick={(e) => {
                        e.stopPropagation()
                        void downloadImage(src, downloadFilenameFromUrl(img.imageUrl || src))
                      }}
                      aria-label={isZh ? "下载图片" : "Download image"}
                      title={isZh ? "下载图片" : "Download image"}
                      className="absolute right-2 top-2 z-10 inline-flex h-7 w-7 items-center justify-center rounded-lg bg-black/55 text-white opacity-0 backdrop-blur-sm transition-opacity duration-fast hover:bg-black/75 focus-visible:opacity-100 group-hover/media:opacity-100"
                    >
                      <Download className="h-3.5 w-3.5" aria-hidden="true" />
                    </button>
                    {caption && (
                      <span className="pointer-events-none absolute bottom-2 left-2 z-10 max-w-[80%] truncate rounded-md bg-black/55 px-2 py-0.5 text-[11px] text-white opacity-0 backdrop-blur-sm transition-opacity duration-fast group-hover/media:opacity-100">
                        {caption}
                      </span>
                    )}
                  </div>
                )
              })}
            </div>
          )}
          {media.length > DEFAULT_VISIBLE_MEDIA && (
            <button
              type="button"
              onClick={() => setMediaExpanded((v) => !v)}
              className="inline-flex h-6 min-h-0 min-w-0 items-center gap-1 text-xs text-muted-foreground transition-colors hover:text-foreground"
            >
              <ChevronDown
                className={cn(
                  "h-3.5 w-3.5 transition-transform duration-normal",
                  mediaExpanded && "rotate-180"
                )}
                aria-hidden="true"
              />
              {mediaExpanded
                ? isZh
                  ? "收起图片"
                  : "Show fewer images"
                : isZh
                  ? `展开其余 ${hiddenMediaCount} 张图片`
                  : `Show ${hiddenMediaCount} more images`}
            </button>
          )}
        </div>
      )}

      {/* 2. Single Result Cards (1 entity and/or 1 file) */}
      {singleCards.length > 0 && (
        <div className="space-y-1.5" data-testid="attachments-cards">
          <div
            className={cn(
              "grid gap-2",
              singleCards.length === 1 && (groupedEntityCards.length > 0 || groupedFileCards.length > 0)
                ? "grid-cols-1"
                : "grid-cols-1 @md:grid-cols-2"
            )}
          >
            {singleCards.map((card) => {
              const style = KIND_ACCENT[card.kind] ?? KIND_ACCENT.device
              const Icon = card.kind === "file" ? getFileRowIcon(card) : style.Icon
              const actionText = actionBadgeLabel(card.action, isZh)
              const statusDot = card.status ? (STATUS_DOT[card.status.tone] ?? STATUS_DOT.muted) : null

              const isInspected = activeAttachmentId === card.id

              return (
                <div
                  key={card.id}
                  className={cn(
                    "group/card flex min-w-0 items-center rounded-xl border bg-card shadow-sm transition-all",
                    isInspected
                      ? "border-primary bg-muted-20"
                      : "border-border hover:border-border-hover hover:bg-muted-20"
                  )}
                >
                  <button
                    type="button"
                    data-testid={`attachment-card-${card.kind}`}
                    onClick={() => handleOpenEntity(card)}
                    className="flex min-h-0 min-w-0 flex-1 items-center gap-2.5 rounded-xl px-3 py-2 text-left focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                  >
                    <div
                      className={cn(
                        "flex h-8 w-8 shrink-0 items-center justify-center rounded-lg",
                        style.iconBg
                      )}
                    >
                      <Icon className={cn("h-4 w-4", style.text)} aria-hidden="true" />
                    </div>
                    <div className="min-w-0 flex-1">
                      <div className="flex min-w-0 items-center gap-1.5">
                        <span className="truncate text-body font-medium text-foreground">
                          {card.title}
                        </span>
                        {actionText && (
                          <span
                            className={cn(
                              textNano,
                              "shrink-0 rounded bg-muted-30 px-1.5 py-0.5 font-medium text-muted-foreground"
                            )}
                          >
                            {actionText}
                          </span>
                        )}
                      </div>
                      <div className="mt-0.5 flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground">
                        {card.status && (
                          <span className="inline-flex shrink-0 items-center gap-1.5">
                            <span
                              className={cn("h-1.5 w-1.5 shrink-0 rounded-full", statusDot)}
                              aria-hidden="true"
                            />
                            <span>{statusDisplayLabel(card.status.label, isZh)}</span>
                          </span>
                        )}
                        {card.status && card.subtitle && (
                          <span aria-hidden="true" className="opacity-50">·</span>
                        )}
                        {card.subtitle && (
                          <span className="truncate">{formatSubtitle(card.subtitle, isZh)}</span>
                        )}
                      </div>
                    </div>
                  </button>
                  {onAttachReference && card.entityId && isMentionableKind(card.kind) && (
                    <button
                      type="button"
                      onClick={(e) => emitMention(e, card)}
                      aria-label={isZh ? `引用 ${card.title}` : `Mention ${card.title}`}
                      title={isZh ? "引用到输入框" : "Mention in chat"}
                      className="mr-2 inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted-50 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                    >
                      <AtSign className="h-3.5 w-3.5" aria-hidden="true" />
                    </button>
                  )}
                </div>
              )
            })}
          </div>
        </div>
      )}

      {/* 2a. Grouped Entity List Card (when 2+ platform resources were created/updated/executed) */}
      {groupedEntityCards.length > 0 && (
        <AttachmentListCard
          testId="attachment-entity-list-card"
          toggleTestId="attachment-entity-list-toggle"
          Icon={Layers}
          title={isZh ? "变更资源" : "Changed resources"}
          count={groupedEntityCards.length}
          summaryText={entitySummaryText}
          open={entityListOpen}
          onToggleOpen={() => setEntityListOpen((v) => !v)}
          totalRows={groupedEntityCards.length}
          rowsExpanded={entitiesExpanded}
          onToggleRowsExpanded={() => setEntitiesExpanded((v) => !v)}
          expandLabel={isZh ? `展开其余 ${hiddenEntityRowsCount} 项` : `Show ${hiddenEntityRowsCount} more`}
          collapseLabel={isZh ? "收起" : "Show less"}
        >
          {visibleEntityRows.map((card) => {
            const style = KIND_ACCENT[card.kind] ?? KIND_ACCENT.device
            const Icon = style.Icon
            const actionText = actionBadgeLabel(card.action, isZh)
            const statusDot = card.status ? (STATUS_DOT[card.status.tone] ?? STATUS_DOT.muted) : null
            const isInspected = activeAttachmentId === card.id
            const canMention = Boolean(onAttachReference && card.entityId && isMentionableKind(card.kind))

            return (
              <div
                key={card.id}
                className={cn(
                  "relative flex w-full min-w-0 items-center transition-colors",
                  isInspected ? "bg-muted-30" : "hover:bg-muted-20"
                )}
              >
                {isInspected && (
                  <span
                    className="absolute inset-y-1.5 left-0 w-0.5 rounded-r bg-primary"
                    aria-hidden="true"
                  />
                )}
                <button
                  type="button"
                  data-testid={`attachment-card-${card.kind}`}
                  onClick={() => handleOpenEntity(card)}
                  className={cn(
                    "flex min-h-0 min-w-0 flex-1 items-center gap-2.5 py-2.5 pl-3.5 text-left focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring",
                    canMention ? "pr-1.5" : "pr-3.5"
                  )}
                >
                  <Icon
                    className={cn(
                      "h-4 w-4 shrink-0",
                      isInspected ? "text-foreground" : "text-muted-foreground"
                    )}
                    strokeWidth={1.75}
                    aria-hidden="true"
                  />
                  <div className="flex min-w-0 flex-1 items-baseline gap-2">
                    <span
                      className="max-w-[60%] shrink-0 truncate text-body font-medium text-foreground"
                      title={card.title}
                    >
                      {card.title}
                    </span>
                    {(card.status || card.subtitle) && (
                      <span className="inline-flex min-w-0 flex-1 items-center gap-1.5 truncate text-xs text-muted-foreground">
                        {card.status && (
                          <span className="inline-flex shrink-0 items-center gap-1.5">
                            <span
                              className={cn("h-1.5 w-1.5 shrink-0 rounded-full", statusDot)}
                              aria-hidden="true"
                            />
                            <span>{statusDisplayLabel(card.status.label, isZh)}</span>
                          </span>
                        )}
                        {card.status && card.subtitle && (
                          <span aria-hidden="true" className="opacity-50">·</span>
                        )}
                        {card.subtitle && (
                          <span className="truncate">{formatSubtitle(card.subtitle, isZh)}</span>
                        )}
                      </span>
                    )}
                  </div>
                  {actionText && (
                    <span
                      className={cn(
                        textNano,
                        "inline-flex shrink-0 items-center gap-1 rounded bg-muted-30 px-1.5 py-0.5 font-medium text-muted-foreground"
                      )}
                    >
                      <span
                        className={cn(
                          "h-1.5 w-1.5 rounded-full",
                          card.action === "created" ? "bg-success" : "bg-muted-foreground"
                        )}
                        aria-hidden="true"
                      />
                      {actionText}
                    </span>
                  )}
                </button>
                {canMention && (
                  <button
                    type="button"
                    onClick={(e) => emitMention(e, card)}
                    aria-label={isZh ? `引用 ${card.title}` : `Mention ${card.title}`}
                    title={isZh ? "引用到输入框" : "Mention in chat"}
                    className="mr-2.5 inline-flex h-6 w-6 min-h-0 min-w-0 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted-50 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                  >
                    <AtSign className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                )}
              </div>
            )
          })}
        </AttachmentListCard>
      )}

      {/* 2b. Grouped File List Card (when 2+ files were created/updated) */}
      {groupedFileCards.length > 0 && (
        <AttachmentListCard
          testId="attachment-file-list-card"
          toggleTestId="attachment-file-list-toggle"
          Icon={Files}
          title={isZh ? "变更文件" : "Changed files"}
          count={groupedFileCards.length}
          summaryText={fileSummaryText}
          open={fileListOpen}
          onToggleOpen={() => setFileListOpen((v) => !v)}
          totalRows={groupedFileCards.length}
          rowsExpanded={filesExpanded}
          onToggleRowsExpanded={() => setFilesExpanded((v) => !v)}
          expandLabel={isZh ? `展开其余 ${hiddenFileRowsCount} 个文件` : `Show ${hiddenFileRowsCount} more files`}
          collapseLabel={isZh ? "收起" : "Show less"}
        >
          {visibleFileRows.map((file) => {
            const isInspected = activeAttachmentId === file.id
            const actionText = actionBadgeLabel(file.action, isZh)
            const { dir, sizeLabel } = extractFileRowMeta(file)
            const RowIcon = getFileRowIcon(file)

            return (
              <button
                key={file.id}
                type="button"
                data-testid="attachment-card-file"
                onClick={() => handleOpenEntity(file)}
                className={cn(
                  "relative flex w-full min-h-0 min-w-0 items-center gap-2.5 px-3.5 py-2.5 text-left transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring",
                  isInspected ? "bg-muted-30" : "hover:bg-muted-20"
                )}
              >
                {isInspected && (
                  <span
                    className="absolute inset-y-1.5 left-0 w-0.5 rounded-r bg-primary"
                    aria-hidden="true"
                  />
                )}
                <RowIcon
                  className={cn(
                    "h-4 w-4 shrink-0",
                    isInspected ? "text-foreground" : "text-muted-foreground"
                  )}
                  strokeWidth={1.75}
                  aria-hidden="true"
                />
                <div className="flex min-w-0 flex-1 items-baseline gap-2">
                  <span
                    className="max-w-[60%] shrink-0 truncate text-body font-medium text-foreground"
                    title={file.title}
                  >
                    {file.title}
                  </span>
                  {dir && (
                    <span
                      className="min-w-0 flex-1 truncate font-mono text-xs text-muted-foreground"
                      title={dir}
                    >
                      {dir}
                    </span>
                  )}
                </div>
                <div className="flex shrink-0 items-center gap-2">
                  {actionText && (
                    <span
                      className={cn(
                        textNano,
                        "inline-flex shrink-0 items-center gap-1 rounded bg-muted-30 px-1.5 py-0.5 font-medium text-muted-foreground"
                      )}
                    >
                      <span
                        className={cn(
                          "h-1.5 w-1.5 rounded-full",
                          file.action === "created" ? "bg-success" : "bg-muted-foreground"
                        )}
                        aria-hidden="true"
                      />
                      {actionText}
                    </span>
                  )}
                  {sizeLabel && (
                    <span className="min-w-[3.5rem] text-right font-mono text-xs tabular-nums text-muted-foreground">
                      {sizeLabel}
                    </span>
                  )}
                </div>
              </button>
            )
          })}
        </AttachmentListCard>
      )}

      {/* 3. Lightweight Entity Chips (read-only queries) */}
      {chips.length > 0 && (
        <div
          className="flex flex-wrap items-center gap-1.5"
          data-testid="attachments-chips"
        >
          {visibleChips.map((chip) => {
            const style = KIND_ACCENT[chip.kind] ?? KIND_ACCENT.device
            const isInspected = activeAttachmentId === chip.id
            const canMention = Boolean(
              onAttachReference &&
                chip.entityId &&
                chip.action !== "deleted" &&
                isMentionableKind(chip.kind)
            )
            return (
              <div
                key={chip.id}
                className={cn(
                  "group/chip inline-flex h-7 max-w-full items-center rounded-full border text-xs transition-colors",
                  isInspected
                    ? "border-primary bg-muted-30"
                    : "border-border bg-card hover:border-border-hover hover:bg-muted-30"
                )}
              >
                <button
                  type="button"
                  data-testid={`attachment-chip-${chip.kind}`}
                  onClick={() => handleOpenEntity(chip)}
                  className={cn(
                    "inline-flex h-full min-h-0 min-w-0 items-center gap-1.5 rounded-full text-left leading-none text-foreground transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring",
                    canMention ? "pl-2.5 pr-1.5" : "px-2.5"
                  )}
                >
                  <span
                    className={cn("h-1.5 w-1.5 shrink-0 rounded-full", style.dot)}
                    aria-hidden="true"
                  />
                  <span className="max-w-[14rem] truncate">{chip.title}</span>
                </button>
                {canMention && (
                  <button
                    type="button"
                    onClick={(e) => emitMention(e, chip)}
                    aria-label={isZh ? `引用 ${chip.title}` : `Mention ${chip.title}`}
                    title={isZh ? "引用到输入框" : "Mention in chat"}
                    className="mr-1 inline-flex h-5 w-5 min-h-0 min-w-0 shrink-0 items-center justify-center rounded-full text-muted-foreground transition-colors hover:bg-muted-50 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                  >
                    <AtSign className="h-3 w-3" aria-hidden="true" />
                  </button>
                )}
              </div>
            )
          })}
          {hiddenChipsCount > 0 && (
            <button
              type="button"
              onClick={() => setChipsExpanded(true)}
              className="inline-flex h-7 min-h-0 min-w-0 items-center rounded-full border border-dashed border-border bg-card px-2.5 text-xs leading-none text-muted-foreground transition-colors hover:border-border-hover hover:bg-muted-30 hover:text-foreground"
            >
              +{hiddenChipsCount}
            </button>
          )}
        </div>
      )}

      {!onInspectAttachment && (
        <EntityDetailDialog
          attachment={activeEntity}
          open={!!activeEntity}
          onOpenChange={(next) => {
            if (!next) setActiveEntity(null)
          }}
          onAttachReference={onAttachReference}
        />
      )}
    </div>
  )
}

export function MessageAttachments(props: MessageAttachmentsProps) {
  if (!props.attachments || props.attachments.length === 0) return null
  return (
    <ErrorBoundary resetKey={props.attachments.map((a) => a?.id ?? "").join(",")}>
      <MessageAttachmentsInner {...props} />
    </ErrorBoundary>
  )
}
