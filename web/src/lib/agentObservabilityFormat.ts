import type { ChannelReadiness } from '@/types'

type TranslateFn = (key: string, options?: Record<string, unknown>) => string

export function formatDurationCompact(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '0ms'
  if (ms < 1000) return `${Math.round(ms)}ms`
  return `${(ms / 1000).toFixed(1)}s`
}

export function formatTriggerTypeLabel(triggerType: string | undefined | null, t: TranslateFn): string {
  if (!triggerType) return ''
  const key = triggerType.trim().toLowerCase()
  return t(`agents:execution.triggerTypes.${key}`, { defaultValue: triggerType })
}

export function formatAlertVerdictLabel(verdict: string | undefined | null, t: TranslateFn): string {
  if (!verdict) return ''
  const key = verdict.trim().toLowerCase()
  return t(`agents:execution.alertVerdicts.${key}`, { defaultValue: verdict })
}

export function formatExecutionStatusLabel(status: string | undefined | null, t: TranslateFn): string {
  if (!status) return ''
  const key = status.trim().toLowerCase()
  return t(`agents:executionStatus.${key}`, { defaultValue: status })
}

export function formatChannelReadinessHint(cr: ChannelReadiness, t: TranslateFn): string | undefined {
  if (cr.status === 'ready') return cr.detail
  return t(`agents:detail.readinessHints.${cr.status}`, { defaultValue: cr.detail ?? cr.status })
}

/**
 * Filter out benign informational plan notes (such as tools disabled by design)
 * and localize backend warning strings cleanly for Web UI users without CLI flags.
 */
