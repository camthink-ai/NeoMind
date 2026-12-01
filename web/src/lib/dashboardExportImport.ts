/**
 * Dashboard JSON Export & Import Utilities (v1.4.3)
 *
 * Produces portable schema-versioned JSON without instance-specific IDs, timestamps,
 * or runtime `_saveTs` markers, and safely parses/validates imported JSON payloads.
 */

import type { Dashboard, DashboardComponent } from '@/types/dashboard'
import { toDashboardDTO, fromDashboardDTO, type DashboardDTO, type ComponentDTO } from '@/store/persistence/types'
import { componentRegistry } from '@/components/dashboard/registry/registry'
import { BUILTIN_DEFAULT_LAYOUT } from './dashboardTemplates'

export const DASHBOARD_EXPORT_SCHEMA_VERSION = 1

export type ImportDashboardResult =
  | {
      ok: true
      dashboard: Omit<Dashboard, 'id' | 'createdAt' | 'updatedAt'>
      warnings: string[]
    }
  | {
      ok: false
      error: string
    }

/** Serialize a dashboard into portable pretty-printed JSON. */
export function exportDashboardJson(dashboard: Dashboard): string {
  const dto = toDashboardDTO(dashboard)
  const payload = {
    schema_version: DASHBOARD_EXPORT_SCHEMA_VERSION,
    name: dto.name,
    layout: dto.layout,
    ...(dto.settings ? { settings: dto.settings } : {}),
    components: dto.components,
  }
  return JSON.stringify(payload, null, 2)
}

/** Trigger a browser file download for the exported dashboard JSON. */
export function downloadDashboardJson(dashboard: Dashboard): void {
  const json = exportDashboardJson(dashboard)
  const blob = new Blob([json], { type: 'application/json' })
  const url = URL.createObjectURL(blob)
  const safeName = (dashboard.name || 'dashboard')
    .trim()
    .replace(/[^\w\u4e00-\u9fa5-]+/g, '_')
    .replace(/^_+|_+$/g, '')
  const filename = `${safeName || 'dashboard'}.dashboard.json`

  const a = document.createElement('a')
  a.href = url
  a.download = filename
  document.body.appendChild(a)
  a.click()
  document.body.removeChild(a)
  URL.revokeObjectURL(url)
}

function makeFreshComponentId(type: string, index: number): string {
  const rand = Math.random().toString(36).slice(2, 8)
  return `${type}_${index}_${rand}`
}

/** Parse and normalize an imported dashboard JSON string. */
export function parseImportedDashboardJson(
  raw: string,
  knownTypes?: Set<string>,
): ImportDashboardResult {
  if (!raw || !raw.trim()) {
    return { ok: false, error: 'Empty JSON input' }
  }

  let parsed: unknown
  try {
    parsed = JSON.parse(raw)
  } catch (err) {
    return {
      ok: false,
      error: err instanceof Error ? err.message : 'Invalid JSON syntax',
    }
  }

  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    return { ok: false, error: 'Dashboard JSON must be an object' }
  }

  const obj = parsed as Record<string, unknown>
  if (!Array.isArray(obj.components)) {
    return { ok: false, error: 'Missing required "components" array' }
  }

  const known = knownTypes ?? new Set(Object.keys(componentRegistry))
  const warnings: string[] = []
  const seenUnknown = new Set<string>()

  const normalizedRawComponents: ComponentDTO[] = []
  for (let i = 0; i < obj.components.length; i++) {
    const item = obj.components[i]
    if (!item || typeof item !== 'object' || Array.isArray(item)) {
      return { ok: false, error: `Invalid component entry at index ${i}` }
    }
    const comp = item as Record<string, unknown>
    if (typeof comp.type !== 'string' || !comp.type.trim()) {
      return { ok: false, error: `Component at index ${i} is missing a valid "type"` }
    }
    const compType = comp.type.trim()
    if (!known.has(compType) && !seenUnknown.has(compType)) {
      seenUnknown.add(compType)
      warnings.push(`Unknown component type: ${compType}`)
    }
    normalizedRawComponents.push({
      ...(comp as unknown as ComponentDTO),
      id: typeof comp.id === 'string' && comp.id.trim() ? comp.id : `tmp_${i}`,
      type: compType,
    })
  }

  const rawLayout =
    obj.layout && typeof obj.layout === 'object' && !Array.isArray(obj.layout)
      ? (obj.layout as Record<string, unknown>)
      : {}

  const layout: DashboardDTO['layout'] = {
    columns: typeof rawLayout.columns === 'number' && rawLayout.columns > 0 ? rawLayout.columns : BUILTIN_DEFAULT_LAYOUT.columns,
    rows:
      rawLayout.rows === 'auto' || typeof rawLayout.rows === 'number'
        ? rawLayout.rows
        : BUILTIN_DEFAULT_LAYOUT.rows,
    breakpoints:
      rawLayout.breakpoints && typeof rawLayout.breakpoints === 'object' && !Array.isArray(rawLayout.breakpoints)
        ? {
            ...BUILTIN_DEFAULT_LAYOUT.breakpoints,
            ...(rawLayout.breakpoints as Partial<DashboardDTO['layout']['breakpoints']>),
          }
        : structuredClone(BUILTIN_DEFAULT_LAYOUT.breakpoints),
  }

  const rawName = typeof obj.name === 'string' ? obj.name.trim() : ''
  const dto: DashboardDTO = {
    id: 'import_tmp',
    name: rawName || 'Imported Dashboard',
    layout,
    components: normalizedRawComponents,
    created_at: Date.now(),
    updated_at: Date.now(),
    ...(obj.settings && typeof obj.settings === 'object' && !Array.isArray(obj.settings)
      ? { settings: obj.settings as DashboardDTO['settings'] }
      : {}),
  }

  const converted = fromDashboardDTO(dto)
  const freshComponents: DashboardComponent[] = converted.components.map((comp, idx) => ({
    ...comp,
    id: makeFreshComponentId(comp.type, idx),
  }))

  return {
    ok: true,
    dashboard: {
      name: converted.name,
      layout: converted.layout,
      components: freshComponents,
      ...(converted.settings ? { settings: converted.settings } : {}),
    },
    warnings,
  }
}
