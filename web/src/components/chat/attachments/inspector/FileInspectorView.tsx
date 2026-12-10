import { useEffect, useMemo, useRef, useState } from "react"
import ReactMarkdown, { type Components } from "react-markdown"
import rehypeHighlight from "rehype-highlight"
import { Check, Copy, FileCode2, FileText, WrapText } from "lucide-react"
import type { ChatAttachment, ChatFileEditSnippet, ChatFilePreview } from "@/types"
import { cn } from "@/lib/utils"
import { copyToClipboard } from "@/lib/clipboard"
import { textMini, textNano } from "@/design-system/tokens/typography"
import { Badge } from "@/components/ui/badge"
import { ErrorBoundary } from "@/components/shared/ErrorBoundary"
import { MarkdownMessage } from "../../MarkdownMessage"
import { CopyIdPill, InfoCell, SegmentedTabs } from "./shared"

const HIGHLIGHT_MAX_CHARS = 120_000

interface FileInspectorViewProps {
  file: ChatFilePreview
  attachment: ChatAttachment
  isZh: boolean
}

type FileTab = "preview" | "source" | "changes"

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B"
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}

function formatModifiedTime(mtimeMs: number, isZh: boolean): string {
  if (!Number.isFinite(mtimeMs) || mtimeMs <= 0) return "—"
  try {
    return new Intl.DateTimeFormat(isZh ? "zh-CN" : "en-US", {
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
      hour12: false,
    }).format(new Date(mtimeMs))
  } catch {
    return "—"
  }
}

function parseEditSnippets(raw: unknown): ChatFileEditSnippet[] {
  if (!Array.isArray(raw)) return []
  const out: ChatFileEditSnippet[] = []
  for (const item of raw) {
    if (!item || typeof item !== "object") continue
    const rec = item as Record<string, unknown>
    if (typeof rec.newString !== "string") continue
    out.push({
      oldString: typeof rec.oldString === "string" ? rec.oldString : "",
      newString: rec.newString,
    })
  }
  return out
}

