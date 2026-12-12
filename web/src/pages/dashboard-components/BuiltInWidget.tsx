import { memo } from 'react'
import type { DashboardComponent, DataSourceOrList } from '@/types/dashboard'
import { useDeviceBindingStatus } from '@/components/dashboard/shared/useDeviceBindingStatus'
import { DanglingBindingState, StaleDataBadge } from '@/components/dashboard/shared/BindingStateOverlays'
import { builtInComponentMap } from './builtInRegistry'

export const BuiltInComponent = memo(function BuiltInComponent({
  component,
  config,
  dataSource,
  display,
  editMode,
  className,
}: {
  component: DashboardComponent
  config: Record<string, unknown>
  dataSource: DataSourceOrList | undefined
  display: Record<string, unknown>
  editMode?: boolean
  className?: string
}) {
  const Comp = builtInComponentMap[component.type]
  const bindingStatus = useDeviceBindingStatus(dataSource)

  if (!Comp) return null

  if (bindingStatus.allDangling) {
    return (
      <DanglingBindingState
        deviceIds={bindingStatus.danglingDeviceIds}
        className={className}
      />
    )
  }

  const { editMode: _em, transform: _t, ...restConfig } = config
  const { transform: _dt, ...restDisplay } = display

  const widget = (
    <Comp
      dataSource={dataSource}
      editMode={editMode}
      {...restConfig}
      {...restDisplay}
      title={component.title || config.title}
      className={className}
    />
  )

  if (bindingStatus.staleDevices.length > 0 && !editMode) {
    return (
      <div className="relative w-full h-full">
        {widget}
        <StaleDataBadge
          devices={bindingStatus.staleDevices}
          className="absolute top-1.5 right-1.5 z-10"
        />
      </div>
    )
  }

  return widget
})
