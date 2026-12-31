/**
 * Shared Markdown rendering configuration and CJK compatibility helpers.
 *
 * IMPORTANT (bundle budget): This module imports `remark-gfm`, so it must only
 * be imported by Markdown renderer components (never by eagerly-loaded entry
 * modules such as UpdateDialog) to keep the markdown vendor chunk lazy-loaded.
 */

import remarkGfm from 'remark-gfm'
import type { Options as ReactMarkdownOptions } from 'react-markdown'

/**
 * Unicode noncharacter (U+FDD0, reserved permanently for process-internal use)
 * injected temporarily inside `**...**` / `***...***` boundaries that fail
 * CommonMark §6.2 flanking rules around CJK text + punctuation, and stripped
 * from the mdast tree immediately after parsing.
 */
const BOLD_FLANK_SENTINEL = '\uFDD0'
const BOLD_FLANK_SENTINEL_GLOBAL_RE = /\uFDD0/g

/**
 * Characters that terminate a bare GFM autolink (`http://...`, `https://...`,
 * `www....`) when LLMs write CJK prose or fullwidth punctuation immediately
 * after a URL without a separating space (e.g. `Webhook（http://.../webhook）`
 * or `详见 https://wiki.camthink.ai/docs，谢谢。`).
 *
 * Includes `BOLD_FLANK_SENTINEL` so a sentinel placed right after a bare URL
 * inside bold (`**http://example.com/**测试`) is never absorbed into `href`.
 */
const CJK_AUTOLINK_STOP_RE =
  /[\uFDD0\u2014\u2018-\u201F\u2026\u2E80-\u303F\u3400-\u4DBF\u4E00-\u9FFF\uF900-\uFAFF\uFE30-\uFE4F\uFF00-\uFFEF]/

/**
 * CJK ideographs, CJK symbols/punctuation, fullwidth forms, and common Chinese
 * typographic punctuation (curly quotes, em-dash, ellipsis).
 */
const CJK_OR_FULLWIDTH_RE =
  /[\u2014\u2018-\u201F\u2026\u2E80-\u303F\u3400-\u4DBF\u4E00-\u9FFF\uF900-\uFAFF\uFE30-\uFE4F\uFF00-\uFFEF]/

/** CommonMark Unicode punctuation + symbol categories (`P` and `S`). */
const UNICODE_PUNCT_OR_SYMBOL_RE = /[\p{P}\p{S}]/u

/** GFM §6.9 trailing punctuation stripped from extended autolinks. */
const GFM_TRAILING_PUNCT_RE = /[?!.,:*_~]$/

/** Bare URL prefix inside prose (used by bold scanner to avoid mutating URLs). */
const BARE_URL_RE =
  /^(?:https?:\/\/|www\.)[^\s<>()\u2014\u2018-\u201F\u2026\u2E80-\u303F\u3400-\u4DBF\u4E00-\u9FFF\uF900-\uFAFF\uFE30-\uFE4F\uFF00-\uFFEF]+/

/** Fenced code block opener/closer (supports optional blockquote prefixes `>`). */
const FENCE_OPEN_RE = /^(?: {0,3}>)* {0,3}(`{3,}|~{3,})/

/** Thematic break line (`***`, `****`, `* * *`, etc.). */
const THEMATIC_BREAK_RE = /^(?: {0,3}>)* {0,3}(?:[-*_]\s*){3,}$/

/** Nested list item marker after 4+ spaces (not an indented code block). */
const INDENTED_LIST_ITEM_RE = /^(?: {4,}|\t)(?:[-*+]|\d+[.)])\s/

interface MdastPositionPoint {
  offset?: number
}

interface MdastPosition {
  start?: MdastPositionPoint
  end?: MdastPositionPoint
}

interface MdastNode {
  type: string
  value?: string
  url?: string
  position?: MdastPosition
  children?: MdastNode[]
}

interface StarRun {
  start: number
  end: number
  len: number
  canOpen: boolean
  canClose: boolean
  needsLeftFix: boolean
  needsRightFix: boolean
}

function isWhitespace(ch: string | null): boolean {
  return ch === null || /\s/.test(ch)
}

function isPunctOrSymbol(ch: string | null): boolean {
  return ch !== null && UNICODE_PUNCT_OR_SYMBOL_RE.test(ch)
}

function isCjkOrFullwidth(ch: string | null): boolean {
  return ch !== null && CJK_OR_FULLWIDTH_RE.test(ch)
}

/** Return the full Unicode character immediately preceding index `idx`. */
function prevChar(text: string, idx: number): string | null {
  if (idx <= 0) return null
  const low = text.charCodeAt(idx - 1)
  if (low >= 0xdc00 && low <= 0xdfff && idx >= 2) {
    const high = text.charCodeAt(idx - 2)
    if (high >= 0xd800 && high <= 0xdbff) {
      return text.slice(idx - 2, idx)
    }
  }
  return text[idx - 1]
}

/** Return the full Unicode character starting at index `idx`. */
function nextChar(text: string, idx: number): string | null {
  if (idx >= text.length) return null
  const high = text.charCodeAt(idx)
  if (high >= 0xd800 && high <= 0xdbff && idx + 1 < text.length) {
    const low = text.charCodeAt(idx + 1)
    if (low >= 0xdc00 && low <= 0xdfff) {
      return text.slice(idx, idx + 2)
    }
  }
  return text[idx]
}

/**
 * Find the end index (exclusive) of a CommonMark inline code span starting at
 * `start` (which points to the first backtick). Returns `-1` when unclosed on
 * the current line.
 */
function findInlineCodeSpanEnd(line: string, start: number): number {
  let tickLen = 0
  while (start + tickLen < line.length && line[start + tickLen] === '`') {
    tickLen++
  }
  let i = start + tickLen
  while (i < line.length) {
    if (line[i] === '`') {
      let runLen = 0
      while (i + runLen < line.length && line[i + runLen] === '`') {
        runLen++
      }
      if (runLen === tickLen) {
        return i + runLen
      }
      i += runLen
    } else {
      i++
    }
  }
  return -1
}

