import type * as React from 'react'
import type * as ReactDOM from 'react-dom'
import type * as jsxRuntime from 'react/jsx-runtime'

export interface NeoMindWindowBridge {
  callExtension: (
    extensionId: string,
    command: string,
    args?: Record<string, unknown>,
  ) => Promise<unknown>
  listExtensions: () => Promise<unknown>
  createTransform: (config: {
    name: string
    description?: string
    scope: string
    extension_id?: string
    command?: string
    input?: Record<string, unknown>
    output?: Record<string, unknown>
    args?: Record<string, unknown>
    js_code?: string
    output_prefix?: string
    rule: { device_id: string; device_type?: string; _fp?: string }
  }) => Promise<unknown>
  apiBase?: string
}

declare global {
  interface Window {
    React?: typeof React
    ReactDOM?: typeof ReactDOM
    jsxRuntime?: typeof jsxRuntime
    neomind?: NeoMindWindowBridge
    NeoMindStream?: { urlFor: (extensionId: string) => string | null }
    neomindStore?: unknown
    __TAURI_INTERNALS__?: unknown
  }
}
