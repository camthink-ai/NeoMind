import { useCallback } from 'react'
import { FlaskConical, Loader2, Play } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import { TransformTestResultPanel } from '../TransformTestResultPanel'
import type {
  DeviceMetricDescriptor,
  SelectedExtensionSource,
  TestPreviewState,
  TransformTranslateFn,
} from './types'

interface TestStripProps {
  jsCode: string
  testInput: string
  onTestInputChange: (v: string) => void
  testPreview: TestPreviewState | null
  testError: string
  testRunning: boolean
  onTest: () => void
  onClearTest: () => void
  deviceTypeMetrics?: DeviceMetricDescriptor[]
  extensionSources: SelectedExtensionSource[]
  t: TransformTranslateFn
}

export function TestStrip({
  jsCode,
  testInput,
  onTestInputChange,
  testPreview,
  testError,
  testRunning,
  onTest,
  onClearTest,
  deviceTypeMetrics,
  extensionSources,
  t,
}: TestStripProps) {
  const generateMockData = useCallback(() => {
    const mockData: Record<string, unknown> & { extensions?: Record<string, unknown> } = {}

    if (deviceTypeMetrics && deviceTypeMetrics.length > 0) {
      for (const metric of deviceTypeMetrics) {
        switch (metric.data_type) {
          case 'integer':
            mockData[metric.name] = Math.floor(Math.random() * 100)
            break
          case 'float':
            mockData[metric.name] = parseFloat((Math.random() * 100).toFixed(2))
            break
          case 'string':
            mockData[metric.name] = `sample_${metric.name}`
            break
          case 'boolean':
            mockData[metric.name] = Math.random() > 0.5
            break
          case 'array':
            mockData[metric.name] = [
              Math.floor(Math.random() * 100),
              parseFloat((Math.random() * 100).toFixed(2)),
              `sample_${metric.name}`,
            ]
            break
          default:
            mockData[metric.name] = null
        }
      }
    } else {
      mockData.temperature = 25
      mockData.humidity = 60
    }

    if (extensionSources && extensionSources.length > 0) {
      const extensions: Record<string, Record<string, unknown>> = {}
      mockData.extensions = extensions
      for (const source of extensionSources) {
        if (!extensions[source.extension_id]) {
          extensions[source.extension_id] = {}
        }
        switch (source.data_type) {
          case 'integer':
            extensions[source.extension_id][source.field] = Math.floor(Math.random() * 100)
            break
          case 'number':
            extensions[source.extension_id][source.field] = parseFloat(
              (Math.random() * 100).toFixed(2),
            )
            break
          case 'boolean':
            extensions[source.extension_id][source.field] = Math.random() > 0.5
            break
          case 'string':
            extensions[source.extension_id][source.field] = `sample_${source.field}`
            break
          default:
            extensions[source.extension_id][source.field] = null
        }
      }
    }

    onTestInputChange(JSON.stringify(mockData, null, 2))
  }, [deviceTypeMetrics, extensionSources, onTestInputChange])

  return (
    <div className="space-y-3 rounded-lg border border-border bg-card p-4">
      <div className="flex items-center justify-between gap-3">
        <h3 className="min-w-0 truncate text-sm font-semibold text-foreground">
          {t('automation:transformBuilder.testPanel')}
        </h3>
        <div className="flex shrink-0 items-center gap-2">
          <Button variant="outline" size="sm" onClick={generateMockData}>
            <FlaskConical className="mr-1.5 h-4 w-4" />
            {t('automation:transformBuilder.generateMock')}
          </Button>
          <Button size="sm" onClick={onTest} disabled={!jsCode || testRunning}>
            {testRunning ? (
              <Loader2 className="mr-1.5 h-4 w-4 animate-spin" />
            ) : (
              <Play className="mr-1.5 h-4 w-4" />
            )}
            {t('automation:transformBuilder.run')}
          </Button>
        </div>
      </div>

      <Textarea
        value={testInput}
        onChange={(e) => onTestInputChange(e.target.value)}
        placeholder='{"temperature": 25}'
        className="font-mono text-xs resize-none h-20 md:h-16"
      />

      {(testPreview || testError) && (
        <div>
          <div className="flex items-center gap-2 mb-1 justify-between">
            <span className="text-xs text-muted-foreground">
              {t('automation:transformBuilder.outputData')}
            </span>
            <Button variant="ghost" size="sm" onClick={onClearTest}>
              {t('automation:transformBuilder.clear')}
            </Button>
          </div>
          {testError && (
            <div className="rounded-lg border border-error bg-error-light p-3 font-mono text-sm text-error">
              {testError}
            </div>
          )}
          {testPreview && !testError && (
            <TransformTestResultPanel
              compact
              metrics={testPreview.metrics}
              count={testPreview.count}
              warnings={testPreview.warnings}
              unverified={testPreview.unverified}
              codeSuccess={testPreview.codeSuccess}
              outputText={testPreview.metrics.length === 0 ? testPreview.outputText : null}
            />
          )}
        </div>
      )}
    </div>
  )
}
