/**
 * Markdown Display Component
 *
 * Renders markdown content using react-markdown with proper styling.
 * Uses the same renderer as the chat component for consistency.
 */

import { createContext, memo, useContext, useMemo, type ComponentProps } from 'react'
import { useTranslation } from 'react-i18next'
import ReactMarkdown from 'react-markdown'
import type { Components } from 'react-markdown'
import { Skeleton } from '@/components/ui/skeleton'
import { cn } from '@/lib/utils'
import { SHARED_REMARK_PLUGINS, normalizeCjkMarkdown } from '@/lib/markdown'
import { useDataSource } from '@/hooks/useDataSource'
import { indicatorColors } from '@/design-system/tokens/indicator'
import { ZoomableImage } from '@/components/shared/ZoomableImage'
import { FileText } from 'lucide-react'
import type { DataSource } from '@/types/dashboard'
import { WidgetCardFrame, type WidgetCardStyle } from '../shared'

export type MarkdownDisplayVariant = 'default' | 'compact' | 'callout' | 'minimal'

export interface MarkdownDisplayProps {
  dataSource?: DataSource
  content?: string
  title?: string
  size?: 'sm' | 'md' | 'lg'

  // Display options
  variant?: MarkdownDisplayVariant
  cardStyle?: WidgetCardStyle
  allowHtml?: boolean
  maxLines?: number

  className?: string
}

const DisplayCodeBlockContext = createContext(false)

function MarkdownDisplayCode({
  node: _node,
  className,
  children,
  ...props
}: ComponentProps<'code'> & { node?: unknown }) {
  const isInsideCodeBlock = useContext(DisplayCodeBlockContext)
  const isBlock = isInsideCodeBlock || Boolean(className)
  if (!isBlock) {
    return (
      <code className={cn("bg-muted px-1 py-0.5 rounded text-xs font-mono text-foreground", className)} {...props}>
        {children}
      </code>
    )
  }
  return (
    <code className={cn("text-xs font-mono text-foreground", className)} {...props}>
      {children}
    </code>
  )
}

// Custom components for react-markdown
const markdownComponents: Components = {
  // Custom code block rendering
  pre: ({ node: _node, className, children, ...props }) => (
    <pre className={cn("overflow-x-auto bg-muted p-2.5 rounded-lg my-2", className)} {...props}>
      <DisplayCodeBlockContext.Provider value={true}>
        {children}
      </DisplayCodeBlockContext.Provider>
    </pre>
  ),
  // Custom inline / block code
  code: MarkdownDisplayCode,
  // Responsive horizontally-scrollable GFM tables
  table: ({ node: _node, className, children, ...props }) => (
    <div className="my-2 w-full overflow-x-auto">
      <table className={cn("w-full border-collapse", className)} {...props}>
        {children}
      </table>
    </div>
  ),
  // Inline markdown images open in the unified global MediaLightbox
  img: ({ node: _node, src, alt }) => {
    if (!src) return null
    return <ZoomableImage src={src} alt={alt ?? ''} className="my-1.5" imgClassName="max-h-48" />
  },
  // Custom link rendering
  a: ({ node: _node, className, children, href, ...props }) => (
    <a
      className={cn("text-primary hover:underline", className)}
      href={href as string}
      target="_blank"
      rel="noopener noreferrer"
      {...props}
    >
      {children}
    </a>
  ),
}

const LINE_CLAMP_CLASS: Record<number, string> = {
  1: 'line-clamp-1',
  2: 'line-clamp-2',
  3: 'line-clamp-3',
  4: 'line-clamp-4',
  5: 'line-clamp-5',
  6: 'line-clamp-6',
}

const MarkdownContent = memo(({
  content,
  className,
  maxLines,
  compact = false,
  large = false,
}: {
  content: string
  className?: string
  maxLines?: number
  compact?: boolean
  large?: boolean
}) => {
  return (
    <div className={cn(
      "prose dark:prose-invert max-w-none [&>*:first-child]:mt-0 [&>*:last-child]:mb-0",
      compact
        ? "text-xs leading-snug prose-p:text-xs prose-p:leading-snug prose-p:my-0.5 prose-headings:my-1 prose-h1:text-sm prose-h2:text-xs prose-h3:text-xs prose-ul:my-0.5 prose-ol:my-0.5 prose-pre:my-1"
        : large
          ? "prose-sm sm:prose-base prose-p:leading-relaxed prose-p:my-1.5 prose-headings:font-semibold prose-headings:my-2 prose-h1:text-lg prose-h2:text-base prose-h3:text-sm"
          : "prose-sm prose-p:leading-relaxed prose-p:my-1 prose-headings:font-semibold prose-headings:my-2 prose-h1:text-base prose-h2:text-sm prose-h3:text-xs",
      "prose-a:text-primary prose-a:no-underline hover:prose-a:underline",
      "prose-strong:font-semibold prose-em:italic",
      "prose-code:before:content-none prose-code:after:content-none prose-code:rounded prose-code:bg-muted prose-code:px-1 prose-code:py-0.5 prose-code:text-xs prose-code:font-mono prose-code:text-foreground",
      "prose-pre:bg-muted prose-pre:p-2.5 prose-pre:rounded-lg prose-pre:my-2",
      "prose-pre:prose-code:bg-transparent prose-pre:prose-code:p-0 prose-pre:prose-code:text-foreground",
      "prose-blockquote:border-l-2 prose-blockquote:border-primary prose-blockquote:pl-3 prose-blockquote:italic prose-blockquote:my-2",
      "prose-ul:my-1 prose-ul:pl-4 prose-ul:list-disc",
      "prose-ol:my-1 prose-ol:pl-4 prose-ol:list-decimal",
      "prose-li:my-0.5",
      !compact && "prose-li:text-xs",
      "prose-table:my-0 prose-table:text-xs",
      "prose-th:px-2 prose-th:py-1 prose-th:border prose-th:border-border prose-th:bg-muted-50 prose-th:text-left",
      "prose-td:px-2 prose-td:py-1 prose-td:border prose-td:border-border",
      "prose-hr:my-2 prose-hr:border-border",
      maxLines && LINE_CLAMP_CLASS[maxLines],
      className
    )}>
      <ReactMarkdown remarkPlugins={SHARED_REMARK_PLUGINS} components={markdownComponents}>
        {normalizeCjkMarkdown(content)}
      </ReactMarkdown>
    </div>
  )
})
MarkdownContent.displayName = 'MarkdownContent'

