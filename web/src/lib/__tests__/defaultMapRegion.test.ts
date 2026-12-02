import { describe, it, expect } from 'vitest'
import { resolveDefaultMapRegion, getDefaultMapCenter } from '../defaultMapRegion'

describe('defaultMapRegion (pure offline region lookup)', () => {
  it('resolves exact IANA timezones to their regional city coordinates', () => {
    expect(resolveDefaultMapRegion('Asia/Shanghai', 'en-US')).toMatchObject({
      label: 'Shanghai',
      center: { lat: 31.2304, lng: 121.4737 },
      zoom: 10,
    })
    expect(resolveDefaultMapRegion('Asia/Tokyo', 'ja-JP')).toMatchObject({
      label: 'Tokyo',
      center: { lat: 35.6762, lng: 139.6503 },
    })
    expect(resolveDefaultMapRegion('America/New_York', 'en-US')).toMatchObject({
      label: 'New York',
      center: { lat: 40.7128, lng: -74.006 },
    })
    expect(resolveDefaultMapRegion('Europe/Berlin', 'de-DE')).toMatchObject({
      label: 'Berlin',
      center: { lat: 52.52, lng: 13.405 },
    })
    expect(getDefaultMapCenter('Australia/Sydney', 'en-AU')).toEqual({
      lat: -33.8688,
      lng: 151.2093,
    })
  })

  it('falls back to browser locale when timezone is unknown or empty', () => {
    expect(resolveDefaultMapRegion('Unknown/Zone', 'zh-TW').label).toBe('Taipei')
    expect(resolveDefaultMapRegion('', 'ja-JP').label).toBe('Tokyo')
    expect(resolveDefaultMapRegion('', 'en-GB').label).toBe('London')
  })

  it('falls back to continent prefix when timezone prefix is known and locale is neutral', () => {
    expect(resolveDefaultMapRegion('Europe/Oslo', 'nn-NO').label).toBe('London')
    expect(resolveDefaultMapRegion('Asia/Baku', 'az').label).toBe('Singapore')
    expect(resolveDefaultMapRegion('Unknown/Zone', 'unknown').label).toBe('Shanghai')
  })
})