/**
 * Find the end index (exclusive) of an explicit link destination `(...)`
 * starting at the `(` index `openIdx`. Supports balanced nested parentheses
 * and `\)` escapes. Returns `-1` when unclosed on the current line.
 */
function findLinkDestinationEnd(line: string, openIdx: number): number {
  let depth = 0
  for (let i = openIdx; i < line.length; i++) {
    const ch = line[i]
    if (ch === '\\' && i + 1 < line.length) {
      i++
      continue
    }
    if (ch === '(') {
      depth++
    } else if (ch === ')') {
      depth--
      if (depth === 0) return i + 1
    }
  }
  return -1
}

/**
 * Insert `BOLD_FLANK_SENTINEL` inside matched `**...**` / `***...***` pairs on
 * a single non-code line wherever CommonMark §6.2 flanking fails at a CJK +
 * punctuation boundary.
 */
function normalizeCjkBoldLine(line: string): string {
  if (!line.includes('**') || THEMATIC_BREAK_RE.test(line)) {
    return line
  }

  const runs: StarRun[] = []
  let i = 0
  while (i < line.length) {
    const ch = line[i]

    // Skip backslash-escaped characters outside code spans.
    if (ch === '\\' && i + 1 < line.length) {
      i += 2
      continue
    }

    // Skip atomic inline code spans (`...`, ``...``).
    if (ch === '`') {
      const end = findInlineCodeSpanEnd(line, i)
      if (end !== -1) {
        i = end
        continue
      }
      while (i < line.length && line[i] === '`') i++
      continue
    }

    // Skip explicit Markdown link destinations `](...)` while still scanning
    // the visible link label `[...]` before `](`.
    if (ch === ']' && i + 1 < line.length && line[i + 1] === '(') {
      const end = findLinkDestinationEnd(line, i + 1)
      if (end !== -1) {
        i = end
        continue
      }
    }

    // Skip bare URLs so `**` inside URLs isn't mutated, while preserving any
    // trailing `**` closing a surrounding bold span (`**http://.../**测试`).
    if (
      (ch === 'h' && (line.startsWith('http://', i) || line.startsWith('https://', i))) ||
      (ch === 'w' && line.startsWith('www.', i))
    ) {
      const match = BARE_URL_RE.exec(line.slice(i))
      if (match) {
        let len = match[0].length
        while (len > 0 && match[0][len - 1] === '*') {
          len--
        }
        if (len > 0) {
          i += len
          continue
        }
      }
    }

    if (ch === '*') {
      let end = i
      while (end < line.length && line[end] === '*') end++
      const len = end - i
      if (len === 2 || len === 3) {
        const before = prevChar(line, i)
        const after = nextChar(line, end)
        const canOpen = !isWhitespace(after)
        const canClose = !isWhitespace(before)
        const hasCjkBoundary = isCjkOrFullwidth(before) || isCjkOrFullwidth(after)

        const needsLeftFix =
          canOpen &&
          hasCjkBoundary &&
          isPunctOrSymbol(after) &&
          !isWhitespace(before) &&
          !isPunctOrSymbol(before)

        const needsRightFix =
          canClose &&
          hasCjkBoundary &&
          isPunctOrSymbol(before) &&
          !isWhitespace(after) &&
          !isPunctOrSymbol(after)

        runs.push({ start: i, end, len, canOpen, canClose, needsLeftFix, needsRightFix })
      }
      i = end
      continue
    }

    i++
  }

  if (runs.length < 2) return line

  // Pair matching delimiter runs on a stack (same star length, non-empty inner).
  const openStack: StarRun[] = []
  const insertOffsets: number[] = []

  for (const run of runs) {
    let matchedIdx = -1
    if (run.canClose) {
      for (let j = openStack.length - 1; j >= 0; j--) {
        if (openStack[j].len === run.len && openStack[j].end < run.start) {
          matchedIdx = j
          break
        }
      }
    }

    if (matchedIdx !== -1) {
      const opener = openStack[matchedIdx]
      // Pop opener and any unclosed inner runs above it.
      openStack.length = matchedIdx
      if (opener.needsLeftFix) {
        insertOffsets.push(opener.end)
      }
      if (run.needsRightFix) {
        insertOffsets.push(run.start)
      }
    } else if (run.canOpen) {
      openStack.push(run)
    }
  }

  if (insertOffsets.length === 0) return line

  insertOffsets.sort((a, b) => a - b)
  let result = ''
  let cursor = 0
  for (const offset of insertOffsets) {
    result += line.slice(cursor, offset) + BOLD_FLANK_SENTINEL
    cursor = offset
  }
  result += line.slice(cursor)
  return result
}