export function MarkdownDisplay({
  dataSource,
  content: propContent,
  title,
  size = 'md',
  variant = 'default',
  cardStyle = 'default',
  allowHtml: _allowHtml = false,
  maxLines,
  className,
}: MarkdownDisplayProps) {
  const { t } = useTranslation('dashboardComponents')

  // Always call useDataSource - it will handle undefined dataSource internally
  // This ensures proper cleanup when dataSource is removed
  // Use unknown type since data source can return string, JSON object, or array
  const { data, loading, error } = useDataSource<unknown>(dataSource, {
    fallback: propContent,
  })

  const hasDataSource = dataSource !== undefined

  // Content determination: use fetched data if available, otherwise use prop
  const content = useMemo(() => {
    // Only use data source when we have one and it's valid
    if (hasDataSource && !error && data !== undefined && data !== null) {
      // Handle string data directly
      if (typeof data === 'string') return data

      // Handle arrays - check if it's an array of strings or objects
      if (Array.isArray(data)) {
        if (data.length === 0) return ''

        // Check if it's an array of strings
        const firstItem = data[0]
        if (typeof firstItem === 'string') {
          // Join array of strings with newlines
          return data.join('\n')
        }

        // For array of objects, format as JSON code block
        try {
          return '```json\n' + JSON.stringify(data, null, 2) + '\n```'
        } catch {
          return String(data)
        }
      }

      // Handle objects (including JSON data) - format as markdown code block
      if (typeof data === 'object') {
        // Check if it's a simple object that should be rendered as JSON
        try {
          // Format as pretty-printed JSON in a code block
          return '```json\n' + JSON.stringify(data, null, 2) + '\n```'
        } catch {
          // If JSON serialization fails, fall back to string
          return String(data)
        }
      }

      // Fallback for other types
      return String(data ?? '')
    }
    // No dataSource or error - use propContent directly
    return propContent ?? ''
  }, [hasDataSource, error, data, propContent])

  const resolvedCardStyle: WidgetCardStyle = variant === 'minimal' ? 'minimal' : cardStyle
  const calloutStyle =
    variant === 'callout'
      ? {
          backgroundColor: `color-mix(in oklch, ${indicatorColors.primary.base} 5%, var(--card))`,
          backgroundImage: `radial-gradient(circle at 100% 0%, color-mix(in oklch, ${indicatorColors.primary.base} 9%, transparent), transparent 55%)`,
          boxShadow: `inset 0 0 0 1px color-mix(in oklch, ${indicatorColors.primary.base} 20%, transparent)`,
        }
      : undefined

  // Loading state - preserve title frame cleanly
  if (hasDataSource && loading && !content) {
    return (
      <WidgetCardFrame
        cardStyle={resolvedCardStyle}
        size={size}
        title={title}
        accentColor={indicatorColors.primary.base}
        style={calloutStyle}
        className={className}
      >
        <div data-markdown-variant={variant} className="w-full space-y-2 flex-1 min-h-0">
          <Skeleton className="h-4 w-3/4" />
          <Skeleton className="h-4 w-1/2" />
          <Skeleton className="h-4 w-2/3" />
        </div>
      </WidgetCardFrame>
    )
  }

  // Empty state — preserve header title and card style
  if (!loading && !content) {
    return (
      <WidgetCardFrame
        cardStyle={resolvedCardStyle}
        size={size}
        title={title}
        accentColor={indicatorColors.primary.base}
        style={calloutStyle}
        className={className}
      >
        <div
          data-markdown-variant={variant}
          className="flex-1 min-h-0 flex flex-col items-center justify-center gap-1.5 text-center py-2"
        >
          <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-muted-40 text-muted-foreground">
            <FileText className="h-4 w-4" />
          </div>
          <p className="text-xs font-medium text-muted-foreground">{t('markdownDisplay.noContent')}</p>
          <p className="text-[11px] text-muted-foreground opacity-75">{t('markdownDisplay.addContent')}</p>
        </div>
      </WidgetCardFrame>
    )
  }

  return (
    <WidgetCardFrame
      cardStyle={resolvedCardStyle}
      size={size}
      title={title}
      accentColor={indicatorColors.primary.base}
      style={calloutStyle}
      className={className}
    >
      <div
        data-markdown-variant={variant}
        className={cn(
          'flex-1 min-h-0 overflow-auto',
          variant === 'minimal' && 'px-0.5',
        )}
      >
        <MarkdownContent
          content={content}
          maxLines={maxLines}
          compact={variant === 'compact' || size === 'sm'}
          large={size === 'lg' && variant !== 'compact'}
        />
      </div>
    </WidgetCardFrame>
  )
}
