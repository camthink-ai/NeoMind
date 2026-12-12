import { type ReactNode } from 'react'
import { ShareModeContext, type ShareModeState } from './shareMode'

export type { ShareModeState }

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
