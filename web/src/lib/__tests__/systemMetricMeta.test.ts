import { describe, it, expect } from 'vitest'
import {
  formatDurationCompact,
  formatSystemMetricValue,
  getSystemMetricLabel,
  getSystemMetricMeta,
} from '../systemMetricMeta'

describe('systemMetricMeta helpers', () => {
  it('formats durations into compact human strings', () => {
    expect(formatDurationCompact(45)).toBe('45s')
    expect(formatDurationCompact(185)).toBe('3m 5s')
    expect(formatDurationCompact(3 * 3600 + 14 * 60)).toBe('3h 14m')
    expect(formatDurationCompact(2 * 86400 + 5 * 3600)).toBe('2d 5h')
  })

  it('resolves labels for English and Chinese locales', () => {
    expect(getSystemMetricLabel('cpu_usage', 'en-US')).toBe('CPU Usage')
    expect(getSystemMetricLabel('cpu_usage', 'zh-CN')).toBe('CPU 使用率')
    expect(getSystemMetricLabel('uptime_secs', 'zh')).toBe('运行时长')
    expect(getSystemMetricLabel('agents_total', 'en-US')).toBe('AI Agents')
    expect(getSystemMetricLabel('agents_total', 'zh-CN')).toBe('智能体总数')
    expect(getSystemMetricLabel('llm_active_backend', 'zh-CN')).toBe('当前 LLM 后端')
    expect(getSystemMetricMeta('disk_usage_percent')?.warningThreshold).toBe(80)
    expect(getSystemMetricMeta('host_summary_md')?.scope).toBe('neomind')
  })

  it('auto-scales network kbps and memory mb while preserving small units', () => {
    expect(formatSystemMetricValue('cpu_usage', 42.34)).toEqual({
      text: '42.3',
      unit: '%',
      num: 42.34,
    })
    expect(formatSystemMetricValue('net_rx_kbps', 512)).toEqual({
      text: '512',
      unit: 'KB/s',
      num: 512,
    })
    expect(formatSystemMetricValue('net_rx_kbps', 2048)).toEqual({
      text: '2.00',
      unit: 'MB/s',
      num: 2048,
    })
    expect(formatSystemMetricValue('process_memory_mb', 1536)).toEqual({
      text: '1.50',
      unit: 'GB',
      num: 1536,
    })
    expect(formatSystemMetricValue('uptime_secs', 90060)).toEqual({
      text: '1d 1h',
      unit: undefined,
      num: 90060,
    })
  })
})
