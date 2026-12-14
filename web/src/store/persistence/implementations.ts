/**
 * Persistence Layer - Storage Implementations
 *
 * Concrete implementations of DashboardStorage for different backends.
 */

import type {
  DashboardStorage,
  StorageResult,
} from './types'
import type { Dashboard } from '@/types/dashboard'
import i18n from '@/i18n/config'
import { notifyError } from '@/lib/notify'
import {
  LocalStorageDashboardStorage,
  LOCAL_STORAGE_KEY,
} from './localStorageDashboardStorage'
import { ApiDashboardStorage } from './apiDashboardStorage'

export { LocalStorageDashboardStorage } from './localStorageDashboardStorage'
export { ApiDashboardStorage } from './apiDashboardStorage'

// ============================================================================
// Server-sync failure tracking (Hybrid storage)
// ============================================================================
// The Hybrid layer syncs local-first and swallows API failures by design, so
// callers cannot otherwise tell that the server is now stale. The store layer
// uses this timestamp to avoid letting a server-backed refetch clobber local
// state that never reached the backend. Module-level is intentional: it resets
// on page reload, where reading the server (merged with the local cache) is
// the correct ground truth again.

let lastServerSyncFailureAt = 0
let lastSyncFailureNotifiedAt = 0

/** Background retries for a failed server sync before giving up (local state stays authoritative). */
const SERVER_SYNC_RETRIES = 3
/** Base backoff for sync retries; each attempt waits base × (attempt + 1). */
const SERVER_SYNC_RETRY_BASE_MS = 3000

/** Has a server sync failed within the given window (default 30s)? */
export function hasRecentServerSyncFailure(windowMs: number = 30_000): boolean {
  return lastServerSyncFailureAt !== 0 && Date.now() - lastServerSyncFailureAt < windowMs
}

function noteServerSyncFailure(): void {
  lastServerSyncFailureAt = Date.now()
  // Syncs fire on every drag/config change — throttle the user-facing toast to
  // once a minute so an offline backend doesn't spam.
  const now = Date.now()
  if (now - lastSyncFailureNotifiedAt > 60_000) {
    lastSyncFailureNotifiedAt = now
    void i18n
      .loadNamespaces('dashboard')
      .catch(() => undefined)
      .then(() => {
        notifyError(
          i18n.t('dashboard:syncFailureNotify', 'Changes are saved locally but could not reach the server.'),
        )
      })
  }
}

const LOCAL_STORAGE_CACHE_TIMESTAMP_KEY = 'neomind_dashboards_cache_ts'
const LOCAL_TO_SERVER_ID_KEY = 'neomind_local_to_server_id'
const CACHE_TTL_MS = 5 * 60 * 1000 // 5 minutes

// ============================================================================
// Hybrid Storage (API with localStorage fallback)
// ============================================================================

export class HybridDashboardStorage implements DashboardStorage {
  private apiStorage: ApiDashboardStorage
  private localStorage: LocalStorageDashboardStorage
  private cacheEnabled: boolean
  // Track in-flight sync operations for local dashboards to prevent duplicate creation.
  // Key: local UUID, Value: the Promise resolving to the server dashboard (or null).
  private pendingSync: Map<string, Promise<StorageResult<Dashboard>>> = new Map()
  /// Bumped by clear() (logout). In-flight syncs capture it before their
  /// awaits; a post-clear localStorage write would resurrect the previous
  /// account's dashboard into the next account's local-only merge.
  private epoch = 0
  // Map local UUID -> server ID so subsequent syncs use the server ID.
  private localToServerId: Map<string, string> = new Map()
  // Cross-tab watchers: fired when another tab writes the shared cache.
  private remoteCacheListeners: Set<() => void> = new Set()

