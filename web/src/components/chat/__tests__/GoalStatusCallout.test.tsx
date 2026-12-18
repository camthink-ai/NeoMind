import { describe, it, expect } from 'vitest'
import { render } from '@testing-library/react'
import { GoalStatusCallout } from '../GoalStatusCallout'
import type { SystemGoalStatus } from '@/types'

describe('GoalStatusCallout', () => {
  it('renders nothing for retired historical statuses on normal end', () => {
    const legacy = { status: 'completed', evidence_id: 'ev-1' } as unknown as SystemGoalStatus
    const { container } = render(
      <GoalStatusCallout
        status={legacy}
        endReason="normal"
        showDebugChrome={false}
      />,
    )
    expect(container.firstChild).toBeNull()
  })

  it('keeps abnormal endReason visible for retired statuses without a bare label body', () => {
    const legacy = { status: 'complete_eligible' } as unknown as SystemGoalStatus
    const { container } = render(
      <GoalStatusCallout
        status={legacy}
        endReason="interrupted"
        showDebugChrome={false}
      />,
    )
    const root = container.querySelector('[data-goal-status="complete_eligible"]')
    expect(root).toBeTruthy()
    expect(root?.textContent).not.toMatch(/System goal status|系统目标状态|chat:goalStatus\.label/i)
    expect(root?.textContent?.trim().length).toBeGreaterThan(0)
  })
})
