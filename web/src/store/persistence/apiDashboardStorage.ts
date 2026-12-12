/**
 * API Dashboard Storage Implementation
 *
 * Extracted from implementations.ts to keep files focused and concise.
 */

import type {
  CreateDashboardDTO,
  DashboardDTO,
  DashboardStorage,
  StorageResult,
  UpdateDashboardDTO,
} from './types'
import { fromDashboardDTO, toCreateDashboardDTO, toUpdateDashboardDTO } from './types'
import type { Dashboard } from '@/types/dashboard'
import { CURRENT_DASHBOARD_KEY, LOCAL_STORAGE_KEY } from './localStorageDashboardStorage'

export interface DashboardApiClient {
  getDashboards: () => Promise<{ dashboards: DashboardDTO[]; count: number } | DashboardDTO[]>
  getDashboard: (id: string) => Promise<DashboardDTO>
  createDashboard: (dto: CreateDashboardDTO) => Promise<DashboardDTO>
  updateDashboard: (id: string, dto: UpdateDashboardDTO) => Promise<DashboardDTO>
  deleteDashboard: (id: string) => Promise<unknown>
  reorderDashboards: (dashboardIds: string[]) => Promise<unknown>
}

function findAuthoredComponent(
  authored: Dashboard['components'],
  savedComp: Dashboard['components'][number],
  idx: number,
) {
  if (savedComp.id) {
    const byId = authored.find((c) => c.id === savedComp.id)
    if (byId) return byId
  }
  return authored[idx]
}

function positionsDiffer(
  authored: Dashboard['components'],
  saved: Dashboard['components'],
): boolean {
  if (authored.length !== saved.length) return false
  for (let i = 0; i < saved.length; i++) {
    const match = findAuthoredComponent(authored, saved[i], i)
    const a = match?.position
    const s = saved[i]?.position
    if (!a || !s) continue
    if (a.x !== s.x || a.y !== s.y || a.w !== s.w || a.h !== s.h) {
      return true
    }
  }
  return false
}

async function createWithAuthoredPositions(
  api: DashboardApiClient,
  dashboard: Dashboard,
): Promise<Dashboard> {
  const { id: _id, createdAt: _createdAt, updatedAt: _updatedAt, ...payload } = dashboard
  const createDto = toCreateDashboardDTO(payload)
  const result = await api.createDashboard(createDto)
  const created = fromDashboardDTO(result)
  if (dashboard.components.length > 0 && positionsDiffer(dashboard.components, created.components)) {
    try {
      const patched = await api.updateDashboard(
        created.id,
        toUpdateDashboardDTO({
          ...created,
          components: created.components.map((comp, idx) => {
            const match = findAuthoredComponent(dashboard.components, comp, idx)
            return {
              ...comp,
              position: match ? { ...match.position } : comp.position,
            }
          }),
        }),
      )
      return fromDashboardDTO(patched)
    } catch {
      return created
    }
  }
  return created
}

export class ApiDashboardStorage implements DashboardStorage {
  private api: DashboardApiClient | null = null
  private currentDashboardId: string | null = null

  private async getApi(): Promise<DashboardApiClient> {
    if (!this.api) {
      const module = await import('@/lib/api')
      this.api = module.api as unknown as DashboardApiClient
    }
    return this.api
  }

  async load(): Promise<StorageResult<Dashboard[]>> {
    try {
      const api = await this.getApi()
      const response = await api.getDashboards()

      // Backend returns { dashboards: Dashboard[], count: number }
      const dashboards = 'dashboards' in response
        ? response.dashboards.map(fromDashboardDTO)
        : Array.isArray(response)
          ? response.map(fromDashboardDTO)
          : []

      return { data: dashboards, error: null }
    } catch (error) {
      return {
        data: null,
        error: error instanceof Error ? error : new Error('Failed to load from API'),
      }
    }
  }

  async save(dashboards: Dashboard[]): Promise<StorageResult<void>> {
    // API doesn't support bulk save - sync individual dashboards instead
    // Cache to localStorage for instant access
    try {
      localStorage.setItem(LOCAL_STORAGE_KEY, JSON.stringify(dashboards))
    } catch {
      // Ignore cache errors
    }
    return { data: undefined, error: null }
  }

