import { describe, expect, it } from 'vitest'
import { buildScreenshotFilename } from '../dashboardScreenshot'
import {
  DEFAULT_SNAPSHOT_PREFS,
  buildFullSnapshotUrl,
  buildSnapshotQueryString,
  pickActiveShareToken,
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
  })

  it('skips expired tokens and prefers read-only share links over interactive ones', () => {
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

    expect(pickActiveShareToken(tokens, nowMs)?.token).toBe('ds_readonly')
    expect(pickActiveShareToken(tokens.slice(0, 2), nowMs)?.token).toBe('ds_interactive')
    expect(pickActiveShareToken(tokens.slice(0, 1), nowMs)).toBeNull()
  })
})
