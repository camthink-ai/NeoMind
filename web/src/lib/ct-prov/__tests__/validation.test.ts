import { describe, expect, it } from 'vitest'

import {
  cellularSectionFromFields,
  mqttSectionFromResolve,
  pruneIncompleteConfigSections,
  utf8ByteLength,
  validateCellularInput,
  validateCustomMqttInput,
  validateWebhookInput,
  validateWifiInput,
  webhookSectionFromFields,
} from '../models'

describe('CT-Prov/1 NeoLinker PR #28 validation & gating', () => {
  it('utf8ByteLength and validateWifiInput enforce N-1 byte limits and NUL ban', () => {
    expect(utf8ByteLength('中文')).toBe(6)
    expect(validateWifiInput({ ssid: 'A'.repeat(31), password: '8'.repeat(8), required: true })).toBeNull()
    expect(validateWifiInput({ ssid: 'A'.repeat(32), required: true })).toBe('ssid_too_long')
    expect(validateWifiInput({ ssid: '中'.repeat(10), required: true })).toBeNull()
    expect(validateWifiInput({ ssid: '中'.repeat(11), required: true })).toBe('ssid_too_long')
    expect(validateWifiInput({ ssid: ' Office ', required: true })).toBeNull()
    expect(validateWifiInput({ ssid: 'OpenNet', password: '', required: true })).toBeNull()
    expect(validateWifiInput({ ssid: 'Office', password: '1'.repeat(7), required: true })).toBe(
      'wifi_password_length',
    )
    expect(validateWifiInput({ ssid: 'Office', password: '1'.repeat(63), required: true })).toBeNull()
    expect(validateWifiInput({ ssid: 'Office', password: '1'.repeat(64), required: true })).toBe(
      'wifi_password_length',
    )
    expect(validateWifiInput({ ssid: 'Bad\u0000Net', required: true })).toBe('nul_char')
    expect(validateWifiInput({ ssid: 'Office', password: 'pass\u0000word', required: true })).toBe(
      'nul_char',
    )
    expect(validateWifiInput({ ssid: 'CT-HaLow', country: 'CN', required: true })).toBeNull()
    expect(validateWifiInput({ ssid: 'CT-HaLow', country: '', required: true })).toBeNull()
    expect(validateWifiInput({ ssid: 'CT-HaLow', country: undefined, required: true })).toBeNull()
    expect(validateWifiInput({ ssid: 'CT-HaLow', country: 'cn', required: true })).toBe(
      'halow_country_invalid',
    )
    expect(validateWifiInput({ ssid: 'CT-HaLow', country: 'CHN', required: true })).toBe(
      'halow_country_invalid',
    )
    expect(validateWifiInput({ ssid: 'CT-HaLow', country: 'C1', required: true })).toBe(
      'halow_country_invalid',
    )
    expect(validateWifiInput({ ssid: 'CT-HaLow', country: 'C\u0000', required: true })).toBe(
      'nul_char',
    )
  })

  it('validateCellularInput enforces APN/username/password limits and PIN format', () => {
    expect(validateCellularInput({ apn: 'cmiot.iot', pin: '1234' })).toBeNull()
    expect(validateCellularInput({ apn: '' })).toBe('cellular_apn_required')
    expect(validateCellularInput({ apn: 'a'.repeat(32) })).toBe('cellular_apn_too_long')
    expect(validateCellularInput({ apn: 'apn', username: 'u'.repeat(64) })).toBe(
      'cellular_username_too_long',
    )
    expect(validateCellularInput({ apn: 'apn', password: 'p'.repeat(128) })).toBe(
      'cellular_password_too_long',
    )
    expect(validateCellularInput({ apn: 'apn', pin: '12ab' })).toBe('cellular_pin_invalid')
  })

  it('validateCustomMqttInput enforces N-1 byte caps, port range, and topic wildcards', () => {
    expect(
      validateCustomMqttInput({
        enable: true,
        host: '192.168.1.10',
        port: '1883',
        topic: 'device/ne301/sn1/uplink',
      }),
    ).toBeNull()
    expect(validateCustomMqttInput({ enable: true, host: '', port: '1883' })).toBe(
      'mqtt_host_required',
    )
    expect(validateCustomMqttInput({ enable: true, host: 'h'.repeat(128), port: '1883' })).toBe(
      'mqtt_host_too_long',
    )
    expect(validateCustomMqttInput({ enable: true, host: 'broker', port: '70000' })).toBe(
      'mqtt_port_invalid',
    )
    expect(
      validateCustomMqttInput({ enable: true, host: 'broker', port: '1883', clientId: 'c'.repeat(64) }),
    ).toBe('mqtt_client_id_too_long')
    expect(
      validateCustomMqttInput({ enable: true, host: 'broker', port: '1883', username: 'u'.repeat(64) }),
    ).toBe('mqtt_username_too_long')
    expect(
      validateCustomMqttInput({ enable: true, host: 'broker', port: '1883', password: 'p'.repeat(128) }),
    ).toBe('mqtt_password_too_long')
    expect(
      validateCustomMqttInput({ enable: true, host: 'broker', port: '1883', topic: 'a'.repeat(128) }),
    ).toBe('mqtt_topic_too_long')
    expect(
      validateCustomMqttInput({ enable: true, host: 'broker', port: '1883', topic: 'device/+/uplink' }),
    ).toBe('mqtt_topic_wildcard')
    expect(
      validateCustomMqttInput({ enable: true, host: 'broker', port: '1883', topic: 'device/#' }),
    ).toBe('mqtt_topic_wildcard')
    expect(
      validateCustomMqttInput({ enable: true, host: 'bro\u0000ker', port: '1883' }),
    ).toBe('nul_char')
  })

  it('validateWebhookInput enforces URL, secret, header limits and skips disabled state', () => {
    expect(validateWebhookInput({ enable: false, url: 'not-a-url' })).toBeNull()
    expect(
      validateWebhookInput({
        enable: true,
        url: 'https://example.com/hook',
        secret: 's'.repeat(127),
        header: 'X-Key: abc',
      }),
    ).toBeNull()
    expect(
      validateWebhookInput({ enable: true, url: `https://example.com/${'a'.repeat(240)}` }),
    ).toBe('webhook_url_too_long')
    expect(validateWebhookInput({ enable: true, url: 'ftp://example.com/hook' })).toBe(
      'webhook_url_invalid',
    )
    expect(
      validateWebhookInput({ enable: true, url: 'https://example.com/hook', secret: 's'.repeat(128) }),
    ).toBe('webhook_secret_too_long')
    expect(
      validateWebhookInput({ enable: true, url: 'https://example.com/hook', header: 'NoColonHere' }),
    ).toBe('webhook_header_invalid')
    expect(
      validateWebhookInput({ enable: true, url: 'https://example.com/hook', header: `X-Key: ${'a'.repeat(250)}` }),
    ).toBe('webhook_header_too_long')
  })

  it('mqttSectionFromResolve gates fields by capabilities.fields and treats [] as unrestricted', () => {
    const cfg = {
      enable: true,
      host: '192.168.1.10',
      port: 1883,
      client_id: 'sn1',
      username: 'u',
      password: 'secret',
      topic_prefix: 'device/ne301_camera/sn1',
      tls: false,
      qos: 1,
    }
    expect(mqttSectionFromResolve(cfg, ['enable', 'host', 'port'])).toEqual({
      enable: true,
      host: '192.168.1.10',
      port: 1883,
    })
    expect(mqttSectionFromResolve(cfg, [])).toEqual({
      enable: true,
      host: '192.168.1.10',
      port: 1883,
      client_id: 'sn1',
      username: 'u',
      password: 'secret',
      tls: false,
      topic: 'device/ne301_camera/sn1/uplink',
      qos: 1,
    })
    expect(mqttSectionFromResolve(cfg)).toEqual({
      enable: true,
      host: '192.168.1.10',
      port: 1883,
      client_id: 'sn1',
      username: 'u',
      password: 'secret',
      tls: false,
      topic: 'device/ne301_camera/sn1/uplink',
      qos: 1,
    })
    expect(mqttSectionFromResolve({ ...cfg, username: '', password: '' })).not.toHaveProperty(
      'username',
    )
    expect(validateCellularInput({ apn: '' }, [])).toBe('cellular_apn_required')
    expect(cellularSectionFromFields({ apn: 'cmiot.iot' }, [])).toEqual({
      apn: 'cmiot.iot',
    })
  })

  it('validates and builds webhook section when enable field is not declared', () => {
    const noEnable = ['url', 'secret', 'header'] as const
    expect(
      validateWebhookInput({ enable: false, url: '', secret: '', header: '' }, noEnable),
    ).toBeNull()
    expect(
      webhookSectionFromFields({ enable: false, url: '', secret: '', header: '' }, noEnable),
    ).toBeNull()
    expect(validateWebhookInput({ enable: false, url: 'not-a-url' }, noEnable)).toBe(
      'webhook_url_invalid',
    )
    expect(validateWebhookInput({ enable: false, url: '', header: 'X-Key: 1' }, noEnable)).toBe(
      'webhook_url_required',
    )
    expect(
      validateWebhookInput(
        { enable: false, url: 'https://example.com/hook', secret: 's', header: 'X-Key: 1' },
        noEnable,
      ),
    ).toBeNull()
    expect(
      webhookSectionFromFields(
        { enable: false, url: 'https://example.com/hook', secret: 's', header: 'X-Key: 1' },
        noEnable,
      ),
    ).toEqual({
      url: 'https://example.com/hook',
      secret: 's',
      header: 'X-Key: 1',
    })
  })

  it('pruneIncompleteConfigSections drops empty comm.type and keeps valid comm.type and whitespace SSID', () => {
    expect(
      pruneIncompleteConfigSections({
        comm: { type: '' },
        mqtt: { enable: true, host: '192.168.1.1', port: 1883 },
      }),
    ).toEqual({
      mqtt: { enable: true, host: '192.168.1.1', port: 1883 },
    })
    expect(
      pruneIncompleteConfigSections({
        comm: { type: 'wifi' },
        wifi: { ssid: '   ' },
      }),
    ).toEqual({
      comm: { type: 'wifi' },
      wifi: { ssid: '   ' },
    })
  })

  it('validateCustomMqttInput accounts for appended /uplink suffix against 127-byte firmware limit', () => {
    // 120 bytes + '/uplink' (7 bytes) = 127 bytes -> valid
    expect(
      validateCustomMqttInput({
        enable: true,
        host: 'broker',
        port: '1883',
        topic: 'a'.repeat(120),
      }),
    ).toBeNull()
    // 121 bytes + '/uplink' (7 bytes) = 128 bytes -> exceeds 127-byte firmware limit
    expect(
      validateCustomMqttInput({
        enable: true,
        host: 'broker',
        port: '1883',
        topic: 'a'.repeat(121),
      }),
    ).toBe('mqtt_topic_too_long')
    // Already ending with /uplink at exactly 127 bytes -> valid
    expect(
      validateCustomMqttInput({
        enable: true,
        host: 'broker',
        port: '1883',
        topic: `${'a'.repeat(120)}/uplink`,
      }),
    ).toBeNull()
    // Slash-only topic prefix is rejected
    expect(
      validateCustomMqttInput({
        enable: true,
        host: 'broker',
        port: '1883',
        topic: '///',
      }),
    ).toBe('mqtt_topic_invalid')
    expect(
      validateCustomMqttInput({
        enable: true,
        host: 'broker',
        port: '1883',
        topic: ' / ',
      }),
    ).toBe('mqtt_topic_invalid')
  })
})
