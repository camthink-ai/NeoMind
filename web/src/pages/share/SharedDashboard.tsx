/**
 * Shared Dashboard Page
 *
 * Public page for viewing shared dashboards without authentication.
 * Intercepts ALL fetch calls at the window level to route through
 * the backend share proxy — works for fetchAPI, direct fetch, and
 * extension UMD bundle fetch calls alike.
 */

import { useEffect, useState, useMemo, useRef, useCallback, Component } from 'react'
import type { ReactNode, ErrorInfo } from 'react'
import { useParams, useSearchParams } from 'react-router-dom'
import { useTranslation } from 'react-i18next'
import i18n from '@/i18n/config'
import { fetchAPI } from '@/lib/api'
import { AlertTriangle, Eye, Zap, EyeOff, Camera, Loader2, Maximize2 } from 'lucide-react'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { toast } from '@/components/ui/use-toast'
import {
  buildScreenshotFilename,
  captureDashboardElement,
  downloadDataUrl,
} from '@/lib/dashboardScreenshot'
import { LoadingState } from '@/components/shared/LoadingState'
import { EmptyStateCompact } from '@/components/shared/EmptyState'
import { ThemeToggle } from '@/components/layout/ThemeToggle'
import { DashboardGrid } from '@/components/dashboard/DashboardGrid'
import { DashboardViewProvider } from '@/components/dashboard/shared'
import { ShareModeProvider } from '@/components/dashboard/ShareModeContext'
import { renderDashboardComponent } from '@/pages/dashboard-components/Renderers'
import { fromDashboardDTO } from '@/store/persistence/types'
import { communityRegistry } from '@/components/dashboard/registry/CommunityRegistry'
import { dynamicRegistry } from '@/components/dashboard/registry/DynamicRegistry'
import { useStore } from '@/store'
import type { Dashboard, DashboardComponent, TimeWindowConfig, TimeWindowType } from '@/types/dashboard'
import type { FrontendComponentMeta } from '@/types/frontend-component'
import { textNano } from '@/design-system/tokens/typography'

// ============================================================================
// Error boundary for graceful degradation of unsupported components
// ============================================================================

interface ErrorBoundaryProps {
  children: ReactNode
  fallback?: ReactNode
}

interface ErrorBoundaryState {
  hasError: boolean
}

class ComponentErrorBoundary extends Component<ErrorBoundaryProps, ErrorBoundaryState> {
  state: ErrorBoundaryState = { hasError: false }

  static getDerivedStateFromError(): ErrorBoundaryState {
    return { hasError: true }
  }

  componentDidCatch(error: Error, _info: ErrorInfo) {
    console.warn('[SharedDashboard] Component failed to render:', error.message)
  }

  render() {
    if (this.state.hasError) {
      return this.props.fallback || (
        <div className="flex flex-col items-center justify-center h-full min-h-[120px] p-4 text-center">
          <EyeOff className="h-5 w-5 text-muted-foreground mb-2" />
          <p className="text-xs text-muted-foreground">{i18n.t('dashboardComponents:sharedDashboard.componentUnavailable')}</p>
        </div>
      )
    }
    return this.props.children
  }
}

// ============================================================================
// Types
// ============================================================================

interface SharedDashboardData {
  dashboard: Dashboard
  permissions: {
    allow_interactive: boolean
  }
  expires_at: number | null
}

// ============================================================================
// Window fetch interception for share proxy
// ============================================================================

/**
 * Install a global fetch interceptor that rewrites all /api/... URLs
 * to /api/share/:token/proxy/... — catches fetchAPI, direct fetch,
 * and extension UMD bundle calls.
 *
 * Returns a cleanup function to restore the original fetch.
 */
