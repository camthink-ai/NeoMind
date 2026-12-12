/**
 * Shared types for configSchema modules.
 */

import type React from 'react'
import type { TFunction } from 'i18next'
import type { ComponentConfigSchema } from '@/components/dashboard/config/ComponentConfigBuilder'
import type { DashboardComponent, Dashboard } from '@/types/dashboard'
import type { MapBinding } from '@/components/dashboard/generic/MapEditorDialog'
import type { LayerBinding } from '@/components/dashboard/generic/CustomLayer'

export interface SchemaContext {
  setConfigTitle: (value: string) => void
  selectedComponent: DashboardComponent | null
  updateComponent: (id: string, updates: Partial<DashboardComponent>, notify?: boolean) => void
  setComponentConfig: React.Dispatch<React.SetStateAction<Record<string, unknown>>>
  t: TFunction
  agents: { id: string; name: string; status: string }[]
  currentDashboard: Dashboard | null

  // Extra setters used inside the function body
  setCenterPickerOpen: (open: boolean) => void
  setMapEditorBindings: (bindings: MapBinding[]) => void
  setMapEditorOpen: (open: boolean) => void
  setLayerEditorBindings: (bindings: LayerBinding[]) => void
  setLayerEditorOpen: (open: boolean) => void
  agentsLoading: boolean
  visionModels: { id: string; name: string; backendId: string; backendName: string; isMultimodal?: boolean }[]
  visionModelsLoading: boolean
}

export interface Updaters {
  updateConfig: (key: string) => (value: unknown) => void
  updateNestedConfig: (parent: string, key: string) => (value: unknown) => void
  updateDataSource: (ds: unknown) => void
  updateDataMapping: (newMapping: unknown) => void
}

export type SchemaFactory = (
  config: Record<string, unknown>,
  ctx: SchemaContext,
  helpers: Updaters,
) => ComponentConfigSchema | null
