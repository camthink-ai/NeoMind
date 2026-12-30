/**
 * Task templates seed safe defaults (tools off + schedule).
 */
import { describe, expect, it } from 'vitest'
import {
  seedVision,
  seedMetricWriteback,
  seedDailyBrief,
  seedWeekly,
  seedScheduledPatrol,
  seedMeterInspect,
  seedEventReview,
  seedPatrol,
  seedShift,
  seedQa,
  inferTemplateId,
  TASK_TEMPLATES,
} from '../templates'
import { emptyDraft } from '../defaults'

describe('task templates', () => {
  it('exports working-only presets including vision and metric_writeback', () => {
    expect(TASK_TEMPLATES.map((t) => t.id)).toEqual([
      'vision',
      'metric_writeback',
      'daily_brief',
      'meter_inspect',
      'event_review',
      'weekly',
      'shift',
      'patrol',
      'qa',
      'custom',
    ])
  })

  it('metric_writeback seeds event trigger + published fields with trigger_device write_targets', () => {
    const d = seedMetricWriteback()
    expect(d.trigger).toEqual({ kind: 'event', filter: {} })
    expect(d.tool_policy).toBe('disabled')
    expect(d.notify?.on_alert).toBe(true)
    expect(d.output?.publish).toBe(true)
    expect(d.output?.fields.map((f) => f.name)).toEqual(['reading', 'status'])
    expect(d.output?.fields.every((f) => f.write_targets?.[0]?.target.kind === 'trigger_device')).toBe(
      true,
    )
  })

  it('vision seeds 5m interval + alert notify + published structured output', () => {
    const d = seedVision()
    expect(d.trigger).toEqual({ kind: 'interval', every_secs: 5 * 60 })
    expect(d.notify?.on_alert).toBe(true)
    expect(d.output?.publish).toBe(true)
    expect(d.output?.fields.map((f) => f.name)).toEqual(['status', 'summary'])
  })

  it('qa seeds scoped read-only web tool policy', () => {
    const d = seedQa()
    expect(d.trigger.kind).toBe('manual')
    expect(d.tool_policy).toEqual({
      scoped: { allowed_tools: ['web_search', 'web_fetch'], allowed_commands: [] },
    })
  })

  it('daily brief and weekly report seed cron + disabled tools + complete notify', () => {
    const d = seedDailyBrief()
    expect(d.trigger).toEqual({
      kind: 'cron',
      expr: '0 9 * * *',
      timezone: 'Asia/Shanghai',
    })
    expect(d.tool_policy).toBe('disabled')
    expect(d.notify?.on_complete).toBe(true)
    expect(d.preset).toBe('daily_brief')

    const w = seedWeekly()
    expect(w.trigger).toEqual({
      kind: 'cron',
      expr: '0 9 * * 1',
      timezone: 'Asia/Shanghai',
    })
    expect(w.tool_policy).toBe('disabled')
    expect(w.notify?.on_complete).toBe(true)
  })

  it('meter inspect seeds interval + tools disabled', () => {
    const d = seedMeterInspect()
    expect(d.trigger).toEqual({ kind: 'interval', every_secs: 15 * 60 })
    expect(d.tool_policy).toBe('disabled')
  })

  it('scheduled patrol alias seeds hourly interval + tools disabled', () => {
    const d = seedScheduledPatrol()
    expect(d.trigger).toEqual({ kind: 'interval', every_secs: 3600 })
    expect(d.tool_policy).toBe('disabled')
  })

  it('event review seeds System One structured fast-path eligible enum/boolean output', () => {
    const d = seedEventReview()
    expect(d.trigger.kind).toBe('event')
    expect(d.tool_policy).toBe('disabled')
    expect(d.controlled_actions ?? []).toEqual([])
    expect(d.notify?.on_alert).toBe(true)
    expect(d.output?.publish).toBe(true)
    expect(d.output?.fields).toEqual([
      {
        name: 'status',
        description: 'Event verdict (normal / warning / abnormal)',
        field_type: { type: 'enum', values: ['normal', 'warning', 'abnormal'] },
        depends_on: [],
      },
      {
        name: 'is_alert',
        description: 'Whether this event requires operator attention',
        field_type: { type: 'boolean' },
        depends_on: [],
      },
    ])
  })

  it('patrol seeds System One patrol_gate eligible alert-only config with empty output fields', () => {
    const d = seedPatrol()
    expect(d.trigger).toEqual({ kind: 'interval', every_secs: 60 * 60 })
    expect(d.tool_policy).toBe('disabled')
    expect(d.controlled_actions ?? []).toEqual([])
    expect(d.notify?.on_alert).toBe(true)
    expect(d.notify?.on_complete).toBe(false)
    expect(d.output).toEqual({ fields: [], publish: false })
  })

  it('every declared template output field carries an explicit field_type', () => {
    const structuredSeeds = [
      seedVision(),
      seedMetricWriteback(),
      seedDailyBrief(),
      seedMeterInspect(),
      seedEventReview(),
      seedWeekly(),
      seedShift(),
    ]
    for (const draft of structuredSeeds) {
      expect(draft.output?.fields.length).toBeGreaterThan(0)
      for (const field of draft.output?.fields ?? []) {
        expect(field.field_type).toBeDefined()
        if (field.field_type?.type === 'enum') {
          expect(field.field_type.values.length).toBeGreaterThanOrEqual(2)
        }
      }
    }
  })

  it('empty draft starts blank, manual, and with default scoped read-only web tools', () => {
    const d = emptyDraft()
    expect(d.name).toBe('')
    expect(d.trigger.kind).toBe('manual')
    expect(d.tool_policy).toEqual({
      scoped: {
        allowed_tools: ['web_search', 'web_fetch'],
        allowed_commands: [],
      },
    })
  })

  it('infers template from trigger kind', () => {
    expect(inferTemplateId({ kind: 'cron', expr: '0 8 * * *', timezone: 'Asia/Shanghai' })).toBe(
      'daily_brief',
    )
    expect(inferTemplateId({ kind: 'interval', every_secs: 600 })).toBe('meter_inspect')
    expect(inferTemplateId({ kind: 'event', filter: {} })).toBe('event_review')
  })
})
