/**
 * Shared IIFE bundle script-tag loader used by both extension and community
 * component registries.
 */

export type RegistryWindow = Window & typeof globalThis & Record<string, unknown>

type MaybeComponent = { $$typeof?: unknown; render?: unknown; propTypes?: unknown }

export function registryWindow(): RegistryWindow {
  return window as RegistryWindow
}

function resolveComponentFromGlobal(
  global: unknown,
  exportName?: string,
  allowWildcard = true,
): unknown {
  if (!global) return null

  const globalRecord = typeof global === 'function' ? undefined : (global as Record<string, unknown>)

  if (exportName) {
    if (globalRecord?.[exportName]) {
      return globalRecord[exportName]
    }
    if (!allowWildcard) {
      return typeof global === 'function' ? global : null
    }
  }
  if (isValidReactComponent(globalRecord?.default)) {
    return globalRecord?.default
  }
  if (typeof global === 'function') {
    return global
  }
  if (allowWildcard && globalRecord) {
    for (const key of Object.keys(globalRecord)) {
      const val = globalRecord[key]
      if (isValidReactComponent(val)) {
        return val
      }
    }
  }
  return null
}

function isValidReactComponent(component: unknown): boolean {
  const kind = typeof component
  if (kind === 'function') return true
  if (kind === 'object' && component !== null) {
    const c = component as MaybeComponent
    return Boolean(c.$$typeof) || typeof c.render === 'function'
  }
  return false
}

export interface LoadScriptComponentOptions {
  bundleUrl: string
  globalName: string
  exportName?: string
  componentId?: string
  registryLabel: string
}

/**
 * Load an IIFE bundle via script tag injection and return the React component export.
 */
export function loadComponentViaScriptTag({
  bundleUrl,
  globalName,
  exportName,
  componentId,
  registryLabel,
}: LoadScriptComponentOptions): Promise<unknown> {
  return new Promise((resolve, reject) => {
    const existingGlobal = registryWindow()[globalName] as
      | (Record<string, unknown> & { default?: unknown })
      | ((...args: unknown[]) => unknown)
      | undefined
    if (existingGlobal) {
      const existingComponent = resolveComponentFromGlobal(existingGlobal, exportName, false)
      if (existingComponent && isValidReactComponent(existingComponent)) {
        resolve(existingComponent)
        return
      }
    }

    const script = document.createElement('script')
    script.src = bundleUrl
    script.async = true
    if (componentId) {
      script.setAttribute('data-component-id', componentId)
    }

    script.onload = () => {
      const global = registryWindow()[globalName]
      script.remove()

      const component = resolveComponentFromGlobal(global, exportName)
      if (!component) {
        console.error(`[${registryLabel}] No component export found in global ${globalName}`)
        reject(new Error(`No component export found in global ${globalName}`))
        return
      }
      if (!isValidReactComponent(component)) {
        console.error(`[${registryLabel}] Component is not a valid React component: ${globalName}`, component)
        reject(new Error(`Component is not a valid React component: ${globalName}`))
        return
      }
      resolve(component)
    }

    script.onerror = (error) => {
      console.error(`[${registryLabel}] Failed to load script for ${globalName}:`, error)
      script.remove()
      reject(new Error(`Failed to load script: ${error}`))
    }

    document.head.appendChild(script)
  })
}