  constructor(options: { cacheEnabled?: boolean } = {}) {
    this.apiStorage = new ApiDashboardStorage()
    this.localStorage = new LocalStorageDashboardStorage()
    this.cacheEnabled = options.cacheEnabled ?? true
    // Restore persisted ID mapping from localStorage
    this.loadIdMapping()

    // [cross-tab] localStorage 'storage' events fire in OTHER tabs on
    // every write. Without this, each tab holds an independent id mapping
    // and dashboard array — the second tab to save overwrote the first's
    // dashboards wholesale, and the same local UUID synced from both tabs
    // created the dashboard twice on the server. On a remote write:
    // refresh this tab's id mapping (kills the duplicate-create path) and
    // notify the store layer to refetch (kills the stale-overwrite path).
    if (typeof window !== 'undefined') {
      window.addEventListener('storage', (e: StorageEvent) => {
        if (e.key !== LOCAL_STORAGE_KEY && e.key !== LOCAL_TO_SERVER_ID_KEY) return
        if (e.key === LOCAL_TO_SERVER_ID_KEY) {
          this.localToServerId.clear()
          this.loadIdMapping()
        }
        this.remoteCacheListeners.forEach(cb => {
          try { cb() } catch { /* listener errors are not ours to propagate */ }
        })
      })
    }
  }

  /**
   * Subscribe to remote (other-tab) writes of the shared cache. Returns an
   * unsubscribe function. Store layers use this to refetch instead of
   * clobbering with their stale in-memory copy.
   */
  onRemoteCacheChange(cb: () => void): () => void {
    this.remoteCacheListeners.add(cb)
    return () => this.remoteCacheListeners.delete(cb)
  }

  /** Persist localToServerId mapping to localStorage */
  private persistIdMapping(): void {
    try {
      const entries = Array.from(this.localToServerId.entries())
      localStorage.setItem(LOCAL_TO_SERVER_ID_KEY, JSON.stringify(entries))
    } catch { /* ignore storage errors */ }
  }

  /** Restore localToServerId mapping from localStorage */
  private loadIdMapping(): void {
    try {
      const stored = localStorage.getItem(LOCAL_TO_SERVER_ID_KEY)
      if (stored) {
        const entries = JSON.parse(stored) as [string, string][]
        for (const [local, server] of entries) {
          this.localToServerId.set(local, server)
        }
      }
    } catch { /* ignore corrupt data */ }
  }

  async load(): Promise<StorageResult<Dashboard[]>> {
    // Try API first
    const apiResult = await this.apiStorage.load()

    if (apiResult.error || !apiResult.data) {
      console.warn('[HybridStorage] API load failed, checking error type:', apiResult.error?.message)

      // Check if the error is because the dashboards table doesn't exist
      // In this case, fall back to localStorage instead of clearing it
      // This allows users to work locally when backend is unavailable
      const errorMessage = apiResult.error?.message || ''
      const isTableNotExist = errorMessage.includes("Table 'dashboards' does not exist") ||
                             errorMessage.includes('does not exist')

      if (isTableNotExist) {
        return this.localStorage.load()
      }

      // For other errors, fall back to localStorage but check cache freshness
      const cacheAge = this.getCacheAge()
      if (cacheAge !== null && cacheAge > CACHE_TTL_MS) {
        console.warn('[HybridStorage] Cache is stale (' + Math.round(cacheAge / 1000) + 's old), returning empty')
        return { data: [], error: null }
      }

      console.warn('[HybridStorage] API load failed, falling back to localStorage')
      return this.localStorage.load()
    }

    // Merge instead of overwrite, and RETURN the merged list (the old code
    // cached the merge but returned the raw server list — local-only and
    // offline-edited dashboards were invisible until a cold start, and the
    // next in-memory save then overwrote the cache with the server's stale
    // versions). Dashboards that only exist locally must survive a
    // successful API load; offline edits must not be handed back to the
    // server as ground truth.
    if (apiResult.data) {
      const merged = this.mergeServerWithLocalOnly(apiResult.data)
      if (this.cacheEnabled) {
        this.localStorage.save(merged).catch(() => {})
        this.updateCacheTimestamp()
      }
      return { data: merged, error: null }
    }

    return apiResult
  }

