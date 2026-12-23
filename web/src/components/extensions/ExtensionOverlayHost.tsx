/**
 * ExtensionOverlayHost — global persistent host for extension-contributed
 * overlay components (`manifest.frontend.pages[]` with `nav_section: "overlay"`).
 *
 * - Lazy-loads the UMD bundle ONLY on the first `neomind:open-overlay` event
 *   (0 KB cold-start cost when installed overlays aren't opened).
 * - Stays mounted across route changes once loaded so real-time audio/WS
 *   sessions survive navigation while minimized.
 * - Implemented as a class component (matching ExtensionPageHost) to avoid
 *   React 18 dev Fast Refresh hook-signature corruption with UMD bundles.
 */

import { Component, type ComponentType } from 'react'
import i18n from 'i18next'
import { getExtensionPageTitle, type ExtensionPage } from '@/hooks/useExtensionPages'
import { useStore } from '@/store'
import { api } from '@/lib/api'
import { fetchCache } from '@/lib/utils/async'
import { loadExtensionUmd } from './loadExtensionUmd'

export const OVERLAY_OPEN_EVENT = 'neomind:open-overlay'
export const CHAT_SESSION_UPDATED_EVENT = 'neomind:chat-session-updated'

export interface OpenOverlayEventDetail {
  extensionId: string
  sessionId?: string | null
}

export interface ExtensionOverlayComponentProps {
  open: boolean
  minimized: boolean
  sessionId: string | null
  onOpen: () => void
  onMinimize: () => void
  onClose: () => void
}

export function openExtensionOverlay(
  extensionId: string,
  opts?: { sessionId?: string | null },
) {
  if (typeof window === 'undefined') return
  window.dispatchEvent(
    new CustomEvent<OpenOverlayEventDetail>(OVERLAY_OPEN_EVENT, {
      detail: {
        extensionId,
        sessionId: opts?.sessionId ?? null,
      },
    }),
  )
}

export interface ExtensionOverlayHostProps {
  page: ExtensionPage
}

interface HostState {
  Component: ComponentType<ExtensionOverlayComponentProps> | null
  open: boolean
  minimized: boolean
  sessionId: string | null
  error: string | null
  loading: boolean
}

export class ExtensionOverlayHost extends Component<ExtensionOverlayHostProps, HostState> {
  state: HostState = {
    Component: null,
    open: false,
    minimized: false,
    sessionId: null,
    error: null,
    loading: false,
  }

  private cancelled = false
  private creatingSession = false
  private openSeq = 0
  private createdSessionId: string | null = null
  private hadTurns = false

  componentDidMount() {
    // Reset on (re-)mount so React 18 StrictMode dev double-mount does not
    // leave `cancelled = true` permanently and silently drop open/load events.
    this.cancelled = false
    window.addEventListener(OVERLAY_OPEN_EVENT, this.handleOpenEvent as EventListener)
    window.addEventListener(CHAT_SESSION_UPDATED_EVENT, this.handleChatSessionUpdated as EventListener)
    window.addEventListener('extensions-changed', this.handleExtensionsChanged)
  }

  componentDidCatch(err: Error) {
    this.setState({
      error: err?.message || String(err),
      loading: false,
    })
  }

  componentWillUnmount() {
    this.cancelled = true
    this.openSeq += 1
    window.removeEventListener(OVERLAY_OPEN_EVENT, this.handleOpenEvent as EventListener)
    window.removeEventListener(CHAT_SESSION_UPDATED_EVENT, this.handleChatSessionUpdated as EventListener)
    window.removeEventListener('extensions-changed', this.handleExtensionsChanged)
  }

  private handleExtensionsChanged = () => {
    const wasOpen = this.state.open
    this.setState({ Component: null, loading: false, error: null }, () => {
      if (wasOpen && !this.cancelled) {
        this.load()
      }
    })
  }

  private syncChatHistory() {
    fetchCache.invalidate('sessions')
    const store = useStore.getState()
    void store.refreshCurrentSession()
    void store.loadSessions()
  }

  private handleChatSessionUpdated = (event: Event) => {
    this.hadTurns = true
    const detailSid = (event as CustomEvent<{ sessionId?: string | null }>).detail?.sessionId
    if (!this.state.sessionId && typeof detailSid === 'string' && detailSid.trim().length > 0) {
      this.setState({ sessionId: detailSid.trim() })
    }
    this.syncChatHistory()
  }

