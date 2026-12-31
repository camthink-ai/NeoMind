/**
 * External-safe anchor override for ReactMarkdown renderers.
 *
 * Opens external links in a new tab (`target="_blank" rel="noopener noreferrer"`)
 * so clicking an autolink or Markdown link inside the Tauri desktop webview
 * never navigates the application window away from NeoMind. In-document `#`
 * anchors keep default same-window navigation.
 */

import type { ComponentProps } from 'react'

export function SafeMarkdownLink({
  node: _node,
  href,
  children,
  ...props
}: ComponentProps<'a'> & { node?: unknown }) {
  const isAnchor = typeof href === 'string' && href.startsWith('#')
  return (
    <a
      href={href}
      target={isAnchor ? undefined : '_blank'}
      rel={isAnchor ? undefined : 'noopener noreferrer'}
      {...props}
    >
      {children}
    </a>
  )
}