  /**
   * Merge the server list with the local cache, newest-write-wins:
   *
   * 1. [offline-edit recovery] For dashboards present on BOTH sides, a
   *    STRICTLY NEWER local copy (by `updatedAt`) wins — it holds edits made
   *    while the backend was unreachable. The old merge let the stale server
   *    version overwrite the newer cache unconditionally, permanently losing
   *    those edits on reload ("local-first" was only "local-until-reload").
   *    Trade-off: an offline edit made after another client deleted the
   *    dashboard resurrects it — losing the edit is worse than resurrecting.
   *    Recovered winners are re-synced in the background so the server heals.
   * 2. Local-only dashboards (no server id, no mapping) survive as before.
   * 3. Dashboards whose mapped server ID is absent from the server list were
   *    deleted from another client (and not edited locally since) — dropped.
   */
  /**
   * Normalize a timestamp to milliseconds for comparisons ONLY.
   *
   * The server persists `updated_at` as Unix SECONDS (chrono timestamp())
   * while the frontend writes `updatedAt` as Date.now() MILLISECONDS, and
   * fromDashboardDTO passes the value through unchanged. Comparing raw
   * values made every local copy "newer" than every server copy (~1.7e12 vs
   * ~1.7e9) — the merge then "recovered" everything on every load, healing
   * forever and silently reverting other clients' edits. Threshold 1e12
   * (Sep 2001 in ms) cleanly separates the two regimes.
   */
  private static normalizeToMs(ts: number | undefined): number {
    if (typeof ts !== 'number' || !Number.isFinite(ts)) return 0
    return ts < 1e12 ? ts * 1000 : ts
  }

  private mergeServerWithLocalOnly(serverDashboards: Dashboard[]): Dashboard[] {
    try {
      const stored = localStorage.getItem(LOCAL_STORAGE_KEY)
      if (!stored) return serverDashboards
      const local = JSON.parse(stored) as Dashboard[]
      if (!Array.isArray(local)) return serverDashboards
      const serverIds = new Set(serverDashboards.map(d => d.id))

      // Newest local copy per server id (direct match or via the mapping).
      const localByServerId = new Map<string, Dashboard>()
      for (const d of local) {
        if (!d || typeof d !== 'object' || typeof d.id !== 'string') continue
        const serverId = serverIds.has(d.id) ? d.id : this.localToServerId.get(d.id)
        if (!serverId || !serverIds.has(serverId)) continue
        const prev = localByServerId.get(serverId)
        if (
          !prev ||
          HybridDashboardStorage.normalizeToMs(d.updatedAt) > HybridDashboardStorage.normalizeToMs(prev.updatedAt)
        ) {
          localByServerId.set(serverId, d)
        }
      }

      const recovered: Dashboard[] = []
      const merged = serverDashboards.map(sd => {
        const ld = localByServerId.get(sd.id)
        if (
          ld &&
          HybridDashboardStorage.normalizeToMs(ld.updatedAt) >
            HybridDashboardStorage.normalizeToMs(sd.updatedAt)
        ) {
          const winner = { ...ld, id: sd.id }
          recovered.push(winner)
          return winner
        }
        return sd
      })

      // Heal the server with the recovered versions (fire-and-forget).
      for (const winner of recovered) {
        void this.sync(winner).catch(() => { /* retried on the next edit */ })
      }

      const localOnly = local.filter(d =>
        d && typeof d === 'object' && typeof d.id === 'string' &&
        !serverIds.has(d.id) && !this.localToServerId.has(d.id) &&
        // Server-born dashboards (dashboard_* ids) NEVER enter the id
        // mapping — a board absent from a successful server response was
        // deleted server-side (another client / recreated data dir). Without
        // this arm it resurrected as "localOnly" forever: every edit PUT the
        // dead id (the 404 the UI surfaces) and every background sync
        // cloned a duplicate server-side (the recreate result was discarded).
        !d.id.startsWith('dashboard_'),
      )
      return localOnly.length > 0 ? [...merged, ...localOnly] : merged
    } catch {
      return serverDashboards
    }
  }

  async save(dashboards: Dashboard[]): Promise<StorageResult<void>> {
    // Always save to localStorage immediately for responsiveness
    const localResult = await this.localStorage.save(dashboards)

    // Try to sync to API in background
    this.syncToApi(dashboards).catch(() => {
      // API sync failed, but local save succeeded
      console.warn('[HybridStorage] Background API sync failed')
    })

    return localResult
  }

