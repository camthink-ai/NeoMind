import { useState } from 'react'
import { cn } from '@/lib/utils'
import { CodeEditor } from '@/components/ui/code-editor'
import type { CodeTemplate } from './templates'
import { TestStrip } from './TestStrip'
import { VariablesRail } from './VariablesRail'
import type {
  DeviceMetricDescriptor,
  SelectedExtensionSource,
  TestPreviewState,
  TransformFormErrors,
  TransformTranslateFn,
} from './types'

interface TransformWorkspaceProps {
  jsCode: string
  onCodeChange: (v: string) => void
  templates: CodeTemplate[]
  onApplyTemplate: (code: string) => void
  deviceTypeMetrics?: DeviceMetricDescriptor[] | null
  extensionSources: SelectedExtensionSource[]
  onExtensionSourcesChange: (sources: SelectedExtensionSource[]) => void
  onInsertVariable: (variable: string) => void
  formErrors: TransformFormErrors
  testInput: string
  onTestInputChange: (v: string) => void
  testPreview: TestPreviewState | null
  testError: string
  testRunning: boolean
  onTest: () => void
  onClearTest: () => void
  t: TransformTranslateFn
}

export function TransformWorkspace({
  jsCode,
  onCodeChange,
  templates,
  onApplyTemplate,
  deviceTypeMetrics,
  extensionSources,
  onExtensionSourcesChange,
  onInsertVariable,
  formErrors,
  testInput,
  onTestInputChange,
  testPreview,
  testError,
  testRunning,
  onTest,
  onClearTest,
  t,
}: TransformWorkspaceProps) {
  const [activeTemplate, setActiveTemplate] = useState<string | null>(null)

  return (
    <div className="flex h-full flex-col gap-4">
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-lg border border-border bg-card">
        <div className="grid min-h-0 flex-1 grid-cols-1 md:grid-cols-[minmax(0,1fr)_20rem] md:[grid-template-rows:minmax(0,1fr)]">
          <div className="flex min-h-0 min-w-0 flex-col">
            <div className="flex h-14 min-w-0 shrink-0 items-stretch overflow-hidden border-b border-border">
              <div className="scrollbar-none flex min-w-0 flex-1 items-stretch overflow-x-auto overflow-y-hidden">
                {templates.map((tpl) => (
                  <button
                    key={tpl.key}
                    type="button"
                    onClick={() => {
                      setActiveTemplate(tpl.key)
                      onApplyTemplate(tpl.code)
                    }}
                    className={cn(
                      'shrink-0 border-b-2 px-3 text-sm whitespace-nowrap',
                      activeTemplate === tpl.key
                        ? 'border-foreground font-medium text-foreground'
                        : 'border-transparent text-muted-foreground hover:text-foreground',
                    )}
                  >
                    {t(`automation:transformBuilder.${tpl.nameKey}`)}
                  </button>
                ))}
              </div>
            </div>
            {formErrors.code && (
              <p className="shrink-0 truncate border-b border-border px-3 py-1.5 text-sm text-error">
                {formErrors.code}
              </p>
            )}
            <CodeEditor
              value={jsCode}
              onChange={onCodeChange}
              height="100%"
              className="border-0 rounded-none flex-1 min-h-0 focus-within:ring-0 focus-within:ring-offset-0"
            />
          </div>
          <div className="border-t md:border-t-0 md:border-l min-h-0 overflow-hidden">
            <div className="h-[360px] md:h-full">
              <VariablesRail
                deviceTypeMetrics={deviceTypeMetrics || undefined}
                extensionSources={extensionSources}
                onExtensionSourcesChange={onExtensionSourcesChange}
                onInsertVariable={onInsertVariable}
                t={t}
              />
            </div>
          </div>
        </div>
      </div>

      <TestStrip
        jsCode={jsCode}
        testInput={testInput}
        onTestInputChange={onTestInputChange}
        testPreview={testPreview}
        testError={testError}
        testRunning={testRunning}
        onTest={onTest}
        onClearTest={onClearTest}
        deviceTypeMetrics={deviceTypeMetrics || undefined}
        extensionSources={extensionSources}
        t={t}
      />
    </div>
  )
}
