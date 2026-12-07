import { describe, it, expect } from 'vitest'
import { render, screen } from '@testing-library/react'
import type { Rule, RuleCondition } from '@/types'
import { RuleInspectorView, formatComparisonThreshold } from '../RuleInspectorView'

function makeRule(condition: RuleCondition): Rule {
  return {
    id: 'rule-1',
    name: 'AI Alert Rule',
    enabled: true,
    trigger: {
      trigger_type: 'data_change',
      sources: ['ai:agent1:status'],
    },
    condition,
    actions: [{ type: 'notify', message: 'Alert', severity: 'warning' }],
    dsl_preview: '',
    cooldown: 0,
    trigger_count: 0,
    tags: [],
    created_at: '2026-12-07T00:00:00Z',
    updated_at: '2026-12-07T00:00:00Z',
  }
}

describe('RuleInspectorView string threshold formatting', () => {
  it('prefers non-empty threshold_value over wire default threshold 0', () => {
    const cond: RuleCondition = {
      condition_type: 'comparison',
      source: 'ai:agent1:status',
      operator: '==',
      threshold: 0,
      threshold_value: 'alert',
    }
    expect(formatComparisonThreshold(cond)).toBe('alert')

    render(
      <RuleInspectorView
        rule={makeRule(cond)}
        ruleExplain={null}
        explainStatus="idle"
        history={[]}
        isZh={true}
        onRefresh={() => {}}
      />
    )

    expect(screen.getByText('ai:agent1:status == alert')).toBeTruthy()
  })

  it('displays numeric 0 when threshold_value is absent', () => {
    const cond: RuleCondition = {
      condition_type: 'comparison',
      source: 'device:cam01:__online',
      operator: '==',
      threshold: 0,
    }
    expect(formatComparisonThreshold(cond)).toBe('0')

    render(
      <RuleInspectorView
        rule={makeRule(cond)}
        ruleExplain={null}
        explainStatus="idle"
        history={[]}
        isZh={false}
        onRefresh={() => {}}
      />
    )

    expect(screen.getByText('device:cam01:__online == 0')).toBeTruthy()
  })
})
