/// Tests for dashboard persistence DTO conversion
import { describe, it, expect } from 'vitest'
import { toDashboardDTO, fromDashboardDTO } from '../persistence/types'
import type { Dashboard } from '@/types/dashboard'

function makeDashboard(components: Dashboard['components']): Dashboard {
  return {
    id: 'dashboard_test',
    name: 'Test',
    layout: { columns: 12, rows: 'auto' },
    components,
    createdAt: 1700000000000,
    updatedAt: 1700000000001,
  } as Dashboard
}

const baseComponent = {
  id: 'comp-1',
  type: 'value-card',
  position: { x: 0, y: 0, w: 4, h: 3 },
  title: 'Test Card',
}

describe('toDashboardDTO', () => {
  it('strips the runtime _saveTs stamp from a single data_source', () => {
    const dash = makeDashboard([
      {
        ...baseComponent,
        dataSource: { source: 'device', id: 'dev-1', field: 'temperature', mode: 'latest', _saveTs: 1700000000002 },
      } as unknown as Dashboard['components'][number],
    ])
    const dto = toDashboardDTO(dash)
    const ds = dto.components[0].data_source as Record<string, unknown>
    expect(ds).toBeDefined()
    expect(ds).not.toHaveProperty('_saveTs')
    expect(ds.source).toBe('device')
    expect(ds.field).toBe('temperature')
  })

  it('strips _saveTs from every entry of a data_source list', () => {
    const dash = makeDashboard([
      {
        ...baseComponent,
        dataSource: [
          { source: 'device', id: 'dev-1', field: 'temperature', mode: 'latest', _saveTs: 1 },
          { source: 'device', id: 'dev-1', field: 'humidity', mode: 'latest' },
        ],
      } as unknown as Dashboard['components'][number],
    ])
    const dto = toDashboardDTO(dash)
    const list = dto.components[0].data_source as Record<string, unknown>[]
    expect(list).toHaveLength(2)
    for (const ds of list) {
      expect(ds).not.toHaveProperty('_saveTs')
    }
    expect(list[1].field).toBe('humidity')
  })

  it('passes through a data_source without runtime fields unchanged', () => {
    const raw = { source: 'system', id: 'neomind', field: 'free_memory', mode: 'latest' }
    const dash = makeDashboard([{ ...baseComponent, dataSource: { ...raw } } as Dashboard['components'][number]])
    const dto = toDashboardDTO(dash)
    expect(dto.components[0].data_source).toEqual(raw)
  })

  it('keeps data_source absent when the component has none', () => {
    const dash = makeDashboard([{ ...baseComponent } as Dashboard['components'][number]])
    const dto = toDashboardDTO(dash)
    expect(dto.components[0].data_source).toBeUndefined()
  })

  it('round-trips DashboardSettings between camelCase and snake_case DTO', () => {
    const dash = {
      ...makeDashboard([]),
      settings: {
        defaultTimeWindow: 'last_6hours' as const,
        density: 'compact' as const,
        refreshInterval: 30,
        themeOverride: 'dark' as const,
      },
    }
    const dto = toDashboardDTO(dash)
    expect(dto.settings).toEqual({
      default_time_window: 'last_6hours',
      density: 'compact',
      refresh_interval: 30,
      theme_override: 'dark',
    })
    const back = fromDashboardDTO(dto)
    expect(back.settings).toEqual(dash.settings)
  })

  it('preserves display on BusinessComponent when loading from DTO', () => {
    const dto = {
      id: 'dashboard_biz',
      name: 'Biz',
      layout: { columns: 12, rows: 'auto', breakpoints: { lg: 1200, md: 996, sm: 768, xs: 480 } },
      components: [
        {
          id: 'dev-1',
          type: 'device-card',
          position: { x: 0, y: 0, w: 4, h: 3 },
          title: 'Sensor',
          display: { showGrid: false, color: '#22c55e' },
          config: { showLastSeen: true },
        },
      ],
      created_at: 1700000000,
      updated_at: 1700000001,
    }
    const back = fromDashboardDTO(dto as unknown as Parameters<typeof fromDashboardDTO>[0])
    const comp = back.components[0] as unknown as Record<string, unknown>
    expect(comp.display).toEqual({ showGrid: false, color: '#22c55e' })
    expect(comp.config).toEqual({ showLastSeen: true })

    const roundTrip = toDashboardDTO(back)
    expect(roundTrip.components[0].display).toEqual({ showGrid: false, color: '#22c55e' })
    expect(roundTrip.components[0].config).toEqual({ showLastSeen: true })
  })
})
