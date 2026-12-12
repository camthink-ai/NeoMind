import { Bell, Bot, Zap } from 'lucide-react'
import { generateId } from '@/lib/id'
import { Button } from '@/components/ui/button'
import { seedCommandDefaults } from '@/components/devices/seedCommandDefaults'
import type { DeviceType, Extension, RuleAction } from '@/types'
import { ActionEditorCompact } from './ActionEditorCompact'
import { getCommandsForResource } from './resourceHelpers'
import type { FormErrors, RuleDeviceResource, TranslateFn, UIAction } from './types'

interface ActionCanvasProps {
  actions: UIAction[]
  onActionsChange: (actions: UIAction[]) => void
  devices: RuleDeviceResource[]
  deviceTypes?: DeviceType[]
  extensions?: Extension[]
  agents?: Array<{ id: string; name: string }>
  errors?: FormErrors
  t: TranslateFn
}

export function ActionCanvas({
  actions,
  onActionsChange,
  devices,
  deviceTypes,
  extensions,
  agents,
  errors,
  t,
}: ActionCanvasProps) {
  return (
    <section className="space-y-4 border-t border-border pt-8">
      <div className="space-y-1">
        <h3 className="text-sm font-semibold text-foreground">
          {t('automation:ruleBuilder.executeActions')}
        </h3>
        <p className="text-sm text-muted-foreground">{t('automation:ruleBuilder.actionsDesc')}</p>
      </div>

      <div className="flex flex-wrap gap-2">
        <Button
          size="sm"
          variant="outline"
          onClick={() => {
            const firstDevice = devices[0]
            const commands = firstDevice
              ? getCommandsForResource(firstDevice.id, devices, deviceTypes, extensions)
              : []
            const firstCommand = commands[0]
            onActionsChange([
              ...actions,
              {
                type: 'execute' as const,
                target: firstDevice?.id || '',
                target_type: 'device' as const,
                command: firstCommand?.name || 'turn_on',
                params: seedCommandDefaults(firstCommand?.parameters),
                _key: generateId(),
              } as UIAction,
            ])
          }}
        >
          <Zap className="mr-1 hidden h-4 w-4 md:block" />
          {t('automation:ruleBuilder.executeCommand')}
        </Button>
        <Button
          size="sm"
          variant="outline"
          onClick={() =>
            onActionsChange([
              ...actions,
              {
                type: 'notify' as const,
                message: '',
                severity: 'info' as const,
                _key: generateId(),
              } as UIAction,
            ])
          }
        >
          <Bell className="mr-1 hidden h-4 w-4 md:block" />
          {t('automation:ruleBuilder.sendNotification')}
        </Button>
        <Button
          size="sm"
          variant="outline"
          onClick={() =>
            onActionsChange([
              ...actions,
              { type: 'trigger_agent' as const, agent_id: '', _key: generateId() } as UIAction,
            ])
          }
        >
          <Bot className="mr-1 hidden h-4 w-4 md:block" />
          {t('automation:ruleBuilder.triggerAgent')}
        </Button>
      </div>

      <div className="space-y-2">
        {actions.length === 0 ? (
          <div className="text-center py-8 text-muted-foreground">
            <p className="text-sm">{t('automation:ruleBuilder.noActionsHint')}</p>
          </div>
        ) : (
          actions.map((action, index) => (
            <ActionEditorCompact
              key={action._key || index}
              index={index}
              action={action}
              devices={devices}
              deviceTypes={deviceTypes}
              extensions={extensions}
              agents={agents}
              error={errors?.actions?.[index]}
              t={t}
              onUpdate={(updates) =>
                onActionsChange(
                  actions.map((a, i) => (i === index ? ({ ...a, ...updates } as RuleAction) : a)),
                )
              }
              onRemove={() => onActionsChange(actions.filter((_, i) => i !== index))}
            />
          ))
        )}
      </div>
    </section>
  )
}
