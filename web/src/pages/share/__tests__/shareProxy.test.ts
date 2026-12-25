import { describe, expect, it } from 'vitest'
import { rewriteShareProxyUrl } from '../shareProxy'

describe('rewriteShareProxyUrl', () => {
  const token = 'ds_test123'
  const pageOrigin = 'http://192.168.31.25:9375'

  it('rewrites relative /api/ URLs', () => {
    expect(
      rewriteShareProxyUrl('/api/extensions/vision-hub/command', token, pageOrigin, pageOrigin)
    ).toBe('/api/share/ds_test123/proxy/extensions/vision-hub/command')
  })

  it('rewrites same-origin absolute /api/ URLs preserving query string', () => {
    expect(
      rewriteShareProxyUrl(
        'http://192.168.31.25:9375/api/extensions/vision-hub/command?a=1&b=2',
        token,
        pageOrigin,
        pageOrigin
      )
    ).toBe('/api/share/ds_test123/proxy/extensions/vision-hub/command?a=1&b=2')
  })

  it('rewrites cross-origin serverOrigin URLs (e.g. Tauri desktop)', () => {
    expect(
      rewriteShareProxyUrl(
        'http://localhost:9375/api/devices?limit=10',
        token,
        'tauri://localhost',
        'http://localhost:9375'
      )
    ).toBe('http://localhost:9375/api/share/ds_test123/proxy/devices?limit=10')
  })

  it('never double-rewrites /api/share/ endpoints', () => {
    expect(rewriteShareProxyUrl('/api/share/ds_test123/proxy/devices', token, pageOrigin, pageOrigin)).toBeNull()
    expect(rewriteShareProxyUrl('http://192.168.31.25:9375/api/share/ds_test123', token, pageOrigin, pageOrigin)).toBeNull()
  })

  it('never intercepts third-party origins or non-/api/ paths', () => {
    expect(
      rewriteShareProxyUrl('https://evil.example/api/extensions/vision-hub/command', token, pageOrigin, pageOrigin)
    ).toBeNull()
    expect(
      rewriteShareProxyUrl('http://192.168.31.25:9375/assets/app.js', token, pageOrigin, pageOrigin)
    ).toBeNull()
  })
})
