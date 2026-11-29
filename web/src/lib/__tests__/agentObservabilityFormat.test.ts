import { describe, expect, it } from 'vitest'
import {
  filterAndLocalizeAgentWarnings,
  formatDryRunNotifyPreview,
  formatDurationCompact,
  formatExplainLastOutput,
} from '../agentObservabilityFormat'

const mockT = (key: string, options?: Record<string, unknown>): string => {
  const dict: Record<string, string> = {
    'agents:detail.notifyOnComplete': '完成时',
    'agents:detail.notifyOnAlert': '触发告警时',
    'agents:detail.notifyOnFailure': '失败时',
    'agents:detail.readinessStatus.no_recipients': '暂无绑定聊天',
  }
  return dict[key] ?? String(options?.defaultValue ?? key)
}

describe('agentObservabilityFormat', () => {
  it('filters benign disabled-tools plan notes and localizes warnings in Chinese', () => {
    const raw = [
      'model tools disabled; host InputPipeline reads authorized sources',
      "Notification channel 'IM' has no bound active IM chats; messages will remain in-app until Telegram/Feishu is bound.",
      "Notification channel 'ops-hook' is not configured. Run `neomind message channel create` or update notify.channels.",
    ]
    const zh = filterAndLocalizeAgentWarnings(raw, true)
    expect(zh).toHaveLength(2)
    expect(zh[0]).toContain('通知通道「IM」当前暂无已绑定的外部聊天会话')
    expect(zh[1]).toContain('通知通道「ops-hook」尚未配置')
    expect(zh.join(' ')).not.toContain('neomind ')

    const en = filterAndLocalizeAgentWarnings(raw, false)
    expect(en).toHaveLength(2)
    expect(en[1]).not.toContain('Run `neomind')
  })

  it('suppresses 0-run explain_last placeholder and translates structured prefixes in Chinese', () => {
    expect(formatExplainLastOutput('No formal execution yet.', true)).toBeNull()
    expect(formatExplainLastOutput('   ', false)).toBeNull()

    const sample = [
      'Status: Skipped (exec-123)',
      'Inputs: temp (missing)',
      'Missing: temp',
      'Skip reason: missing required inputs (temp)',
      'Notification: not sent (no alert evaluation; completion notify off)',
    ].join('\n')

    const zh = formatExplainLastOutput(sample, true)
    expect(zh).toContain('状态：已跳过 (exec-123)')
    expect(zh).toContain('采集输入：temp (缺失)')
    expect(zh).toContain('跳过原因：missing required inputs (temp)')
    expect(zh).toContain('通知投递：未外发')
  })

  it('formats dry-run notification preview and compact durations cleanly', () => {
    expect(formatDurationCompact(450)).toBe('450ms')
    expect(formatDurationCompact(2380)).toBe('2.4s')

    const msg = formatDryRunNotifyPreview(
      {
        would_notify: true,
        triggers_matched: ['on_alert'],
        reason: "Would notify via [IM] for triggers [on_alert]",
        channels: [{ channel: 'IM', status: 'no_recipients' }],
      },
      mockT,
      true,
    )
    expect(msg).toContain('将通过 IM 发送通知（命中：触发告警时）')
    expect(msg).toContain('暂无绑定聊天')
  })
})
