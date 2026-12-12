/**
 * TransformBuilderSplit Component
 *
 * Split-workspace dialog for creating/editing data transforms.
 * Uses BuilderShell with emerald accent: config rail + code workspace + test strip.
 *
 * @module automation
 */

import { useCallback, useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Code } from 'lucide-react'
import { api } from '@/lib/api'
import { cn } from '@/lib/utils'
import { Button } from '@/components/ui/button'
import type { TransformScope } from '@/types'
import { BuilderShell } from './dialog/BuilderShell'
import { CODE_TEMPLATES } from './transform-builder/templates'
import { TransformConfigSidebar } from './transform-builder/TransformConfigSidebar'
import { TransformWorkspace } from './transform-builder/TransformWorkspace'
import type {
  DeviceMetricDescriptor,
  ScopeType,
  SelectedExtensionSource,
  TestPreviewState,
  TransformBuilderProps,
  TransformFormErrors,
} from './transform-builder/types'

export function TransformBuilder({
  open,
  onOpenChange,
  transform,
  devices,
  deviceTypes: deviceTypesProp,
  onSave,
}: TransformBuilderProps) {
  const { t } = useTranslation(['automation', 'common'])
  const isEditMode = !!transform

  const [name, setName] = useState('')
  const [description, setDescription] = useState('')
  const [enabled, setEnabled] = useState(true)
  const [scopeType, setScopeType] = useState<ScopeType>('global')
  const [scopeValue, setScopeValue] = useState('')
  const [outputPrefix, setOutputPrefix] = useState('transform')
  const [jsCode, setJsCode] = useState('')
  const [selectedExtensionSources, setSelectedExtensionSources] = useState<
    SelectedExtensionSource[]
  >([])
  const [testInput, setTestInput] = useState('')
  const [testPreview, setTestPreview] = useState<TestPreviewState | null>(null)
  const [testError, setTestError] = useState('')
  const [testRunning, setTestRunning] = useState(false)
  const [deviceTypeMetrics, setDeviceTypeMetrics] = useState<DeviceMetricDescriptor[] | null>(null)
  const [formErrors, setFormErrors] = useState<TransformFormErrors>({})

  const deviceTypes = useMemo(() => {
    if (deviceTypesProp && deviceTypesProp.length > 0) {
      return deviceTypesProp.map((dt) => dt.device_type)
    }
    return Array.from(
      new Set(devices.map((d) => d.device_type).filter((dt): dt is string => Boolean(dt))),
    )
  }, [deviceTypesProp, devices])

  const scopeOptions: Array<{ value: string; label: string }> = useMemo(() => {
    if (scopeType === 'device_type') {
      return deviceTypes.map((dt) => ({ value: dt, label: dt }))
    }
    if (scopeType === 'device') {
      return devices.map((d) => ({ value: d.id, label: d.name }))
    }
    return []
  }, [scopeType, deviceTypes, devices])

  const handleScopeTypeChange = useCallback(
    (nextScopeType: ScopeType) => {
      setScopeType(nextScopeType)
      if (transform) return
      if (nextScopeType === 'device_type') {
        setScopeValue(deviceTypes[0] || '')
      } else if (nextScopeType === 'device') {
        setScopeValue(devices[0]?.id || '')
      } else {
        setScopeValue('')
      }
    },
    [transform, deviceTypes, devices],
  )

  useEffect(() => {
    const fetchMetrics = async () => {
      if (scopeType === 'device_type' && scopeValue) {
        try {
          const deviceTypeData = await api.getDeviceType(scopeValue)
          setDeviceTypeMetrics(deviceTypeData.metrics || null)
        } catch {
          setDeviceTypeMetrics(null)
        }
      } else if (scopeType === 'device' && scopeValue) {
        try {
          const device = await api.getDevice(scopeValue)
          if (device.device_type) {
            try {
              const deviceTypeData = await api.getDeviceType(device.device_type)
              setDeviceTypeMetrics(deviceTypeData.metrics || null)
            } catch {
              setDeviceTypeMetrics(null)
            }
          } else {
            setDeviceTypeMetrics(null)
          }
        } catch {
          setDeviceTypeMetrics(null)
        }
      } else {
        setDeviceTypeMetrics(null)
      }
    }

    const timeoutId = setTimeout(fetchMetrics, 300)
    return () => clearTimeout(timeoutId)
  }, [scopeType, scopeValue])

  const resetForm = useCallback(() => {
    setName('')
    setDescription('')
    setEnabled(true)
    setScopeType('global')
    setScopeValue('')
    setOutputPrefix('transform')
    setJsCode('')
    setSelectedExtensionSources([])
    setTestInput('')
    setTestPreview(null)
    setTestError('')
    setDeviceTypeMetrics(null)
    setFormErrors({})
  }, [])

  useEffect(() => {
    if (!open) return
    if (transform) {
      setName(transform.name)
      setDescription(transform.description || '')
      setEnabled(transform.enabled)
      setOutputPrefix(transform.output_prefix ?? 'transform')
      setJsCode(transform.js_code || '')

      if (transform.scope === 'global') {
        setScopeType('global')
        setScopeValue('')
      } else if (typeof transform.scope === 'object') {
        if ('device_type' in transform.scope) {
          setScopeType('device_type')
          setScopeValue(transform.scope.device_type || '')
        } else if ('device' in transform.scope) {
          setScopeType('device')
          setScopeValue(transform.scope.device || '')
        }
      }
      setSelectedExtensionSources([])
    } else {
      resetForm()
    }
  }, [open, transform, resetForm])

  const handleApplyTemplate = useCallback((templateCode: string) => {
    setJsCode(templateCode)
  }, [])

  const handleInsertVariable = useCallback(
    (variable: string) => {
      const insertion =
        jsCode.length > 0 && !jsCode.endsWith(' ') && !jsCode.endsWith('\n')
          ? ` ${variable}`
          : variable
      setJsCode(jsCode + insertion)
    },
    [jsCode],
  )

  const handleTestCode = useCallback(async () => {
    if (!jsCode.trim()) return

    setTestRunning(true)
    setTestPreview(null)
    setTestError('')

    try {
      const inputData: Record<string, unknown> = testInput.trim()
        ? JSON.parse(testInput)
        : { temperature: 25, humidity: 60 }

      if (selectedExtensionSources.length > 0) {
        const extensions: Record<string, Record<string, Record<string, unknown>>> = {}
        inputData.extensions = extensions
        for (const source of selectedExtensionSources) {
          if (!extensions[source.extension_id]) {
            extensions[source.extension_id] = {}
          }
          if (!extensions[source.extension_id][source.command]) {
            extensions[source.extension_id][source.command] = {}
          }
          switch (source.data_type) {
            case 'integer':
              extensions[source.extension_id][source.command][source.field] = 42
              break
            case 'number':
              extensions[source.extension_id][source.command][source.field] = 42.5
              break
            case 'boolean':
              extensions[source.extension_id][source.command][source.field] = true
              break
            case 'string':
              extensions[source.extension_id][source.command][source.field] = 'sample'
              break
            default:
              extensions[source.extension_id][source.command][source.field] = null
          }
        }
      }

      const result = await api.testTransformCode({
        code: jsCode,
        input_data: inputData,
        output_prefix: outputPrefix,
      })

      setTestPreview({
        outputText: JSON.stringify(result.output_with_prefix || result.output, null, 2),
        metrics: result.metrics ?? [],
        count: result.count ?? (result.metrics?.length ?? 0),
        unverified: result.unverified ?? [],
        warnings: result.warnings ?? [],
        codeSuccess: true,
      })
    } catch (err) {
      setTestError(err instanceof Error ? err.message : String(err))
    } finally {
      setTestRunning(false)
    }
  }, [jsCode, testInput, outputPrefix, selectedExtensionSources])

  const handleSave = useCallback(() => {
    if (!name.trim()) return

    const scope: TransformScope = (() => {
      switch (scopeType) {
        case 'global':
          return 'global' as const
        case 'device_type':
          return { device_type: scopeValue }
        case 'device':
          return { device: scopeValue }
      }
    })()

    let finalDescription = description
    if (selectedExtensionSources.length > 0) {
      const sourcesInfo = selectedExtensionSources.map((s) => ({
        ext: s.extension_id,
        cmd: s.command,
        field: s.field,
      }))
      finalDescription = finalDescription
        ? `${finalDescription}\n\nExtension sources: ${JSON.stringify(sourcesInfo)}`
        : `Extension sources: ${JSON.stringify(sourcesInfo)}`
    }

    onSave({
      name,
      description: finalDescription,
      enabled,
      scope,
      js_code: jsCode,
      output_prefix: outputPrefix,
      complexity: jsCode.split('\n').length > 10 ? 3 : 2,
    })
  }, [
    name,
    description,
    enabled,
    scopeType,
    scopeValue,
    jsCode,
    outputPrefix,
    selectedExtensionSources,
    onSave,
  ])

  const statusIndicator = (
    <div className="flex items-center gap-2">
      <span
        className={cn(
          'inline-block w-2 h-2 rounded-full',
          enabled ? 'bg-success' : 'bg-muted-foreground',
        )}
      />
      <span className="text-xs text-muted-foreground">
        {enabled
          ? t('automation:transformBuilder.enabled')
          : t('automation:transformBuilder.disabled')}
      </span>
    </div>
  )

  return (
    <BuilderShell
      open={open}
      onOpenChange={onOpenChange}
      accent="emerald"
      title={
        isEditMode
          ? t('automation:transformBuilder.editTitle')
          : t('automation:transformBuilder.title')
      }
      icon={<Code className="h-5 w-5" />}
      statusIndicator={statusIndicator}
      config={
        <TransformConfigSidebar
          name={name}
          onNameChange={setName}
          description={description}
          onDescriptionChange={setDescription}
          scopeType={scopeType}
          onScopeTypeChange={handleScopeTypeChange}
          scopeValue={scopeValue}
          onScopeValueChange={setScopeValue}
          scopeOptions={scopeOptions}
          outputPrefix={outputPrefix}
          onOutputPrefixChange={setOutputPrefix}
          enabled={enabled}
          onEnabledChange={setEnabled}
          formErrors={formErrors}
          t={t}
        />
      }
      workspace={
        <TransformWorkspace
          jsCode={jsCode}
          onCodeChange={setJsCode}
          templates={CODE_TEMPLATES}
          onApplyTemplate={handleApplyTemplate}
          deviceTypeMetrics={deviceTypeMetrics}
          extensionSources={selectedExtensionSources}
          onExtensionSourcesChange={setSelectedExtensionSources}
          onInsertVariable={handleInsertVariable}
          formErrors={formErrors}
          testInput={testInput}
          onTestInputChange={setTestInput}
          testPreview={testPreview}
          testError={testError}
          testRunning={testRunning}
          onTest={handleTestCode}
          onClearTest={() => {
            setTestPreview(null)
            setTestError('')
          }}
          t={t}
        />
      }
      footer={
        <Button onClick={handleSave} disabled={!name.trim()}>
          {t('automation:transformBuilder.save')}
        </Button>
      }
      mobileConfigLabel={t('automation:transformBuilder.basicInfo')}
    />
  )
}