export function filterAndLocalizeAgentWarnings(
  warnings: readonly string[] | undefined | null,
  isZh: boolean,
): string[] {
  if (!warnings || warnings.length === 0) return []
  const result: string[] = []
  for (const raw of warnings) {
    const w = raw.trim()
    if (!w) continue
    // Benign architectural info when tool_policy == 'disabled' (default on 6/9 templates)
    if (w.includes('model tools disabled; host InputPipeline')) {
      continue
    }
    if (!isZh) {
      result.push(
        w
          .replace(/\s*Run `neomind[^`]+`[^.]*\./g, '')
          .replace(/\s*\(use --no-tools[^)]*\)/g, ''),
      )
      continue
    }
    const notCfg = w.match(/^Notification channel '([^']+)' is not configured/)
    if (notCfg) {
      result.push(`通知通道「${notCfg[1]}」尚未配置，请前往「消息通道」创建或移除该通道。`)
      continue
    }
    const disabledMatch = w.match(/^Notification channel '([^']+)' is currently disabled/)
    if (disabledMatch) {
      result.push(`通知通道「${disabledMatch[1]}」当前已禁用，启用前不会外发消息。`)
      continue
    }
    if (w.includes("Notification channel 'IM' has no bound active IM chats")) {
      result.push('通知通道「IM」当前暂无已绑定的外部聊天会话，消息仅保存在站内（绑定 Telegram 或飞书后自动外发）。')
      continue
    }
    if (w.includes('notify.channels is empty')) {
      result.push('已开启完成/告警通知触发，但尚未勾选外部通知通道（仅记录在站内消息）。')
      continue
    }
    const noToolsMatch = w.match(/^Resolved LLM backend '([^']+)' \(([^)]+)\) does not support tool calling/)
    if (noToolsMatch) {
      result.push(`当前模型后端「${noToolsMatch[2]}」不支持工具调用，运行期将自动跳过工具步骤。`)
      continue
    }
    result.push(w)
  }
  return Array.from(new Set(result))
}

export function formatDryRunNotifyPreview(
  np: {
    would_notify: boolean
    triggers_matched?: string[]
    reason: string
    channels?: Array<{ channel: string; status: string }>
  },
  t: TranslateFn,
  isZh: boolean,
): string {
  if (!isZh) return np.reason
  const triggerLabels = (np.triggers_matched ?? []).map((tr) => {
    if (tr === 'on_complete') return t('agents:detail.notifyOnComplete')
    if (tr === 'on_alert') return t('agents:detail.notifyOnAlert')
    if (tr === 'on_failure') return t('agents:detail.notifyOnFailure')
    return tr
  })
  if (np.would_notify) {
    const chNames = (np.channels ?? []).map((c) => c.channel).join(', ') || 'IM'
    const notReady = (np.channels ?? [])
      .filter((c) => c.status !== 'ready')
      .map((c) => `${c.channel}（${t(`agents:detail.readinessStatus.${c.status}`, { defaultValue: c.status })}）`)
    const base = `将通过 ${chNames} 发送通知（命中：${triggerLabels.join('、') || '触发条件'}）`
    return notReady.length > 0 ? `${base} — 注意：${notReady.join('、')}` : base
  }
  const r = np.reason
  if (r.includes('No notification channels configured')) {
    return '仅记录在站内（未勾选外部通知通道）'
  }
  if (r.includes('pending_confirmation')) {
    return '暂不外发：通知处于待确认状态'
  }
  if (r.includes('skipped before inference')) {
    return '未发送：本次运行在模型推理前已按策略跳过'
  }
  if (r.includes('on_failure notification is disabled')) {
    return '未发送：运行失败且未启用失败通知'
  }
  if (r.includes('alert criteria not met')) {
    return '未外发：本次未达到告警触发条件（符合预期门控）'
  }
  if (r.includes('alert evidence is stale or missing')) {
    return '未外发：告警依赖的输入证据缺失或已过期'
  }
  if (r.includes('No notification triggers enabled')) {
    return '静默模式：未开启外部通知触发条件'
  }
  if (r.startsWith('No notification trigger matched')) {
    return '未触发外部通知（当前运行状态未命中通知条件）'
  }
  return r
}

/**
 * Normalize backend `explain-last` output:
 * - Suppress `"No formal execution yet."` so 0-run agents don't render an empty English card.
 * - Translate structured line prefixes (`Status:`, `Inputs:`, `Missing:`, `Tools:`, `Skip reason:`,
 *   `Error:`, `Output:`, `Summary:`, `Notification:`) when UI language is Chinese.
 */
export function formatExplainLastOutput(raw: string | null | undefined, isZh: boolean): string | null {
  const trimmed = raw?.trim()
  if (!trimmed || trimmed === 'No formal execution yet.') {
    return null
  }
  if (!isZh) return trimmed

  return trimmed
    .split('\n')
    .map((line) => {
      if (line.startsWith('Status: ')) {
        return line
          .replace(/^Status:\s*/, '状态：')
          .replace(/\bCompleted\b/, '已完成')
          .replace(/\bPartial\b/, '部分完成')
          .replace(/\bSkipped\b/, '已跳过')
          .replace(/\bFailed\b/, '失败')
      }
      if (line.startsWith('Inputs: ')) {
        return line
          .replace(/^Inputs:\s*/, '采集输入：')
          .replace(/\(fresh\)/g, '(新鲜)')
          .replace(/\(stale\)/g, '(过期)')
          .replace(/\(missing\)/g, '(缺失)')
          .replace(/\(error\)/g, '(异常)')
      }
      if (line.startsWith('Missing: ')) {
        return line.replace(/^Missing:\s*/, '缺失输入：')
      }
      if (line.startsWith('Tools: ')) {
        return line
          .replace(/^Tools:\s*/, '工具调用：')
          .replace(/\((\d+) calls?\)/, '（共 $1 次）')
      }
      if (line.startsWith('Skip reason: ')) {
        return line.replace(/^Skip reason:\s*/, '跳过原因：')
      }
      if (line.startsWith('Error: ')) {
        return line.replace(/^Error:\s*/, '错误：')
      }
      if (line.startsWith('Output: ')) {
        return line.replace(/^Output:\s*/, '结构化输出：')
      }
      if (line.startsWith('Summary: ')) {
        return line.replace(/^Summary:\s*/, '结论摘要：')
      }
      if (line.startsWith('Notification: ')) {
        return line
          .replace(/^Notification:\s*sent/, '通知投递：已发送')
          .replace(/^Notification:\s*not sent/, '通知投递：未外发')
          .replace(/no alert evaluation/g, '无告警判定')
          .replace(/no alert triggered/g, '未触发告警')
          .replace(/alert criteria met/g, '满足告警条件')
          .replace(/insufficient evidence/g, '证据不足')
          .replace(/completion notify off/g, '未开启完成时通知')
      }
      return line
    })
    .join('\n')
}
