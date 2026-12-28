import { describe, expect, it } from 'vitest'

import {
  applyScanResponse,
  metaMatchesAdvertisedName,
  parseAdvertisingData,
  parseApSsid,
  parseMeta,
} from '../discovery'
import {
  CT_PROV_SERVICE_UUID,
  CT_PROV_SERVICE_UUID_LE,
  CT_PROV_UUID_SETS,
  ctUuidSpellings,
} from '../constants'
import { ADVERTISING_VECTORS, META_VECTORS, NAME_VECTORS } from '../vectors'

describe('ct-prov advertising / META golden vectors', () => {
  it('parses advertising data vectors', () => {
    for (const v of ADVERTISING_VECTORS) {
      const dev = parseAdvertisingData(v.advData)
      expect(dev, v.id).not.toBeNull()
      if (!dev) continue
      expect(dev.formatVersion, v.id).toBe(v.expect.formatVersion)
      if (v.expect.formatVersionSupported === false) {
        expect(dev.formatVersionSupported).toBe(false)
        expect(dev.payloadFieldsReliable).toBe(false)
        continue
      }
      expect(dev.modelCode).toBe(v.expect.modelCode)
      expect(dev.macSuffix).toBe(v.expect.macSuffix)
      expect(dev.busy).toBe(v.expect.busy)
      expect(dev.provisionable).toBe(v.expect.provisionable)
      if (v.expect.modelCodeKnown === false) {
        expect(dev.modelCodeName).toBeUndefined()
      } else if (typeof v.expect.modelCodeName === 'string') {
        expect(dev.modelCodeName).toBe(v.expect.modelCodeName)
      }
    }
  })

  it('applies scan-response name vectors against NE101 baseline adv', () => {
    const baseline = ADVERTISING_VECTORS.find((v) => v.id === 'adv-baseline-ne101')!
    const base = parseAdvertisingData(baseline.advData)!
    for (const v of NAME_VECTORS) {
      const applied = applyScanResponse(base, v.scanResponse)
      if (v.expect.name === null) {
        expect(applied.advertisedName, v.id).toBeUndefined()
        expect(applied.displayName, v.id).toBe(v.expect.tempDisplayName)
        expect(applied.nameSource, v.id).toBe('derived')
        if (v.expect.invalidCharset) {
          expect(applied.nameInvalid, v.id).toBe(true)
        }
      } else {
        expect(applied.advertisedName, v.id).toBe(v.expect.name)
        expect(applied.nameSource, v.id).toBe('scanResponse')
      }
    }
  })

  it('parses META vectors', () => {
    const baseline = ADVERTISING_VECTORS.find((v) => v.id === 'adv-baseline-ne101')!
    const base = parseAdvertisingData(baseline.advData)!
    // Each META vector pairs with its own Scan Response name (§4.3).
    const rspById: Record<string, number[] | null | undefined> = {
      'meta-baseline': NAME_VECTORS.find((n) => n.id === 'name-baseline')!.scanResponse,
      'meta-max-20': NAME_VECTORS.find((n) => n.id === 'name-max-17')!.scanResponse,
      'meta-name-mismatch': NAME_VECTORS.find((n) => n.id === 'name-baseline')!.scanResponse,
    }
    for (const v of META_VECTORS) {
      const info = parseMeta(v.meta)
      expect(info, v.id).not.toBeNull()
      if (!info) continue
      expect(info.protocolVersion).toBe(v.expect.protocolVersion)
      expect(info.busy).toBe(v.expect.busy)
      expect(info.provisionable).toBe(v.expect.provisionable)
      expect(info.name).toBe(v.expect.name)
      const advertisedName = applyScanResponse(base, rspById[v.id]).advertisedName
      expect(metaMatchesAdvertisedName(info, advertisedName)).toBe(
        v.expect.matchesScanResponse === true,
      )
    }
  })

  it('parses SoftAP SSID forms used by AP discovery', () => {
    expect(parseApSsid('CT-AP-A1B2C3')).toEqual({
      macSuffix: 'A1B2C3',
      style: 'ct-ap',
    })
    expect(parseApSsid('NE503_A1B2C3')).toEqual({
      macSuffix: 'A1B2C3',
      modelHint: 'NE503',
      style: 'legacy-family',
    })
    expect(parseApSsid('EK410_603839')).toEqual({
      macSuffix: '603839',
      modelHint: 'EK410',
      style: 'legacy-family',
    })
    expect(parseApSsid('Office-WiFi')).toBeNull()
    expect(parseApSsid('EK410-A1B2C3')).toEqual({
      macSuffix: 'A1B2C3',
      modelHint: 'EK410',
      style: 'legacy-family',
    })
    expect(parseApSsid('NE302-84C102')).toEqual({
      macSuffix: '84C102',
      modelHint: 'NE302',
      style: 'legacy-family',
    })
    expect(parseApSsid('ek410_603839')).toEqual({
      macSuffix: '603839',
      modelHint: 'EK410',
      style: 'legacy-family',
    })
    expect(parseApSsid('EK410-e37d627a')).toEqual({
      macSuffix: 'E37D627A',
      modelHint: 'EK410',
      style: 'legacy-family',
    })
  })

  it('parses EK410 modelCode 0x04 advertising frame', () => {
    const adv = new Uint8Array([
      0x02, 0x01, 0x06,
      0x17, 0x21,
      ...CT_PROV_SERVICE_UUID_LE,
      0x01, 0x04, 0xE3, 0x7D, 0x62, 0x02,
    ])
    const parsed = parseAdvertisingData(adv)
    expect(parsed).toMatchObject({
      formatVersion: 1,
      formatVersionSupported: true,
      payloadFieldsReliable: true,
      modelCode: 0x04,
      modelCodeName: 'EK410',
      macSuffix: 'E37D62',
      displayName: 'EK410-E37D62',
      busy: false,
      provisionable: true,
    })
  })

  it('parses NE302 modelCode 0x05 advertising frame', () => {
    const adv = new Uint8Array([
      0x02, 0x01, 0x06,
      0x17, 0x21,
      ...CT_PROV_SERVICE_UUID_LE,
      0x01, 0x05, 0x26, 0x81, 0xD1, 0x02,
    ])
    const parsed = parseAdvertisingData(adv)
    expect(parsed).toMatchObject({
      formatVersion: 1,
      formatVersionSupported: true,
      payloadFieldsReliable: true,
      modelCode: 0x05,
      modelCodeName: 'NE302',
      macSuffix: '2681D1',
      displayName: 'NE302-2681D1',
      busy: false,
      provisionable: true,
    })
  })

  it('produces canonical, GUID-swapped, and byte-reversed CT-Prov UUID spellings', () => {
    expect(ctUuidSpellings(CT_PROV_SERVICE_UUID)).toEqual([
      '7b1e0001-9d5b-4b5b-8f6d-2a4c0b7e0100',
      '0b7e0100-2a4c-8f6d-5b4b-5b9d01001e7b',
      '00017e0b-4c2a-6d8f-5b4b-5b9d01001e7b',
    ])
    expect(CT_PROV_UUID_SETS).toEqual([
      {
        service: '7b1e0001-9d5b-4b5b-8f6d-2a4c0b7e0100',
        c2d: '7b1e0002-9d5b-4b5b-8f6d-2a4c0b7e0100',
        d2c: '7b1e0003-9d5b-4b5b-8f6d-2a4c0b7e0100',
        meta: '7b1e0004-9d5b-4b5b-8f6d-2a4c0b7e0100',
      },
      {
        service: '0b7e0100-2a4c-8f6d-5b4b-5b9d01001e7b',
        c2d: '0b7e0100-2a4c-8f6d-5b4b-5b9d02001e7b',
        d2c: '0b7e0100-2a4c-8f6d-5b4b-5b9d03001e7b',
        meta: '0b7e0100-2a4c-8f6d-5b4b-5b9d04001e7b',
      },
      {
        service: '00017e0b-4c2a-6d8f-5b4b-5b9d01001e7b',
        c2d: '00017e0b-4c2a-6d8f-5b4b-5b9d02001e7b',
        d2c: '00017e0b-4c2a-6d8f-5b4b-5b9d03001e7b',
        meta: '00017e0b-4c2a-6d8f-5b4b-5b9d04001e7b',
      },
    ])
  })
})
