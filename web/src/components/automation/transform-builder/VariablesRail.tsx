import { useEffect, useMemo, useState } from 'react'
import { Database, Puzzle, Zap } from 'lucide-react'
import { api } from '@/lib/api'
import { cn } from '@/lib/utils'
import { useIsMobile } from '@/hooks/useMobile'
import { Badge } from '@/components/ui/badge'
import { LoadingState } from '@/components/shared/LoadingState'
import type { ExtensionDataSourceInfo, ExtensionDataType } from '@/types'
import { ExtensionSourcesPopover } from './ExtensionSourcesPopover'
import { extractParametersFromSchema, getTypeColor, getTypeIcon } from './templates'
import type {
  DeviceMetricDescriptor,
  ExtensionCommandInfo,
  ExtensionDataSourceGroup,
  SelectedExtensionSource,
  TransformTranslateFn,
} from './types'

interface VariablesRailProps {
  deviceTypeMetrics?: DeviceMetricDescriptor[]
  extensionSources: SelectedExtensionSource[]
  onExtensionSourcesChange: (sources: SelectedExtensionSource[]) => void
  onInsertVariable: (variable: string) => void
  t: TransformTranslateFn
}

export function VariablesRail({
  deviceTypeMetrics,
  extensionSources,
  onExtensionSourcesChange,
  onInsertVariable,
  t,
}: VariablesRailProps) {
  const isMobile = useIsMobile()
  const [extensions, setExtensions] = useState<ExtensionDataSourceGroup[]>([])
  const [extensionCommands, setExtensionCommands] = useState<ExtensionCommandInfo[]>([])
  const [loadingExtensions, setLoadingExtensions] = useState(true)
  const [extensionPopoverOpen, setExtensionPopoverOpen] = useState(false)
  const [varTab, setVarTab] = useState<'device' | 'extension' | 'actions'>('device')

  useEffect(() => {
    const fetchSources = async () => {
      setLoadingExtensions(true)
      try {
        const [allSources, extList] = await Promise.all([
          api.listAllDataSources(),
          api.listExtensions(),
        ])

        const extSources = allSources.filter(
          (source): source is ExtensionDataSourceInfo => 'extension_id' in source,
        )

        const groups: Record<string, ExtensionDataSourceGroup> = {}
        for (const source of extSources) {
          const key = source.extension_id
          if (!groups[key]) {
            const ext = extList.find((e) => e.id === source.extension_id)
            groups[key] = {
              extension_id: source.extension_id,
              extension_name: ext?.name || source.extension_id,
              commands: [],
            }
          }

          const cmdKey = source.command || 'metrics'
          let cmdGroup = groups[key].commands.find((c) => c.command === cmdKey)
          if (!cmdGroup) {
            cmdGroup = {
              command: cmdKey,
              command_display_name: 'Metrics',
              fields: [],
            }
            groups[key].commands.push(cmdGroup)
          }

          cmdGroup.fields.push({
            field: source.field,
            display_name: source.display_name,
            data_type: source.data_type as ExtensionDataType,
            unit: source.unit,
          })
        }

        setExtensions(Object.values(groups))

        const commands: ExtensionCommandInfo[] = []
        for (const ext of extList) {
          for (const cmd of ext.commands || []) {
            if (cmd.id === 'metrics' || cmd.id === 'get_current') {
              continue
            }

            const parameters = extractParametersFromSchema(cmd.input_schema)
            commands.push({
              extension_id: ext.id,
              extension_name: ext.name,
              command_id: cmd.id,
              command_name: cmd.id,
              display_name: cmd.display_name || cmd.id,
              description: cmd.description || '',
              parameters,
            })
          }
        }
        setExtensionCommands(commands)
      } catch (err) {
        console.error('Failed to load extension data sources:', err)
      } finally {
        setLoadingExtensions(false)
      }
    }

    fetchSources()
  }, [])

  const isSourceSelected = (extId: string, field: string) =>
    extensionSources.some((s) => s.extension_id === extId && s.field === field)

  const toggleSource = (
    extId: string,
    extName: string,
    field: string,
    display: string,
    dataType: ExtensionDataType,
    unit: string | undefined,
  ) => {
    const key = `${extId}/${field}`
    if (isSourceSelected(extId, field)) {
      onExtensionSourcesChange(
        extensionSources.filter((s) => `${s.extension_id}/${s.field}` !== key),
      )
    } else {
      onExtensionSourcesChange([
        ...extensionSources,
        {
          extension_id: extId,
          extension_name: extName,
          command: 'metrics',
          command_display_name: 'Metrics',
          field,
          display_name: display,
          data_type: dataType,
          unit,
        },
      ])
    }
  }

  const handleInvokeCommand = (cmdInfo: ExtensionCommandInfo) => {
    let paramsCode = '  data: input'
    if (cmdInfo.parameters.length > 0) {
      const otherParams = cmdInfo.parameters
        .filter((p) => p.name !== 'data')
        .map((p) => {
          const comment = p.required
            ? ''
            : ` // optional${p.description ? ` - ${p.description}` : ''}`
          const value =
            p.default_value !== undefined
              ? JSON.stringify(p.default_value)
              : `/* ${p.display_name} */`
          return `\n  ${p.name}: ${value},${comment}`
        })
        .join('')
      if (otherParams) {
        paramsCode += ',' + otherParams
      }
    }

    const hasParams = cmdInfo.parameters.length > 0
    const resultParam = hasParams ? 'result' : '{ processed: true }'
    const codeTemplate = `// Call ${cmdInfo.extension_name}: ${cmdInfo.display_name}\n// ${cmdInfo.description || 'Execute extension command'}\nconst ${resultParam} = extensions_invoke('${cmdInfo.extension_id}', '${cmdInfo.command_name}', {\n${paramsCode}\n})\n\nreturn ${resultParam}`

    onInsertVariable(codeTemplate)
  }

  const groupedExtensions = useMemo(() => {
    const groups: Record<string, Record<string, SelectedExtensionSource[]>> = {}
    for (const source of extensionSources) {
      if (!groups[source.extension_id]) {
        groups[source.extension_id] = {}
      }
      if (!groups[source.extension_id][source.command]) {
        groups[source.extension_id][source.command] = []
      }
      groups[source.extension_id][source.command].push(source)
    }
    return groups
  }, [extensionSources])

  if (loadingExtensions) {
    return (
      <div className="h-full min-h-0 w-full">
        <LoadingState variant="page" />
      </div>
    )
  }

  const deviceCount = deviceTypeMetrics?.length || 0
  const tabs: Array<{ id: 'device' | 'extension' | 'actions'; label: string; count: number }> = [
    { id: 'device', label: t('automation:transformBuilder.device'), count: deviceCount },
    {
      id: 'extension',
      label: t('automation:transformBuilder.extension'),
      count: extensionSources.length,
    },
    ...(extensionCommands.length > 0
      ? [
          {
            id: 'actions' as const,
            label: t('automation:transformBuilder.extensionActions'),
            count: extensionCommands.length,
          },
        ]
      : []),
  ]
  const activeTab = tabs.some((tab) => tab.id === varTab) ? varTab : 'device'

  return (
    <div className="flex h-full min-h-0 w-full flex-col">
      <div className="shrink-0 border-b border-border p-2">
        <div
          className={cn(
            'grid gap-1 rounded-lg bg-muted-30 p-1',
            tabs.length > 2 ? 'grid-cols-3' : 'grid-cols-2',
          )}
        >
          {tabs.map((tab) => (
            <button
              key={tab.id}
              type="button"
              onClick={() => setVarTab(tab.id)}
              className={cn(
                'flex h-8 min-w-0 items-center justify-center gap-1 overflow-hidden rounded-md px-1.5 text-xs font-medium whitespace-nowrap',
                activeTab === tab.id
                  ? 'bg-card text-foreground'
                  : 'text-muted-foreground hover:text-foreground',
              )}
            >
              <span className="min-w-0 truncate">{tab.label}</span>
              {tab.count > 0 && (
                <span className="shrink-0 tabular-nums text-muted-foreground">{tab.count}</span>
              )}
            </button>
          ))}
        </div>
      </div>

      <div
        className={cn(
          'flex min-h-0 flex-1 flex-col overflow-x-hidden overflow-y-auto',
          isMobile ? 'p-3' : 'p-2',
        )}
      >
        {activeTab === 'device' && (
          <>
            {deviceTypeMetrics && deviceTypeMetrics.length > 0 ? (
              <div className={cn('space-y-1', isMobile ? 'space-y-2' : '')}>
                {deviceTypeMetrics.map((metric, idx) => (
                  <div
                    key={idx}
                    className={cn(
                      'flex cursor-pointer items-center justify-between rounded-md hover:bg-muted',
                      isMobile ? 'px-3 py-2.5' : 'px-2 py-2',
                    )}
                    onClick={() => {
                      const safePath = metric.name.split('.').join('?.')
                      onInsertVariable(`input.${safePath}`)
                    }}
                  >
                    <div className="flex items-center gap-2 min-w-0 flex-1">
                      <code
                        className={cn(
                          'truncate font-mono text-foreground',
                          isMobile ? 'text-sm' : 'text-xs',
                        )}
                      >
                        {metric.name}
                      </code>
                      {metric.display_name && metric.display_name !== metric.name && (
                        <span
                          className={cn(
                            'text-muted-foreground truncate',
                            isMobile ? 'text-sm' : 'text-xs',
                          )}
                        >
                          {metric.display_name}
                        </span>
                      )}
                    </div>
                    <div className="flex items-center gap-1 flex-shrink-0">
                      {metric.unit && (
                        <span className={cn('text-muted-foreground', isMobile ? 'text-sm' : 'text-xs')}>
                          {metric.unit}
                        </span>
                      )}
                      <Badge
                        variant="outline"
                        className={cn(
                          'py-0',
                          isMobile ? 'h-7 px-2 text-sm' : 'h-5 px-1.5 text-xs',
                          getTypeColor(metric.data_type),
                        )}
                      >
                        {getTypeIcon(metric.data_type)}
                      </Badge>
                    </div>
                  </div>
                ))}
              </div>
            ) : (
              <div className="flex flex-1 flex-col items-center justify-center gap-2 px-4 py-8 text-center">
                <Database className="h-5 w-5 text-muted-foreground" />
                <p className="text-sm text-muted-foreground">
                  {t('automation:transformBuilder.noVariablesHint')}
                </p>
              </div>
            )}
          </>
        )}

        {activeTab === 'extension' && (
          <>
            {extensionSources.length > 0 ? (
              <div className={cn('space-y-2', isMobile ? 'space-y-3' : '')}>
                {Object.entries(groupedExtensions).map(([extId, commands]) => {
                  const extName =
                    extensionSources.find((s) => s.extension_id === extId)?.extension_name || extId
                  return (
                    <div
                      key={extId}
                      className="overflow-hidden rounded-lg border border-border bg-muted-30"
                    >
                      <div
                        className={cn(
                          'border-b border-border font-medium text-foreground',
                          isMobile ? 'px-4 py-2.5 text-sm' : 'px-2.5 py-1.5 text-xs',
                        )}
                      >
                        {extName}
                      </div>
                      <div className={cn('space-y-1', isMobile ? 'p-3' : 'p-1.5')}>
                        {Object.entries(commands).map(([cmd, fields]) => (
                          <div key={cmd}>
                            <div
                              className={cn(
                                'text-muted-foreground px-1 py-0.5',
                                isMobile ? 'text-sm' : 'text-xs',
                              )}
                            >
                              {cmd}
                            </div>
                            {fields.map((field, idx) => (
                              <div
                                key={idx}
                                className={cn(
                                  'flex cursor-pointer items-center justify-between rounded-md hover:bg-muted',
                                  isMobile ? 'px-3 py-2.5' : 'px-2 py-2',
                                )}
                                onClick={() =>
                                  onInsertVariable(`input.extensions?.${extId}?.${field.field}`)
                                }
                              >
                                <div className="flex items-center gap-2 min-w-0 flex-1">
                                  <code
                                    className={cn(
                                      'truncate font-mono text-foreground',
                                      isMobile ? 'text-sm' : 'text-xs',
                                    )}
                                  >
                                    {field.field}
                                  </code>
                                  {field.display_name !== field.field && (
                                    <span
                                      className={cn(
                                        'text-muted-foreground truncate',
                                        isMobile ? 'text-sm' : 'text-xs',
                                      )}
                                    >
                                      {field.display_name}
                                    </span>
                                  )}
                                </div>
                                <div className="flex items-center gap-1 flex-shrink-0">
                                  {field.unit && (
                                    <span
                                      className={cn(
                                        'text-muted-foreground',
                                        isMobile ? 'text-sm' : 'text-xs',
                                      )}
                                    >
                                      {field.unit}
                                    </span>
                                  )}
                                  <Badge
                                    variant="outline"
                                    className={cn(
                                      'py-0',
                                      isMobile ? 'h-7 px-2 text-sm' : 'h-5 px-1.5 text-xs',
                                      getTypeColor(field.data_type),
                                    )}
                                  >
                                    {getTypeIcon(field.data_type)}
                                  </Badge>
                                </div>
                              </div>
                            ))}
                          </div>
                        ))}
                      </div>
                    </div>
                  )
                })}
              </div>
            ) : (
              <div className="flex flex-1 flex-col items-center justify-center gap-2 px-4 py-8 text-center">
                <Puzzle className="h-5 w-5 text-muted-foreground" />
                <p className="text-sm text-muted-foreground">
                  {t('automation:transformBuilder.noSourcesSelectedHint')}
                </p>
              </div>
            )}
          </>
        )}

        {activeTab === 'actions' && (
          <>
            {extensionCommands.length > 0 ? (
              <div className={cn('space-y-1', isMobile ? 'space-y-2' : '')}>
                {extensionCommands.map((cmd, idx) => (
                  <div
                    key={idx}
                    className={cn(
                      'flex cursor-pointer items-center justify-between rounded-md hover:bg-muted',
                      isMobile ? 'px-3 py-2.5' : 'px-2 py-2',
                    )}
                    onClick={() => handleInvokeCommand(cmd)}
                    title={cmd.description || undefined}
                  >
                    <div className="flex items-center gap-2 min-w-0 flex-1">
                      <Zap
                        className={cn(
                          'shrink-0 text-muted-foreground',
                          isMobile ? 'h-4 w-4' : 'h-3.5 w-3.5',
                        )}
                      />
                      <div className="min-w-0 flex flex-col">
                        <code
                          className={cn(
                            'truncate font-mono text-foreground',
                            isMobile ? 'text-sm' : 'text-xs',
                          )}
                        >
                          {cmd.display_name}
                        </code>
                        <span
                          className={cn(
                            'text-muted-foreground truncate',
                            isMobile ? 'text-sm' : 'text-xs',
                          )}
                        >
                          {cmd.extension_name} · {cmd.command_id}
                          {cmd.parameters.length > 0 && (
                            <span className="text-muted-foreground">
                              {' '}
                              ({cmd.parameters.length} {t('automation:transformBuilder.params')})
                            </span>
                          )}
                        </span>
                      </div>
                    </div>
                    <Badge
                      variant="outline"
                      className={cn(
                        'shrink-0 py-0',
                        isMobile ? 'h-7 px-2 text-sm' : 'h-5 px-1.5 text-xs',
                      )}
                    >
                      {t('automation:transformBuilder.call')}
                    </Badge>
                  </div>
                ))}
              </div>
            ) : (
              <div className="flex flex-1 flex-col items-center justify-center gap-2 px-4 py-8 text-center">
                <Zap className="h-5 w-5 text-muted-foreground" />
                <p className="text-sm text-muted-foreground">
                  {t('automation:transformBuilder.noActionsHint')}
                </p>
              </div>
            )}
          </>
        )}
      </div>

      {activeTab === 'extension' && (
        <ExtensionSourcesPopover
          open={extensionPopoverOpen}
          onOpenChange={setExtensionPopoverOpen}
          extensions={extensions}
          extensionSources={extensionSources}
          onToggleSource={toggleSource}
          t={t}
        />
      )}
    </div>
  )
}