function buildFencedCodeMarkdown(content: string, language: string): string {
  const runs = content.match(/`+/g)
  const maxRun = runs ? runs.reduce((max, r) => Math.max(max, r.length), 0) : 0
  const fence = "`".repeat(Math.max(3, maxRun + 1))
  const normalized = content.endsWith("\n") ? content.slice(0, -1) : content
  return `${fence}${language}\n${normalized}\n${fence}`
}

function formatFormatLabel(file: ChatFilePreview, isZh: boolean): string {
  if (file.isBinary) return isZh ? "二进制" : "Binary"
  if (file.language && file.language !== "plaintext") return file.language.toUpperCase()
  if (file.extension) return file.extension.toUpperCase()
  return isZh ? "文本" : "Text"
}

export function FileInspectorView({
  file,
  attachment,
  isZh,
}: FileInspectorViewProps) {
  const edits = useMemo(
    () => parseEditSnippets(attachment.snapshot?.edits),
    [attachment.snapshot]
  )

  const isMarkdown =
    !file.isBinary &&
    (file.language === "markdown" ||
      file.extension === "md" ||
      file.extension === "markdown")

  const tabItems = useMemo(() => {
    const items: Array<{ id: FileTab; label: string; count?: number }> = []
    if (isMarkdown) {
      items.push({ id: "preview", label: isZh ? "文档预览" : "Preview" })
      items.push({ id: "source", label: isZh ? "源码" : "Source" })
      if (edits.length > 0) {
        items.push({
          id: "changes",
          label: isZh ? "本次变更" : "Changes",
          count: edits.length,
        })
      }
    } else if (edits.length > 0) {
      items.push({ id: "source", label: isZh ? "文件内容" : "Content" })
      items.push({
        id: "changes",
        label: isZh ? "本次变更" : "Changes",
        count: edits.length,
      })
    }
    return items
  }, [isMarkdown, edits.length, isZh])

  const defaultTab: FileTab = isMarkdown ? "preview" : "source"
  const [tab, setTab] = useState<FileTab>(defaultTab)
  const [wrapped, setWrapped] = useState(true)
  const [copiedInline, setCopiedInline] = useState(false)
  const mountedRef = useRef(true)
  const copyTimerRef = useRef<number | null>(null)

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current)
        copyTimerRef.current = null
      }
    }
  }, [])

  const activeTab: FileTab = useMemo(() => {
    if (tabItems.length === 0) return "source"
    return tabItems.some((item) => item.id === tab) ? tab : defaultTab
  }, [tabItems, tab, defaultTab])

  const content = file.content ?? ""
  const isCreated = attachment.action === "created"
  const formatLabel = formatFormatLabel(file, isZh)
  const lineCountLabel = file.isBinary
    ? "—"
    : file.truncated
      ? `${file.lineCount ?? 0}+`
      : String(file.lineCount ?? 0)

  const canHighlight =
    !file.isBinary &&
    Boolean(file.language) &&
    file.language !== "plaintext" &&
    content.length > 0 &&
    content.length <= HIGHLIGHT_MAX_CHARS

  const fencedSource = useMemo(() => {
    if (!canHighlight || !file.language) return ""
    return buildFencedCodeMarkdown(content, file.language)
  }, [canHighlight, content, file.language])

  const codeComponents = useMemo<Components>(
    () => ({
      pre: ({ children }) => (
        <pre
          className={cn(
            "m-0 max-h-[60vh] overflow-auto p-3.5 font-mono text-xs leading-relaxed text-foreground",
            wrapped ? "whitespace-pre-wrap break-words" : "whitespace-pre"
          )}
        >
          {children}
        </pre>
      ),
      code: ({ className, children }) => (
        <code className={cn("font-mono text-xs text-foreground", className)}>
          {children}
        </code>
      ),
    }),
    [wrapped]
  )

  const handleCopyInline = async () => {
    if (file.isBinary || file.content == null) return
    try {
      await copyToClipboard(file.content)
      if (!mountedRef.current) return
      setCopiedInline(true)
      if (copyTimerRef.current !== null) window.clearTimeout(copyTimerRef.current)
      copyTimerRef.current = window.setTimeout(() => {
        copyTimerRef.current = null
        if (mountedRef.current) setCopiedInline(false)
      }, 1400)
    } catch {
      // Clipboard write unavailable or blocked.
    }
  }

  return (
    <div className="space-y-4">
      {/* Hero Summary Card */}
      <div className="space-y-3 rounded-xl border border-border bg-card p-3.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-1.5">
            <Badge variant="outline" className="gap-1.5 font-normal">
              <span
                className={cn(
                  "h-1.5 w-1.5 rounded-full",
                  isCreated ? "bg-success" : "bg-muted-foreground"
                )}
                aria-hidden="true"
              />
              {isCreated
                ? isZh
                  ? "已创建"
                  : "Created"
                : isZh
                  ? "已更新"
                  : "Updated"}
            </Badge>
            <Badge variant="secondary" className="font-normal">
              {formatLabel}
            </Badge>
          </div>
          <CopyIdPill id={file.path} isZh={isZh} />
        </div>

        <div className="grid grid-cols-3 gap-2.5 border-t border-border pt-2.5">
          <InfoCell label={isZh ? "大小" : "Size"} value={formatBytes(file.size)} />
          <InfoCell label={isZh ? "行数" : "Lines"} value={lineCountLabel} />
          <InfoCell
            label={isZh ? "修改时间" : "Modified"}
            value={formatModifiedTime(file.mtimeMs, isZh)}
          />
        </div>
      </div>

      {/* Segmented Tabs (omitted when non-Markdown and no edit snippets) */}
      {tabItems.length > 0 && (
        <SegmentedTabs
          items={tabItems}
          value={activeTab}
          onChange={setTab}
        />
      )}

      {/* Truncated notice */}
      {file.truncated && !file.isBinary && (
        <div className="rounded-xl border border-dashed border-border bg-muted-20 px-3.5 py-2.5 text-xs leading-relaxed text-muted-foreground">
          {isZh
            ? `文件较大，当前仅预览前 ${formatBytes(file.maxPreviewBytes)}；如需查看完整内容，请点击底部「下载文件」。`
            : `Previewing the first ${formatBytes(file.maxPreviewBytes)} of this file. Use Download below to inspect the full file.`}
        </div>
      )}

      {/* Body */}
      {activeTab === "changes" ? (
        <div className="space-y-3" data-testid="file-inspector-changes">
          {edits.map((edit, idx) => {
            const isAppend = edit.oldString.length === 0
            const oldLines = isAppend ? [] : edit.oldString.split("\n")
            const newLines = edit.newString.split("\n")
            return (
              <div
                key={`edit-${idx}`}
                className="overflow-hidden rounded-xl border border-border bg-card"
              >
                <div className="flex items-center justify-between gap-2 border-b border-border px-3.5 py-2">
                  <span className={cn(textMini, "font-medium text-foreground")}>
                    {isZh ? `变更 #${idx + 1}` : `Change #${idx + 1}`}
                  </span>
                  {isAppend && (
                    <span
                      className={cn(
                        textNano,
                        "rounded bg-muted-30 px-1.5 py-0.5 font-medium text-muted-foreground"
                      )}
                    >
                      {isZh ? "追加" : "Append"}
                    </span>
                  )}
                </div>
                <div className="divide-y divide-border font-mono text-xs leading-relaxed">
                  {!isAppend && (
                    <pre className="m-0 overflow-x-auto bg-error-light px-3.5 py-2.5 text-error whitespace-pre-wrap break-words">
                      {oldLines.map((line) => `- ${line}`).join("\n")}
                    </pre>
                  )}
                  <pre className="m-0 overflow-x-auto bg-success-light px-3.5 py-2.5 text-success whitespace-pre-wrap break-words">
                    {newLines.map((line) => `+ ${line}`).join("\n")}
                  </pre>
                </div>
              </div>
            )
          })}
        </div>
      ) : file.isBinary ? (
        <div className="flex flex-col items-center gap-2.5 rounded-xl border border-dashed border-border bg-muted-20 px-4 py-8 text-center">
          <div className="flex h-9 w-9 items-center justify-center rounded-lg border border-border bg-card text-muted-foreground">
            <FileText className="h-4 w-4" aria-hidden="true" />
          </div>
          <p className="max-w-xs text-xs leading-relaxed text-muted-foreground">
            {isZh
              ? "二进制文件，不支持文本预览，请点击下方「下载文件」查看。"
              : "Binary file — text preview is unavailable. Click Download below to save it."}
          </p>
        </div>
      ) : activeTab === "preview" && isMarkdown ? (
        <div className="rounded-xl border border-border bg-card">
          <div className="flex items-center justify-between border-b border-border px-3.5 py-2">
            <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
              <FileText className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              <span>
                {isZh
                  ? `${content.length} 字符`
                  : `${content.length} chars`}
              </span>
            </div>
            {content.length > 0 && (
              <button
                type="button"
                onClick={() => void handleCopyInline()}
                className="inline-flex h-6 min-h-0 min-w-0 items-center gap-1 rounded-md border border-border bg-muted-20 px-2 text-xs text-muted-foreground transition-colors hover:bg-muted-30 hover:text-foreground"
              >
                {copiedInline ? (
                  <Check className="h-3 w-3 text-success" aria-hidden="true" />
                ) : (
                  <Copy className="h-3 w-3 opacity-75" aria-hidden="true" />
                )}
                <span>
                  {copiedInline
                    ? isZh
                      ? "已复制"
                      : "Copied"
                    : isZh
                      ? "复制正文"
                      : "Copy"}
                </span>
              </button>
            )}
          </div>
          <div className="px-3.5 py-3">
            {content.trim().length > 0 ? (
              <MarkdownMessage content={content} variant="assistant" />
            ) : (
              <p className="py-4 text-center text-xs text-muted-foreground">
                {isZh ? "文件为空" : "File is empty"}
              </p>
            )}
          </div>
        </div>
      ) : (
        <div className="overflow-hidden rounded-xl border border-border bg-card">
          <div className="flex items-center justify-between gap-2 border-b border-border px-3.5 py-2">
            <div className="flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground">
              <FileCode2 className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              <span className="truncate font-mono">
                {file.language || file.extension || "text"}
              </span>
            </div>
            <div className="flex shrink-0 items-center gap-1">
              <button
                type="button"
                onClick={() => setWrapped((v) => !v)}
                aria-pressed={wrapped}
                title={isZh ? (wrapped ? "取消自动换行" : "自动换行") : wrapped ? "Disable wrap" : "Wrap lines"}
                className={cn(
                  "inline-flex h-6 min-h-0 min-w-0 items-center gap-1 rounded-md border px-2 text-xs transition-colors",
                  wrapped
                    ? "border-border bg-muted-30 text-foreground"
                    : "border-border bg-muted-20 text-muted-foreground hover:bg-muted-30 hover:text-foreground"
                )}
              >
                <WrapText className="h-3 w-3" aria-hidden="true" />
                <span>{isZh ? "换行" : "Wrap"}</span>
              </button>
              {content.length > 0 && (
                <button
                  type="button"
                  onClick={() => void handleCopyInline()}
                  className="inline-flex h-6 min-h-0 min-w-0 items-center gap-1 rounded-md border border-border bg-muted-20 px-2 text-xs text-muted-foreground transition-colors hover:bg-muted-30 hover:text-foreground"
                >
                  {copiedInline ? (
                    <Check className="h-3 w-3 text-success" aria-hidden="true" />
                  ) : (
                    <Copy className="h-3 w-3 opacity-75" aria-hidden="true" />
                  )}
                  <span>
                    {copiedInline
                      ? isZh
                        ? "已复制"
                        : "Copied"
                      : isZh
                        ? "复制"
                        : "Copy"}
                  </span>
                </button>
              )}
            </div>
          </div>

          {content.length === 0 ? (
            <p className="py-6 text-center text-xs text-muted-foreground">
              {isZh ? "文件为空" : "File is empty"}
            </p>
          ) : canHighlight ? (
            <ErrorBoundary resetKey={fencedSource}>
              <ReactMarkdown
                rehypePlugins={[[rehypeHighlight, { detect: false, ignoreMissing: true }]]}
                components={codeComponents}
              >
                {fencedSource}
              </ReactMarkdown>
            </ErrorBoundary>
          ) : (
            <pre
              className={cn(
                "m-0 max-h-[60vh] overflow-auto p-3.5 font-mono text-xs leading-relaxed text-foreground",
                wrapped ? "whitespace-pre-wrap break-words" : "whitespace-pre"
              )}
            >
              {content}
            </pre>
          )}
        </div>
      )}
    </div>
  )
}
