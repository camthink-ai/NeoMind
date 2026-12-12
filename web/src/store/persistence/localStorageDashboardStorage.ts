/**
 * LocalStorage Dashboard Storage Implementation
 *
 * Extracted from implementations.ts to keep files focused and concise.
 */

import type { DashboardStorage, StorageResult } from './types'
import type { Dashboard } from '@/types/dashboard'
import { generateId } from '@/lib/id'

export const LOCAL_STORAGE_KEY = 'neomind_dashboards'
export const CURRENT_DASHBOARD_KEY = 'neomind_current_dashboard_id'

export class LocalStorageDashboardStorage implements DashboardStorage {
  private storageKey: string

  constructor(storageKey: string = LOCAL_STORAGE_KEY) {
    this.storageKey = storageKey
  }

  async load(): Promise<StorageResult<Dashboard[]>> {
    try {
      const stored = localStorage.getItem(this.storageKey)
      if (!stored) {
        return { data: [], error: null }
      }

      let parsed: unknown
      try {
        parsed = JSON.parse(stored)
      } catch {
        return { data: [], error: null }
      }
      if (!Array.isArray(parsed)) return { data: [], error: null }
      const dashboards = parsed as Dashboard[]
      // Ensure all dashboards have valid components arrays (defensive against corrupted data)
      const normalized = dashboards
        .filter((d) => typeof d === 'object' && d !== null && 'id' in d)
        .map((d) => ({
          ...d,
          components: Array.isArray(d.components) ? d.components : [],
          layout: d.layout || { columns: 12, rows: 'auto' },
        })) as Dashboard[]
      return { data: normalized, error: null }
    } catch (error) {
      return {
        data: null,
        error: error instanceof Error ? error : new Error('Failed to load from localStorage'),
      }
    }
  }

  async save(dashboards: Dashboard[]): Promise<StorageResult<void>> {
    const serialized = JSON.stringify(dashboards)
    try {
      localStorage.setItem(this.storageKey, serialized)
      return { data: undefined, error: null }
    } catch (error) {
      // Attempt quota recovery: clear old data and retry once.
      // Keep the previous payload first — if the retry also fails (a single
      // oversized dashboard can exceed quota on its own), restoring it leaves
      // the last known-good state on disk instead of nothing.
      if (error instanceof DOMException && error.name === 'QuotaExceededError') {
        const previous = localStorage.getItem(this.storageKey)
        console.warn('[LocalStorage] Quota exceeded, clearing old dashboard data and retrying...')
        try {
          localStorage.removeItem(this.storageKey)
          localStorage.setItem(this.storageKey, serialized)
          return { data: undefined, error: null }
        } catch (retryError) {
          if (previous !== null) {
            try { localStorage.setItem(this.storageKey, previous) } catch { /* nothing more we can do */ }
          }
          return {
            data: null,
            error: retryError instanceof Error
              ? retryError
              : new Error('Failed to save to localStorage even after clearing'),
          }
        }
      }
      return {
        data: null,
        error: error instanceof Error ? error : new Error('Failed to save to localStorage'),
      }
    }
  }

  async sync(dashboard: Dashboard): Promise<StorageResult<Dashboard>> {
    try {
      // Load existing, update, and save back
      const result = await this.load()
      const dashboards = result.data || []

      // If dashboard doesn't have an ID, generate one for new dashboards
      const dashboardToSave = dashboard.id
        ? dashboard
        : { ...dashboard, id: generateId(), createdAt: Date.now(), updatedAt: Date.now() }

      const index = dashboards.findIndex(d => d.id === dashboardToSave.id)
      if (index >= 0) {
        dashboards[index] = dashboardToSave
      } else {
        dashboards.push(dashboardToSave)
      }

      await this.save(dashboards)
      return { data: dashboardToSave, error: null }
    } catch (error) {
      return {
        data: null,
        error: error instanceof Error ? error : new Error('Failed to sync to localStorage'),
      }
    }
  }

  async delete(id: string): Promise<StorageResult<void>> {
    try {
      const result = await this.load()
      const dashboards = (result.data || []).filter(d => d.id !== id)
      await this.save(dashboards)
      return { data: undefined, error: null }
    } catch (error) {
      return {
        data: null,
        error: error instanceof Error ? error : new Error('Failed to delete from localStorage'),
      }
    }
  }

  async reorder(dashboardIds: string[]): Promise<StorageResult<void>> {
    try {
      const result = await this.load()
      const all = result.data || []
      // Reindex the supplied order, then append any dashboards not in the
      // list (defensive — keeps localStorage consistent even if the caller
      // passed a partial list).
      const indexById = new Map(dashboardIds.map((id, i) => [id, i]))
      const reordered = [...all].sort((a, b) => {
        const ia = indexById.get(a.id)
        const ib = indexById.get(b.id)
        if (ia !== undefined && ib !== undefined) return ia - ib
        if (ia !== undefined) return -1
        if (ib !== undefined) return 1
        return 0
      }).map((d, i) => ({ ...d, sortOrder: i }))
      await this.save(reordered)
      return { data: undefined, error: null }
    } catch (error) {
      return {
        data: null,
        error: error instanceof Error ? error : new Error('Failed to reorder in localStorage'),
      }
    }
  }

  isAvailable(): boolean {
    try {
      localStorage.setItem('test', 'test')
      localStorage.removeItem('test')
      return true
    } catch {
      return false
    }
  }

  getType(): string {
    return 'local'
  }

  // Current dashboard helpers
  getCurrentDashboardId(): string | null {
    return localStorage.getItem(CURRENT_DASHBOARD_KEY)
  }

  setCurrentDashboardId(id: string | null): void {
    if (id) {
      localStorage.setItem(CURRENT_DASHBOARD_KEY, id)
    } else {
      localStorage.removeItem(CURRENT_DASHBOARD_KEY)
    }
  }

  clear(): void {
    localStorage.removeItem(this.storageKey)
    localStorage.removeItem(CURRENT_DASHBOARD_KEY)
  }
}