  async sync(dashboard: Dashboard): Promise<StorageResult<Dashboard>> {
    // Check if this is a local dashboard (UUID format, not server format)
    const isLocalDashboard = dashboard.id && !dashboard.id.startsWith('dashboard_')

    if (isLocalDashboard) {
      // Check if we already have a pending sync for this local ID
      const pending = this.pendingSync.get(dashboard.id)
      if (pending) {
        // A sync is already in progress for this dashboard.
        // Wait for it, then update with our latest data using the server ID.
        try {
          const result = await pending
          if (result.data) {
            // Map the local ID to the server ID for future syncs
            this.localToServerId.set(dashboard.id, result.data.id)
            this.persistIdMapping()
            // Use LATEST dashboard data (not stale result.data) to avoid
            // losing rapid edits that arrived while the first sync was in flight
            const updatedDashboard = { ...dashboard, id: result.data.id, updatedAt: Date.now() }
            return this.doServerSync(updatedDashboard)
          }
        } catch (err) {
          console.warn('[HybridStorage] Pending sync failed, retrying:', err)
        }
      }

      // Check if we already resolved this local ID to a server ID
      const serverId = this.localToServerId.get(dashboard.id)
      if (serverId) {
        // Already synced before - just update the server dashboard
        const updatedDashboard = { ...dashboard, id: serverId, updatedAt: Date.now() }
        return this.doServerSync(updatedDashboard)
      }

      // First time syncing this local dashboard - lock it
      const syncPromise = this.apiStorage.sync(dashboard)
      this.pendingSync.set(dashboard.id, syncPromise)

      const entryEpoch = this.epoch
      try {
        const apiResult = await syncPromise
        if (this.epoch !== entryEpoch) {
          // A clear() (logout) raced this sync: persisting now would write
          // the previous account's dashboard back into local storage after
          // it was wiped.
          return apiResult
        }
        if (apiResult.data && apiResult.data.id !== dashboard.id) {
          // Server assigned a new ID - map it
          this.localToServerId.set(dashboard.id, apiResult.data.id)
          this.persistIdMapping()
          // Update localStorage with the server version
          await this.localStorage.sync(apiResult.data)
          return apiResult
        }
        return apiResult
      } catch (apiError) {
        console.warn('[HybridStorage] API sync failed for new dashboard, using local only:', apiError)
        // Fall through to local sync
        return this.localStorage.sync(dashboard)
      } finally {
        this.pendingSync.delete(dashboard.id)
      }
    }

    // For server dashboards, sync to both localStorage and API
    return this.doServerSync(dashboard)
  }

  /**
   * Sync a dashboard that already has a server ID to both localStorage and API.
   *
   * API failures are recorded via noteServerSyncFailure() (timestamp + throttled
   * user toast) and retried a few times with backoff — a successful retry
   * closes the window in which a server-backed refetch could clobber the newer
   * local state. The local result is always returned: the UI keeps its
   * optimistic state regardless of server outcome.
   */
  private async doServerSync(dashboard: Dashboard): Promise<StorageResult<Dashboard>> {
    const localResult = await this.localStorage.sync(dashboard)
    const payload = localResult.data || dashboard

    for (let attempt = 0; attempt <= SERVER_SYNC_RETRIES; attempt++) {
      try {
        const apiResult = await this.apiStorage.sync(payload)
        if (!apiResult.error) {
          lastServerSyncFailureAt = 0
          // Dead-id re-issue adoption: the server just re-created this board
          // under a NEW id (the old one was deleted elsewhere / data reset).
          // Swap the cache entry — delete the dead id, save the server copy —
          // so the dead id stops resurfacing and stops cloning a duplicate
          // on every background sync. In-memory store state heals through
          // the DashboardUpdated realtime refetch the server-side create
          // emits.
          if (apiResult.data && apiResult.data.id !== dashboard.id) {
            await this.localStorage.delete(dashboard.id).catch(() => {})
            await this.localStorage.sync(apiResult.data).catch(() => {})
          }
          return localResult
        }
        console.warn('[HybridStorage] API sync error for dashboard:', dashboard.id, apiResult.error)
      } catch (err) {
        console.warn('[HybridStorage] API sync failed for dashboard:', dashboard.id, err)
      }
      noteServerSyncFailure()
      if (attempt < SERVER_SYNC_RETRIES) {
        await new Promise(resolve => setTimeout(resolve, SERVER_SYNC_RETRY_BASE_MS * (attempt + 1)))
      }
    }

    return localResult
  }

