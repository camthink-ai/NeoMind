import { describe, it, expect } from 'vitest'
import {
  formatDisplayScalar,
  parseStrictNumber,
  unwrapTelemetryValue,
} from '../safeValueFormat'

describe('safeValueFormat helpers', () => {
  it('parses strict decimal numbers while rejecting codes, dates, booleans and long IDs', () => {
    expect(parseStrictNumber(42.5)).toBe(42.5)
    expect(parseStrictNumber('0')).toBe(0)
    expect(parseStrictNumber('-12.75')).toBe(-12.75)
    expect(parseStrictNumber(' 100 ')).toBe(100)

    // Must reject leading-zero codes, 16+ digit IDs, dates, alphanumeric strings, booleans, NaN
    expect(parseStrictNumber('001234')).toBeNull()
    expect(parseStrictNumber('15502983471234567890')).toBeNull()
    expect(parseStrictNumber('2026-12-01')).toBeNull()
    expect(parseStrictNumber('5G')).toBeNull()
    expect(parseStrictNumber('0x10')).toBeNull()
    expect(parseStrictNumber('')).toBeNull()
    expect(parseStrictNumber(true)).toBeNull()
    expect(parseStrictNumber(false)).toBeNull()
    expect(parseStrictNumber(NaN)).toBeNull()
    expect(parseStrictNumber({ value: 10 })).toBeNull()
  })

  it('unwraps latest item from arrays and nested value envelopes', () => {
    expect(
      unwrapTelemetryValue([
        { timestamp: 1, value: 10 },
        { timestamp: 2, value: 99 },
      ]),
    ).toBe(99)
    expect(unwrapTelemetryValue({ v: 'NEXT DAY SERVICE' })).toBe('NEXT DAY SERVICE')
    expect(unwrapTelemetryValue([])).toBeUndefined()
  })

  it('formats non-numeric scalars, booleans and plain objects without [object Object] or scientific notation', () => {
    expect(formatDisplayScalar('NEXT DAY SERVICE')).toEqual({
      text: 'NEXT DAY SERVICE',
      isNumeric: false,
      isBoolean: false,
      isLongText: true,
    })
    expect(formatDisplayScalar('001234')).toEqual({
      text: '001234',
      isNumeric: false,
      isBoolean: false,
      isLongText: false,
    })
    expect(formatDisplayScalar('15502983471234567890').text).toBe('15502983471234567890')
    expect(formatDisplayScalar(true)).toEqual({
      text: 'True',
      isNumeric: false,
      isBoolean: true,
      isLongText: false,
    })
    expect(formatDisplayScalar(false).text).toBe('False')
    const objRes = formatDisplayScalar({ status: 'ok', count: 3 })
    expect(objRes.text).not.toContain('[object Object]')
    expect(objRes.text).toBe('{"status":"ok","count":3}')
  })
})
