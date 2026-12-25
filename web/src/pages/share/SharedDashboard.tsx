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
import { fetchAPI, getServerOrigin, waitForApiIdle } from '@/lib/api'
import { rewriteShareProxyUrl } from './shareProxy'
import { AlertTriangle, Eye, Zap, EyeOff, Camera, Loader2, Languages, Check } from 'lucide-react'
import { Button } from '@/components/ui/button'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu'
import { toast } from '@/components/ui/use-toast'
import {
  buildScreenshotFilename,
  captureDashboardElement,
  downloadDataUrl,
} from '@/lib/dashboardScreenshot'
import { normalizeSnapshotLang } from '@/lib/dashboardSnapshotUrl'
import { LoadingState } from '@/components/shared/LoadingState'
import { EmptyStateCompact } from '@/components/shared/EmptyState'
import { ThemeToggle } from '@/components/layout/ThemeToggle'
import { DashboardGrid } from '@/components/dashboard/DashboardGrid'
import { DashboardViewProvider } from '@/components/dashboard/shared'
import { ShareModeProvider } from '@/components/dashboard/ShareModeContext'
import { renderDashboardComponent } from '@/pages/dashboard-components/renderWidget'
import { fromDashboardDTO, type DashboardDTO } from '@/store/persistence/types'
import { communityRegistry } from '@/components/dashboard/registry/CommunityRegistry'
import { dynamicRegistry } from '@/components/dashboard/registry/DynamicRegistry'
import { useStore } from '@/store'
import type { Dashboard } from '@/types/dashboard'
import type { DashboardComponentDto } from '@/types'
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

interface SharedDashboardApiResponse {
  dashboard?: DashboardDTO
  permissions: {
    allow_interactive: boolean
  }
  expires_at: number | null
}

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
 * (relative and same-origin / configured NeoMind server origin absolute URLs)
 * to /api/share/:token/proxy/... — catches fetchAPI, direct fetch,
 * and extension UMD bundle calls (e.g. `@neomind/ext-ui`).
 *
 * Returns a cleanup function to restore the original fetch.
 */
