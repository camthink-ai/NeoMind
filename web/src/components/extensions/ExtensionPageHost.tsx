/**
 * Host component that loads an extension-contributed page bundle (UMD) and
 * renders its exported component. Modeled on the dashboard ComponentRenderer
 * loading path: script tag injection, global lookup, named/default export.
 */

import { Component, type ComponentType } from 'react'
import i18n from 'i18next'
import { AlertCircle, Loader2 } from 'lucide-react'
import { loadExtensionUmd } from './loadExtensionUmd'

interface HostState {
  Component: ComponentType<{ embedded?: boolean }> | null
  error: string | null
}

export interface ExtensionPageHostProps {
  bundleUrl: string
  exportName: string
  globalName: string | null
  title: string
  embedded?: boolean
}

function isValidReactExport(value: unknown): value is ComponentType<{ embedded?: boolean }> {
  if (typeof value === 'function') return true
  if (value && typeof value === 'object') {
    const obj = value as { $$typeof?: symbol; render?: unknown }
    return typeof obj.$$typeof === 'symbol' || typeof obj.render === 'function'
  }
  return false
}

export class ExtensionPageHost extends Component<ExtensionPageHostProps, HostState> {
  // Class component on purpose: the function version gets a react-refresh
  // `_s()` signature sigil in dev, whose hook-collection window corrupts
  // the dispatcher when a bundle-loaded component first mounts from inside
  // useEffect — React 18 dev then throws "Should have a queue" and the
  // ErrorBoundary eats the route. Classes take a different refresh path
  // (no hook signature collection), so this host behaves identically in
  // dev and production.
  state: HostState = { Component: null, error: null }
  private cancelled = false
  private loadSeq = 0

  componentDidMount() {
    this.cancelled = false
    void i18n.loadNamespaces('extensions').then(() => {
      if (!this.cancelled) this.forceUpdate()
    })
    window.addEventListener('extensions-changed', this.handleExtensionsChanged)
    this.load()
  }

  componentDidUpdate(prev: ExtensionPageHostProps) {
    if (
      prev.bundleUrl !== this.props.bundleUrl ||
      prev.exportName !== this.props.exportName ||
      prev.globalName !== this.props.globalName
    ) {
      this.setState({ Component: null, error: null })
      this.load()
    }
  }

  componentDidCatch(err: Error) {
    this.setState({
      Component: null,
      error: err?.message || String(err),
    })
  }

  componentWillUnmount() {
    this.cancelled = true
    this.loadSeq += 1
    window.removeEventListener('extensions-changed', this.handleExtensionsChanged)
  }

  private handleExtensionsChanged = (event: Event) => {
    const extId = (event as CustomEvent<{ extensionId?: string }>).detail?.extensionId
    if (typeof extId === 'string' && extId.trim()) {
      const trimmed = extId.trim()
      const matches =
        this.props.bundleUrl.includes(`/api/extensions/${trimmed}/`) ||
        this.props.bundleUrl.includes(`/api/extensions/${encodeURIComponent(trimmed)}/`)
      if (!matches) return
    }
    this.setState({ Component: null, error: null }, () => {
      if (!this.cancelled) this.load()
    })
  }

  private load() {
    this.cancelled = false
    const seq = ++this.loadSeq
    if (!this.props.globalName) {
      this.setState({ error: 'Page manifest lacks global_name' })
      return
    }
    loadExtensionUmd(this.props.bundleUrl, this.props.globalName)
      .then((global) => {
        if (this.cancelled || this.loadSeq !== seq) return
        const named = global[this.props.exportName]
        const def = typeof global === 'function' ? global : (global.default as unknown)
        const resolved = named ?? def
        if (isValidReactExport(resolved)) {
          this.setState({ Component: resolved, error: null })
        } else {
          this.setState({ error: `Export "${this.props.exportName}" not found in bundle` })
        }
      })
      .catch((e) => {
        if (!this.cancelled && this.loadSeq === seq) {
          this.setState({ error: e instanceof Error ? e.message : String(e) })
        }
      })
  }

  render() {
    const { title, embedded } = this.props
    const { Component, error } = this.state
    if (error) {
      return (
        <div className={embedded ? 'flex items-center justify-center py-12' : 'flex h-full items-center justify-center p-8'}>
          <div className="max-w-md rounded-xl border border-error bg-error-light p-6 text-center space-y-2">
            <div className="flex items-center justify-center gap-2 text-sm font-semibold text-error">
              <AlertCircle className="h-4 w-4 shrink-0" />
              <span>{i18n.t('extensions:pageHost.loadFailed', { defaultValue: 'Failed to load extension page' })}</span>
            </div>
            <div className="text-xs leading-relaxed text-muted-foreground break-words [overflow-wrap:anywhere]">
              {title}: {error}
            </div>
          </div>
        </div>
      )
    }
    if (!Component) {
      return (
        <div className={embedded ? 'flex items-center justify-center gap-2.5 py-12 text-sm text-muted-foreground' : 'flex h-full items-center justify-center gap-2.5 p-8 text-sm text-muted-foreground'}>
          <Loader2 className="h-4 w-4 animate-spin text-primary" />
          <span>{i18n.t('extensions:pageHost.loading', { title, defaultValue: `Loading ${title}...` })}</span>
        </div>
      )
    }
    if (embedded) {
      return <Component embedded />
    }
    return (
      <div className="h-full overflow-auto p-4 md:p-6">
        <Component />
      </div>
    )
  }
}
