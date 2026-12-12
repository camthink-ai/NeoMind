import { Bell, Bot, X, Zap } from 'lucide-react'
import { cn } from '@/lib/utils'
import { useIsMobile } from '@/hooks/useMobile'
import { IconButton } from '@/components/ui/button'
import { Field, FieldLabel } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import { ParameterForm } from '@/components/devices/ParameterForm'
import { seedCommandDefaults } from '@/components/devices/seedCommandDefaults'
import type { DeviceType, Extension, RuleAction } from '@/types'
import { getCommandsForResource, isExtensionId } from './resourceHelpers'
import type { RuleDeviceResource, TranslateFn } from './types'

interface ActionEditorCompactProps {
  action: RuleAction
  index: number
  devices: RuleDeviceResource[]
  deviceTypes?: DeviceType[]
  extensions?: Extension[]
  agents?: Array<{ id: string; name: string }>
  t: TranslateFn
  onUpdate: (data: Partial<RuleAction>) => void
  onRemove: () => void
  error?: string
}

export function ActionEditorCompact({
  action,
  devices,
  deviceTypes,
  extensions,
  agents,
  t,
  onUpdate,
  onRemove,
  error,
}: ActionEditorCompactProps) {
  const isMobile = useIsMobile()

  const deviceOptions = [
    ...devices.map((d) => ({ value: d.id, label: d.name, type: 'device' as const })),
    ...(extensions || []).map((ext) => ({
      value: `extension:${ext.id}`,
      label: `${ext.name} (Extension)`,
      type: 'extension' as const,
    })),
  ]

  const renderActionContent = () => {
    switch (action.type) {
      case 'execute': {
        const executeAction = action as {
          type: 'execute'
          target: string
          target_type: 'device' | 'extension'
          command: string
          params: Record<string, unknown>
        }
        const commands = getCommandsForResource(
          executeAction.target || '',
          devices,
          deviceTypes,
          extensions,
        )
        const isExt = executeAction.target && isExtensionId(executeAction.target)
        const selectedCmd = commands.find((c) => c.name === executeAction.command)
        const cmdParams = selectedCmd?.parameters || []
        const currentParams = executeAction.params || {}

        return (
          <div className="grid gap-4 sm:grid-cols-2">
            <Field>
              <FieldLabel>{isExt ? t('extensions:extension') : t('automation:device')}</FieldLabel>
              <Select
                value={executeAction.target}
                onValueChange={(v) => {
                  const cmds = getCommandsForResource(v, devices, deviceTypes, extensions)
                  const targetType = v && isExtensionId(v) ? ('extension' as const) : ('device' as const)
                  const firstCommand = cmds[0]
                  onUpdate({
                    target: v,
                    target_type: targetType,
                    command: firstCommand?.name || 'turn_on',
                    params: seedCommandDefaults(firstCommand?.parameters),
                  })
                }}
              >
                <SelectTrigger>
                  <SelectValue
                    placeholder={
                      isExt ? t('automation:ruleBuilder.selectExtension') : t('automation:selectDevice')
                    }
                  />
                </SelectTrigger>
                <SelectContent>
                  {deviceOptions.map((d) => (
                    <SelectItem key={d.value} value={d.value}>
                      {d.label}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </Field>
            <Field>
              <FieldLabel>{t('dashboardComponents:ruleBuilder.command')}</FieldLabel>
              <Select
                value={executeAction.command}
                onValueChange={(v) => {
                  const cmd = commands.find((c) => c.name === v)
                  onUpdate({ command: v, params: seedCommandDefaults(cmd?.parameters) })
                }}
              >
                <SelectTrigger>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {commands.map((c) => (
                    <SelectItem key={c.name} value={c.name}>
                      {c.display_name || c.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </Field>
            {cmdParams.length > 0 && (
              <div className="sm:col-span-2">
                <ParameterForm
                  parameters={cmdParams}
                  groups={selectedCmd?.parameter_groups}
                  values={currentParams}
                  onChange={(name, value) =>
                    onUpdate({ params: { ...currentParams, [name]: value } })
                  }
                  hideDefault={false}
                  variant={isMobile ? 'compact' : 'default'}
                  grouped={(selectedCmd?.parameter_groups?.length ?? 0) > 0}
                />
              </div>
            )}
          </div>
        )
      }

      case 'notify': {
        const notifyAction = action as {
          type: 'notify'
          message: string
          severity: 'info' | 'warning' | 'critical' | 'emergency'
        }
        return (
          <div className="grid gap-4 sm:grid-cols-[minmax(0,1fr)_12rem]">
            <Field>
              <FieldLabel>{t('automation:message')}</FieldLabel>
              <Input
                value={notifyAction.message}
                onChange={(e) => onUpdate({ message: e.target.value })}
                placeholder={t('automation:ruleBuilder.notificationContentPlaceholder')}
              />
            </Field>
            <Field>
              <FieldLabel>{t('automation:severity')}</FieldLabel>
              <Select
                value={notifyAction.severity}
                onValueChange={(v) =>
                  onUpdate({ severity: v as 'info' | 'warning' | 'critical' | 'emergency' })
                }
              >
                <SelectTrigger>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="info">{t('dashboardComponents:ruleBuilder.severity.info')}</SelectItem>
                  <SelectItem value="warning">
                    {t('dashboardComponents:ruleBuilder.severity.warning')}
                  </SelectItem>
                  <SelectItem value="critical">
                    {t('dashboardComponents:ruleBuilder.severity.critical')}
                  </SelectItem>
                  <SelectItem value="emergency">
                    {t('dashboardComponents:ruleBuilder.severity.emergency')}
                  </SelectItem>
                </SelectContent>
              </Select>
            </Field>
          </div>
        )
      }

      case 'trigger_agent': {
        const agentAction = action as { type: 'trigger_agent'; agent_id: string; input?: string }
        const availableAgents = agents || []
        return (
          <div className="grid gap-4">
            <Field>
              <FieldLabel>{t('automation:ruleBuilder.triggerAgent')}</FieldLabel>
              <Select value={agentAction.agent_id} onValueChange={(value) => onUpdate({ agent_id: value })}>
                <SelectTrigger>
                  <SelectValue placeholder={t('automation:selectAgent')} />
                </SelectTrigger>
                <SelectContent>
                  {availableAgents.map((agent) => (
                    <SelectItem key={agent.id} value={agent.id}>
                      {agent.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              {availableAgents.length === 0 && (
                <p className="text-sm text-muted-foreground">{t('automation:noAgentsAvailable')}</p>
              )}
            </Field>
            <Field>
              <FieldLabel>{t('automation:message')}</FieldLabel>
              <Input
                value={agentAction.input || ''}
                onChange={(e) => onUpdate({ input: e.target.value })}
                placeholder={t('automation:agentInputPlaceholder')}
              />
            </Field>
          </div>
        )
      }

      case 'run_operator': {
        const operatorAction = action as { type: 'run_operator'; agent_id: string }
        return (
          <div className="flex items-center gap-2 w-full">
            <span className="w-24 shrink-0 text-xs text-muted-foreground">
              {t('automation:ruleBuilder.operator')}
            </span>
            <span className="text-xs font-mono truncate">{operatorAction.agent_id}</span>
          </div>
        )
      }

      default:
        return null
    }
  }

  const getActionIcon = () => {
    switch (action.type) {
      case 'execute':
        return <Zap className="h-4 w-4" />
      case 'notify':
        return <Bell className="h-4 w-4" />
      case 'trigger_agent':
      case 'run_operator':
        return <Bot className="h-4 w-4" />
      default:
        return <Zap className="h-4 w-4" />
    }
  }

  const getActionLabel = (): string => {
    switch (action.type) {
      case 'execute':
        return t('automation:ruleBuilder.executeCommand')
      case 'notify':
        return t('automation:ruleBuilder.sendNotification')
      case 'trigger_agent':
        return t('automation:ruleBuilder.triggerAgent')
      case 'run_operator':
        return t('automation:ruleBuilder.runOperator')
      default:
        return (action as { type: string }).type
    }
  }

  const getActionTone = (): string => {
    switch (action.type) {
      case 'execute':
        return 'bg-warning-light text-warning'
      case 'notify':
        return 'bg-info-light text-info'
      case 'trigger_agent':
      case 'run_operator':
        return 'bg-accent-purple-light text-accent-purple'
      default:
        return 'bg-muted text-muted-foreground'
    }
  }

  return (
    <div className="rounded-lg border border-border bg-card p-4">
      <div className="mb-4 flex items-center gap-3">
        <div
          className={cn(
            'flex h-8 w-8 shrink-0 items-center justify-center rounded-lg',
            getActionTone(),
          )}
        >
          {getActionIcon()}
        </div>
        <span className="min-w-0 flex-1 text-sm font-medium">{getActionLabel()}</span>
        <IconButton
          type="button"
          aria-label={t('automation:ruleBuilder.removeAction')}
          onClick={onRemove}
        >
          <X className="h-4 w-4" />
        </IconButton>
      </div>
      {renderActionContent()}
      {error && <p className="mt-3 text-sm text-error">{error}</p>}
    </div>
  )
}
