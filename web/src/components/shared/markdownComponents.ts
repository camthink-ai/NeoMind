/**
 * Shared component override helpers for prose ReactMarkdown renderers.
 *
 * Zero runtime dependency on `react-markdown` (type-only import) so importing
 * this file never pulls the markdown vendor chunk into the initial bundle.
 */

import type { Components } from 'react-markdown'
import { SafeMarkdownLink } from './SafeMarkdownLink'

export const SAFE_MARKDOWN_LINK_COMPONENTS: Components = {
  a: SafeMarkdownLink,
}

export function withSafeMarkdownLinks(overrides?: Components): Components {
  return {
    a: SafeMarkdownLink,
    ...overrides,
  }
}
