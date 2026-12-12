import type React from 'react'
import type { DashboardComponent } from '@/types/dashboard'
import ComponentRenderer, { ComponentErrorFallback } from '@/components/dashboard/registry/ComponentRenderer'
import { ErrorBoundary } from '@/components/shared/ErrorBoundary'
import { BuiltInComponent } from './BuiltInWidget'
import { builtInTypes, getChartHeight, type RuntimeComponent } from './builtInRegistry'

export function renderDashboardComponent(
  component: DashboardComponent,
  editMode?: boolean,
  onDataSourceChange?: (dataSource: Record<string, unknown>) => void,
  onConfigChange?: (config: Record<string, unknown>) => void,
  openFullscreen?: (content: React.ReactNode) => void,
  closeFullscreen?: () => void,
) {
  const runtime = component as RuntimeComponent
  const config = runtime.config || {}
  const dataSource = runtime.dataSource
  const display = runtime.display || {}

  if (!builtInTypes.has(component.type)) {
    const normalizedComponent = {
      ...component,
      config: { ...config, editMode, height: config.height ?? getChartHeight(component) },
    } as DashboardComponent
    return (
      <ComponentRenderer
        component={normalizedComponent}
        className="w-full h-full"
        onDataSourceChange={onDataSourceChange}
        onConfigChange={onConfigChange}
        openFullscreen={openFullscreen}
        closeFullscreen={closeFullscreen}
      />
    )
  }

  return (
    <ErrorBoundary
      resetKey={`${component.id}:${component.type}`}
      fallback={<ComponentErrorFallback className="w-full h-full" />}
    >
      <BuiltInComponent
        component={component}
        config={config}
        dataSource={dataSource}
        display={display}
        editMode={editMode}
        className="w-full h-full"
      />
    </ErrorBoundary>
  )
}
