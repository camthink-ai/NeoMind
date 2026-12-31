import { describe, it, expect } from 'vitest'
import { render } from '@testing-library/react'
import ReactMarkdown from 'react-markdown'
import { SHARED_REMARK_PLUGINS, normalizeCjkMarkdown } from '../markdown'
import { ConclusionContent } from '@/pages/agents-components/ConclusionContent'

function renderMarkdown(md: string) {
  return render(
    <ReactMarkdown remarkPlugins={SHARED_REMARK_PLUGINS}>
      {normalizeCjkMarkdown(md)}
    </ReactMarkdown>
  )
}

describe('CJK Markdown normalization and remark plugins', () => {
  describe('GFM autolink trimming around CJK text and punctuation', () => {
    it('trims fullwidth closing parenthesis from bare webhook URL', () => {
      const { container } = renderMarkdown(
        '适配器：Webhook（http://192.168.31.25:9375/api/devices/test_curr_001/webhook）'
      )
      const link = container.querySelector('a')
      expect(link?.getAttribute('href')).toBe(
        'http://192.168.31.25:9375/api/devices/test_curr_001/webhook'
      )
      expect(link?.textContent).toBe(
        'http://192.168.31.25:9375/api/devices/test_curr_001/webhook'
      )
      expect(container.textContent).toBe(
        '适配器：Webhook（http://192.168.31.25:9375/api/devices/test_curr_001/webhook）'
      )
    })

    it('trims trailing Chinese punctuation and prose from bare https and www URLs', () => {
      const { container } = renderMarkdown(
        '详见 https://wiki.camthink.ai/docs，谢谢。也可访问 www.example.com，或者 http://localhost:9375即可打开'
      )
      const links = Array.from(container.querySelectorAll('a'))
      expect(links.map((a) => a.getAttribute('href'))).toEqual([
        'https://wiki.camthink.ai/docs',
        'http://www.example.com',
        'http://localhost:9375',
      ])
      expect(links.map((a) => a.textContent)).toEqual([
        'https://wiki.camthink.ai/docs',
        'www.example.com',
        'http://localhost:9375',
      ])
      expect(container.textContent).toBe(
        '详见 https://wiki.camthink.ai/docs，谢谢。也可访问 www.example.com，或者 http://localhost:9375即可打开'
      )
    })

    it('re-applies GFM unbalanced-paren and trailing-punct cleanup after CJK trim while keeping balanced URL parens', () => {
      const { container } = renderMarkdown(
        '（参考 https://example.com/a)，以及 https://en.wikipedia.org/wiki/Rust_(programming_language)（中文）'
      )
      const links = Array.from(container.querySelectorAll('a'))
      expect(links.map((a) => a.getAttribute('href'))).toEqual([
        'https://example.com/a',
        'https://en.wikipedia.org/wiki/Rust_(programming_language)',
      ])
      expect(container.textContent).toBe(
        '（参考 https://example.com/a)，以及 https://en.wikipedia.org/wiki/Rust_(programming_language)（中文）'
      )
    })

    it('trims synthetic bracketed autolinks, quoted autolinks, non-URL separators, and JP/KR prose while keeping balanced query brackets intact', () => {
      const { container } = renderMarkdown(
        [
          '参考 [http://192.168.31.25:9375/webhook]）',
          '输入 "http://192.168.31.25:9375/webhook"）',
          '地址 http://192.168.31.25:9375/api·查看 与 http://localhost:9375→控制台',
          '詳細 https://example.com/docsです。 참고 https://example.com/docs입니다.',
          '参数（https://example.com/api?filter[0]=1）',
        ].join('\n\n')
      )
      const links = Array.from(container.querySelectorAll('a'))
      expect(links.map((a) => a.getAttribute('href'))).toEqual([
        'http://192.168.31.25:9375/webhook',
        'http://192.168.31.25:9375/webhook',
        'http://192.168.31.25:9375/api',
        'http://localhost:9375',
        'https://example.com/docs',
        'https://example.com/docs',
        'https://example.com/api?filter%5B0%5D=1',
      ])
      expect(links[6]?.textContent).toBe('https://example.com/api?filter[0]=1')
    })

    it('unwraps truncated invalid bare domains (www.测试.com, www.foo.测试, http://中文) back to plain text', () => {
      const { container } = renderMarkdown(
        '访问 www.测试.com 和 www.foo.测试 以及 http://中文'
      )
      expect(container.querySelectorAll('a')).toHaveLength(0)
      expect(container.textContent).toBe('访问 www.测试.com 和 www.foo.测试 以及 http://中文')
    })

    it('never modifies explicit Markdown links or angle-bracket autolinks with CJK paths', () => {
      const { container } = renderMarkdown(
        '显式 [文档（中文）](https://zh.wikipedia.org/wiki/传感器) 与尖括号 <https://zh.wikipedia.org/wiki/温度>'
      )
      const links = Array.from(container.querySelectorAll('a'))
      expect(links).toHaveLength(2)
      expect(links[0]?.textContent).toBe('文档（中文）')
      expect(decodeURI(links[0]?.getAttribute('href') ?? '')).toBe(
        'https://zh.wikipedia.org/wiki/传感器'
      )
      expect(decodeURI(links[1]?.getAttribute('href') ?? '')).toBe(
        'https://zh.wikipedia.org/wiki/温度'
      )
    })

    it('does not touch URLs inside inline code or fenced code blocks', () => {
      const md = [
        '内联 `http://192.168.31.25:9375/webhook）`',
        '',
        '```txt',
        'http://192.168.31.25:9375/webhook）',
        '```',
      ].join('\n')
      const { container } = renderMarkdown(md)
      expect(container.querySelectorAll('a')).toHaveLength(0)
      expect(container.querySelector('p code')?.textContent).toBe(
        'http://192.168.31.25:9375/webhook）'
      )
      expect(container.querySelector('pre code')?.textContent?.trim()).toBe(
        'http://192.168.31.25:9375/webhook）'
      )
    })
  })

  describe('CommonMark 6.2 CJK bold flanking recovery', () => {
    it('renders CJK bold spans with adjacent fullwidth or ASCII punctuation without leaking sentinels', () => {
      const cases: Array<{ md: string; strongs: string[]; expectedText: string }> = [
        {
          md: '**传输连接：**仅 1 台 sn202500001',
          strongs: ['传输连接：'],
          expectedText: '传输连接：仅 1 台 sn202500001',
        },
        {
          md: '- **最后已知时间：**最近一批',
          strongs: ['最后已知时间：'],
          expectedText: '最后已知时间：最近一批',
        },
        {
          md: '**（注意）**请检查设备',
          strongs: ['（注意）'],
          expectedText: '（注意）请检查设备',
        },
        {
          md: '普通文字**「重点」**后缀',
          strongs: ['「重点」'],
          expectedText: '普通文字「重点」后缀',
        },
        {
          md: '**「A」**和**「B」**',
          strongs: ['「A」', '「B」'],
          expectedText: '「A」和「B」',
        },
        {
          md: '普通文字**`neomind`**工具与**`device`：**状态',
          strongs: ['neomind', 'device：'],
          expectedText: '普通文字neomind工具与device：状态',
        },
        {
          md: '**100%**可用，价格**$100**元，**状态：**OK',
          strongs: ['100%', '$100', '状态：'],
          expectedText: '100%可用，价格$100元，状态：OK',
        },
        {
          md: '***重点：***内容与**🔥**告警',
          strongs: ['重点：', '🔥'],
          expectedText: '重点：内容与🔥告警',
        },
        {
          md: '[**注意：**查看文档](https://example.com)',
          strongs: ['注意：'],
          expectedText: '注意：查看文档',
        },
        {
          md: '**接続状態：**オンラインです 和 **연결 상태:**정상입니다',
          strongs: ['接続状態：', '연결 상태:'],
          expectedText: '接続状態：オンラインです 和 연결 상태:정상입니다',
        },
      ]

      for (const tc of cases) {
        const { container } = renderMarkdown(tc.md)
        const strongs = Array.from(container.querySelectorAll('strong')).map(
          (el) => el.textContent
        )
        expect(strongs, `failed for: ${tc.md}`).toEqual(tc.strongs)
        expect(container.textContent?.trim(), `text mismatch for: ${tc.md}`).toBe(
          tc.expectedText
        )
        expect(container.innerHTML).not.toContain('\uFDD0')
      }
    })

    it('handles URLs inside CJK bold without polluting href or leaking sentinels', () => {
      // Explicit link inside bold followed immediately by CJK (`)**测试`) recovers <strong>
      const explicitRes = renderMarkdown(
        '详见 **[http://192.168.31.25:9375/webhook/](http://192.168.31.25:9375/webhook/)**测试'
      )
      const explicitStrong = explicitRes.container.querySelector('strong')
      expect(explicitStrong?.querySelector('a')?.getAttribute('href')).toBe(
        'http://192.168.31.25:9375/webhook/'
      )
      expect(explicitRes.container.textContent).toBe(
        '详见 http://192.168.31.25:9375/webhook/测试'
      )
      expect(explicitRes.container.innerHTML).not.toContain('\uFDD0')

      // Bold wrapping CJK + bare URL + fullwidth closing paren trims the paren out of href
      const wrappedRes = renderMarkdown(
        '**适配器：Webhook（http://192.168.31.25:9375/api/devices/test_curr_001/webhook）**'
      )
      const wrappedStrong = wrappedRes.container.querySelector('strong')
      expect(wrappedStrong?.querySelector('a')?.getAttribute('href')).toBe(
        'http://192.168.31.25:9375/api/devices/test_curr_001/webhook'
      )
      expect(wrappedStrong?.textContent).toBe(
        '适配器：Webhook（http://192.168.31.25:9375/api/devices/test_curr_001/webhook）'
      )
      expect(wrappedRes.container.innerHTML).not.toContain('\uFDD0')

      // Bare URL with no space before `**测试` keeps a clean href and strips all sentinels
      const bareRes = renderMarkdown(
        '详见**http://192.168.31.25:9375/webhook/**测试'
      )
      expect(bareRes.container.querySelector('a')?.getAttribute('href')).toBe(
        'http://192.168.31.25:9375/webhook/'
      )
      expect(bareRes.container.innerHTML).not.toContain('\uFDD0')
    })

    it('strips sentinels from image alt text and reference link titles without leaking into HTML attributes', () => {
      const imgRes = renderMarkdown(
        '![**传输连接：**仅 1 台](https://example.com/a.png)'
      )
      const img = imgRes.container.querySelector('img')
      expect(img?.getAttribute('alt')).toBe('传输连接：仅 1 台')
      expect(imgRes.container.innerHTML).not.toContain('\uFDD0')

      const refRes = renderMarkdown(
        '[doc][1]\n\n[1]: https://example.com "**传输连接：**仅 1 台"'
      )
      const link = refRes.container.querySelector('a')
      expect(link?.getAttribute('title')).toBe('**传输连接：**仅 1 台')
      expect(refRes.container.innerHTML).not.toContain('\uFDD0')
    })

    it('closes unclosed fenced code blocks automatically when their enclosing blockquote ends', () => {
      const md = '> ```\n> **inside quote**\n\n**传输连接：**仅 1 台'
      const { container } = renderMarkdown(md)
      expect(container.querySelector('blockquote pre code')?.textContent?.trim()).toBe(
        '**inside quote**'
      )
      expect(container.querySelector('p strong')?.textContent).toBe('传输连接：')
      expect(container.innerHTML).not.toContain('\uFDD0')
    })

    it('renders CJK bold inside GFM table cells', () => {
      const md = [
        '| 项目 | 状态 |',
        '| --- | --- |',
        '| **传输连接：**1 台 | **（注意）**离线 |',
      ].join('\n')
      const { container } = renderMarkdown(md)
      const strongs = Array.from(container.querySelectorAll('td strong')).map(
        (el) => el.textContent
      )
      expect(strongs).toEqual(['传输连接：', '（注意）'])
      expect(container.innerHTML).not.toContain('\uFDD0')
    })

    it('preserves fenced code blocks, unclosed streaming fences, indented code, inline code, escapes, and ASCII globs verbatim', () => {
      const closedFence = '```\n**传输连接：**仅 1 台\n```'
      expect(normalizeCjkMarkdown(closedFence)).toBe(closedFence)

      const tildeFence = '~~~\n普通文字**「重点」**后缀\n~~~'
      expect(normalizeCjkMarkdown(tildeFence)).toBe(tildeFence)

      const streamingUnclosedFence = '```md\n**传输连接：**仅 1 台'
      expect(normalizeCjkMarkdown(streamingUnclosedFence)).toBe(streamingUnclosedFence)

      const indentedCode = '示例：\n\n    **传输连接：**仅 1 台'
      expect(normalizeCjkMarkdown(indentedCode)).toBe(indentedCode)

      const inlineCode = '代码 `**传输连接：**仅 1 台` 结束'
      expect(normalizeCjkMarkdown(inlineCode)).toBe(inlineCode)

      const escaped = '转义 \\*\\*传输连接：\\*\\*仅 1 台'
      expect(normalizeCjkMarkdown(escaped)).toBe(escaped)

      const asciiGlob = 'paths a/**x and b/**z stay raw'
      expect(normalizeCjkMarkdown(asciiGlob)).toBe(asciiGlob)

      const unclosedBold = '流式输出中 **传输连接：'
      expect(normalizeCjkMarkdown(unclosedBold)).toBe(unclosedBold)
    })
  })

  describe('shared renderer integration (ConclusionContent)', () => {
    it('renders GFM tables, CJK bold, and trimmed CJK autolinks cleanly', () => {
      const md = [
        '- **状态：**正常（温度 28~33.9）',
        '- 回调（http://192.168.31.25:9375/api/devices/sim/webhook）',
        '',
        '| 指标 | 数值 |',
        '| --- | --- |',
        '| 温度 | 28~33.9 |',
      ].join('\n')

      const { container } = render(<ConclusionContent content={md} />)
      expect(container.querySelector('strong')?.textContent).toBe('状态：')
      expect(container.querySelector('del')).toBeNull()
      const link = container.querySelector('a')
      expect(link?.getAttribute('href')).toBe(
        'http://192.168.31.25:9375/api/devices/sim/webhook'
      )
      expect(link?.getAttribute('target')).toBe('_blank')
      expect(link?.getAttribute('rel')).toBe('noopener noreferrer')
      expect(container.querySelectorAll('table tbody tr')).toHaveLength(1)
    })

    it('keeps in-document # anchors in the same window while opening external links in a new tab', () => {
      const { container } = render(
        <ConclusionContent content={'[跳到标题](#sec) 与 [外链](https://example.com)'} />
      )
      const links = Array.from(container.querySelectorAll('a'))
      expect(links[0]?.getAttribute('target')).toBeNull()
      expect(links[1]?.getAttribute('target')).toBe('_blank')
      expect(links[1]?.getAttribute('rel')).toBe('noopener noreferrer')
    })
  })
})