  async delete(id: string): Promise<StorageResult<void>> {
    // Delete from localStorage first
    const localResult = await this.localStorage.delete(id)

    // Try to delete from API in background
    this.apiStorage.delete(id).catch(() => {
      console.warn('[HybridStorage] API delete failed for dashboard:', id)
    })

    return localResult
  }

  async reorder(dashboardIds: string[]): Promise<StorageResult<void>> {
    // Local first for instant UI
    const localResult = await this.localStorage.reorder(dashboardIds)
    // API second for persistence (awaited so caller can roll back on failure)
    const apiResult = await this.apiStorage.reorder(dashboardIds)
    if (apiResult.error) {
      console.warn('[HybridStorage] API reorder failed:', apiResult.error)
      return apiResult
    }
    return localResult
  }

  isAvailable(): boolean {
    return this.localStorage.isAvailable() || this.apiStorage.isAvailable()
  }

  getType(): string {
    return 'hybrid'
  }

  // Helper to sync all dashboards to API
  // Only syncs dashboards that already have a server ID mapping.
  // Local-only dashboards are synced through the dedicated sync() method
  // which handles ID mapping to prevent duplicate creation.
  private async syncToApi(dashboards: Dashboard[]): Promise<void> {
    const results = await Promise.allSettled(
      dashboards
        .filter(d => {
          // Only sync if the dashboard has a server ID (not local-only)
          const serverId = this.localToServerId.get(d.id)
          return serverId || d.id.startsWith('dashboard_')
        })
        .map(d => this.apiStorage.sync(d))
    )
    // Surface bulk-sync failures through the same channel as doServerSync so
    // the store can guard refetches while the server is behind local state.
    for (const result of results) {
      if (result.status === 'rejected') {
        noteServerSyncFailure()
      } else if (result.value?.error) {
        noteServerSyncFailure()
      }
    }
  }

  // Expose current dashboard helpers from localStorage
  getCurrentDashboardId(): string | null {
    return this.localStorage.getCurrentDashboardId()
  }

  setCurrentDashboardId(id: string | null): void {
    this.localStorage.setCurrentDashboardId(id)
  }

  clear(): void {
    this.epoch++
    this.localStorage.clear()
    this.localToServerId.clear()
    this.pendingSync.clear()
    try { localStorage.removeItem(LOCAL_STORAGE_CACHE_TIMESTAMP_KEY) } catch { /* cache keys may not exist */ }
    try { localStorage.removeItem(LOCAL_TO_SERVER_ID_KEY) } catch { /* cache keys may not exist */ }
  }

  /** Get cache age in milliseconds, or null if no timestamp */
  private getCacheAge(): number | null {
    try {
      const ts = localStorage.getItem(LOCAL_STORAGE_CACHE_TIMESTAMP_KEY)
      if (!ts) return null
      return Date.now() - parseInt(ts, 10)
    } catch {
      return null
    }
  }

  /** Update the cache timestamp to now */
  private updateCacheTimestamp(): void {
    try {
      localStorage.setItem(LOCAL_STORAGE_CACHE_TIMESTAMP_KEY, String(Date.now()))
    } catch { /* timestamp is best-effort */ }
  }
}

// ============================================================================
// Factory
// ============================================================================

export interface CreateStorageOptions {
  type?: 'local' | 'api' | 'hybrid'
  cacheEnabled?: boolean
}

export function createDashboardStorage(options: CreateStorageOptions = {}): DashboardStorage {
  const { type = 'hybrid', cacheEnabled = true } = options

  switch (type) {
    case 'local':
      return new LocalStorageDashboardStorage()
    case 'api':
      return new ApiDashboardStorage()
    case 'hybrid':
      return new HybridDashboardStorage({ cacheEnabled })
    default:
      return new HybridDashboardStorage({ cacheEnabled })
  }
}
