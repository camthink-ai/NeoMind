/**
 * Release-notes markdown renderer — a separate module so the whole
 * markdown/highlight vendor chunk (~325KB) stays out of the initial graph;
 * UpdateDialog lazy-loads this on first render.
 */
import ReactMarkdown from 'react-markdown'
import type { Components } from 'react-markdown'
import { SHARED_REMARK_PLUGINS, normalizeCjkMarkdown } from '@/lib/markdown'

export function ReleaseNotes({ body, components }: { body: string; components?: Components }) {
  return (
    <ReactMarkdown remarkPlugins={SHARED_REMARK_PLUGINS} components={components}>
      {normalizeCjkMarkdown(body)}
    </ReactMarkdown>
  )
}