  private handleOpenEvent = (event: Event) => {
    const detail = (event as CustomEvent<OpenOverlayEventDetail>).detail
    if (!detail || detail.extensionId !== this.props.page.extension_id) return
    if (!this.state.Component && !this.state.loading) {
      this.load()
    }
    const explicitSid =
      typeof detail.sessionId === 'string' && detail.sessionId.trim().length > 0
        ? detail.sessionId.trim()
        : null
    if (explicitSid) {
      this.openSeq += 1
      this.createdSessionId = null
      this.hadTurns = false
      this.setState({
        open: true,
        minimized: false,
        sessionId: explicitSid,
        error: null,
      })
      return
    }
    // Re-expand an already active (e.g. minimized) voice session without creating a duplicate.
    if (this.state.open && this.state.sessionId) {
      this.setState({
        open: true,
        minimized: false,
        error: null,
      })
      return
    }
    if (this.creatingSession) return
    this.creatingSession = true
    const seq = ++this.openSeq
    void api
      .createSession()
      .then((res) => {
        if (this.cancelled || this.openSeq !== seq) {
          void api.deleteSession(res.sessionId).catch(() => {})
          return
        }
        this.createdSessionId = res.sessionId
        this.hadTurns = false
        this.setState({
          open: true,
          minimized: false,
          sessionId: res.sessionId,
          error: null,
        })
      })
      .catch(() => {
        if (this.cancelled || this.openSeq !== seq) return
        this.createdSessionId = null
        this.hadTurns = false
        this.setState({
          open: true,
          minimized: false,
          sessionId: null,
          error: null,
        })
      })
      .finally(() => {
        if (this.openSeq === seq) {
          this.creatingSession = false
        }
      })
  }

  private load() {
    this.cancelled = false
    const { page } = this.props
    if (!page.global_name) {
      this.setState({ error: 'Overlay manifest lacks global_name', loading: false })
      return
    }
    this.setState({ loading: true, error: null })
    loadExtensionUmd(page.bundle_url, page.global_name)
      .then((global) => {
        if (this.cancelled) return
        const named = global[page.export_name]
        const def = typeof global === 'function' ? global : (global.default as unknown)
        const resolved = (named ?? def) as ComponentType<ExtensionOverlayComponentProps> | undefined
        if (typeof resolved === 'function' || (resolved && typeof resolved === 'object')) {
          this.setState({ Component: resolved, loading: false })
        } else {
          this.setState({
            error: `Export "${page.export_name}" not found in overlay bundle`,
            loading: false,
          })
        }
      })
      .catch((e) => {
        if (!this.cancelled) {
          this.setState({
            error: e instanceof Error ? e.message : String(e),
            loading: false,
          })
        }
      })
  }

  private handleOpen = () => {
    this.setState({ open: true, minimized: false })
  }

  private handleMinimize = () => {
    this.setState({ minimized: true })
    if (this.state.sessionId) {
      this.syncChatHistory()
    }
  }

  private handleClose = () => {
    this.openSeq += 1
    this.creatingSession = false
    const sid = this.state.sessionId
    const ownedFresh = this.createdSessionId
    const hadTurns = this.hadTurns
    this.createdSessionId = null
    this.hadTurns = false
    this.setState({ open: false, minimized: false, sessionId: null })
    if (ownedFresh && !hadTurns) {
      void api.deleteSession(ownedFresh).catch(() => {})
    } else if (sid) {
      this.syncChatHistory()
    }
  }

  render() {
    const { Component, open, minimized, sessionId, error } = this.state
    if (error && open && !minimized) {
      return (
        <div
          role="dialog"
          aria-modal="true"
          className="fixed inset-0 z-[100] flex items-center justify-center bg-background p-6"
        >
          <div className="max-w-md space-y-3 rounded-xl border border-error bg-error-light p-6 text-center">
            <div className="text-sm font-semibold text-error">{getExtensionPageTitle(this.props.page, i18n.language)}</div>
            <div className="break-words text-xs text-muted-foreground">{error}</div>
            <button
              type="button"
              onClick={this.handleClose}
              className="rounded-lg border border-border bg-background px-4 py-1.5 text-xs font-medium text-foreground hover:bg-muted"
            >
              OK
            </button>
          </div>
        </div>
      )
    }
    if (!Component) {
      if (open && !minimized) {
        return (
          <div
            role="dialog"
            aria-modal="true"
            className="fixed inset-0 z-[100] flex items-center justify-center bg-background p-6"
          >
            <div className="text-sm text-muted-foreground">{getExtensionPageTitle(this.props.page, i18n.language)}...</div>
          </div>
        )
      }
      return null
    }
    return (
      <Component
        open={open}
        minimized={minimized}
        sessionId={sessionId}
        onOpen={this.handleOpen}
        onMinimize={this.handleMinimize}
        onClose={this.handleClose}
      />
    )
  }
}
