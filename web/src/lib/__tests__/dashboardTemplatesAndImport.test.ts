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
    expect(sysHealth.components).toHaveLength(25)
    expect(sysHealth.requiredResources?.devices).toBe(0)
    expect(sysHealth.components.some((c) => c.type === 'section-header')).toBe(false)
    expect(sysHealth.components.filter((c) => c.type === 'kpi-group')).toHaveLength(1)
    expect(sysHealth.components.filter((c) => c.type === 'gauge')).toHaveLength(3)
    expect(sysHealth.components.filter((c) => c.type === 'bar-chart')).toHaveLength(0)
    expect(sysHealth.components.filter((c) => c.type === 'alert-feed')).toHaveLength(0)
    expect(sysHealth.components.filter((c) => c.type === 'image-display')).toHaveLength(1)
    expect(sysHealth.components.filter((c) => c.type === 'map-display')).toHaveLength(1)
    expect(sysHealth.components.filter((c) => c.type === 'sparkline').length).toBeGreaterThanOrEqual(1)
    const distinctTypes = new Set(sysHealth.components.map((c) => c.type))
    expect(distinctTypes.size).toBeGreaterThanOrEqual(14)
  })

  it('builds system-health dashboard with fresh unique component IDs, zero overlaps, backend min sizes, and system sources', () => {
    const built = buildDashboardFromTemplate('system-health', 'My System Monitor')
    expect(built.name).toBe('My System Monitor')
    expect(built.components).toHaveLength(25)

    const ids = new Set(built.components.map((c) => c.id))
    expect(ids.size).toBe(25)

    const backendMins: Record<string, [number, number]> = {
      'clock-banner': [2, 1],
      'value-card': [2, 1],
      'led-indicator': [1, 1],
      'progress-bar': [2, 1],
      'sparkline': [2, 1],
      'gauge': [2, 2],
      'kpi-group': [3, 2],
      'line-chart': [4, 3],
      'area-chart': [4, 3],
      'pie-chart': [2, 3],
      'markdown-display': [3, 2],
      'status-table': [3, 2],
      'image-display': [2, 2],
      'map-display': [4, 3],
      'alert-feed': [3, 3],
    }

    // Verify Row 1 status tiles stay compact h=1, Row 5 shows LAN/Wi-Fi/Bluetooth/Cellular connectivity,
    // custom mosaic matches user's exported layout, and region-aware MapDisplay omits hardcoded center
    const row1 = built.components.filter((c) => c.position.y === 1)
    expect(row1).toHaveLength(6)
    expect(row1.every((c) => c.position.w === 2 && c.position.h === 1)).toBe(true)

    const row5 = built.components.filter((c) => c.position.y === 5)
    expect(row5).toHaveLength(4)
    expect(row5.every((c) => c.type === 'led-indicator' && c.position.w === 3 && c.position.h === 1)).toBe(true)

    const gauges = built.components.filter((c) => c.type === 'gauge') as GenericComponent[]
    expect(gauges).toHaveLength(3)
    expect(gauges.every((g) => g.config?.variant === 'arc')).toBe(true)

    const memAlloc = built.components.find((c) => c.type === 'pie-chart') as GenericComponent
    expect(memAlloc.position).toMatchObject({ x: 10, y: 2, w: 2, h: 3 })

    const kpiGroup = built.components.find((c) => c.type === 'kpi-group') as GenericComponent
    expect(kpiGroup.position).toMatchObject({ x: 0, y: 6, w: 3, h: 3 })
    expect(kpiGroup.config?.size).toBe('sm')

    const mapComp = built.components.find((c) => c.type === 'map-display') as GenericComponent
    expect(mapComp).toBeDefined()
    expect(mapComp.position).toMatchObject({ x: 3, y: 8, w: 5, h: 5 })
    expect(mapComp.config?.center).toBeUndefined()
    expect(mapComp.config?.autoRegionMarker).toBe(true)

    const imageDemo = built.components.find((c) => c.type === 'image-display') as GenericComponent
    expect(imageDemo.position).toMatchObject({ x: 8, y: 7, w: 4, h: 5 })
    expect(imageDemo.config?.src).toBe('/demo-edge-vision.jpg')

    const statusTable = built.components.find((c) => c.type === 'status-table') as GenericComponent
    expect(statusTable.position).toMatchObject({ x: 0, y: 9, w: 3, h: 4 })

    const markdownComp = built.components.find((c) => c.type === 'markdown-display') as GenericComponent
    expect(markdownComp.position).toMatchObject({ x: 8, y: 12, w: 4, h: 5 })

    const lineChart = built.components.find((c) => c.type === 'line-chart') as GenericComponent
    expect(lineChart.position).toMatchObject({ x: 0, y: 13, w: 8, h: 4 })

    const occupied = new Set<string>()
    for (const c of built.components) {
      const { x, y, w, h } = c.position
      expect(x).toBeGreaterThanOrEqual(0)
      expect(y).toBeGreaterThanOrEqual(0)
      expect(x + w).toBeLessThanOrEqual(12)
      expect(y + h).toBeLessThanOrEqual(17)
      expect(h).toBeGreaterThanOrEqual(1)
      const [minW, minH] = backendMins[c.type] ?? [1, 1]
      expect(w).toBeGreaterThanOrEqual(minW)
      expect(h).toBeGreaterThanOrEqual(minH)
      for (let gx = x; gx < x + w; gx++) {
        for (let gy = y; gy < y + h; gy++) {
          const cell = `${gx},${gy}`
          expect(occupied.has(cell)).toBe(false)
          occupied.add(cell)
        }
      }
    }

    const cpuGauge = built.components.find((c) => c.type === 'gauge') as GenericComponent
    expect(cpuGauge).toBeDefined()
    expect(cpuGauge.dataSource).toMatchObject({
      type: 'system',
      source: 'system',
      id: 'host',
      sourceId: 'host',
      field: 'cpu_usage',
    })
    const boundFields = new Set<string>()
    for (const c of built.components) {
      const ds = (c as GenericComponent).dataSource
      const list = Array.isArray(ds) ? ds : ds ? [ds] : []
      for (const item of list) {
        expect(item.source).toBe('system')
        if (item.field) boundFields.add(item.field)
        if (typeof item.refresh === 'number') {
          expect(item.refresh).toBeGreaterThan(0)
          expect(item.refresh).toBeLessThanOrEqual(60)
        }
      }
    }
    expect(boundFields.has('host_ip')).toBe(true)
    expect(boundFields.has('gpu_usage')).toBe(true)
    expect(boundFields.has('lan_status')).toBe(true)
    expect(boundFields.has('wifi_ssid')).toBe(true)
    expect(boundFields.has('bluetooth_status')).toBe(true)
    expect(boundFields.has('cellular_status')).toBe(true)
    expect(boundFields.has('mqtt_status')).toBe(true)
    expect(boundFields.has('database_status')).toBe(true)
    expect(boundFields.has('services_summary_md')).toBe(true)
    expect(boundFields.has('process_cpu_percent')).toBe(true)
  })

  it('aliases legacy "overview" template id to "system-health"', () => {
    const overviewBuilt = buildDashboardFromTemplate('overview', 'Legacy Overview')
    expect(overviewBuilt.components).toHaveLength(25)
    expect(overviewBuilt.components.some((c) => c.type === 'gauge')).toBe(true)
    expect(overviewBuilt.components.every((c) => c.position.y + c.position.h <= 17)).toBe(true)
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
    expect(imported.dashboard.components).toHaveLength(25)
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
