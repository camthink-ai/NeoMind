/**
 * Updater factory for configSchema modules.
 *
 * Creates the standard updater callbacks that each schema function needs:
 * updateConfig, updateNestedConfig, updateDataSource, updateDataMapping.
 */

import type { SchemaContext, Updaters } from './types'

export function makeUpdaters(
  _config: Record<string, unknown>,
  ctx: SchemaContext,
): Updaters {
  const { setConfigTitle, selectedComponent, updateComponent, setComponentConfig } = ctx

  const updateConfig = (key: string) => (value: unknown) => {
    if (key === 'title') {
      const titleValue = typeof value === 'string' ? value : String(value ?? '')
      setConfigTitle(titleValue)
      if (selectedComponent) {
        updateComponent(selectedComponent.id, { title: titleValue }, false)
      }
    }
    setComponentConfig(prev => {
      const updated = { ...prev, [key]: value }
      return updated
    })
  }

  const updateNestedConfig = (parent: string, key: string) => (value: unknown) => {
    setComponentConfig(prev => {
      const existingParent = prev[parent]
      const parentObj = existingParent && typeof existingParent === 'object' && !Array.isArray(existingParent)
        ? (existingParent as Record<string, unknown>)
        : {}
      return {
        ...prev,
        [parent]: { ...parentObj, [key]: value },
      }
    })
  }

  const updateDataSource = (ds: unknown) => {
    setComponentConfig(prev => ({ ...prev, dataSource: ds }))
  }

  const updateDataMapping = (newMapping: unknown) => {
    setComponentConfig(prev => ({ ...prev, dataMapping: newMapping }))
  }

  return { updateConfig, updateNestedConfig, updateDataSource, updateDataMapping }
}
