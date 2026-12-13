/**
 * Data Push Slice
 *
 * Manages push target state and operations.
 */

import type { StateCreator } from 'zustand'
import type { PushTarget, DeliveryLog, PushStats, CreatePushTargetRequest, UpdatePushTargetRequest } from '@/types'
import { api } from '@/lib/api'
import { logError, formatErrorForUser } from '@/lib/errors'

let pushTargetsReqSeq = 0
let deliveryLogsReqSeq = 0

export interface DataPushSlice {
  // State
  pushTargets: PushTarget[]
  pushTargetsLoading: boolean
  pushTargetError: string | null
  pushStats: PushStats | null
  pushStatsLoading: boolean
  pushTargetDialogOpen: boolean
  editingPushTarget: PushTarget | null
  deliveryLogs: DeliveryLog[]
  deliveryLogsTotal: number
  deliveryLogsLoading: boolean
  deliveryLogsTargetId: string | null

  // Actions
  fetchPushTargets: () => Promise<void>
  createPushTarget: (data: CreatePushTargetRequest) => Promise<boolean>
  updatePushTarget: (id: string, data: UpdatePushTargetRequest) => Promise<boolean>
  deletePushTarget: (id: string) => Promise<boolean>
  startPushTarget: (id: string) => Promise<boolean>
  stopPushTarget: (id: string) => Promise<boolean>
  testPushTarget: (id: string) => Promise<DeliveryLog | null>
  fetchPushStats: () => Promise<void>
  fetchDeliveryLogs: (targetId: string, limit?: number, offset?: number) => Promise<void>
  clearDeliveryLogs: () => void
  setPushTargetDialogOpen: (open: boolean) => void
  setEditingPushTarget: (target: PushTarget | null) => void
}

export const createDataPushSlice: StateCreator<
  DataPushSlice,
  [],
  [],
  DataPushSlice
> = (set, get) => ({
  // Initial state
  pushTargets: [],
  pushTargetsLoading: false,
  pushTargetError: null,
  pushStats: null,
  pushStatsLoading: false,
  pushTargetDialogOpen: false,
  editingPushTarget: null,
  deliveryLogs: [],
  deliveryLogsTotal: 0,
  deliveryLogsLoading: false,
  deliveryLogsTargetId: null,

  // Actions
  fetchPushTargets: async () => {
    const reqSeq = ++pushTargetsReqSeq
    set({ pushTargetsLoading: true })
    try {
      const response = await api.listPushTargets()
      if (reqSeq !== pushTargetsReqSeq) return
      set({ pushTargets: response.targets || [] })
    } catch (error) {
      logError(error, { operation: 'Fetch push targets' })
      if (reqSeq !== pushTargetsReqSeq) return
      set({ pushTargets: [] })
    } finally {
      if (reqSeq === pushTargetsReqSeq) {
        set({ pushTargetsLoading: false })
      }
    }
  },

  createPushTarget: async (data: CreatePushTargetRequest) => {
    set({ pushTargetError: null })
    try {
      await api.createPushTarget(data)
      await get().fetchPushTargets()
      return true
    } catch (error) {
      logError(error, { operation: 'Create push target' })
      set({ pushTargetError: formatErrorForUser(error) })
      return false
    }
  },

  updatePushTarget: async (id: string, data: UpdatePushTargetRequest) => {
    set({ pushTargetError: null })
    try {
      await api.updatePushTarget(id, data)
      await get().fetchPushTargets()
      return true
    } catch (error) {
      logError(error, { operation: 'Update push target' })
      set({ pushTargetError: formatErrorForUser(error) })
      return false
    }
  },

  deletePushTarget: async (id: string) => {
    try {
      await api.deletePushTarget(id)
      await get().fetchPushTargets()
      return true
    } catch (error) {
      logError(error, { operation: 'Delete push target' })
      return false
    }
  },

  startPushTarget: async (id: string) => {
    try {
      await api.startPushTarget(id)
      await get().fetchPushTargets()
      return true
    } catch (error) {
      logError(error, { operation: 'Start push target' })
      return false
    }
  },

  stopPushTarget: async (id: string) => {
    try {
      await api.stopPushTarget(id)
      await get().fetchPushTargets()
      return true
    } catch (error) {
      logError(error, { operation: 'Stop push target' })
      return false
    }
  },

  testPushTarget: async (id: string) => {
    try {
      const result = await api.testPushTarget(id)
      return result
    } catch (error) {
      logError(error, { operation: 'Test push target' })
      return null
    }
  },

  fetchPushStats: async () => {
    set({ pushStatsLoading: true })
    try {
      const stats = await api.getPushStats()
      set({ pushStats: stats })
    } catch (error) {
      logError(error, { operation: 'Fetch push stats' })
    } finally {
      set({ pushStatsLoading: false })
    }
  },

  fetchDeliveryLogs: async (targetId: string, limit?: number, offset?: number) => {
    const reqSeq = ++deliveryLogsReqSeq
    set({ deliveryLogsLoading: true, deliveryLogsTargetId: targetId })
    try {
      const response = await api.listPushDeliveryLogs(targetId, limit, offset)
      if (reqSeq !== deliveryLogsReqSeq) return
      set({ deliveryLogs: response.logs || [], deliveryLogsTotal: response.total || 0 })
    } catch (error) {
      logError(error, { operation: 'Fetch delivery logs' })
      if (reqSeq !== deliveryLogsReqSeq) return
      set({ deliveryLogs: [], deliveryLogsTotal: 0 })
    } finally {
      if (reqSeq === deliveryLogsReqSeq) {
        set({ deliveryLogsLoading: false })
      }
    }
  },

  clearDeliveryLogs: () => {
    deliveryLogsReqSeq += 1
    set({
      deliveryLogs: [],
      deliveryLogsTotal: 0,
      deliveryLogsLoading: false,
      deliveryLogsTargetId: null,
    })
  },

  setPushTargetDialogOpen: (open: boolean) => {
    set({ pushTargetDialogOpen: open })
    if (!open) {
      set({ editingPushTarget: null, pushTargetError: null })
    }
  },

  setEditingPushTarget: (target: PushTarget | null) => {
    set({ editingPushTarget: target, pushTargetDialogOpen: target !== null, pushTargetError: null })
  },
})