/**
 * Normalize Markdown content so CommonMark §6.2 punctuation-flanking rules do
 * not break CJK `**bold**` / `***bold italic***` spans (e.g.
 * `**传输连接：**仅 1 台`, `**（注意）**请检查`, `普通文字**「重点」**后缀`,
 * ``普通文字**`neomind`**工具``).
 *
 * Preserves fenced code blocks (including unclosed streaming fences), indented
 * code blocks, inline code spans, link destinations, and bare URLs verbatim.
 * Must be paired with `SHARED_REMARK_PLUGINS`, which strips the temporary
 * noncharacter sentinel from the parsed AST so zero invisible characters ever
 * reach the rendered DOM.
 */
export function normalizeCjkMarkdown(content: string): string {
  if (!content || !content.includes('**')) return content

  const lines = content.split('\n')
  let activeFenceChar: '`' | '~' | null = null
  let activeFenceLen = 0
  let prevLineBlank = true
  let inIndentedCode = false
  let changed = false

  for (let i = 0; i < lines.length; i++) {
    const rawLine = lines[i]
    const lineNoCr = rawLine.endsWith('\r') ? rawLine.slice(0, -1) : rawLine

    if (activeFenceChar !== null) {
      // Closing fence: optional blockquote/0-3 spaces, >= opening length of the
      // same fence char, followed only by optional whitespace.
      const stripped = lineNoCr.replace(/^(?: {0,3}>)* {0,3}/, '')
      let runLen = 0
      while (runLen < stripped.length && stripped[runLen] === activeFenceChar) {
        runLen++
      }
      if (runLen >= activeFenceLen && stripped.slice(runLen).trim() === '') {
        activeFenceChar = null
        activeFenceLen = 0
        prevLineBlank = false
      }
      continue
    }

    const fenceMatch = FENCE_OPEN_RE.exec(lineNoCr)
    if (fenceMatch) {
      const marker = fenceMatch[1]
      const fenceChar = marker[0] as '`' | '~'
      // Per CommonMark §4.5, backtick info strings cannot contain backticks
      // (otherwise it's inline code like ```foo``` on a single line).
      const infoString = lineNoCr.slice(fenceMatch[0].length)
      if (fenceChar === '~' || !infoString.includes('`')) {
        activeFenceChar = fenceChar
        activeFenceLen = marker.length
        inIndentedCode = false
        prevLineBlank = false
        continue
      }
    }

    const isBlank = lineNoCr.trim() === ''
    if (isBlank) {
      prevLineBlank = true
      continue
    }

    const isIndented = lineNoCr.startsWith('    ') || lineNoCr.startsWith('\t')
    if (
      isIndented &&
      (prevLineBlank || inIndentedCode) &&
      !INDENTED_LIST_ITEM_RE.test(lineNoCr)
    ) {
      inIndentedCode = true
      prevLineBlank = false
      continue
    }

    inIndentedCode = false
    prevLineBlank = false

    const normalized = normalizeCjkBoldLine(rawLine)
    if (normalized !== rawLine) {
      lines[i] = normalized
      changed = true
    }
  }

  return changed ? lines.join('\n') : content
}

function countChar(text: string, target: string): number {
  let count = 0
  for (let i = 0; i < text.length; i++) {
    if (text[i] === target) count++
  }
  return count
}

function isBareGfmAutolink(node: MdastNode): node is MdastNode & {
  url: string
  children: [MdastNode & { type: 'text'; value: string }]
} {
  if (node.type !== 'link' || typeof node.url !== 'string') return false
  if (!Array.isArray(node.children) || node.children.length !== 1) return false
  const child = node.children[0]
  if (child.type !== 'text' || typeof child.value !== 'string') return false
  const linkStart = node.position?.start?.offset
  const linkEnd = node.position?.end?.offset
  const childStart = child.position?.start?.offset
  const childEnd = child.position?.end?.offset
  return (
    linkStart !== undefined &&
    linkEnd !== undefined &&
    linkStart === childStart &&
    linkEnd === childEnd
  )
}

