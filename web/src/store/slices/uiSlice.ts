/**
 * UI Slice
 *
 * WebSocket connection state + per-domain data version counters.
 * (The app sidebar is fixed-width — no state.)
 */

import type { StateCreator } from 'zustand'
import type { PendingChatAttachment, UIState } from '../types'

export interface UISlice extends UIState {
  // Actions
  setWsConnected: (connected: boolean) => void
  /** Bump a domain's data version (triggers version-gated page refetches). */
  bumpDataVersion: (domain: string) => void
  /** Open the global chat side panel (counter-based request — see UIState). */
  openChatPanel: () => void
  /** Queue an attachment/prompt/references and open the global chat side panel. */
  openChatPanelWithAttachment: (attachment: PendingChatAttachment) => void
  /** Consume and clear any queued attachment for the global chat side panel. */
  consumePendingChatAttachment: () => PendingChatAttachment | null
}

export const createUISlice: StateCreator<
  UISlice,
  [],
  [],
  UISlice
> = (set, get) => ({
  wsConnected: false,
  dataVersions: {},
  chatPanelRequest: 0,
  pendingChatAttachment: null,

  setWsConnected: (connected: boolean) => {
    set({ wsConnected: connected })
  },

  bumpDataVersion: (domain: string) => {
    set((state) => ({
      dataVersions: { ...state.dataVersions, [domain]: (state.dataVersions[domain] ?? 0) + 1 },
    }))
  },

  openChatPanel: () => {
    set((state) => ({ chatPanelRequest: state.chatPanelRequest + 1 }))
  },

  openChatPanelWithAttachment: (attachment: PendingChatAttachment) => {
    set((state) => ({
      pendingChatAttachment: attachment,
      chatPanelRequest: state.chatPanelRequest + 1,
    }))
  },

  consumePendingChatAttachment: () => {
    const current = get().pendingChatAttachment
    if (current) {
      set({ pendingChatAttachment: null })
    }
    return current
  },
})
