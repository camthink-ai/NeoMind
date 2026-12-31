/**
 * Section 2 of the unified AgentEditor flow: Actions & Output.
 *
 * Covers:
 *   - ToolPolicy (disabled / scoped with tool chips + command allowlist / unrestricted)
 *   - ControlledActions (name, destination picker from device commands, idempotent, depends_on)
 *   - OutputContract (enabled toggle, publish switch, fields with name + description + depends_on)
 */
import { useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Braces, Check, ChevronDown, Cpu, Link2, Plus, Trash2, Zap } from 'lucide-react'
import { Button, IconButton } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Switch } from '@/components/ui/switch'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import { cn } from '@/lib/utils'
import type {
  AgentToolCatalogItem,
  ControlledAction,
  Device,
  DeviceMetricTarget,
  DeviceType,
  OperatorFieldType,
  OutputContract,
  OutputFieldV2,
  ToolPolicy,
} from '@/types'
import { normalizeToolPolicy } from './defaults'

function FieldValuesInput({
  values,
  placeholder,
  onChange,
}: {
  values: string[]
  placeholder: string
  onChange: (next: string[]) => void
}) {
  const [text, setText] = useState(() => values.join(', '))
  const serialized = values.join(', ')

  useEffect(() => {
    // Use the exact same deduplication normalization as `commit()` so typing a
    // new option sharing a prefix with an earlier option (e.g. `warn, warning`
    // or `L1, L10`) never gets erased mid-keystroke when it momentarily equals it.
    const parsedCurrent = text
      .split(/[,，]/)
      .map((s) => s.trim())
      .filter((v, idx, arr) => v.length > 0 && arr.indexOf(v) === idx)
      .join(', ')
    if (parsedCurrent !== serialized) {
      setText(serialized)
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [serialized])

  const commit = (raw: string) => {
    const parsed = raw
      .split(/[,，]/)
      .map((s) => s.trim())
      .filter((v, idx, arr) => v.length > 0 && arr.indexOf(v) === idx)
    onChange(parsed)
  }

  return (
    <Input
      value={text}
      onChange={(e) => {
        setText(e.target.value)
        commit(e.target.value)
      }}
      onBlur={() => setText(values.join(', '))}
      placeholder={placeholder}
      className="h-8 text-xs"
    />
  )
}

function DependsOnToggleButton({
  open,
  count,
  onClick,
}: {
  open: boolean
  count: number
  onClick: () => void
}) {
  const { t } = useTranslation('agents')
  return (
    <button
      type="button"
      onClick={onClick}
      aria-expanded={open}
      aria-label={t('editorV2.notifyUnified.advancedDependsOn')}
      title={t('editorV2.notifyUnified.dependsOnHint')}
      className={cn(
        'inline-flex h-8 shrink-0 items-center gap-1 rounded-md border px-2 text-nano transition-colors',
        open || count > 0
          ? 'border-primary bg-primary-light text-primary font-medium'
          : 'border-transparent text-muted-foreground hover:bg-muted-30 hover:text-foreground',
      )}
    >
      <Link2 className="h-3.5 w-3.5" />
      {count > 0 && <span className="font-mono">{count}</span>}
      <ChevronDown className={cn('h-3 w-3 transition-transform', open && 'rotate-180')} />
    </button>
  )
}

function DependsOnDrawer({
  selected,
  inputKeys,
  onToggle,
}: {
  selected: string[]
  inputKeys: string[]
  onToggle: (key: string) => void
}) {
  const { t } = useTranslation('agents')
  return (
    <div className="flex flex-wrap items-center gap-1.5 rounded-md bg-muted-20 px-2.5 py-2">
      <span className="text-nano text-muted-foreground mr-0.5">
        {t('editorV2.notifyUnified.advancedDependsOn')}:
      </span>
      {inputKeys.map((k) => {
        const on = selected.includes(k)
        return (
          <button
            key={k}
            type="button"
            onClick={() => onToggle(k)}
            className={cn(
              'inline-flex h-6 items-center gap-1 rounded border px-1.5 font-mono text-nano transition-colors',
              on
                ? 'border-primary bg-primary-light text-primary font-medium'
                : 'border-border bg-card text-muted-foreground hover:text-foreground',
            )}
          >
            {on && <Check className="h-2.5 w-2.5" />}
            {k}
          </button>
        )
      })}
    </div>
  )
}

export interface ActionsOutputSectionProps {
  toolPolicy: ToolPolicy
  onToolPolicyChange: (next: ToolPolicy) => void
  controlledActions: ControlledAction[]
  onControlledActionsChange: (next: ControlledAction[]) => void
  output: OutputContract | undefined
  onOutputChange: (next: OutputContract) => void
  inputKeys: string[]
  availableTools: AgentToolCatalogItem[]
  devices: Device[]
  deviceTypes: DeviceType[]
  sysoneActive?: boolean
}

export function ActionsOutputSection({
  toolPolicy,
  onToolPolicyChange,
  controlledActions,
  onControlledActionsChange,
  output,
  onOutputChange,
  inputKeys,
  availableTools,
  devices,
  deviceTypes,
  sysoneActive = false,
}: ActionsOutputSectionProps) {
  const { t } = useTranslation('agents')
  const safePolicy = normalizeToolPolicy(toolPolicy)
  const [openActionDeps, setOpenActionDeps] = useState<Record<number, boolean>>({})
  const [openFieldDeps, setOpenFieldDeps] = useState<Record<number, boolean>>({})
  const [openFieldTargets, setOpenFieldTargets] = useState<Record<number, boolean>>({})
  const policyMode: 'disabled' | 'scoped' | 'unrestricted' =
    safePolicy === 'disabled'
      ? 'disabled'
      : safePolicy === 'unrestricted'
        ? 'unrestricted'
        : 'scoped'

  const scopedTools =
    typeof safePolicy === 'object' && 'scoped' in safePolicy
      ? safePolicy.scoped.allowed_tools ?? []
      : []
  const scopedCommands =
    typeof safePolicy === 'object' && 'scoped' in safePolicy
      ? safePolicy.scoped.allowed_commands ?? []
      : []

  // Keep raw comma-separated draft text so typing a trailing comma isn't stripped mid-keystroke.
  const scopedToolsJoined = scopedTools.join(', ')
  const [scopedToolsText, setScopedToolsText] = useState(scopedToolsJoined)
  useEffect(() => {
    setScopedToolsText((prev) => {
      const prevNorm = prev.split(',').map((s) => s.trim()).filter(Boolean).join(', ')
      return prevNorm === scopedToolsJoined ? prev : scopedToolsJoined
    })
  }, [scopedToolsJoined])

  // Flattened device commands for controlled actions + scoped command allowlist
  const deviceCommandOptions = useMemo(() => {
    const dtMap = new Map(deviceTypes.map((dt) => [dt.device_type, dt]))
    const out: Array<{
      value: string
      destination: string
      label: string
      commandName: string
    }> = []
    for (const d of devices) {
      const id = d.device_id || d.id
      const dt = dtMap.get(d.device_type)
      for (const cmd of dt?.commands ?? []) {
        out.push({
          value: `device:${id}:${cmd.name}`,
          destination: `device:${id}`,
          label: `${d.name || id} · ${cmd.display_name || cmd.name}`,
          commandName: cmd.name,
        })
      }
    }
    return out
  }, [devices, deviceTypes])

  const resolveSelectedOptionValue = (action: ControlledAction): string => {
    const exact = deviceCommandOptions.find(
      (o) => o.destination === action.destination && o.commandName === action.name,
    )
    if (exact) return exact.value
    // Legacy 3-part destination fallback ("device:<id>:<cmd>")
    const legacy = deviceCommandOptions.find((o) => o.value === action.destination)
    return legacy ? legacy.value : ''
  }

  const setPolicyMode = (mode: 'disabled' | 'scoped' | 'unrestricted') => {
    if (mode === 'disabled') onToolPolicyChange('disabled')
    else if (mode === 'unrestricted') onToolPolicyChange('unrestricted')
    else {
      onToolPolicyChange({
        scoped: {
          allowed_tools: scopedTools.length > 0 ? scopedTools : ['web_search', 'web_fetch'],
          allowed_commands: scopedCommands,
        },
      })
    }
  }

  const toggleAllowedTool = (toolName: string) => {
    const exists = scopedTools.includes(toolName)
    const next = exists
      ? scopedTools.filter((x) => x !== toolName)
      : [...scopedTools, toolName]
    onToolPolicyChange({
      scoped: { allowed_tools: next, allowed_commands: scopedCommands },
    })
  }

  // Controlled actions helpers
  const addControlledAction = () => {
    onControlledActionsChange([
      ...controlledActions,
      { name: '', destination: '', idempotent: true, depends_on: [] },
    ])
  }

  const updateAction = (index: number, patch: Partial<ControlledAction>) => {
    onControlledActionsChange(
      controlledActions.map((a, i) => (i === index ? { ...a, ...patch } : a)),
    )
  }

  const reindexRecord = <T,>(prev: Record<number, T>, removedIndex: number) => {
    const next: Record<number, T> = {}
    for (const [k, v] of Object.entries(prev)) {
      const idx = Number(k)
      if (idx < removedIndex) next[idx] = v
      else if (idx > removedIndex) next[idx - 1] = v
    }
    return next
  }

  const removeAction = (index: number) => {
    onControlledActionsChange(controlledActions.filter((_, i) => i !== index))
    setOpenActionDeps((prev) => reindexRecord(prev, index))
  }

  const toggleActionDep = (index: number, key: string) => {
    const current = controlledActions[index]?.depends_on ?? []
    const next = current.includes(key)
      ? current.filter((k) => k !== key)
      : [...current, key]
    updateAction(index, { depends_on: next })
  }

  // Output contract helpers
  const outputContract: OutputContract = {
    fields: [...(output?.fields ?? [])],
    publish: Boolean(output?.publish),
  }
  const outputEnabled = outputContract.fields.length > 0

  const isStructuredFastPathReady =
    policyMode === 'disabled' &&
    controlledActions.length === 0 &&
    outputContract.fields.length > 0 &&
    outputContract.fields.length <= 8 &&
    outputContract.fields.every((f) => {
      if (!f.name.trim()) return false
      if (f.field_type?.type === 'boolean') return true
      if (f.field_type?.type === 'enum') {
        const vals = f.field_type.values.map((v) => v.trim()).filter(Boolean)
        return vals.length >= 2 && vals.length <= 12
      }
      if (f.field_type?.type === 'score') {
        const vals = f.field_type.values.map((v) => v.trim()).filter(Boolean)
        return vals.length >= 2 && vals.length <= 10
      }
      if (f.field_type?.type === 'bounded_int') {
        const [lo, hi] = f.field_type.values
        return Number.isInteger(lo) && Number.isInteger(hi) && hi > lo && hi - lo <= 127
      }
      return false
    })

  const addOutputField = () => {
    const isFirstField = outputContract.fields.length === 0
    const nextField: OutputFieldV2 = isFirstField
      ? { name: 'result', description: '', depends_on: [] }
      : { name: '', description: '', depends_on: [] }
    onOutputChange({
      fields: [...outputContract.fields, nextField],
      publish: isFirstField ? true : outputContract.publish,
    })
  }

  const updateOutputField = (index: number, patch: Partial<OutputFieldV2>) => {
    const next = outputContract.fields.map((f, i) => (i === index ? { ...f, ...patch } : f))
    onOutputChange({ ...outputContract, fields: next })
  }

  const toggleFieldDep = (index: number, key: string) => {
    const current = outputContract.fields[index]?.depends_on ?? []
    const next = current.includes(key)
      ? current.filter((k) => k !== key)
      : [...current, key]
    updateOutputField(index, { depends_on: next })
  }

  const addWriteTarget = (fieldIndex: number) => {
    const current = outputContract.fields[fieldIndex]?.write_targets ?? []
    const firstDeviceId = devices[0] ? devices[0].device_id || devices[0].id : ''
    const defaultTarget: DeviceMetricTarget = firstDeviceId
      ? { target: { kind: 'device', device_id: firstDeviceId } }
      : { target: { kind: 'trigger_device' } }
    updateOutputField(fieldIndex, { write_targets: [...current, defaultTarget] })
    setOpenFieldTargets((prev) => ({ ...prev, [fieldIndex]: true }))
  }

  const updateWriteTarget = (
    fieldIndex: number,
    targetIndex: number,
    patch: Partial<DeviceMetricTarget>,
  ) => {
    const current = outputContract.fields[fieldIndex]?.write_targets ?? []
    const next = current.map((wt, i) => (i === targetIndex ? { ...wt, ...patch } : wt))
    updateOutputField(fieldIndex, { write_targets: next })
  }

  const removeWriteTarget = (fieldIndex: number, targetIndex: number) => {
    const current = outputContract.fields[fieldIndex]?.write_targets ?? []
    const next = current.filter((_, i) => i !== targetIndex)
    updateOutputField(fieldIndex, {
      write_targets: next.length > 0 ? next : undefined,
    })
  }

  return (
    <div className="space-y-6">
      {/* 1. Tool Policy */}
      <div className="space-y-2.5" data-section="tool-policy">
        <Label className="text-sm font-medium">{t('editorV2.toolPolicy.title')}</Label>
        <div className="grid grid-cols-3 gap-2">
          {([
            { id: 'disabled', label: t('editorV2.toolPolicy.disabled') },
            { id: 'scoped', label: t('editorV2.toolPolicy.scoped') },
            { id: 'unrestricted', label: t('editorV2.toolPolicy.unrestricted') },
          ] as const).map(({ id, label }) => (
            <button
              key={id}
              type="button"
              onClick={() => setPolicyMode(id)}
              className={cn(
                'rounded-lg border px-3 py-2 text-xs font-medium transition-colors text-center',
                policyMode === id
                  ? 'border-primary bg-primary-light text-primary'
                  : 'border-border bg-card text-muted-foreground hover:text-foreground',
              )}
            >
              {label}
            </button>
          ))}
        </div>

        {policyMode === 'disabled' && (
          <p className="text-xs text-muted-foreground">{t('editorV2.toolPolicy.disabledHint')}</p>
        )}

        {policyMode === 'scoped' && (
          <div className="space-y-2 rounded-lg border border-border bg-muted-20 p-3">
            {availableTools.length > 0 && (
              <div className="flex flex-wrap gap-1.5">
                {availableTools
                  .filter((tool) => !tool.disabled)
                  .map((tool) => {
                    const on = scopedTools.includes(tool.name)
                    return (
                      <button
                        key={tool.name}
                        type="button"
                        onClick={() => toggleAllowedTool(tool.name)}
                        className={cn(
                          'inline-flex items-center gap-1 rounded-md border px-2 py-1 font-mono text-xs transition-colors',
                          on
                            ? 'border-primary bg-primary-light text-primary font-medium'
                            : 'border-border bg-card text-muted-foreground hover:text-foreground',
                        )}
                      >
                        {on && <Check className="h-3 w-3" />}
                        {tool.name}
                      </button>
                    )
                  })}
              </div>
            )}
            <Input
              value={scopedToolsText}
              onChange={(e) => {
                const raw = e.target.value
                setScopedToolsText(raw)
                const allowed_tools = raw
                  .split(',')
                  .map((s) => s.trim())
                  .filter(Boolean)
                onToolPolicyChange({
                  scoped: { allowed_tools, allowed_commands: scopedCommands },
                })
              }}
              onBlur={() => setScopedToolsText(scopedTools.join(', '))}
              placeholder={t('editorV2.toolPolicy.allowedToolsHint')}
              className="h-8 font-mono text-xs"
            />
          </div>
        )}
      </div>

      {/* 2. Controlled Actions */}
      <div className="space-y-3" data-section="controlled-actions">
        <div className="flex items-center justify-between gap-2">
          <Label className="text-sm font-medium">
            {t('editorV2.actions.title')}
            {controlledActions.length > 0 && (
              <span className="ml-1.5 text-xs font-normal text-muted-foreground">
                ({controlledActions.length})
              </span>
            )}
          </Label>
          <Button type="button" variant="outline" size="sm" onClick={addControlledAction}>
            <Plus className="mr-1.5 h-3.5 w-3.5" />
            {t('editorV2.actions.add')}
          </Button>
        </div>
        {controlledActions.length === 0 ? (
          <button
            type="button"
            onClick={addControlledAction}
            className="flex w-full items-center justify-between gap-3 rounded-lg border border-dashed border-border bg-muted-20 px-4 py-4 text-left transition-colors hover:bg-muted-30"
          >
            <div className="flex min-w-0 items-center gap-3">
              <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-muted text-muted-foreground">
                <Zap className="h-4 w-4" aria-hidden="true" />
              </div>
              <p className="text-xs leading-relaxed text-muted-foreground">
                {t('editorV2.actions.empty')}
              </p>
            </div>
          </button>
        ) : (
          <div className="space-y-2.5">
            {controlledActions.map((action, idx) => (
              <div
                key={idx}
                className="space-y-3 rounded-lg border border-border bg-card p-3.5"
              >
                {/* Header row: icon + title + delete */}
                <div className="flex items-center gap-2.5">
                  <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md bg-warning-light text-warning">
                    <Zap className="h-3.5 w-3.5" />
                  </div>
                  <div className="min-w-0 flex-1">
                    <div className="truncate text-sm font-medium text-foreground">
                      {action.name.trim() || `${t('editorV2.actions.title')} #${idx + 1}`}
                    </div>
                    {action.destination.trim() && (
                      <div className="truncate font-mono text-nano text-muted-foreground">
                        {action.destination}
                      </div>
                    )}
                  </div>
                  <div className="flex shrink-0 items-center gap-1">
                    {inputKeys.length > 0 && (
                      <DependsOnToggleButton
                        open={Boolean(openActionDeps[idx])}
                        count={(action.depends_on ?? []).length}
                        onClick={() =>
                          setOpenActionDeps((prev) => ({ ...prev, [idx]: !prev[idx] }))
                        }
                      />
                    )}
                    <IconButton
                      type="button"
                      size="sm"
                      className="shrink-0 text-muted-foreground hover:text-error"
                      onClick={() => removeAction(idx)}
                      aria-label={t('editorV2.actions.remove')}
                    >
                      <Trash2 className="h-4 w-4" />
                    </IconButton>
                  </div>
                </div>

                {inputKeys.length > 0 && openActionDeps[idx] && (
                  <DependsOnDrawer
                    selected={action.depends_on ?? []}
                    inputKeys={inputKeys}
                    onToggle={(k) => toggleActionDep(idx, k)}
                  />
                )}

                {/* Quick device command picker */}
                {deviceCommandOptions.length > 0 && (
                  <Select
                    value={resolveSelectedOptionValue(action)}
                    onValueChange={(val) => {
                      const picked = deviceCommandOptions.find((o) => o.value === val)
                      if (picked) {
                        updateAction(idx, {
                          destination: picked.destination,
                          name: picked.commandName,
                        })
                      }
                    }}
                  >
                    <SelectTrigger className="h-9 text-xs">
                      <SelectValue placeholder={t('editorV2.actions.pickCommand')} />
                    </SelectTrigger>
                    <SelectContent>
                      {deviceCommandOptions.map((opt) => (
                        <SelectItem key={opt.value} value={opt.value}>
                          {opt.label}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                )}

                {/* Name + Destination fields */}
                <div className="grid gap-2.5 sm:grid-cols-2">
                  <div className="space-y-1">
                    <span className="text-xs text-muted-foreground">
                      {t('editorV2.actions.actionName')}
                    </span>
                    <Input
                      value={action.name}
                      onChange={(e) => updateAction(idx, { name: e.target.value })}
                      placeholder={t('editorV2.actions.namePlaceholder')}
                      className="h-9 text-xs"
                    />
                  </div>
                  <div className="space-y-1">
                    <span className="text-xs text-muted-foreground">
                      {t('editorV2.actions.actionDestination')}
                    </span>
                    <Input
                      value={action.destination}
                      onChange={(e) => updateAction(idx, { destination: e.target.value })}
                      placeholder={t('editorV2.actions.destinationPlaceholder')}
                      className="h-9 font-mono text-xs"
                    />
                  </div>
                </div>

                {/* Idempotent toggle */}
                <div className="flex items-center justify-between gap-3 rounded-md bg-muted-20 px-3 py-2">
                  <span className="text-xs text-muted-foreground">
                    {t('editorV2.actions.idempotent')}
                  </span>
                  <Switch
                    checked={Boolean(action.idempotent)}
                    onCheckedChange={(idempotent) => updateAction(idx, { idempotent })}
                  />
                </div>
              </div>
            ))}
          </div>
        )}
      </div>

      {/* 3. Structured Output Contract */}
      <div className="space-y-3" data-section="output">
        <div className="flex items-center justify-between gap-2">
          <Label className="text-sm font-medium">
            {t('editorV2.output.structuredTitle')}
            {outputContract.fields.length > 0 && (
              <span className="ml-1.5 text-xs font-normal text-muted-foreground">
                ({outputContract.fields.length})
              </span>
            )}
          </Label>
          <Button type="button" variant="outline" size="sm" onClick={addOutputField}>
            <Plus className="mr-1.5 h-3.5 w-3.5" />
            {t('editorV2.output.addField')}
          </Button>
        </div>

        {!outputEnabled ? (
          <button
            type="button"
            onClick={addOutputField}
            className="flex w-full items-center justify-between gap-3 rounded-lg border border-dashed border-border bg-muted-20 px-4 py-4 text-left transition-colors hover:bg-muted-30"
          >
            <div className="flex min-w-0 items-center gap-3">
              <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-muted text-muted-foreground">
                <Braces className="h-4 w-4" aria-hidden="true" />
              </div>
              <p className="text-xs leading-relaxed text-muted-foreground">
                {t('editorV2.output.empty')}
              </p>
            </div>
          </button>
        ) : (
          <div className="space-y-3">
            <div className="flex items-center justify-between gap-3 rounded-lg border border-border px-3 py-2">
              <div className="min-w-0">
                <Label htmlFor="unified-output-publish" className="text-xs font-medium">
                  {t('editorV2.output.publish')}
                </Label>
                <p className="text-xs text-muted-foreground">{t('editorV2.output.publishHint')}</p>
              </div>
              <Switch
                id="unified-output-publish"
                checked={Boolean(outputContract.publish)}
                onCheckedChange={(publish) => onOutputChange({ ...outputContract, publish })}
              />
            </div>

            {isStructuredFastPathReady && sysoneActive && (
              <div
                data-testid="sysone-fastpath-hint"
                className="flex items-center gap-2 rounded-lg border border-primary/25 bg-primary-light px-3 py-2 text-xs text-primary"
              >
                <Zap className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span>{t('editorV2.output.sysoneFastPathReady')}</span>
              </div>
            )}
            {isStructuredFastPathReady && !sysoneActive && (
              <div
                data-testid="sysone-fastpath-fallback-hint"
                className="flex items-center gap-2 rounded-lg border border-border bg-muted-20 px-3 py-2 text-xs text-muted-foreground"
              >
                <Zap className="h-3.5 w-3.5 shrink-0 opacity-60" aria-hidden="true" />
                <span>{t('editorV2.output.sysoneFastPathFallback')}</span>
              </div>
            )}

            <div className="space-y-2.5">
              {outputContract.fields.map((field, index) => (
                <div
                  key={index}
                  className="space-y-2 rounded-lg border border-border bg-card p-2.5"
                >
                  <div className="flex items-center gap-1.5">
                    <div className="grid min-w-0 flex-1 gap-2 sm:grid-cols-[10rem_8.5rem_1fr]">
                      <Input
                        value={field.name}
                        onChange={(e) => updateOutputField(index, { name: e.target.value })}
                        placeholder={t('editorV2.output.namePlaceholder')}
                        className="h-9 font-mono text-xs"
                      />
                      <Select
                        value={field.field_type?.type ?? 'auto'}
                        onValueChange={(nextType) => {
                          let nextFt: OperatorFieldType | undefined
                          switch (nextType) {
                            case 'boolean':
                              nextFt = { type: 'boolean' }
                              break
                            case 'number':
                              nextFt = { type: 'number' }
                              break
                            case 'text':
                              nextFt = { type: 'text' }
                              break
                            case 'enum':
                              nextFt = {
                                type: 'enum',
                                values:
                                  field.field_type?.type === 'enum' &&
                                  field.field_type.values.length > 0
                                    ? field.field_type.values
                                    : ['normal', 'warning'],
                              }
                              break
                            case 'score':
                              nextFt = {
                                type: 'score',
                                values:
                                  field.field_type?.type === 'score' &&
                                  field.field_type.values.length > 0
                                    ? field.field_type.values
                                    : ['1: normal', '2: minor', '3: severe'],
                              }
                              break
                            case 'bounded_int':
                              nextFt = {
                                type: 'bounded_int',
                                values:
                                  field.field_type?.type === 'bounded_int'
                                    ? field.field_type.values
                                    : [0, 20],
                              }
                              break
                            default:
                              nextFt = undefined
                          }
                          updateOutputField(index, { field_type: nextFt })
                        }}
                      >
                        <SelectTrigger
                          aria-label={t('editorV2.output.fieldType')}
                          className="h-9 text-xs"
                        >
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          <SelectItem value="auto">{t('editorV2.output.typeAuto')}</SelectItem>
                          <SelectItem value="boolean">{t('editorV2.output.typeBoolean')}</SelectItem>
                          <SelectItem value="enum">{t('editorV2.output.typeEnum')}</SelectItem>
                          <SelectItem value="score">{t('editorV2.output.typeScore')}</SelectItem>
                          <SelectItem value="bounded_int">
                            {t('editorV2.output.typeBoundedInt')}
                          </SelectItem>
                          <SelectItem value="number">{t('editorV2.output.typeNumber')}</SelectItem>
                          <SelectItem value="text">{t('editorV2.output.typeText')}</SelectItem>
                        </SelectContent>
                      </Select>
                      <Input
                        value={field.description ?? ''}
                        onChange={(e) => updateOutputField(index, { description: e.target.value })}
                        placeholder={t('editorV2.output.descPlaceholder')}
                        className="h-9 text-xs"
                      />
                    </div>
                    <button
                      type="button"
                      onClick={() =>
                        setOpenFieldTargets((prev) => ({ ...prev, [index]: !prev[index] }))
                      }
                      aria-expanded={Boolean(openFieldTargets[index])}
                      aria-label={t('editorV2.output.writeTargets')}
                      title={t('editorV2.output.writeTargets')}
                      className={cn(
                        'inline-flex h-8 shrink-0 items-center gap-1 rounded-md border px-2 text-nano transition-colors',
                        openFieldTargets[index] || (field.write_targets?.length ?? 0) > 0
                          ? 'border-primary bg-primary-light text-primary font-medium'
                          : 'border-transparent text-muted-foreground hover:bg-muted-30 hover:text-foreground',
                      )}
                    >
                      <Cpu className="h-3.5 w-3.5" />
                      {(field.write_targets?.length ?? 0) > 0 && (
                        <span className="font-mono">{field.write_targets!.length}</span>
                      )}
                      <ChevronDown
                        className={cn(
                          'h-3 w-3 transition-transform',
                          openFieldTargets[index] && 'rotate-180',
                        )}
                      />
                    </button>
                    {inputKeys.length > 0 && (
                      <DependsOnToggleButton
                        open={Boolean(openFieldDeps[index])}
                        count={(field.depends_on ?? []).length}
                        onClick={() =>
                          setOpenFieldDeps((prev) => ({ ...prev, [index]: !prev[index] }))
                        }
                      />
                    )}
                    <IconButton
                      type="button"
                      size="sm"
                      className="shrink-0 text-muted-foreground hover:text-error"
                      onClick={() => {
                        const remaining = outputContract.fields.filter((_, i) => i !== index)
                        onOutputChange({
                          fields: remaining,
                          publish: remaining.length > 0 ? outputContract.publish : false,
                        })
                        setOpenFieldDeps((prev) => reindexRecord(prev, index))
                        setOpenFieldTargets((prev) => reindexRecord(prev, index))
                      }}
                      aria-label={t('editorV2.output.remove')}
                    >
                      <Trash2 className="h-4 w-4" />
                    </IconButton>
                  </div>
                  {(field.field_type?.type === 'enum' || field.field_type?.type === 'score') && (
                    <div className="space-y-1 pt-0.5">
                      <FieldValuesInput
                        values={field.field_type.values}
                        placeholder={
                          field.field_type.type === 'score'
                            ? t('editorV2.output.scoreLevelsPlaceholder')
                            : t('editorV2.output.enumValuesPlaceholder')
                        }
                        onChange={(values) =>
                          updateOutputField(index, {
                            field_type:
                              field.field_type?.type === 'score'
                                ? { type: 'score', values }
                                : { type: 'enum', values },
                          })
                        }
                      />
                      {field.field_type.values.length < 2 && (
                        <p className="text-nano text-error">
                          {field.field_type.type === 'score'
                            ? t('editorV2.output.scoreMinHint')
                            : t('editorV2.output.enumMinHint')}
                        </p>
                      )}
                      {field.field_type.type === 'enum' && field.field_type.values.length > 12 && (
                        <p className="text-nano text-muted-foreground">
                          {t('editorV2.output.enumFastPathCapHint')}
                        </p>
                      )}
                      {field.field_type.type === 'score' && field.field_type.values.length > 10 && (
                        <p className="text-nano text-muted-foreground">
                          {t('editorV2.output.scoreFastPathCapHint')}
                        </p>
                      )}
                    </div>
                  )}
                  {field.field_type?.type === 'bounded_int' && (
                    <div className="space-y-1">
                      <BoundedIntRangeInputs
                        values={field.field_type.values}
                        minPlaceholder={t('editorV2.output.rangeMin')}
                        maxPlaceholder={t('editorV2.output.rangeMax')}
                        onChange={(values) =>
                          updateOutputField(index, {
                            field_type: { type: 'bounded_int', values },
                          })
                        }
                      />
                      {field.field_type.values[0] >= field.field_type.values[1] && (
                        <p className="text-nano text-error">
                          {t('editorV2.output.boundedIntOrderError')}
                        </p>
                      )}
                      {field.field_type.values[1] > field.field_type.values[0] &&
                        field.field_type.values[1] - field.field_type.values[0] > 127 && (
                          <p className="text-nano text-muted-foreground">
                            {t('editorV2.output.boundedIntFastPathCapHint')}
                          </p>
                        )}
                    </div>
                  )}
                  {(openFieldTargets[index] || (field.write_targets?.length ?? 0) > 0) && (
                    <div className="space-y-2 rounded-md bg-muted-20 px-2.5 py-2">
                      <div className="flex items-center justify-between gap-2">
                        <span className="text-nano font-medium text-muted-foreground">
                          {t('editorV2.output.writeTargets')}
                        </span>
                        <button
                          type="button"
                          onClick={() => addWriteTarget(index)}
                          className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-nano font-medium text-primary hover:bg-muted transition-colors"
                        >
                          <Plus className="h-3 w-3" />
                          {t('editorV2.output.writeTargetsAdd')}
                        </button>
                      </div>
                      {(field.write_targets ?? []).map((wt, wtIdx) => {
                        const selectVal =
                          wt.target.kind === 'trigger_device'
                            ? '__trigger_device__'
                            : wt.target.device_id
                        const hasMatchingDevice =
                          selectVal === '__trigger_device__' ||
                          !selectVal ||
                          devices.some((d) => (d.device_id || d.id) === selectVal)
                        return (
                          <div key={wtIdx} className="flex flex-wrap items-center gap-1.5">
                            <Select
                              value={selectVal}
                              onValueChange={(val) =>
                                updateWriteTarget(index, wtIdx, {
                                  target:
                                    val === '__trigger_device__'
                                      ? { kind: 'trigger_device' }
                                      : { kind: 'device', device_id: val },
                                })
                              }
                            >
                              <SelectTrigger className="h-8 w-[11rem] text-xs">
                                <SelectValue
                                  placeholder={t('editorV2.output.targetDevicePlaceholder')}
                                />
                              </SelectTrigger>
                              <SelectContent>
                                <SelectItem value="__trigger_device__">
                                  {t('editorV2.output.triggerDevice')}
                                </SelectItem>
                                {!hasMatchingDevice && (
                                  <SelectItem value={selectVal}>{selectVal}</SelectItem>
                                )}
                                {devices.map((d) => {
                                  const devId = d.device_id || d.id
                                  return (
                                    <SelectItem key={devId} value={devId}>
                                      {d.name || devId}
                                    </SelectItem>
                                  )
                                })}
                              </SelectContent>
                            </Select>
                            <Input
                              value={wt.metric ?? ''}
                              onChange={(e) =>
                                updateWriteTarget(index, wtIdx, { metric: e.target.value || undefined })
                              }
                              placeholder={
                                field.name.trim()
                                  ? t('agents:editorV2.output.targetMetricDefaultPlaceholder', {
                                      field: field.name.trim(),
                                    })
                                  : t('editorV2.output.targetMetricPlaceholder')
                              }
                              className="h-8 min-w-[7rem] flex-1 font-mono text-xs"
                            />
                            <Input
                              value={wt.unit ?? ''}
                              onChange={(e) =>
                                updateWriteTarget(index, wtIdx, { unit: e.target.value || undefined })
                              }
                              placeholder={t('editorV2.output.targetUnitPlaceholder')}
                              className="h-8 w-20 text-xs"
                            />
                            <IconButton
                              type="button"
                              size="sm"
                              className="h-8 w-8 shrink-0 text-muted-foreground hover:text-error"
                              onClick={() => removeWriteTarget(index, wtIdx)}
                              aria-label={t('editorV2.output.remove')}
                            >
                              <Trash2 className="h-3.5 w-3.5" />
                            </IconButton>
                          </div>
                        )
                      })}
                    </div>
                  )}
                  {inputKeys.length > 0 && openFieldDeps[index] && (
                    <DependsOnDrawer
                      selected={field.depends_on ?? []}
                      inputKeys={inputKeys}
                      onToggle={(k) => toggleFieldDep(index, k)}
                    />
                  )}
                </div>
              ))}
            </div>
          </div>
        )}
      </div>
    </div>
  )
}

function parseStrictInt(raw: string): number {
  const trimmed = raw.trim()
  if (!/^-?\d+$/.test(trimmed)) return Number.NaN
  return Number.parseInt(trimmed, 10)
}

function BoundedIntRangeInputs({
  values,
  minPlaceholder,
  maxPlaceholder,
  onChange,
}: {
  values: [number, number]
  minPlaceholder: string
  maxPlaceholder: string
  onChange: (next: [number, number]) => void
}) {
  const [minVal, maxVal] = values
  const [minText, setMinText] = useState(String(minVal))
  const [maxText, setMaxText] = useState(String(maxVal))

  useEffect(() => {
    setMinText((prev) => (parseStrictInt(prev) === minVal ? prev : String(minVal)))
  }, [minVal])

  useEffect(() => {
    setMaxText((prev) => (parseStrictInt(prev) === maxVal ? prev : String(maxVal)))
  }, [maxVal])

  const commitBound = (idx: 0 | 1, raw: string) => {
    const parsed = parseStrictInt(raw)
    if (!Number.isSafeInteger(parsed)) {
      if (idx === 0) setMinText(String(minVal))
      else setMaxText(String(maxVal))
      return
    }
    if (idx === 0) setMinText(String(parsed))
    else setMaxText(String(parsed))
    const next: [number, number] = idx === 0 ? [parsed, maxVal] : [minVal, parsed]
    onChange(next)
  }

  return (
    <div className="flex items-center gap-2 pt-0.5">
      <Input
        type="text"
        inputMode="numeric"
        value={minText}
        onChange={(e) => {
          const raw = e.target.value
          setMinText(raw)
          const parsed = parseStrictInt(raw)
          if (Number.isSafeInteger(parsed)) {
            onChange([parsed, maxVal])
          }
        }}
        onBlur={() => commitBound(0, minText)}
        placeholder={minPlaceholder}
        aria-label={minPlaceholder}
        className="h-8 w-24 font-mono text-xs"
      />
      <span className="text-xs text-muted-foreground">–</span>
      <Input
        type="text"
        inputMode="numeric"
        value={maxText}
        onChange={(e) => {
          const raw = e.target.value
          setMaxText(raw)
          const parsed = parseStrictInt(raw)
          if (Number.isSafeInteger(parsed)) {
            onChange([minVal, parsed])
          }
        }}
        onBlur={() => commitBound(1, maxText)}
        placeholder={maxPlaceholder}
        aria-label={maxPlaceholder}
        className="h-8 w-24 font-mono text-xs"
      />
    </div>
  )
}
