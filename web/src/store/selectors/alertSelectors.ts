/**
 * Alert Selectors
 *
 * Memoized selectors for alert state using Zustand's optimized selector pattern.
 */

import type { Alert } from '@/types'
import type { NeoMindStore } from '../'

// Helper to extract timestamp number from Alert
const getAlertTimestamp = (alert: Alert): number => {
  if (typeof alert.created_at === 'number') {
    return alert.created_at
  }
  if (typeof alert.timestamp === 'string') {
    // Parse ISO string to number
    return new Date(alert.timestamp).getTime()
  }
  if (typeof alert.created_at === 'string') {
    return new Date(alert.created_at).getTime()
  }
  // Default to current time if no timestamp
  return Date.now()
}

// ============================================================================
// Base Selectors
// ============================================================================

/**
 * Get all alerts
 */
export const selectAlertsRaw = (state: NeoMindStore): Alert[] => state.alerts

// ============================================================================
// Status-Based Selectors
// ============================================================================

/**
 * True when an alert status represents an actionable/active item (excludes
 * resolved, false_positive, and archived verdicts).
 */
export const isActiveAlertStatus = (status?: string): boolean =>
  status !== 'resolved' && status !== 'false_positive' && status !== 'archived'

/**
 * True when an alert is unread/unacknowledged and still actionable (excludes
 * resolved, false_positive, and archived verdicts even if `acknowledged` is false).
 */
export const isUnreadAlert = (alert: Pick<Alert, 'acknowledged' | 'status'>): boolean =>
  !alert.acknowledged && alert.status !== 'acknowledged' && isActiveAlertStatus(alert.status)

/**
 * Get unacknowledged alerts
 */
export const selectUnacknowledgedAlerts = (state: NeoMindStore): Alert[] =>
  state.alerts.filter(isUnreadAlert)

/**
 * Get acknowledged alerts
 */
export const selectAcknowledgedAlerts = (state: NeoMindStore): Alert[] =>
  state.alerts.filter((a) => a.acknowledged || a.status === 'acknowledged')

/**
 * Get active (unresolved, non-dismissed, non-archived) alerts
 */
export const selectActiveAlerts = (state: NeoMindStore): Alert[] =>
  state.alerts.filter((a) => isActiveAlertStatus(a.status))

/**
 * Get resolved alerts
 */
export const selectResolvedAlerts = (state: NeoMindStore): Alert[] =>
  state.alerts.filter((a) => a.status === 'resolved')

// ============================================================================
// Severity-Based Selectors
// ============================================================================

/**
 * Get critical alerts (highest priority)
 */
export const selectCriticalAlerts = (state: NeoMindStore): Alert[] =>
  state.alerts.filter((a) => a.severity === 'critical')

/**
 * Get warning alerts
 */
export const selectWarningAlerts = (state: NeoMindStore): Alert[] =>
  state.alerts.filter((a) => a.severity === 'warning')

/**
 * Get info alerts
 */
export const selectInfoAlerts = (state: NeoMindStore): Alert[] =>
  state.alerts.filter((a) => a.severity === 'info')

/**
 * Get alerts by severity
 */
export const selectAlertsBySeverity = (state: NeoMindStore, severity: string): Alert[] =>
  state.alerts.filter((a) => a.severity === severity)

// ============================================================================
// Combined Filter Selectors
// ============================================================================

/**
 * Get unacknowledged critical alerts (highest priority for attention)
 */
export const selectUnacknowledgedCriticalAlerts = (state: NeoMindStore): Alert[] =>
  state.alerts.filter((a) => isUnreadAlert(a) && a.severity === 'critical')

/**
 * Get unacknowledged alerts by severity
 */
export const selectUnacknowledgedBySeverity = (state: NeoMindStore, severity: string): Alert[] =>
  state.alerts.filter((a) => isUnreadAlert(a) && a.severity === severity)

/**
 * Get active alerts by severity
 */
export const selectActiveBySeverity = (state: NeoMindStore, severity: string): Alert[] =>
  state.alerts.filter((a) => isActiveAlertStatus(a.status) && a.severity === severity)

// ============================================================================
// Alert Summary Selectors
// ============================================================================

