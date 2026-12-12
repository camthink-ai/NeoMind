import type { ExtensionDataType, TransformAutomation } from '@/types'
import type { TransformTestMetricRow } from '../TransformTestResultPanel'

export interface TransformBuilderProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  transform?: TransformAutomation | null
  devices: Array<{ id: string; name: string; device_type?: string }>
  deviceTypes?: Array<{ device_type: string; name?: string }>
  onSave: (data: Partial<TransformAutomation>) => void
}

export type ScopeType = 'global' | 'device_type' | 'device'

export interface TransformFormErrors {
  name?: string
  code?: string
  outputPrefix?: string
  scopeValue?: string
}

export interface SelectedExtensionSource {
  extension_id: string
  extension_name: string
  command: string
  command_display_name?: string
  field: string
  display_name: string
  data_type: ExtensionDataType
  unit?: string
}

export interface ExtensionDataSourceGroup {
  extension_id: string
  extension_name: string
  commands: Array<{
    command: string
    command_display_name: string
    fields: Array<{
      field: string
      display_name: string
      data_type: ExtensionDataType
      unit?: string
    }>
  }>
}

export interface ExtensionCommandInfo {
  extension_id: string
  extension_name: string
  command_id: string
  command_name: string
  display_name: string
  description: string
  parameters: Array<{
    name: string
    display_name: string
    data_type: string
    required: boolean
    default_value?: unknown
    description?: string
  }>
}

export interface TestPreviewState {
  outputText: string
  metrics: TransformTestMetricRow[]
  count: number
  unverified: string[]
  warnings: string[]
  codeSuccess: boolean
}

export interface DeviceMetricDescriptor {
  name: string
  display_name: string
  data_type: string
  unit?: string
}

export type TransformTranslateFn = (key: string, params?: Record<string, unknown>) => string
