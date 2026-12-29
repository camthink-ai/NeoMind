import { describe, expect, it } from 'vitest'
import type { Alert } from '@/types'
import type { NeoMindStore } from '@/store'
import {
  isActiveAlertStatus,
  selectActiveAlertCount,
  selectActiveAlerts,
  selectActiveBySeverity,
  selectAlertFullSummary,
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
})
