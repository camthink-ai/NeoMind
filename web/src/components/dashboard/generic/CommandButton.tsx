/**
 * Command Button Component (Upgraded with direct control modes)
 *
 * Supports:
 * - 'dialog' (default, backward compatible): opens ParameterForm dialog
 * - 'switch': inline boolean/toggle switch sending command immediately
 * - 'slider': inline range slider committing value on release
 * - 'segmented': inline 2-4 preset buttons for mode/level selection
 *
 * Automatically enforces ShareModeContext read-only permissions.
 */

import { Power, Lightbulb, Fan, Lock, Play, ChevronRight, Loader2 } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { useState, useCallback, useEffect, useMemo } from 'react'
import { cn } from '@/lib/utils'
import { findDevice } from '@/lib/deviceUtils'
import type { DataSource } from '@/types/dashboard'
import { getSourceId } from '@/types/dashboard'
import type { ParameterDefinition, ParameterGroup } from '@/types'
import { api } from '@/lib/api'
import { UnifiedFormDialog } from '@/components/dialog/UnifiedFormDialog'
import { ParameterForm } from '@/components/devices/ParameterForm'
import { seedCommandDefaults } from '@/components/devices/seedCommandDefaults'
import {
  prepareCommandParams,
  validateCommandParams,
} from '@/components/devices/commandParams'
import { mapJsonSchemaType } from '@/components/devices/parameterOptions'
import { Switch } from '@/components/ui/switch'
import { useToast } from '@/hooks/use-toast'
import { useDataSource } from '@/hooks/useDataSource'
import { latestValueSourceTransform } from '@/hooks/useDataSource/helpers'
import { useShareMode } from '@/components/dashboard/ShareModeContext'
import { dashboardCardBase, dashboardComponentSize } from '@/design-system/tokens/size'
import { useStore } from '@/store'

export type CommandControlMode = 'dialog' | 'switch' | 'slider' | 'segmented'

export interface CommandPresetOption {
  label: string
  value: string | number | boolean
}

export interface CommandButtonProps {
  // Command data source
  dataSource?: DataSource

  // Optional live state readback source for switch / slider / segmented
  stateDataSource?: DataSource

  // Direct inline control modes (default 'dialog' preserves legacy behavior)
  controlMode?: CommandControlMode
  paramName?: string
  onValue?: unknown
  offValue?: unknown
  min?: number
  max?: number
  step?: number
  unit?: string
  presets?: CommandPresetOption[]

  // Display
  title?: string
  label?: string
  size?: 'sm' | 'md' | 'lg'

  // Edit mode - disable click when editing dashboard
  editMode?: boolean

  disabled?: boolean
  className?: string
}

function getIconForTitle(title?: string): React.ComponentType<{ className?: string }> {
  if (!title) return Power
  const lower = title.toLowerCase()
  if (lower.includes('light') || lower.includes('lamp')) return Lightbulb
  if (lower.includes('fan')) return Fan
  if (lower.includes('lock')) return Lock
  return Power
}

function coerceBooleanState(raw: unknown, onValue: unknown, offValue: unknown): boolean {
  if (raw === onValue) return true
  if (raw === offValue) return false
  if (typeof raw === 'boolean') return raw
  if (typeof raw === 'number') return raw !== 0
  if (typeof raw === 'string') {
    const s = raw.trim().toLowerCase()
    return s === 'true' || s === 'on' || s === '1'
  }
  return false
}