function trimUrlSuffix(url: string, fullText: string, head: string): string | null {
  const removed = fullText.slice(head.length)
  if (!removed) return url
  if (url.endsWith(removed)) {
    return url.slice(0, url.length - removed.length)
  }
  try {
    const encoded = encodeURI(removed)
    if (url.endsWith(encoded)) {
      return url.slice(0, url.length - encoded.length)
    }
  } catch {
    // Ignore malformed surrogate sequences in encodeURI.
  }
  if (url === fullText) return head
  return null
}

/**
 * Remark AST plugin that trims trailing CJK characters and fullwidth
 * punctuation swallowed by GFM literal autolinks, moving the trimmed suffix
 * back into an adjacent `text` sibling node.
 *
 * Explicit Markdown links (`[label](url)`) and angle-bracket autolinks
 * (`<https://...>`) are never modified.
 */
export function remarkTrimCjkAutolinks() {
  return (tree: MdastNode) => {
    const walk = (node: MdastNode) => {
      if (node.type === 'code' || node.type === 'inlineCode') return
      if (!Array.isArray(node.children)) return

      for (let i = 0; i < node.children.length; i++) {
        const child = node.children[i]
        if (isBareGfmAutolink(child)) {
          const textNode = child.children[0]
          const fullText = textNode.value
          const stopIdx = fullText.search(CJK_AUTOLINK_STOP_RE)
          if (stopIdx > 0) {
            let head = fullText.slice(0, stopIdx)
            let tail = fullText.slice(stopIdx)

            // Re-apply GFM §6.9 trailing punctuation cleanup now that CJK
            // suffix is removed (e.g. `https://example.com/a)，见下文`).
            while (head.length > 0) {
              if (GFM_TRAILING_PUNCT_RE.test(head)) {
                tail = head[head.length - 1] + tail
                head = head.slice(0, -1)
                continue
              }
              if (head.endsWith(')') && countChar(head, ')') > countChar(head, '(')) {
                tail = ')' + tail
                head = head.slice(0, -1)
                continue
              }
              break
            }

            const isBareSchemeOnly =
              head.length === 0 ||
              /^https?:\/\/$/i.test(head) ||
              /^www\.$/i.test(head)

            if (isBareSchemeOnly) {
              node.children[i] = { type: 'text', value: fullText }
              continue
            }

            const nextUrl = trimUrlSuffix(child.url, fullText, head)
            if (nextUrl) {
              child.url = nextUrl
              textNode.value = head
              if (tail.length > 0) {
                node.children.splice(i + 1, 0, { type: 'text', value: tail })
                i++
              }
              continue
            }
          }
        }
        walk(child)
      }
    }

    walk(tree)
  }
}

/**
 * Remark AST plugin that removes temporary `BOLD_FLANK_SENTINEL` characters
 * injected by `normalizeCjkMarkdown` so rendered DOM text and copied text
 * never contain hidden characters.
 */
export function remarkStripCjkBoldSentinels() {
  return (tree: MdastNode) => {
    const walk = (node: MdastNode) => {
      if (typeof node.url === 'string' && node.url.includes(BOLD_FLANK_SENTINEL)) {
        node.url = node.url.replace(BOLD_FLANK_SENTINEL_GLOBAL_RE, '')
      }
      if (typeof node.value === 'string' && node.value.includes(BOLD_FLANK_SENTINEL)) {
        node.value = node.value.replace(BOLD_FLANK_SENTINEL_GLOBAL_RE, '')
      }
      if (!Array.isArray(node.children)) return
      for (let i = node.children.length - 1; i >= 0; i--) {
        const child = node.children[i]
        walk(child)
        if (child.type === 'text' && child.value === '') {
          node.children.splice(i, 1)
        }
      }
    }

    walk(tree)
  }
}

/**
 * Shared remark plugin pipeline for all prose Markdown renderers:
 * 1. `remark-gfm` with `singleTilde: false` (prevents `28~33.9` ranges from
 *    becoming `<del>` strikethrough while keeping `~~text~~` working).
 * 2. `remarkTrimCjkAutolinks` (stops bare autolinks before CJK / fullwidth
 *    punctuation).
 * 3. `remarkStripCjkBoldSentinels` (cleans up temporary flanking sentinels).
 */
export const SHARED_REMARK_PLUGINS: NonNullable<ReactMarkdownOptions['remarkPlugins']> = [
  [remarkGfm, { singleTilde: false }],
  remarkTrimCjkAutolinks,
  remarkStripCjkBoldSentinels,
]
