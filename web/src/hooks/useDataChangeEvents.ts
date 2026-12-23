/**
 * Global DataChanged listener — the client half of the server's data-change
 * middleware. Whenever a mutating request succeeds on a data domain (the AI
 * agent driving the neomind CLI, another client, a background job), the
 * backend publishes NeoMindEvent::DataChanged on the event bus; this hook
 * receives it and refreshes:
 *
 * - store-gated domains: invalidate the fetch cache + rerun the store loader
 * - everything else: bump the domain's dataVersion so pages that load data
 *   locally (via useDataVersion) refetch
 *
 * Events are debounced per domain — an agent command burst produces one
 * refetch, not ten. Dashboard echoes of our own saves are skipped (they
 * would overwrite in-progress edits, the same echo the CRUD slice
 * suppresses for DashboardUpdated SSE).
 */
import { useEffect, useRef } from 'react'
import { useStore } from '@/store'
import { getEventsConnection } from '@/lib/events'
import { fetchCache } from '@/lib/utils/async'
import { hasAnyRecentSelfSync } from '@/store/slices/dashboardCrudSlice'

const DEBOUNCE_MS = 400

/** fetchCache keys to invalidate per domain (store-gated loaders). */
const CACHE_KEYS: Record<string, string[]> = {
  devices: ['devices', 'deviceTypes', 'devicesCurrentBatch'],
  'device-types': ['deviceTypes'],
  extensions: ['extensions', 'extensionTypes'],
  instances: ['instances'],
  llm: ['llmBackends', 'llmBackendTypes'],
  sessions: ['sessions'],
}

const NON_EXTENSION_ID_SEGMENTS = new Set([
  'types',
  'dashboard-components',
  'pages',
  'capabilities',
  'commands',
  'market',
  'marketplace',
  'sync',
  'sync-status',
  'upload',
  'install',
  'discover',
  'register',
])

export function useDataChangeEvents() {
  const timers = useRef(new Map<string, ReturnType<typeof setTimeout>>())
  const pendingExtensionIds = useRef(new Set<string>())
  const extensionBroadcastAll = useRef(false)

  useEffect(() => {
    const timerMap = timers.current
    const extIdSet = pendingExtensionIds.current
    // Unfiltered connection (no category) so DataChanged reaches us.
    const conn = getEventsConnection('data-changes')

    const off = conn.on('DataChanged', (event) => {
      // The events channel wraps payloads: { id, type, timestamp, source,
      // data: { domain, method, path } }. Accept flat too, just in case.
      const raw = event as unknown as {
        domain?: string
        path?: string
        data?: { domain?: string; path?: string }
      }
      const domain = raw.domain ?? raw.data?.domain
      if (!domain) return
      if (domain === 'extensions') {
        const eventPath = raw.path ?? raw.data?.path
        const extMatch =
          typeof eventPath === 'string'
            ? eventPath.match(/\/extensions\/([^/?#]+)/)
            : null
        if (!extMatch) {
          extensionBroadcastAll.current = true
        } else {
          let decoded = extMatch[1]
          try {
            decoded = decodeURIComponent(extMatch[1])
          } catch {
            // Keep raw segment if malformed percent-encoding.
          }
          if (!decoded || NON_EXTENSION_ID_SEGMENTS.has(decoded)) {
            extensionBroadcastAll.current = true
          } else {
            extIdSet.add(decoded)
          }
        }
      }

      // Skip echoes of our own dashboard saves — refetching mid-edit would
      // clobber in-progress layout changes (same suppression as SSE echo).
      if (domain === 'dashboards' && hasAnyRecentSelfSync()) return

      const existing = timerMap.get(domain)
      if (existing) clearTimeout(existing)
      timerMap.set(
        domain,
        setTimeout(() => {
          timerMap.delete(domain)
          const s = useStore.getState()

          for (const key of CACHE_KEYS[domain] ?? []) fetchCache.invalidate(key)
          switch (domain) {
            case 'devices':
              void s.fetchDevices()
              void s.fetchDeviceTypes()
              break
            case 'device-types':
              void s.fetchDeviceTypes()
              break
            case 'extensions': {
              const broadcastAll = extensionBroadcastAll.current
              const ids = Array.from(extIdSet)
              extIdSet.clear()
              extensionBroadcastAll.current = false
              void s.fetchExtensions()
              if (typeof window !== 'undefined') {
                const detail =
                  !broadcastAll && ids.length === 1
                    ? { extensionId: ids[0] }
                    : undefined
                window.dispatchEvent(new CustomEvent('extensions-changed', { detail }))
              }
              break
            }
            case 'instances':
              void s.fetchInstances()
              break
            case 'llm':
              void s.loadBackends()
              break
            case 'sessions':
              void s.loadSessions()
              break
            case 'dashboards':
              void s.fetchDashboards()
              break
          }

          // Always bump so page-local loaders (useDataVersion) refetch too
          s.bumpDataVersion(domain)
        }, DEBOUNCE_MS)
      )
    })

    // Builtin model download completion: the wizard/indicator observe status,
    // but gated surfaces (chat empty state, agents banner) read llmBackends
    // from the store — refresh it so they flip without a manual reload. The
    // server also auto-activates, so onboarding's own 5s poll flips too.
    const offBuiltin = conn.on('ModelDownloadProgress', (event) => {
      const d = (event as { data?: { status?: string } }).data
      if (d?.status !== 'complete') return
      const s = useStore.getState()
      fetchCache.invalidate('llmBackends')
      void s.loadBackends()
    })

    return () => {
      off()
      offBuiltin()
      timerMap.forEach((t) => clearTimeout(t))
      timerMap.clear()
      extIdSet.clear()
      extensionBroadcastAll.current = false
    }
  }, [])
}