function installShareProxy(token: string): () => void {
  const originalFetch = window.fetch
  const proxyPrefix = `/api/share/${token}/proxy/`

  window.fetch = function (input: RequestInfo | URL, init?: RequestInit) {
    let url: string

    if (typeof input === 'string') {
      url = input
    } else if (input instanceof URL) {
      url = input.toString()
    } else if (input instanceof Request) {
      url = input.url
    } else {
      return originalFetch.call(this, input, init)
    }

    // Only rewrite relative URLs starting with /api/ — never rewrite absolute
    // URLs (http://...) or URLs that merely contain /api/ in their path.
    // This prevents accidental interception of third-party API calls.
    if (url.startsWith('/api/')) {
      const afterApi = url.slice(5) // skip '/api/'
      // Don't double-rewrite share proxy paths or the share data endpoint
      if (!afterApi.startsWith('share/')) {
        const newUrl = proxyPrefix + afterApi
        return originalFetch.call(this, newUrl, init)
      }
    }

    return originalFetch.call(this, input, init)
  }

  return () => {
    window.fetch = originalFetch
  }
}

// ============================================================================
// Shared Dashboard Component
// ============================================================================

export function SharedDashboard() {
  const { token } = useParams<{ token: string }>()
  const [searchParams] = useSearchParams()
  const isSnapshotMode = searchParams.get('snapshot') === '1'
  const snapshotTheme = searchParams.get('theme')
  const showSnapshotHeader = !isSnapshotMode || searchParams.get('header') === '1'

  const { t } = useTranslation('dashboardComponents')
  const [data, setData] = useState<SharedDashboardData | null>(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<string | null>(null)
  const [contentReady, setContentReady] = useState(false)
  const [snapshotReady, setSnapshotReady] = useState(false)
  const proxyCleanupRef = useRef<(() => void) | null>(null)
  const captureRef = useRef<HTMLDivElement>(null)
  const [screenshotBusy, setScreenshotBusy] = useState(false)

  // Force requested theme in headless Chrome snapshot mode
  useEffect(() => {
    if (!isSnapshotMode) return
    const root = document.documentElement
    const prevDark = root.classList.contains('dark')
    const prevScheme = root.style.colorScheme
    const useDark = snapshotTheme === 'dark'
    root.classList.toggle('dark', useDark)
    root.style.colorScheme = useDark ? 'dark' : 'light'
    return () => {
      root.classList.toggle('dark', prevDark)
      root.style.colorScheme = prevScheme
    }
  }, [isSnapshotMode, snapshotTheme])

  // Signal data-snapshot-ready once components, fonts, images, and charts settle
  useEffect(() => {
    if (!isSnapshotMode || loading || !data) return
    const hasComponents = (data.dashboard.components?.length ?? 0) > 0
    if (hasComponents && !contentReady) return

    let cancelled = false
    const waitAndMarkReady = async () => {
      try {
        if (typeof document !== 'undefined' && 'fonts' in document) {
          await Promise.race([
            (document as any).fonts.ready,
            new Promise((r) => setTimeout(r, 1500)),
          ])
        }
        const rootEl = captureRef.current
        if (rootEl) {
          const allImgs = Array.from(rootEl.querySelectorAll('img'))
          for (const img of allImgs) {
            if (img.loading === 'lazy') {
              img.loading = 'eager'
            }
          }
          const imgs = allImgs.filter((img) => !img.complete)
          if (imgs.length > 0) {
            await Promise.race([
              Promise.all(
                imgs.map(
                  (img) =>
                    new Promise<void>((resolve) => {
                      img.addEventListener('load', () => resolve(), { once: true })
                      img.addEventListener('error', () => resolve(), { once: true })
                    }),
                ),
              ),
              new Promise((r) => setTimeout(r, 2500)),
            ])
          }
        }
        await new Promise((r) => setTimeout(r, hasComponents ? 600 : 100))
      } finally {
        if (!cancelled) setSnapshotReady(true)
      }
    }

    void waitAndMarkReady()
    return () => {
      cancelled = true
    }
  }, [isSnapshotMode, loading, data, contentReady])

  const handleContentReady = useCallback(() => setContentReady(true), [])

  const handleDownloadScreenshot = useCallback(async () => {
    const target = captureRef.current
    if (!target || screenshotBusy || !data?.dashboard) return
    setScreenshotBusy(true)
    try {
      const dataUrl = await captureDashboardElement(target)
      downloadDataUrl(dataUrl, buildScreenshotFilename(data.dashboard.name))
      toast({ title: t('visualDashboard.screenshot.downloadSuccess') })
    } catch (err) {
      toast({
        title: t('visualDashboard.screenshot.failed'),
        description: err instanceof Error ? err.message : undefined,
        variant: 'destructive',
      })
    } finally {
      setScreenshotBusy(false)
    }
  }, [data?.dashboard, screenshotBusy, t])

  useEffect(() => {
    setContentReady(false)
    setSnapshotReady(false)

    if (!token) {
      setError(t('sharedDashboard.noShareToken'))
      setLoading(false)
      return
    }

    let mounted = true

    // Load dashboard data using direct fetch (no proxy needed for /share/:token)
    const init = async () => {
      try {
        const result = await fetchAPI<SharedDashboardData>(`/share/${token}`, {
          skipAuth: true,
          skipGlobalError: true,
          skipErrorToast: true,
        })
        if (mounted) {
          // Install global fetch proxy BEFORE mounting SharedDashboardContent so no
          // child effect can ever issue an un-proxied /api/... request.
          proxyCleanupRef.current = installShareProxy(token)
          setData({
            dashboard: convertShareResponse(result),
            permissions: result.permissions,
            expires_at: result.expires_at,
          })
        }
      } catch (e) {
        if (mounted) {
          const msg = e instanceof Error ? e.message : ''
          if (msg.includes('doctype') || msg.includes('Unexpected token')) {
            setError(t('sharedDashboard.serverError'))
          } else {
            setError(msg || t('sharedDashboard.failedToLoad'))
          }
        }
      } finally {
        if (mounted) setLoading(false)
      }
    }

    init()
    return () => {
      mounted = false
      proxyCleanupRef.current?.()
      proxyCleanupRef.current = null
    }
  }, [token])

  // Loading state
  if (loading) {
    return (
      <div className="h-screen flex items-center justify-center bg-background">
        <LoadingState size="lg" text={t('sharedDashboard.loading')} />
      </div>
    )
  }

  // Error state
  if (error || !data) {
    return (
      <div
        className="h-screen flex items-center justify-center bg-background"
        data-snapshot-root={isSnapshotMode ? 'true' : undefined}
        data-snapshot-error={isSnapshotMode ? 'true' : undefined}
      >
        <div className="flex flex-col items-center gap-3 text-center max-w-md px-4">
          <AlertTriangle className="h-10 w-10 text-warning" />
          <h2 className="text-lg font-semibold">{error || t('sharedDashboard.dashboardNotFound')}</h2>
          <p className="text-sm text-muted-foreground">
            {error?.includes('expired') ? t('sharedDashboard.shareLinkExpired') : t('sharedDashboard.couldNotLoad')}
          </p>
        </div>
      </div>
    )
  }

  const isInteractive = data.permissions.allow_interactive

  return (
    <div
      className={
        isSnapshotMode
          ? 'flex flex-col bg-background'
          : 'flex h-screen flex-col bg-background'
      }
      data-snapshot-root={isSnapshotMode ? 'true' : undefined}
      data-snapshot-ready={isSnapshotMode && snapshotReady ? 'true' : undefined}
    >
      {isSnapshotMode && (
        <style>{`
          html, body, #root { height: auto !important; min-height: 0 !important; overflow: visible !important; }
          *, *::before, *::after { animation: none !important; transition: none !important; }
        `}</style>
      )}
      {/* Header */}
      {showSnapshotHeader && (
        <header className="shrink-0 flex items-center justify-between px-4 py-2.5 safe-top bg-background z-10">
          <div className="flex items-center gap-2">
            <h1 className="text-sm font-semibold">{data.dashboard.name}</h1>
            {!isSnapshotMode && (
              <span className={`inline-flex items-center gap-1 px-1.5 py-0.5 rounded ${textNano} font-medium bg-muted text-muted-foreground`}>
                {isInteractive ? (
                  <><Zap className="h-3 w-3" /> {t('sharedDashboard.interactive')}</>
                ) : (
                  <><Eye className="h-3 w-3" /> {t('sharedDashboard.readOnly')}</>
                )}
              </span>
            )}
          </div>
          {!isSnapshotMode && (
            <div className="flex items-center gap-1">
              <Button
                variant="ghost"
                size="icon"
                className="h-8 w-8"
                onClick={() => { void handleDownloadScreenshot() }}
                disabled={!data.dashboard.components?.length || screenshotBusy}
                title={
                  screenshotBusy
                    ? t('visualDashboard.screenshot.capturing')
                    : t('visualDashboard.screenshot.downloadPng')
                }
                aria-label={t('visualDashboard.screenshot.downloadPng')}
              >
                {screenshotBusy ? (
                  <Loader2 className="h-4 w-4 animate-spin" />
                ) : (
                  <Camera className="h-4 w-4" />
                )}
              </Button>
              <ThemeToggle />
              <span className="text-xs text-muted-foreground">{t('sharedDashboard.poweredBy')}</span>
            </div>
          )}
        </header>
      )}

      {/* Dashboard Content - reuse same rendering pipeline */}
      <div className={isSnapshotMode ? 'flex-1 overflow-visible p-4 relative' : 'flex-1 overflow-auto p-4 pb-safe relative'}>
        {data.dashboard.components && data.dashboard.components.length > 0 ? (
          <div ref={captureRef} className="w-full">
            <ShareModeProvider value={{ isShared: true, allowInteractive: isInteractive }}>
              <SharedDashboardContent
                dashboard={data.dashboard}
                isSnapshotMode={isSnapshotMode}
                onReady={handleContentReady}
              />
            </ShareModeProvider>
          </div>
        ) : (
          <EmptyStateCompact title={t('sharedDashboard.noComponents')} />
        )}
      </div>
    </div>
  )
}

// ============================================================================
// Dashboard Content (reuses renderDashboardComponent from main dashboard)
// ============================================================================

interface SharedDashboardContentProps {
  dashboard: Dashboard
  isSnapshotMode?: boolean
  onReady?: () => void
}

function SharedDashboardContent({ dashboard, isSnapshotMode = false, onReady }: SharedDashboardContentProps) {
  const { t } = useTranslation('dashboardComponents')
  const [ready, setReady] = useState(false)
  const [expandedComponent, setExpandedComponent] = useState<DashboardComponent | null>(null)
  const onReadyRef = useRef(onReady)
  onReadyRef.current = onReady

  const density = dashboard.settings?.density ?? 'normal'
  const defaultTw = dashboard.settings?.defaultTimeWindow
  const globalTimeWindow = useMemo<TimeWindowConfig | null>(() => {
    if (!defaultTw || defaultTw === 'component') return null
    return { type: defaultTw as TimeWindowType }
  }, [defaultTw])

  // Get store actions for fetching device data
  const fetchDevices = useStore(s => s.fetchDevices)
  const fetchDeviceTypes = useStore(s => s.fetchDeviceTypes)
  const fetchDevicesCurrentBatch = useStore(s => s.fetchDevicesCurrentBatch)

  // Fetch installed components and device data
  useEffect(() => {
    let mounted = true

    const withTimeout = <T,>(promise: Promise<T>, ms: number): Promise<T | undefined> =>
      isSnapshotMode
        ? Promise.race([promise, new Promise<undefined>((resolve) => setTimeout(() => resolve(undefined), ms))])
        : promise

    const loadData = async () => {
      // Phase 1: fetch registries and base data in parallel
      await withTimeout(
        Promise.allSettled([
          fetchAPI<{ components: FrontendComponentMeta[] }>('/frontend-components', { skipAuth: true })
            .then(res => {
              if (mounted && res.components?.length) {
                communityRegistry.syncFromApi(res.components)
              }
            })
            .catch(e => console.warn('[SharedDashboard] Community components:', e)),

          fetchAPI<{ components: any[] }>('/extensions/dashboard-components', { skipAuth: true })
            .then(res => {
              if (mounted && res.components?.length) {
                for (const comp of res.components) {
                  dynamicRegistry.register(comp.extension_id || 'unknown', comp.extension_name || '', comp)
                }
              }
            })
            .catch(e => console.warn('[SharedDashboard] Extension components:', e)),

          // Devices + device types (must complete before current-batch fetch)
          fetchDevices().catch(e => console.warn('[SharedDashboard] Devices:', e)),
          fetchDeviceTypes().catch(e => console.warn('[SharedDashboard] Device types:', e)),
        ]),
        5000,
      )

      // Phase 2: fetch current values for all bound devices
      if (mounted) {
        try {
          const devices = useStore.getState().devices
          if (devices.length > 0) {
            await withTimeout(fetchDevicesCurrentBatch(devices.map(d => d.id)), 3000)
          }
        } catch (e) {
          console.warn('[SharedDashboard] Device current values:', e)
        }
      }

      if (mounted) {
        setReady(true)
        onReadyRef.current?.()
      }
    }

    loadData()
    return () => { mounted = false }
  }, [fetchDevices, fetchDeviceTypes, fetchDevicesCurrentBatch, isSnapshotMode])

  // Polling: refresh device current values every 30s for real-time updates
  // (shared dashboard has no WebSocket, so we poll instead)
  useEffect(() => {
    if (!ready) return
    const interval = setInterval(async () => {
      try {
        const devices = useStore.getState().devices
        if (devices.length > 0) {
          await fetchDevicesCurrentBatch(devices.map(d => d.id))
        }
      } catch {
        // silently ignore polling errors
      }
    }, 30_000)
    return () => clearInterval(interval)
  }, [ready, fetchDevicesCurrentBatch])

  const gridComponents = useMemo(
    () =>
      dashboard.components.map((comp) => ({
        id: comp.id,
        position: comp.position,
        children: (
          <ComponentErrorBoundary>
            <div className="relative h-full group/card">
              <div className="h-full w-full flex flex-col">
                {renderDashboardComponent(comp, false)}
              </div>
              {!isSnapshotMode && (
                <Button
                  type="button"
                  variant="secondary"
                  size="icon"
                  aria-label={t('visualDashboard.expandCard')}
                  onClick={(e) => {
                    e.stopPropagation()
                    setExpandedComponent(comp)
                  }}
                  className="absolute top-2 right-2 z-10 h-7 w-7 opacity-0 group-hover/card:opacity-100 focus:opacity-100 transition-opacity shadow-sm border border-border backdrop-blur-sm"
                  style={{ backgroundColor: 'color-mix(in oklch, var(--background) 85%, transparent)' }}
                >
                  <Maximize2 className="h-3.5 w-3.5" />
                </Button>
              )}
            </div>
          </ComponentErrorBoundary>
        ),
      })),
    [dashboard.components, isSnapshotMode, t],
  )

  if (!ready) {
    return (
      <div className="flex items-center justify-center h-64">
        <LoadingState size="md" />
      </div>
    )
  }

  return (
    <DashboardViewProvider
      globalTimeWindow={globalTimeWindow}
      density={density}
      onExpandComponent={setExpandedComponent}
    >
      <DashboardGrid components={gridComponents} editMode={false} density={density} />
      <Dialog
        open={!!expandedComponent}
        onOpenChange={(open) => { if (!open) setExpandedComponent(null) }}
      >
        <DialogContent className="max-w-4xl w-[90vw] h-[75vh] flex flex-col">
          <DialogHeader>
            <DialogTitle>{expandedComponent?.title || expandedComponent?.type}</DialogTitle>
          </DialogHeader>
          <div className="flex-1 min-h-0">
            {expandedComponent && renderDashboardComponent(expandedComponent, false)}
          </div>
        </DialogContent>
      </Dialog>
    </DashboardViewProvider>
  )
}

/**
 * Convert raw API share response to internal Dashboard format.
 * The backend returns snake_case (data_source) but components expect camelCase (dataSource).
 */
function convertShareResponse(raw: any): Dashboard {
  return fromDashboardDTO(raw.dashboard ?? raw)
}

export default SharedDashboard
