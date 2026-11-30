import { describe, expect, it, vi, afterEach } from 'vitest'
import { buildScreenshotFilename, copyDataUrlToClipboard } from '../dashboardScreenshot'

const TINY_PNG_DATA_URL =
  'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='

describe('dashboardScreenshot', () => {
  const originalClipboard = navigator.clipboard
  const originalClipboardItem = globalThis.ClipboardItem

  afterEach(() => {
    Object.defineProperty(navigator, 'clipboard', {
      value: originalClipboard,
      configurable: true,
    })
    if (originalClipboardItem !== undefined) {
      globalThis.ClipboardItem = originalClipboardItem
    } else {
      // @ts-expect-error cleanup test stub
      delete globalThis.ClipboardItem
    }
    vi.restoreAllMocks()
  })

  it('builds sanitized screenshot filenames for ASCII, CJK, empty, and special strings', () => {
    const fixedDate = new Date(2026, 10, 30, 16, 25, 9) // 2026-11-30 16:25:09

    expect(buildScreenshotFilename('Cold Room Ops', fixedDate)).toBe(
      'neomind-dashboard-Cold-Room-Ops-20261130-162509.png',
    )
    expect(buildScreenshotFilename('车间监控大屏 01', fixedDate)).toBe(
      'neomind-dashboard-车间监控大屏-01-20261130-162509.png',
    )
    expect(buildScreenshotFilename('', fixedDate)).toBe(
      'neomind-dashboard-snapshot-20261130-162509.png',
    )
    expect(buildScreenshotFilename('///@@@***', fixedDate)).toBe(
      'neomind-dashboard-snapshot-20261130-162509.png',
    )
  })

  it('returns false when Clipboard API or ClipboardItem is unavailable', async () => {
    Object.defineProperty(navigator, 'clipboard', {
      value: undefined,
      configurable: true,
    })
    await expect(copyDataUrlToClipboard(TINY_PNG_DATA_URL)).resolves.toBe(false)
  })

  it('writes PNG blob to clipboard when Clipboard API is available', async () => {
    const write = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      value: { write },
      configurable: true,
    })
    const FakeClipboardItem = vi.fn().mockImplementation((items) => ({ items }))
    globalThis.ClipboardItem = FakeClipboardItem as unknown as typeof ClipboardItem

    const ok = await copyDataUrlToClipboard(TINY_PNG_DATA_URL)
    expect(ok).toBe(true)
    expect(FakeClipboardItem).toHaveBeenCalledTimes(1)
    expect(write).toHaveBeenCalledTimes(1)
  })
})
