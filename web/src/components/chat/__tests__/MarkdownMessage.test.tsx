/// Rendering tests for MarkdownMessage chrome: code block controls, long-code
/// expansion, variant-scoped inline code, and table overflow wrapping.
import { describe, it, expect } from 'vitest'
import { render, screen, fireEvent } from '@testing-library/react'
import { MarkdownMessage } from '../MarkdownMessage'

describe('MarkdownMessage', () => {
  it('renders a code block with language, wrap, and copy controls', () => {
    render(<MarkdownMessage content={'```ts\nconst x = 1\n```'} />)
    expect(screen.getByText('ts')).toBeTruthy()
    // Code blocks start wrapped (d86283fc), so the control offers the
    // unwrap action and reports pressed=true; clicking flips both.
    const wrapToggle = screen.getByRole('button', { name: 'code.unwrap' })
    expect(wrapToggle.getAttribute('aria-pressed')).toBe('true')
    expect(screen.getByRole('button', { name: 'code.copy' })).toBeTruthy()
    fireEvent.click(wrapToggle)
    expect(screen.getByRole('button', { name: 'code.wrap' })).toBeTruthy()
  })

  it('offers expand/collapse for a long code block', () => {
    const code = Array.from({ length: 20 }, (_, i) => `line ${i}`).join('\n')
    render(<MarkdownMessage content={'```\n' + code + '\n```'} />)
    const expand = screen.getByRole('button', { name: 'code.expand' })
    fireEvent.click(expand)
    expect(screen.getByRole('button', { name: 'code.collapse' })).toBeTruthy()
  })

  it('uses the variant-scoped inline code surface', () => {
    const { container } = render(
      <MarkdownMessage content={'run `neomind` now'} variant="user" />
    )
    const code = container.querySelector('code')
    expect(code?.className).toContain('bg-[var(--inline-code-bg)]')
    expect(code?.className).not.toContain('bg-muted')
  })

  it('keeps prose on the same column measure as the process card', () => {
    const { container } = render(<MarkdownMessage content={'一段回答'} />)
    const prose = container.querySelector('.prose')
    // A paragraph-level max-width made the answer narrower than the full-width
    // execution card above it.
    expect(prose?.className).not.toContain('prose-p:max-w-prose')
    expect(prose?.className).not.toContain('prose-li:max-w-prose')
  })

  it('wraps tables for horizontal scrolling without boxing them', () => {
    const { container } = render(
      <MarkdownMessage content={'| a | b |\n| --- | --- |\n| 1 | 2 |'} />
    )
    const wrapper = container.querySelector('table')?.parentElement
    expect(wrapper?.className).toContain('overflow-x-auto')
    expect(wrapper?.className).not.toContain('rounded-xl')
    expect(wrapper?.className).not.toContain('border')

    const table = container.querySelector('table')
    // Row separation is carried by the horizontal rules, not zebra stripes.
    expect(table?.className).not.toContain('nth-child')

    const prose = container.querySelector('.prose')
    expect(prose?.className).toContain('prose-th:border-b')
    expect(prose?.className).not.toContain('prose-th:border-b-2')
    expect(prose?.className).toContain('prose-td:border-border')
  })

  it("keeps streamed prose and code free of a visual caret", () => {
    const { container } = render(<MarkdownMessage content={"Answer\n\n```txt\nresult\n```"} isStreaming />)
    expect(container.querySelector("p")?.textContent).toBe("Answer")
    expect(container.querySelector("pre code")?.textContent?.trim()).toBe("result")
    expect(container.querySelector(".animate-blink")).toBeNull()
  })

  it('does not render single-tilde numeric ranges as strikethrough while preserving double-tilde strikethrough', () => {
    const { container } = render(
      <MarkdownMessage
        content={'数据波动正常（温度 28~33.9 区间、湿度 48~59、土壤活动 5~55、电导率 3.2~3.38），已废弃 ~~旧阈值~~。'}
      />
    )
    const dels = container.querySelectorAll('del')
    expect(dels).toHaveLength(1)
    expect(dels[0]?.textContent).toBe('旧阈值')
    expect(container.textContent).toContain('温度 28~33.9 区间、湿度 48~59、土壤活动 5~55、电导率 3.2~3.38')
  })

  it('renders unlabeled fenced code blocks as plain text blocks without auto-detect mis-highlighting or inline pill styling', () => {
    const { container } = render(
      <MarkdownMessage
        content={'```\n温度: 28.5\n状态: normal\n时间: 09:49:17\n```'}
      />
    )
    expect(screen.getByText('text')).toBeTruthy()
    expect(screen.queryByText(/makefile/i)).toBeNull()
    const code = container.querySelector('pre code')
    expect(code).not.toBeNull()
    expect(code?.className).not.toContain('language-makefile')
    expect(code?.className).not.toContain('bg-[var(--inline-code-bg)]')
    expect(code?.className).not.toContain('px-1')
  })

  it('still syntax-highlights explicitly labeled code blocks', () => {
    const { container } = render(
      <MarkdownMessage content={'```ts\nconst x = 1\n```'} />
    )
    const code = container.querySelector('pre code')
    expect(code?.className).toContain('language-ts')
    expect(code?.className).toContain('hljs')
    expect(code?.className).not.toContain('bg-[var(--inline-code-bg)]')
  })

  it('renders real chat CJK autolinks and CJK punctuation-flanked bold cleanly', () => {
    const { container } = render(
      <MarkdownMessage
        content={[
          '- **传输连接：**仅 1 台 sn202500001',
          '- 适配器：Webhook（http://192.168.31.25:9375/api/devices/test_curr_001/webhook）',
        ].join('\n')}
      />
    )
    expect(container.querySelector('strong')?.textContent).toBe('传输连接：')
    const link = container.querySelector('a')
    expect(link?.getAttribute('href')).toBe(
      'http://192.168.31.25:9375/api/devices/test_curr_001/webhook'
    )
    expect(container.textContent).toContain(
      '适配器：Webhook（http://192.168.31.25:9375/api/devices/test_curr_001/webhook）'
    )
    expect(container.innerHTML).not.toContain('\uFDD0')
  })
})
