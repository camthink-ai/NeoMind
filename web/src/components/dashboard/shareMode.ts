import { createContext, useContext } from 'react'

export interface ShareModeState {
  isShared: boolean
  allowInteractive: boolean
  /** True when rendering headless server-side snapshots (`?snapshot=1`). */
  isSnapshot?: boolean
}

const DEFAULT_SHARE_MODE: ShareModeState = {
  isShared: false,
  allowInteractive: true,
  isSnapshot: false,
}

export const ShareModeContext = createContext<ShareModeState>(DEFAULT_SHARE_MODE)

export function useShareMode(): ShareModeState {
  return useContext(ShareModeContext)
}
