import { describe, expect, it } from 'vitest'
import type { Alert } from '@/types'
import type { NeoMindStore } from '@/store'
import {
  isActiveAlertStatus,
  isUnreadAlert,
  selectAcknowledgedAlerts,
  selectActiveAlertCount,
  selectActiveAlerts,
  selectActiveBySeverity,
  selectAlertFullSummary,
  selectUnacknowledgedAlertCount,
  selectUnacknowledgedAlerts,
  selectUnacknowledgedBySeverity,
  selectUnacknowledgedCriticalAlerts,
} from '../alertSelectors'

function makeAlert(id: string, status: Alert['status'], severity: Alert['severity']): Alert {
  return {
    id,
    title: `Alert ${id}`,
    message: `Msg ${id}`,
    status,
    severity,
    source: 'rule:test',
    acknowledged: status !== 'active',
    timestamp: '2026-12-26T10:00:00Z',
  }
}

describe('alertSelectors active status filtering', () => {
  const alerts: Alert[] = [
    makeAlert('1', 'active', 'critical'),
    makeAlert('2', 'acknowledged', 'warning'),
    makeAlert('3', 'false_positive', 'info'),
    makeAlert('4', 'archived', 'warning'),
    makeAlert('5', 'resolved', 'critical'),
  ]
  const state = { alerts } as NeoMindStore

  it('excludes resolved, false_positive, and archived from isActiveAlertStatus', () => {
    expect(isActiveAlertStatus('active')).toBe(true)
    expect(isActiveAlertStatus('acknowledged')).toBe(true)
    expect(isActiveAlertStatus('false_positive')).toBe(false)
    expect(isActiveAlertStatus('archived')).toBe(false)
    expect(isActiveAlertStatus('resolved')).toBe(false)
  })

  it('selectActiveAlerts and selectActiveAlertCount exclude false_positive and archived', () => {
    expect(selectActiveAlerts(state).map((a) => a.id)).toEqual(['1', '2'])
    expect(selectActiveAlertCount(state)).toBe(2)
  })

  it('selectActiveBySeverity excludes false_positive and archived', () => {
    expect(selectActiveBySeverity(state, 'critical').map((a) => a.id)).toEqual(['1'])
    expect(selectActiveBySeverity(state, 'warning').map((a) => a.id)).toEqual(['2'])
    expect(selectActiveBySeverity(state, 'info')).toEqual([])
  })

  it('selectAlertFullSummary active counts exclude false_positive and archived', () => {
    const summary = selectAlertFullSummary(state)
    expect(summary.total).toBe(5)
    expect(summary.active).toEqual({
      critical: 1,
      warning: 1,
      info: 0,
      total: 2,
    })
  })

  it('excludes false_positive, resolved, and archived from unread selectors even when acknowledged=false', () => {
    const rawAlerts: Alert[] = [
      { ...makeAlert('u1', 'active', 'critical'), acknowledged: false },
      { ...makeAlert('u2', 'false_positive', 'critical'), acknowledged: false },
      { ...makeAlert('u3', 'resolved', 'warning'), acknowledged: false },
      { ...makeAlert('u4', 'archived', 'info'), acknowledged: false },
      { ...makeAlert('u5', 'acknowledged', 'warning'), acknowledged: false },
    ]
    const rawState = { alerts: rawAlerts } as NeoMindStore
    expect(isUnreadAlert(rawAlerts[0])).toBe(true)
    expect(isUnreadAlert(rawAlerts[1])).toBe(false)
    expect(isUnreadAlert(rawAlerts[2])).toBe(false)
    expect(isUnreadAlert(rawAlerts[3])).toBe(false)
    expect(isUnreadAlert(rawAlerts[4])).toBe(false)
    expect(selectUnacknowledgedAlerts(rawState).map((a) => a.id)).toEqual(['u1'])
    expect(selectUnacknowledgedCriticalAlerts(rawState).map((a) => a.id)).toEqual(['u1'])
    expect(selectUnacknowledgedBySeverity(rawState, 'critical').map((a) => a.id)).toEqual(['u1'])
    expect(selectUnacknowledgedAlertCount(rawState)).toBe(1)
    expect(selectAlertFullSummary(rawState).unacknowledged.total).toBe(1)
    expect(selectAcknowledgedAlerts(rawState).map((a) => a.id)).toEqual(['u5'])
  })
})
