import { afterEach, describe, expect, it, vi } from 'vitest'
import { copyPromiseToClipboard, copyToClipboard } from '../clipboard'
import { buildScreenshotFilename } from '../dashboardScreenshot'
import {
  DEFAULT_SNAPSHOT_PREFS,
  buildFullSnapshotUrl,
  buildSnapshotQueryString,
  loadSnapshotPrefs,
  pickReadOnlyShareToken,
  snapshotPrefsStorageKey,
  type ShareTokenSummary,
} from '../dashboardSnapshotUrl'

describe('dashboardScreenshot', () => {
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
})

describe('dashboardSnapshotUrl', () => {
  it('builds default 1920x1080 clip PNG query string and custom high-res/constrained strings', () => {
    expect(buildSnapshotQueryString(DEFAULT_SNAPSHOT_PREFS)).toBe(
      'w=1920&h=1080&fit=clip&format=png',
    )

    expect(
      buildSnapshotQueryString({
        resolutionPreset: '2560x1440',
        snapshotFit: 'fit',
        snapshotFormat: 'jpg',
        snapshotMaxKb: '700',
        snapshotTheme: 'dark',
        snapshotRotate: '90',
      }),
    ).toBe('w=2560&h=1440&fit=fit&format=jpg&max_kb=700&theme=dark&rotate=90')

    expect(
      buildSnapshotQueryString({
        resolutionPreset: '1920x1080',
        snapshotFit: 'full',
        snapshotFormat: 'ek410-frame',
        snapshotMaxKb: '700',
        snapshotTheme: 'light',
        snapshotRotate: '0',
      }),
    ).toBe('fit=fit&format=ek410-frame')
  })

  it('migrates legacy persisted ek410 and ek410-raw preferences to ek410-frame', () => {
    const key = snapshotPrefsStorageKey('dash_legacy')
    window.localStorage.setItem(key, JSON.stringify({ snapshotFormat: 'ek410' }))
    expect(loadSnapshotPrefs('dash_legacy').snapshotFormat).toBe('ek410-frame')

    window.localStorage.setItem(key, JSON.stringify({ snapshotFormat: 'ek410-raw' }))
    expect(loadSnapshotPrefs('dash_legacy').snapshotFormat).toBe('ek410-frame')

    window.localStorage.removeItem(key)
  })

  it('constructs full snapshot URL from server origin and token', () => {
    const url = buildFullSnapshotUrl(
      'http://127.0.0.1:9375/',
      { token: 'ds_abc123', snapshot_url: '/api/share/ds_abc123/snapshot' },
      DEFAULT_SNAPSHOT_PREFS,
    )
    expect(url).toBe(
      'http://127.0.0.1:9375/api/share/ds_abc123/snapshot?w=1920&h=1080&fit=clip&format=png',
    )

    const localizedUrl = buildFullSnapshotUrl(
      'http://127.0.0.1:9375/',
      { token: 'ds_abc123', snapshot_url: '/api/share/ds_abc123/snapshot' },
      DEFAULT_SNAPSHOT_PREFS,
      'zh-CN',
    )
    expect(localizedUrl).toBe(
      'http://127.0.0.1:9375/api/share/ds_abc123/snapshot?w=1920&h=1080&fit=clip&format=png&lang=zh',
    )
  })

  it('skips expired tokens and never builds an image URL from an interactive link', () => {
    const nowMs = 1_796_000_000_000
    const tokens: ShareTokenSummary[] = [
      {
        token: 'ds_expired_ro',
        permissions: { allow_interactive: false },
        expires_at: Math.floor(nowMs / 1000) - 60,
      },
      {
        token: 'ds_interactive',
        permissions: { allow_interactive: true },
        expires_at: null,
      },
      {
        token: 'ds_readonly',
        permissions: { allow_interactive: false },
        expires_at: Math.floor(nowMs / 1000) + 3600,
      },
    ]

    expect(pickReadOnlyShareToken(tokens, nowMs)?.token).toBe('ds_readonly')
    // An interactive token can actuate devices through the share proxy — it must
    // never be pasted into an image URL, even when it is the only live link.
    expect(pickReadOnlyShareToken(tokens.slice(0, 2), nowMs)).toBeNull()
    expect(pickReadOnlyShareToken(tokens.slice(0, 1), nowMs)).toBeNull()
    expect(pickReadOnlyShareToken([tokens[2], tokens[1]], nowMs)?.token).toBe('ds_readonly')
  })
})

describe('clipboard', () => {
  const originalClipboard = navigator.clipboard
  const originalIsSecure = window.isSecureContext
  const originalClipboardItem = globalThis.ClipboardItem
  const originalExecCommand = document.execCommand

  afterEach(() => {
    Object.defineProperty(navigator, 'clipboard', {
      value: originalClipboard,
      configurable: true,
    })
    Object.defineProperty(window, 'isSecureContext', {
      value: originalIsSecure,
      configurable: true,
    })
    if (originalClipboardItem !== undefined) {
      globalThis.ClipboardItem = originalClipboardItem
    } else {
      // @ts-expect-error cleanup test stub
      delete globalThis.ClipboardItem
    }
    document.execCommand = originalExecCommand
    vi.restoreAllMocks()
  })

  it('falls back to execCommand when clipboard.writeText throws NotAllowedError', async () => {
    Object.defineProperty(window, 'isSecureContext', { value: true, configurable: true })
    Object.defineProperty(navigator, 'clipboard', {
      value: {
        writeText: vi.fn().mockRejectedValue(new DOMException('NotAllowedError')),
      },
      configurable: true,
    })
    const execSpy = vi.fn().mockReturnValue(true)
    document.execCommand = execSpy

    await copyToClipboard('http://127.0.0.1:9375/api/share/ds_1/snapshot')
    expect(execSpy).toHaveBeenCalledWith('copy')
  })

  it('calls clipboard.write synchronously with Promise-backed ClipboardItem before text resolves', async () => {
    Object.defineProperty(window, 'isSecureContext', { value: true, configurable: true })
    const write = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      value: { write },
      configurable: true,
    })
    const FakeClipboardItem = vi.fn().mockImplementation((items) => ({ items }))
    globalThis.ClipboardItem = FakeClipboardItem as unknown as typeof ClipboardItem

    let resolveText!: (value: string) => void
    const pendingText = new Promise<string>((res) => {
      resolveText = res
    })

    const copyPromise = copyPromiseToClipboard(pendingText)
    // Must invoke navigator.clipboard.write immediately before awaiting network resolution
    expect(FakeClipboardItem).toHaveBeenCalledTimes(1)
    expect(write).toHaveBeenCalledTimes(1)

    resolveText('http://127.0.0.1:9375/api/share/ds_1/snapshot')
    await copyPromise
  })

  it('falls back to copyToClipboard when ClipboardItem is unavailable', async () => {
    Object.defineProperty(window, 'isSecureContext', { value: true, configurable: true })
    // @ts-expect-error simulate missing ClipboardItem
    delete globalThis.ClipboardItem
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText },
      configurable: true,
    })

    await copyPromiseToClipboard(Promise.resolve('http://127.0.0.1:9375/api/share/ds_1/snapshot'))
    expect(writeText).toHaveBeenCalledWith('http://127.0.0.1:9375/api/share/ds_1/snapshot')
  })
})