function installShareProxy(token: string): () => void {
  const originalFetch = window.fetch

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

    const newUrl = rewriteShareProxyUrl(url, token, window.location.origin, getServerOrigin())
    if (newUrl !== null) {
      if (input instanceof Request) {
        return originalFetch.call(this, new Request(newUrl, input), init)
      }
      return originalFetch.call(this, newUrl, init)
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

const SHARE_LANGUAGES = [
  { code: 'en' as const, name: 'English' },
  { code: 'zh' as const, name: '简体中文' },
]

export function SharedDashboard() {
  const { token } = useParams<{ token: string }>()
  const [searchParams, setSearchParams] = useSearchParams()
  const isSnapshotMode = searchParams.get('snapshot') === '1'
  const snapshotTheme = searchParams.get('theme')
  const showSnapshotHeader = !isSnapshotMode || searchParams.get('header') === '1'
  const requestedLang = searchParams.get('lang')
  const normalizedRequestedLang = normalizeSnapshotLang(requestedLang) ?? null

  const { t, i18n: i18nInstance } = useTranslation('dashboardComponents')
  const currentLang: 'en' | 'zh' = i18nInstance.language?.toLowerCase().startsWith('zh') ? 'zh' : 'en'
  const [data, setData] = useState<SharedDashboardData | null>(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<string | null>(null)
  const [contentReady, setContentReady] = useState(false)
  const [snapshotReady, setSnapshotReady] = useState(false)
  const proxyCleanupRef = useRef<(() => void) | null>(null)
  const captureRef = useRef<HTMLDivElement>(null)
  const [screenshotBusy, setScreenshotBusy] = useState(false)

  // Follow `?lang=zh|en` from share link only when the URL query parameter changes
  useEffect(() => {
    const activeLang = normalizeSnapshotLang(i18nInstance.resolvedLanguage || i18nInstance.language)
    if (normalizedRequestedLang && activeLang !== normalizedRequestedLang) {
      void i18nInstance.changeLanguage(normalizedRequestedLang)
    }
  }, [normalizedRequestedLang, i18nInstance])

  const handleLanguageChange = useCallback((code: 'en' | 'zh') => {
    void i18nInstance.changeLanguage(code)
    if (searchParams.has('lang')) {
      const next = new URLSearchParams(searchParams)
      next.set('lang', code)
      setSearchParams(next, { replace: true })
    }
  }, [i18nInstance, searchParams, setSearchParams])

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

  // Signal data-snapshot-ready once components, widget API requests, fonts, images, and charts settle
  useEffect(() => {
    if (!isSnapshotMode || loading || !data) return
    const hasComponents = (data.dashboard.components?.length ?? 0) > 0
    if (hasComponents && !contentReady) return

    let cancelled = false
    const waitFrames = (count: number) =>
      new Promise<void>((resolve) => {
        let remaining = count
        const step = () => {
          if (cancelled || remaining <= 0) {
            resolve()
            return
          }
          remaining -= 1
          if (typeof requestAnimationFrame === 'function') {
            requestAnimationFrame(step)
          } else {
            setTimeout(step, 16)
          }
        }
        step()
      })

    const waitAndMarkReady = async () => {
      try {
        // 1. Let newly mounted DashboardGrid widgets run their effects and start API requests
        await waitFrames(2)
        if (cancelled) return

        // 2. Wait for widget API calls (telemetry, system stats, device current values, etc.) to settle
        if (hasComponents) {
          await waitForApiIdle({ quietMs: 200, timeoutMs: 5000 })
          if (cancelled) return
        }

        // 3. Flush React state updates from fetched data into the DOM (post-fetch images & SVG charts)
        await waitFrames(2)
        if (cancelled) return

        if (typeof document !== 'undefined' && 'fonts' in document && document.fonts) {
          await Promise.race([
            document.fonts.ready,
            new Promise((r) => setTimeout(r, 1500)),
          ])
          if (cancelled) return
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
            if (cancelled) return
          }
        }

        // 4. Final frame commit for Recharts SVG and layout stabilization
        await waitFrames(2)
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

  const tRef = useRef(t)
  tRef.current = t

  useEffect(() => {
    setContentReady(false)
    setSnapshotReady(false)

    if (!token) {
      setError(tRef.current('sharedDashboard.noShareToken'))
      setLoading(false)
      return
    }

    let mounted = true

    // Load dashboard data using direct fetch (no proxy needed for /share/:token)
    const init = async () => {
      try {
        const result = await fetchAPI<SharedDashboardApiResponse>(`/share/${token}`, {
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
            setError(tRef.current('sharedDashboard.serverError'))
          } else {
            setError(msg || tRef.current('sharedDashboard.failedToLoad'))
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

  const allowInteractive = data?.permissions.allow_interactive ?? false
  const shareModeValue = useMemo(
    () => ({ isShared: true, allowInteractive, isSnapshot: isSnapshotMode }),
    [allowInteractive, isSnapshotMode],
  )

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
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button
                    variant="ghost"
                    size="sm"
                    className="h-8 sm:h-8 gap-1 px-2 text-xs text-muted-foreground hover:text-foreground"
                    aria-label={t('common.language')}
                  >
                    <Languages className="h-4 w-4" />
                    <span className="hidden sm:inline">
                      {SHARE_LANGUAGES.find((l) => l.code === currentLang)?.name}
                    </span>
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end" className="min-w-[130px]">
                  {SHARE_LANGUAGES.map((lang) => (
                    <DropdownMenuItem
                      key={lang.code}
                      onClick={() => handleLanguageChange(lang.code)}
                      className="gap-2 cursor-pointer"
                    >
                      <span className="text-sm">{lang.name}</span>
                      {currentLang === lang.code && (
                        <Check className="ml-auto h-3.5 w-3.5 text-foreground" />
                      )}
                    </DropdownMenuItem>
                  ))}
                </DropdownMenuContent>
              </DropdownMenu>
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
            <ShareModeProvider value={shareModeValue}>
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
  const [ready, setReady] = useState(false)
  const onReadyRef = useRef(onReady)
  onReadyRef.current = onReady

  const density = dashboard.settings?.density ?? 'normal'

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

          fetchAPI<
            | Array<DashboardComponentDto & { extension_id?: string; extension_name?: string }>
            | { components?: Array<DashboardComponentDto & { extension_id?: string; extension_name?: string }> }
          >('/extensions/dashboard-components', { skipAuth: true })
            .then(res => {
              const components = Array.isArray(res) ? res : (res?.components ?? [])
              if (mounted && components.length > 0) {
                for (const comp of components) {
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
  // (shared dashboard has no WebSocket, so we poll instead; skip in snapshot mode)
  useEffect(() => {
    if (!ready || isSnapshotMode) return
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
  }, [ready, isSnapshotMode, fetchDevicesCurrentBatch])

  const gridComponents = useMemo(
    () =>
      dashboard.components.map((comp) => ({
        id: comp.id,
        position: comp.position,
        children: (
          <ComponentErrorBoundary>
            <div className="h-full w-full flex flex-col">
              {renderDashboardComponent(comp, false)}
            </div>
          </ComponentErrorBoundary>
        ),
      })),
    [dashboard.components],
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
      density={density}
    >
      <DashboardGrid components={gridComponents} editMode={false} density={density} />
    </DashboardViewProvider>
  )
}

/**
 * Convert raw API share response to internal Dashboard format.
 * The backend returns snake_case (data_source) but components expect camelCase (dataSource).
 */
function convertShareResponse(raw: SharedDashboardApiResponse | DashboardDTO): Dashboard {
  const dto = 'dashboard' in raw && raw.dashboard ? raw.dashboard : (raw as DashboardDTO)
  return fromDashboardDTO(dto)
}

export default SharedDashboard