/**
 * Get count of unacknowledged alerts
 */
export const selectUnacknowledgedAlertCount = (state: NeoMindStore): number =>
  state.alerts.filter(isUnreadAlert).length

/**
 * Get count of critical alerts
 */
export const selectCriticalAlertCount = (state: NeoMindStore): number =>
  state.alerts.filter((a) => a.severity === 'critical').length

/**
 * Get count of active alerts
 */
export const selectActiveAlertCount = (state: NeoMindStore): number =>
  state.alerts.filter((a) => isActiveAlertStatus(a.status)).length

/**
 * Get total alert count
 */
export const selectTotalAlertCount = (state: NeoMindStore): number =>
  state.alerts.length

/**
 * Get alert summary by severity
 */
export const selectAlertSummaryBySeverity = (state: NeoMindStore) => {
  const summary = {
    critical: 0,
    warning: 0,
    info: 0,
    total: state.alerts.length,
  }

  for (const alert of state.alerts) {
    if (alert.severity === 'critical') {
      summary.critical++
    } else if (alert.severity === 'warning') {
      summary.warning++
    } else if (alert.severity === 'info') {
      summary.info++
    }
  }

  return summary
}

/**
 * Get alert summary by status and severity
 */
export const selectAlertFullSummary = (state: NeoMindStore) => {
  const unacknowledged = {
    critical: 0,
    warning: 0,
    info: 0,
    total: 0,
  }

  const active = {
    critical: 0,
    warning: 0,
    info: 0,
    total: 0,
  }

  for (const alert of state.alerts) {
    // Count unacknowledged (excludes resolved, false_positive, archived)
    if (isUnreadAlert(alert)) {
      unacknowledged.total++
      if (alert.severity === 'critical') {
        unacknowledged.critical++
      } else if (alert.severity === 'warning') {
        unacknowledged.warning++
      } else if (alert.severity === 'info') {
        unacknowledged.info++
      }
    }

    // Count active (excludes resolved, false_positive, archived)
    if (isActiveAlertStatus(alert.status)) {
      active.total++
      if (alert.severity === 'critical') {
        active.critical++
      } else if (alert.severity === 'warning') {
        active.warning++
      } else if (alert.severity === 'info') {
        active.info++
      }
    }
  }

  return {
    unacknowledged,
    active,
    total: state.alerts.length,
  }
}

// ============================================================================
// Sorted Alert Selectors
// ============================================================================

/**
 * Get alerts sorted by severity (critical first)
 */
export const selectAlertsBySeverityPriority = (state: NeoMindStore): Alert[] => {
  const severityOrder = { critical: 0, warning: 1, info: 2, emergency: -1 }

  return [...state.alerts].sort((a, b) => {
    const aSeverity = severityOrder[a.severity as keyof typeof severityOrder] ?? 999
    const bSeverity = severityOrder[b.severity as keyof typeof severityOrder] ?? 999
    if (aSeverity !== bSeverity) {
      return aSeverity - bSeverity
    }
    // Secondary sort by timestamp (newest first)
    return getAlertTimestamp(b) - getAlertTimestamp(a)
  })
}

/**
 * Get alerts sorted by timestamp (newest first)
 */
export const selectAlertsByNewest = (state: NeoMindStore): Alert[] =>
  [...state.alerts].sort((a, b) => getAlertTimestamp(b) - getAlertTimestamp(a))

/**
 * Get alerts sorted by timestamp (oldest first)
 */
export const selectAlertsByOldest = (state: NeoMindStore): Alert[] =>
  [...state.alerts].sort((a, b) => getAlertTimestamp(a) - getAlertTimestamp(b))

// ============================================================================
// Alert Map Selector
// ============================================================================

/**
 * Get alerts as a Map for O(1) lookups by ID
 */
export const selectAlertMap = (state: NeoMindStore): Map<string, Alert> => {
  const map = new Map<string, Alert>()
  state.alerts.forEach(a => map.set(a.id, a))
  return map
}

/**
 * Get alert by ID using the map
 */
export const selectAlertById = (_state: NeoMindStore, alertId: string, alertMap: Map<string, Alert>): Alert | undefined =>
  alertMap.get(alertId)
