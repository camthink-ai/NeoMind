/**
 * Shared Markdown rendering configuration and CJK bold flanking normalizer.
 *
 * IMPORTANT (bundle budget): Re-exports `SHARED_REMARK_PLUGINS` (which imports
 * `remark-gfm`), so this module must only be imported by Markdown renderer
 * components (never by eagerly-loaded entry modules such as UpdateDialog).
 */

import {
  BOLD_FLANK_SENTINEL,
  CJK_OR_FULLWIDTH_RE,
  SHARED_REMARK_PLUGINS,
  remarkStripCjkBoldSentinels,
  remarkTrimCjkAutolinks,
} from './markdownPlugins'

export {
  SHARED_REMARK_PLUGINS,
  remarkStripCjkBoldSentinels,
  remarkTrimCjkAutolinks,
}

/** CommonMark Unicode punctuation + symbol categories (`P` and `S`). */
const UNICODE_PUNCT_OR_SYMBOL_RE = /[\p{P}\p{S}]/u

/** Bare URL prefix inside prose (used by bold scanner to avoid mutating URLs). */
const BARE_URL_RE =
  /^(?:https?:\/\/|www\.)[^\s<>()\u00B7\u2013\u2014\u2018-\u201F\u2022\u2026\u2190-\u21FF\u2E80-\u30FF\u3400-\u4DBF\u4E00-\u9FFF\uAC00-\uD7AF\uF900-\uFAFF\uFE30-\uFE6F\uFF00-\uFFEF]+/

/** Fenced code block opener after stripping leading blockquote `>` prefixes. */
const FENCE_MARKER_RE = /^ {0,3}(`{3,}|~{3,})/

/** Thematic break line (`***`, `****`, `* * *`, etc.). */
const THEMATIC_BREAK_RE = /^(?: {0,3}>)* {0,3}(?:[-*_]\s*){3,}$/

/** Nested list item marker after 4+ spaces (not an indented code block). */
const INDENTED_LIST_ITEM_RE = /^(?: {4,}|\t)(?:[-*+]|\d+[.)])\s/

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
 * Strip leading blockquote markers (`>` with 0–3 preceding spaces and optional
 * single space after `>`), returning the nesting depth and remaining line text.
 */
function stripBlockquotePrefixes(line: string): { depth: number; rest: string } {
  let depth = 0
  let i = 0
  while (i < line.length) {
    let spaces = 0
    while (spaces < 3 && i + spaces < line.length && line[i + spaces] === ' ') {
      spaces++
    }
    if (i + spaces < line.length && line[i + spaces] === '>') {
      depth++
      i += spaces + 1
      if (i < line.length && line[i] === ' ') {
        i++
      }
      continue
    }
    break
  }
  return { depth, rest: line.slice(i) }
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
 * not break CJK/Kana/Hangul `**bold**` / `***bold italic***` spans (e.g.
 * `**传输连接：**仅 1 台`, `**（注意）**请检查`, `普通文字**「重点」**后缀`,
 * ``普通文字**`neomind`**工具``).
 *
 * Preserves fenced code blocks (including unclosed streaming fences and
 * CommonMark §5.1 blockquote-bounded fences), indented code blocks, inline
 * code spans, link destinations, and bare URLs verbatim. Must be paired with
 * `SHARED_REMARK_PLUGINS`, which strips the temporary noncharacter sentinel
 * from the parsed AST so zero invisible characters ever reach the DOM.
 */
export function normalizeCjkMarkdown(content: string): string {
  if (!content || !content.includes('**')) return content

  const lines = content.split('\n')
  let activeFenceChar: '`' | '~' | null = null
  let activeFenceLen = 0
  let activeFenceQuoteDepth = 0
  let prevLineBlank = true
  let inIndentedCode = false
  let changed = false

  for (let i = 0; i < lines.length; i++) {
    const rawLine = lines[i]
    const lineNoCr = rawLine.endsWith('\r') ? rawLine.slice(0, -1) : rawLine
    const { depth: quoteDepth, rest: unquotedLine } = stripBlockquotePrefixes(lineNoCr)

    if (activeFenceChar !== null) {
      // Per CommonMark §5.1, an unclosed fenced code block inside a blockquote
      // terminates automatically once a line leaves that blockquote depth.
      if (quoteDepth < activeFenceQuoteDepth) {
        activeFenceChar = null
        activeFenceLen = 0
        activeFenceQuoteDepth = 0
        // Fall through to process this line outside the closed fence.
      } else {
        const trimmedLead = unquotedLine.replace(/^ {0,3}/, '')
        let runLen = 0
        while (runLen < trimmedLead.length && trimmedLead[runLen] === activeFenceChar) {
          runLen++
        }
        if (runLen >= activeFenceLen && trimmedLead.slice(runLen).trim() === '') {
          activeFenceChar = null
          activeFenceLen = 0
          activeFenceQuoteDepth = 0
          prevLineBlank = false
        }
        continue
      }
    }

    const fenceMatch = FENCE_MARKER_RE.exec(unquotedLine)
    if (fenceMatch) {
      const marker = fenceMatch[1]
      const fenceChar = marker[0] as '`' | '~'
      // Per CommonMark §4.5, backtick info strings cannot contain backticks
      // (otherwise it's inline code like ```foo``` on a single line).
      const infoString = unquotedLine.slice(fenceMatch[0].length)
      if (fenceChar === '~' || !infoString.includes('`')) {
        activeFenceChar = fenceChar
        activeFenceLen = marker.length
        activeFenceQuoteDepth = quoteDepth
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
