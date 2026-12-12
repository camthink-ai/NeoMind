/**
 * Alert Slice
 *
 * Handles alert state and operations.
 * Note: Now uses the unified messages API internally for backward compatibility.
 */

import type { StateCreator } from 'zustand'
import type { AlertState } from '../types'
import type { Alert, NotificationMessage } from '@/types'
import { api } from '@/lib/api'
import { logError } from '@/lib/errors'

export interface AlertSlice extends AlertState {
  // Actions
  fetchAlerts: () => Promise<void>
  acknowledgeAlert: (id: string) => Promise<boolean>
  createAlert: (alert: { title: string; message: string; severity?: string; source?: string }) => Promise<boolean>
}

export const createAlertSlice: StateCreator<
  AlertSlice,
  [],
  [],
  AlertSlice
> = (set, get) => ({
  // Initial state
  alerts: [],
  alertsLoading: false,

  // Actions
  fetchAlerts: async () => {
    set({ alertsLoading: true })
    try {
      const response = await api.getMessages()
      const messagesArray = response.messages || []

      // Convert messages to alert format for backward compatibility
      const alertsArray: Alert[] = messagesArray.map((msg) => {
        const raw = msg as NotificationMessage & { created_at?: string }
        return {
          id: raw.id,
          title: raw.title,
          message: raw.message,
          severity: raw.severity,
          status: raw.status,
          source: raw.source,
          acknowledged: raw.status !== 'active',
          timestamp: raw.timestamp || raw.created_at,
        }
      })

      // Sort by timestamp descending (newest first)
      alertsArray.sort((a, b) => {
        const aTime = a.timestamp ? new Date(a.timestamp).getTime() : NaN
        const bTime = b.timestamp ? new Date(b.timestamp).getTime() : NaN
        if (isNaN(aTime)) return 1
        if (isNaN(bTime)) return -1
        return bTime - aTime
      })

      set({ alerts: alertsArray })
    } catch (error) {
      logError(error, { operation: 'Fetch alerts' })
      set({ alerts: [] })
    } finally {
      set({ alertsLoading: false })
    }
  },

  acknowledgeAlert: async (id: string) => {
    try {
      const result = await api.acknowledgeMessage(id)
      if (result.acknowledged) {
        // Update the alert in the list
        set((state) => ({
          alerts: state.alerts.map((alert) =>
            alert.id === id
              ? { ...alert, acknowledged: true, status: 'acknowledged' as const }
              : alert
          ),
        }))
        return true
      }
      return false
    } catch (error) {
      logError(error, { operation: 'Acknowledge alert' })
      return false
    }
  },

  createAlert: async (alert) => {
    try {
      // Map alert to message format
      await api.createMessage({
        category: 'alert',
        severity: alert.severity || 'info',
        title: alert.title,
        message: alert.message,
        source: alert.source || 'manual',
      })
      // Refresh the alerts list after creating
      await get().fetchAlerts()
      return true
    } catch (error) {
      logError(error, { operation: 'Create alert' })
      return false
    }
  },
})
