import type { TranslateFn } from './types'

interface RulePreviewPanelProps {
  previewJSON: string
  t: TranslateFn
}

export function RulePreviewPanel({ previewJSON, t }: RulePreviewPanelProps) {
  return (
    <pre className="overflow-x-auto whitespace-pre-wrap break-all rounded-lg border border-border bg-card p-4 font-mono text-xs leading-5 text-foreground">
      {previewJSON || t('automation:ruleBuilder.noPreview')}
    </pre>
  )
}