export function CommandButton({
  dataSource,
  stateDataSource,
  controlMode = 'dialog',
  paramName = 'value',
  onValue = true,
  offValue = false,
  min = 0,
  max = 100,
  step = 1,
  unit = '',
  presets,
  title,
  size = 'md',
  editMode = false,
  disabled = false,
  className,
}: CommandButtonProps) {
  const { t } = useTranslation('dashboardComponents')
  const { toast } = useToast()
  const { isShared, allowInteractive } = useShareMode()
  const isReadOnly = isShared && !allowInteractive

  // Dialog and parameter states (dialog mode)
  const [dialogOpen, setDialogOpen] = useState(false)
  const [commandParams, setCommandParams] = useState<Record<string, unknown>>({})
  const [parameterDefinitions, setParameterDefinitions] = useState<ParameterDefinition[]>([])
  const [parameterGroups, setParameterGroups] = useState<ParameterGroup[]>([])
  const [commandDisplayName, setCommandDisplayName] = useState<string>('')
  const [loadingParams, setLoadingParams] = useState(false)
  const [sending, setSending] = useState(false)

  // Live state readback when stateDataSource is bound
  const { data: stateReadback } = useDataSource<unknown>(stateDataSource, {
    sourceTransform: latestValueSourceTransform,
  })

  // Local optimistic state for direct inline modes
  const [localBoolState, setLocalBoolState] = useState(false)
  const [sliderValue, setSliderValue] = useState<number>(min)
  const [activePreset, setActivePreset] = useState<unknown>(undefined)

  useEffect(() => {
    if (stateReadback === undefined || stateReadback === null || stateReadback === '-') return
    const raw =
      typeof stateReadback === 'object' && 'value' in (stateReadback as Record<string, unknown>)
        ? (stateReadback as Record<string, unknown>).value
        : stateReadback
    setLocalBoolState(coerceBooleanState(raw, onValue, offValue))
    if (typeof raw === 'number' && Number.isFinite(raw)) {
      setSliderValue(raw)
    } else if (typeof raw === 'string' && /^-?\d+(\.\d+)?$/.test(raw.trim())) {
      setSliderValue(Number(raw))
    }
    setActivePreset(raw)
  }, [stateReadback, onValue, offValue])

  const isDeviceCommand = dataSource?.type === 'command'
  const isExtensionCommand = dataSource?.type === 'extension-command'
  const hasCommand = isDeviceCommand || isExtensionCommand

  const deviceId = isDeviceCommand ? getSourceId(dataSource!) : undefined
  const commandName = isDeviceCommand ? (dataSource?.command || 'setValue') : undefined

  const extensionId = isExtensionCommand ? dataSource?.extensionId : undefined
  const extensionCommand = isExtensionCommand ? dataSource?.extensionCommand : undefined

  // Fetch command parameters when dialog opens
  useEffect(() => {
    if (!dialogOpen || controlMode !== 'dialog') return

    const fetchCommandParams = async () => {
      setLoadingParams(true)
      try {
        if (isDeviceCommand && deviceId) {
          const response = await api.getDeviceCurrent(deviceId)
          const commandDef = response.commands?.find((c: any) => c.name === commandName)
          if (commandDef) {
            const params: ParameterDefinition[] = commandDef.parameters || []
            setParameterDefinitions(params)
            setParameterGroups(commandDef.parameter_groups || [])
            setCommandDisplayName(commandDef.display_name || commandDef.name)
            setCommandParams(seedCommandDefaults(params))
          }
        } else if (isExtensionCommand && extensionId && extensionCommand) {
          const extensions = await api.listExtensions()
          const ext = extensions.find(e => e.id === extensionId)
          if (ext) {
            const cmd = ext.commands?.find(c => c.id === extensionCommand)
            if (cmd) {
              const params = cmd.input_schema?.properties || {}
              const required = (cmd.input_schema?.required as string[]) || []
              const paramDefs: ParameterDefinition[] = Object.entries(params).map(([name, schema]: [string, any]) => ({
                name,
                display_name: schema.title || name,
                help_text: schema.description,
                data_type: mapJsonSchemaType(schema.type || 'string'),
                required: required.includes(name),
                default_value: schema.default,
                min: schema.minimum,
                max: schema.maximum,
                allowed_values: schema.enum,
              }))
              setParameterDefinitions(paramDefs)
              setParameterGroups([])
              setCommandDisplayName(cmd.display_name || cmd.id)
              setCommandParams(seedCommandDefaults(paramDefs))
            }
          }
        }
      } catch (error) {
        console.error('[CommandButton] Failed to fetch command parameters:', error)
      } finally {
        setLoadingParams(false)
      }
    }

    fetchCommandParams()
  }, [dialogOpen, controlMode, isDeviceCommand, isExtensionCommand, deviceId, commandName, extensionId, extensionCommand])

  const dispatchPayload = useCallback(
    async (payload: Record<string, unknown>) => {
      if (isDeviceCommand && deviceId && commandName) {
        const res = await api.sendCommand(deviceId, commandName, payload)
        toast({
          title: t('commandButton.commandSent'),
          description: res.delivery_note || t('commandButton.commandSentDesc'),
        })
      } else if (isExtensionCommand && extensionId && extensionCommand) {
        await api.invokeExtension(extensionId, extensionCommand, payload)
        toast({
          title: t('commandButton.commandSent'),
          description: t('commandButton.commandSentDesc'),
        })
      }
    },
    [isDeviceCommand, deviceId, commandName, isExtensionCommand, extensionId, extensionCommand, toast, t]
  )

  const handleClick = () => {
    if (editMode || isReadOnly || disabled || sending || !hasCommand) return
    setDialogOpen(true)
  }

  const handleConfirmSend = async () => {
    if (!hasCommand || loadingParams) return

    const validated = validateCommandParams(parameterDefinitions, commandParams)
    if (!validated.ok) {
      toast({
        title: t('commandButton.commandFailed'),
        description: validated.errors.map((e) => e.message).join('\n'),
        variant: 'destructive',
      })
      return
    }

    const payload = prepareCommandParams(parameterDefinitions, commandParams)
    setSending(true)
    try {
      await dispatchPayload(payload)
      setDialogOpen(false)
      setCommandParams({})
    } catch (err) {
      const errorMessage = err instanceof Error ? err.message : 'Command failed'
      toast({
        title: t('commandButton.commandFailed'),
        description: errorMessage,
        variant: 'destructive',
      })
    } finally {
      setSending(false)
    }
  }

  const handleDirectSwitchToggle = async (checked: boolean) => {
    if (editMode || isReadOnly || disabled || sending || !hasCommand) return
    const prev = localBoolState
    setLocalBoolState(checked)
    setSending(true)
    try {
      const payload = paramName ? { [paramName]: checked ? onValue : offValue } : {}
      await dispatchPayload(payload)
    } catch (err) {
      setLocalBoolState(prev)
      toast({
        title: t('commandButton.commandFailed'),
        description: err instanceof Error ? err.message : 'Command failed',
        variant: 'destructive',
      })
    } finally {
      setSending(false)
    }
  }

  const handleSliderCommit = async (nextValue: number) => {
    if (editMode || isReadOnly || disabled || sending || !hasCommand) return
    setSending(true)
    try {
      await dispatchPayload({ [paramName || 'value']: nextValue })
    } catch (err) {
      toast({
        title: t('commandButton.commandFailed'),
        description: err instanceof Error ? err.message : 'Command failed',
        variant: 'destructive',
      })
    } finally {
      setSending(false)
    }
  }

  const handlePresetClick = async (val: string | number | boolean) => {
    if (editMode || isReadOnly || disabled || sending || !hasCommand) return
    const prev = activePreset
    setActivePreset(val)
    setSending(true)
    try {
      await dispatchPayload({ [paramName || 'value']: val })
    } catch (err) {
      setActivePreset(prev)
      toast({
        title: t('commandButton.commandFailed'),
        description: err instanceof Error ? err.message : 'Command failed',
        variant: 'destructive',
      })
    } finally {
      setSending(false)
    }
  }

  const updateParameter = (name: string, value: unknown) => {
    setCommandParams(prev => ({
      ...prev,
      [name]: value,
    }))
  }

  const hasGroups = parameterGroups.length > 0
  const config = dashboardComponentSize[size]
  const Icon = getIconForTitle(title)

  const storeDeviceName = useStore(useCallback(
    (state) => {
      if (!isDeviceCommand || !deviceId) return null
      const device = findDevice(state.devices, deviceId)
      return device?.name || null
    },
    [isDeviceCommand, deviceId]
  ))

  const buttonLabel = title || t('commandButton.defaultLabel')
  const buttonSubtext = isReadOnly
    ? t('sharedDashboard.readOnly')
    : isDeviceCommand
      ? (storeDeviceName || t('commandButton.deviceCommand'))
      : isExtensionCommand
        ? (extensionCommand || t('commandButton.extensionCommand'))
        : t('commandButton.notConfigured')

  const isDisabled = disabled || sending || !hasCommand || editMode || isReadOnly

  const presetList = useMemo<CommandPresetOption[]>(() => {
    if (presets && presets.length > 0) return presets.slice(0, 4)
    return [
      { label: 'Low', value: 'low' },
      { label: 'Med', value: 'medium' },
      { label: 'High', value: 'high' },
    ]
  }, [presets])

  if (controlMode === 'switch') {
    return (
      <div
        className={cn(
          dashboardCardBase,
          'flex-row items-center justify-between',
          config.contentGap,
          config.padding,
          (disabled || !hasCommand || isReadOnly) && 'opacity-70',
          className
        )}
      >
        <div className="flex items-center gap-2.5 min-w-0">
          <div
            className={cn(
              'flex items-center justify-center shrink-0 rounded-full',
              config.iconContainer,
              localBoolState ? 'bg-primary text-primary-foreground' : 'bg-muted text-muted-foreground'
            )}
          >
            {sending ? <Loader2 className={cn(config.iconSize, 'animate-spin')} /> : <Icon className={config.iconSize} />}
          </div>
          <div className="min-w-0">
            <div className={cn('font-medium text-foreground truncate', config.titleText)}>{buttonLabel}</div>
            <div className={cn('text-muted-foreground truncate', config.labelText)}>{buttonSubtext}</div>
          </div>
        </div>
        <Switch
          aria-label={buttonLabel}
          checked={localBoolState}
          disabled={isDisabled}
          onCheckedChange={(checked) => {
            void handleDirectSwitchToggle(checked)
          }}
        />
      </div>
    )
  }

  if (controlMode === 'slider') {
    return (
      <div
        className={cn(
          dashboardCardBase,
          'flex-col justify-center gap-2',
          config.padding,
          (disabled || !hasCommand || isReadOnly) && 'opacity-70',
          className
        )}
      >
        <div className="flex items-center justify-between gap-2 min-w-0">
          <span className={cn('font-medium text-foreground truncate', config.titleText)}>{buttonLabel}</span>
          <span className="text-xs font-semibold tabular-nums text-primary shrink-0">
            {sliderValue}
            {unit ? ` ${unit}` : ''}
          </span>
        </div>
        <input
          type="range"
          aria-label={buttonLabel}
          min={min}
          max={max}
          step={step}
          value={sliderValue}
          disabled={isDisabled}
          onChange={(e) => setSliderValue(Number(e.target.value))}
          onMouseUp={() => { void handleSliderCommit(sliderValue) }}
          onTouchEnd={() => { void handleSliderCommit(sliderValue) }}
          onKeyUp={() => { void handleSliderCommit(sliderValue) }}
          className="w-full accent-primary cursor-pointer disabled:cursor-not-allowed"
        />
      </div>
    )
  }

  if (controlMode === 'segmented') {
    return (
      <div
        className={cn(
          dashboardCardBase,
          'flex-col justify-center gap-2',
          config.padding,
          (disabled || !hasCommand || isReadOnly) && 'opacity-70',
          className
        )}
      >
        <div className="flex items-center justify-between gap-2 min-w-0">
          <span className={cn('font-medium text-foreground truncate', config.titleText)}>{buttonLabel}</span>
          {sending && <Loader2 className="h-3.5 w-3.5 animate-spin text-muted-foreground shrink-0" />}
        </div>
        <div className="grid gap-1" style={{ gridTemplateColumns: `repeat(${presetList.length}, minmax(0, 1fr))` }}>
          {presetList.map((preset) => {
            const active = activePreset === preset.value
            return (
              <button
                key={`${preset.label}-${String(preset.value)}`}
                type="button"
                disabled={isDisabled}
                onClick={() => {
                  void handlePresetClick(preset.value)
                }}
                className={cn(
                  'rounded-md border px-2 py-1 text-xs font-medium truncate transition-colors',
                  active
                    ? 'border-primary bg-primary text-primary-foreground'
                    : 'border-border bg-muted text-foreground hover:bg-accent',
                  isDisabled && 'cursor-not-allowed opacity-60'
                )}
              >
                {preset.label}
              </button>
            )
          })}
        </div>
      </div>
    )
  }

  // Default 'dialog' mode
  return (
    <>
      <button
        onClick={handleClick}
        disabled={isDisabled}
        className={cn(
          dashboardCardBase,
          'flex-row items-center',
          config.contentGap,
          config.padding,
          'transition-all duration-normal',
          'relative overflow-hidden group',
          !isDisabled && 'hover:shadow-md hover:bg-accent',
          isDisabled && 'opacity-50 cursor-not-allowed',
          editMode && 'pointer-events-none',
          className
        )}
      >
        <div className={cn(
          'flex items-center justify-center shrink-0 rounded-full transition-all duration-slow',
          config.iconContainer,
          'bg-primary text-primary-foreground shadow-md',
        )}>
          <Play className={cn(config.iconSize, 'fill-current')} />
        </div>

        <div className="flex flex-col min-w-0 flex-1 text-left">
          <span className={cn('font-medium text-foreground truncate', config.titleText)}>
            {buttonLabel}
          </span>
          <span className={cn('text-muted-foreground', config.labelText)}>
            {buttonSubtext}
          </span>
        </div>

        <ChevronRight className={cn(
          'h-4 w-4 text-muted-foreground transition-transform duration-normal',
          !isDisabled && 'group-hover:translate-x-0.5'
        )} />

        {sending && (
          <span className="absolute top-3 right-3 w-2 h-2 rounded-full bg-warning animate-pulse" />
        )}

        {!hasCommand && (
          <span className="absolute top-3 right-3 w-2 h-2 rounded-full bg-warning" title={t('commandButton.noCommandConfig')} />
        )}
      </button>

      <UnifiedFormDialog
        open={dialogOpen}
        onOpenChange={setDialogOpen}
        title={title || commandDisplayName || t('commandButton.sendCommand')}
        icon={<Icon className="h-5 w-5" />}
        width="sm"
        loading={loadingParams}
        isSubmitting={sending}
        onSubmit={handleConfirmSend}
        submitLabel={sending ? t('commandButton.sending') : t('commandButton.send')}
        submitDisabled={loadingParams}
      >
        <div className="space-y-4">
          {!loadingParams && (
            <ParameterForm
              parameters={parameterDefinitions}
              groups={parameterGroups}
              values={commandParams}
              onChange={updateParameter}
              hideDefault={false}
              grouped={hasGroups}
            />
          )}
        </div>
      </UnifiedFormDialog>
    </>
  )
}

/** @deprecated Use CommandButton instead */
export const ToggleSwitch = CommandButton
