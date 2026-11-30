import { createContext, useContext, type ReactNode } from 'react'

export interface ShareModeState {
  isShared: boolean
  allowInteractive: boolean
}

const DEFAULT_SHARE_MODE: ShareModeState = {
  isShared: false,
  allowInteractive: true,
}

const ShareModeContext = createContext<ShareModeState>(DEFAULT_SHARE_MODE)

export function ShareModeProvider({
  value,
  children,
}: {
  value: ShareModeState
  children: ReactNode
}) {
  return (
    <ShareModeContext.Provider value={value}>
      {children}
    </ShareModeContext.Provider>
  )
}

export function useShareMode(): ShareModeState {
  return useContext(ShareModeContext)
}
