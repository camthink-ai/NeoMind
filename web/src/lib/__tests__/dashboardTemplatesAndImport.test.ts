import { describe, it, expect } from 'vitest'
import {
  BUILTIN_DASHBOARD_TEMPLATES,
  buildDashboardFromTemplate,
} from '../dashboardTemplates'
import {
  DASHBOARD_EXPORT_SCHEMA_VERSION,
  exportDashboardJson,
  parseImportedDashboardJson,
} from '../dashboardExportImport'
import type { Dashboard, GenericComponent } from '@/types/dashboard'

describe('Built-in Dashboard Templates (Zero-Device-First)', () => {
  it('defines zero-device system-health and blank templates only', () => {
    const ids = BUILTIN_DASHBOARD_TEMPLATES.map((t) => t.id)
    expect(ids).toEqual(['system-health', 'blank'])

    const sysHealth = BUILTIN_DASHBOARD_TEMPLATES.find((t) => t.id === 'system-health')!
    expect(sysHealth.components).toHaveLength(9)
    expect(sysHealth.requiredResources?.devices).toBe(0)
  })

  it('builds system-health dashboard with fresh unique component IDs and system sources', () => {
    const built = buildDashboardFromTemplate('system-health', 'My System Monitor')
    expect(built.name).toBe('My System Monitor')
    expect(built.components).toHaveLength(9)

    const ids = new Set(built.components.map((c) => c.id))
    expect(ids.size).toBe(9)

    const cpuGauge = built.components.find((c) => c.type === 'gauge') as GenericComponent
    expect(cpuGauge).toBeDefined()
    expect(cpuGauge.dataSource).toMatchObject({
      type: 'system',
      source: 'system',
      id: 'host',
      sourceId: 'host',
      field: 'cpu_usage',
    })
    for (const c of built.components) {
      const ds = (c as GenericComponent).dataSource
      const list = Array.isArray(ds) ? ds : ds ? [ds] : []
      for (const item of list) {
        if (typeof item.refresh === 'number') {
          expect(item.refresh).toBeGreaterThan(0)
          expect(item.refresh).toBeLessThanOrEqual(60)
        }
      }
    }
  })

  it('aliases legacy "overview" template id to "system-health"', () => {
    const overviewBuilt = buildDashboardFromTemplate('overview', 'Legacy Overview')
    expect(overviewBuilt.components).toHaveLength(9)
    expect(overviewBuilt.components.some((c) => c.type === 'gauge')).toBe(true)
    expect(overviewBuilt.components.every((c) => c.position.y + c.position.h <= 10)).toBe(true)
  })

  it('falls back to blank canvas for unknown template ids', () => {
    const unknownBuilt = buildDashboardFromTemplate('iot-overview', 'Custom Empty')
    expect(unknownBuilt.name).toBe('Custom Empty')
    expect(unknownBuilt.components).toEqual([])
  })
})

describe('Dashboard JSON Export & Import', () => {
  it('exports portable JSON without id, timestamps, or runtime _saveTs and round-trips cleanly', () => {
    const built = buildDashboardFromTemplate('system-health', 'Exportable Monitor')
    const gaugeWithSaveTs = built.components.find((c) => c.type === 'gauge') as GenericComponent
    ;(gaugeWithSaveTs.dataSource as unknown as Record<string, unknown>)._saveTs = 999999

    const dashboard: Dashboard = {
      id: 'dash_123',
      name: built.name,
      layout: built.layout,
      components: built.components,
      createdAt: 1700000000000,
      updatedAt: 1700000005000,
      settings: { density: 'compact', defaultTimeWindow: 'last_1hour' },
    }

    const json = exportDashboardJson(dashboard)
    const rawParsed = JSON.parse(json) as Record<string, unknown>

    expect(rawParsed.schema_version).toBe(DASHBOARD_EXPORT_SCHEMA_VERSION)
    expect(rawParsed.id).toBeUndefined()
    expect(rawParsed.created_at).toBeUndefined()
    expect(rawParsed.updated_at).toBeUndefined()
    expect(json).not.toContain('_saveTs')

    const imported = parseImportedDashboardJson(json)
    expect(imported.ok).toBe(true)
    if (!imported.ok) return

    expect(imported.warnings).toEqual([])
    expect(imported.dashboard.name).toBe('Exportable Monitor')
    expect(imported.dashboard.components).toHaveLength(9)
    expect(imported.dashboard.settings?.density).toBe('compact')

    const originalIds = new Set(dashboard.components.map((c) => c.id))
    imported.dashboard.components.forEach((c) => {
      expect(originalIds.has(c.id)).toBe(false)
    })
  })

  it('rejects malformed JSON and missing components array', () => {
    const badSyntax = parseImportedDashboardJson('{not valid json')
    expect(badSyntax.ok).toBe(false)

    const missingComps = parseImportedDashboardJson('{"name":"No Components"}')
    expect(missingComps.ok).toBe(false)
    if (!missingComps.ok) {
      expect(missingComps.error).toContain('components')
    }
  })

  it('collects warnings for unknown widget types without failing valid structure', () => {
    const payload = JSON.stringify({
      name: 'Partial Custom',
      components: [
        {
          id: 'c1',
          type: 'clock-banner',
          position: { x: 0, y: 0, w: 12, h: 1 },
        },
        {
          id: 'c2',
          type: 'nonexistent-widget-xyz',
          position: { x: 0, y: 1, w: 6, h: 3 },
        },
      ],
    })

    const res = parseImportedDashboardJson(payload)
    expect(res.ok).toBe(true)
    if (!res.ok) return
    expect(res.dashboard.components).toHaveLength(2)
    expect(res.warnings).toEqual(['Unknown component type: nonexistent-widget-xyz'])
  })
})