  async sync(dashboard: Dashboard): Promise<StorageResult<Dashboard>> {
    try {
      const api = await this.getApi()

      // Check if this is a local-only dashboard (has local UUID format, not server format)
      // Server IDs are like "dashboard_1234567890" (timestamp-based)
      // Local IDs are UUIDs like "550e8400-e29b-41d4-a716-446655440000"
      const isLocalDashboard = dashboard.id && !dashboard.id.startsWith('dashboard_')

      // For local dashboards, try to create on server
      if (isLocalDashboard) {
        try {
          // Don't include the local ID - let server generate it
          const created = await createWithAuthoredPositions(api, dashboard)
          return { data: created, error: null }
        } catch (createError) {
          console.warn('[ApiStorage] Dashboard creation failed:', createError)
          // Return local version - do NOT fall through to avoid querying server with local UUID
          return { data: dashboard, error: null }
        }
      }

      // For server dashboards, try to update
      const existing = await api.getDashboard(dashboard.id).catch(() => null)

      if (existing) {
        // Update existing - use UpdateDashboardRequest format
        const updateDto = toUpdateDashboardDTO(dashboard)
        const result = await api.updateDashboard(dashboard.id, updateDto)
        // Backend returns full Dashboard
        return { data: fromDashboardDTO(result), error: null }
      } else {
        // Dashboard doesn't exist on server - re-create it (the server
        // issues a FRESH id). Strip the dead id first: the DTO's
        // Omit<'id'> only catches object literals, and a variable carrying
        // the stale id let clones pile up under the dead cache entry on
        // every retry.
        try {
          const created = await createWithAuthoredPositions(api, dashboard)
          return { data: created, error: null }
        } catch (createError) {
          // Create failed - keep local version
          console.warn('[ApiStorage] Dashboard sync failed, using local version:', createError)
          return { data: dashboard, error: null }
        }
      }
    } catch (error) {
      return {
        data: null,
        error: error instanceof Error ? error : new Error('Failed to sync to API'),
      }
    }
  }

  async delete(id: string): Promise<StorageResult<void>> {
    try {
      const api = await this.getApi()
      await api.deleteDashboard(id)

      // Also remove from local cache
      try {
        const stored = localStorage.getItem(LOCAL_STORAGE_KEY)
        if (stored) {
          const dashboards = JSON.parse(stored) as Dashboard[]
          const filtered = dashboards.filter(d => d.id !== id)
          localStorage.setItem(LOCAL_STORAGE_KEY, JSON.stringify(filtered))
        }
      } catch {
        // Ignore cache errors
      }

      return { data: undefined, error: null }
    } catch (error) {
      return {
        data: null,
        error: error instanceof Error ? error : new Error('Failed to delete from API'),
      }
    }
  }

  async reorder(dashboardIds: string[]): Promise<StorageResult<void>> {
    try {
      const api = await this.getApi()
      await api.reorderDashboards(dashboardIds)
      return { data: undefined, error: null }
    } catch (error) {
      return {
        data: null,
        error: error instanceof Error ? error : new Error('Failed to reorder via API'),
      }
    }
  }

  isAvailable(): boolean {
    // API is always considered available if we have network
    // Errors will be caught during operations
    return typeof window !== 'undefined' && navigator.onLine
  }

  getType(): string {
    return 'api'
  }

  getCurrentDashboardId(): string | null {
    return this.currentDashboardId
  }

  setCurrentDashboardId(id: string | null): void {
    this.currentDashboardId = id
    // Also sync to localStorage
    if (id) {
      localStorage.setItem(CURRENT_DASHBOARD_KEY, id)
    } else {
      localStorage.removeItem(CURRENT_DASHBOARD_KEY)
    }
  }

  clear(): void {
    // Clear local cache only - server data remains
    localStorage.removeItem(LOCAL_STORAGE_KEY)
    localStorage.removeItem(CURRENT_DASHBOARD_KEY)
    this.currentDashboardId = null
  }
}
