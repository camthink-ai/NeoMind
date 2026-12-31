/**
 * Remark AST plugins and character classes shared by all prose Markdown
 * renderers. Split from `markdown.ts` to keep each module concise and well
 * below the 500-line ESLint ceiling.
 *
 * IMPORTANT (bundle budget): Imports `remark-gfm`, so this module must only be
 * imported from Markdown renderer paths (never eagerly-loaded entry modules).
 */

import remarkGfm from 'remark-gfm'
import type { Options as ReactMarkdownOptions } from 'react-markdown'

/**
 * Unicode noncharacter (U+FDD0, permanently reserved for process-internal use)
 * injected temporarily inside `**...**` / `***...***` boundaries that fail
 * CommonMark §6.2 flanking rules around CJK text + punctuation, and stripped
 * from the mdast tree immediately after parsing.
 */
export const BOLD_FLANK_SENTINEL = '\uFDD0'
const BOLD_FLANK_SENTINEL_GLOBAL_RE = /\uFDD0/g

/**
 * CJK ideographs (Han), Japanese Kana, Korean Hangul, CJK/fullwidth
 * punctuation, small form variants, and common Chinese typographic punctuation.
 */
export const CJK_OR_FULLWIDTH_RE =
  /[\u2014\u2018-\u201F\u2026\u2E80-\u30FF\u3400-\u4DBF\u4E00-\u9FFF\uAC00-\uD7AF\uF900-\uFAFF\uFE30-\uFE6F\uFF00-\uFFEF]/

/**
 * Characters that terminate a bare GFM autolink (`http://...`, `https://...`,
 * `www....`) when LLMs write CJK/Kana/Hangul prose, fullwidth punctuation, or
 * non-URL separators (`·`, `•`, `–`, arrows `→`) immediately after a URL.
 *
 * Includes `BOLD_FLANK_SENTINEL` so a sentinel placed right after a bare URL
 * inside bold (`**http://example.com/**测试`) is never absorbed into `href`.
 */
const CJK_AUTOLINK_STOP_RE =
  /[\uFDD0\u00B7\u2013\u2014\u2018-\u201F\u2022\u2026\u2190-\u21FF\u2E80-\u30FF\u3400-\u4DBF\u4E00-\u9FFF\uAC00-\uD7AF\uF900-\uFAFF\uFE30-\uFE6F\uFF00-\uFFEF]/

/** GFM §6.9 trailing punctuation + closing quotes stripped after CJK trim. */
const GFM_TRAILING_PUNCT_RE = /[?!.,:*_~"']$/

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
  alt?: string
  title?: string | null
  label?: string
  position?: MdastPosition
  children?: MdastNode[]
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
  if (node.title != null) return false
  if (!Array.isArray(node.children) || node.children.length !== 1) return false
  const child = node.children[0]
  if (child.type !== 'text' || typeof child.value !== 'string') return false

  const linkStart = node.position?.start?.offset
  const linkEnd = node.position?.end?.offset
  const childStart = child.position?.start?.offset
  const childEnd = child.position?.end?.offset

  if (linkStart !== undefined && linkEnd !== undefined) {
    // Explicit `[label](url)` and `<url>` always have wrapper offsets around
    // the child text; only bare GFM literal autolinks share identical bounds.
    return linkStart === childStart && linkEnd === childEnd
  }

  // `mdast-util-gfm-autolink-literal` uses `findAndReplace` when a bare URL
  // follows an unmatched `[` (e.g. `参考 [http://.../webhook]）`), synthesizing
  // a link node with no `position`. Explicit CommonMark links always carry
  // `position`, so verify the synthetic node matches a GFM autolink shape.
  if (childStart !== undefined || childEnd !== undefined) return false
  const text = child.value
  return (
    (node.url === text && /^https?:\/\//i.test(text)) ||
    (node.url === `http://${text}` && /^www\./i.test(text))
  )
}

function isInvalidTrimmedAutolink(head: string): boolean {
  if (!head) return true
  if (/^https?:\/\//i.test(head)) {
    const rest = head.replace(/^https?:\/\//i, '')
    const hostPort = rest.split(/[/?#]/)[0]
    return !hostPort || /^[.:]+$/.test(hostPort)
  }
  if (/^www\./i.test(head) || /^www$/i.test(head)) {
    // Per GFM §6.9, bare `www.` autolinks require at least `www.<domain>.<tld>`.
    const host = head.split(/[/?#]/)[0]
    const labels = host.split('.').filter(Boolean)
    return labels.length < 3 || labels[0].toLowerCase() !== 'www'
  }
  return false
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
 * Remark AST plugin that trims trailing CJK/Kana/Hangul characters, fullwidth
 * punctuation, and non-URL separators swallowed by bare GFM autolinks, moving
 * the trimmed suffix back into an adjacent `text` sibling node.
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

            // Re-apply GFM §6.9 trailing punctuation & unbalanced delimiter
            // cleanup now that the CJK suffix is removed (e.g.
            // `https://example.com/a)，`, `[http://.../webhook]）`, `"http://..."）`).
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
              if (head.endsWith(']') && countChar(head, ']') > countChar(head, '[')) {
                tail = ']' + tail
                head = head.slice(0, -1)
                continue
              }
              if (head.endsWith('}') && countChar(head, '}') > countChar(head, '{')) {
                tail = '}' + tail
                head = head.slice(0, -1)
                continue
              }
              break
            }

            if (isInvalidTrimmedAutolink(head)) {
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

function stripSentinel(value: string): string {
  return value.includes(BOLD_FLANK_SENTINEL)
    ? value.replace(BOLD_FLANK_SENTINEL_GLOBAL_RE, '')
    : value
}

/**
 * Remark AST plugin that removes temporary `BOLD_FLANK_SENTINEL` characters
 * injected by `normalizeCjkMarkdown` from all mdast string fields (`value`,
 * `url`, `alt`, `title`, `label`) so rendered DOM text, attributes, and copied
 * text never contain hidden characters.
 */
export function remarkStripCjkBoldSentinels() {
  return (tree: MdastNode) => {
    const walk = (node: MdastNode) => {
      if (typeof node.url === 'string') node.url = stripSentinel(node.url)
      if (typeof node.value === 'string') node.value = stripSentinel(node.value)
      if (typeof node.alt === 'string') node.alt = stripSentinel(node.alt)
      if (typeof node.title === 'string') node.title = stripSentinel(node.title)
      if (typeof node.label === 'string') node.label = stripSentinel(node.label)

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
 *    punctuation and non-URL separators).
 * 3. `remarkStripCjkBoldSentinels` (cleans up temporary flanking sentinels).
 */
export const SHARED_REMARK_PLUGINS: NonNullable<ReactMarkdownOptions['remarkPlugins']> = [
  [remarkGfm, { singleTilde: false }],
  remarkTrimCjkAutolinks,
  remarkStripCjkBoldSentinels,
]
