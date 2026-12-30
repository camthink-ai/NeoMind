/**
 * CT-Prov/1 field validation aligned with firmware C-buffer N-1 UTF-8 byte limits
 * (camthink-ai/NeoLinker PR #28, `69de70ff`, docs/ct-config-schema.md).
 */

import type { CellularFields, WebhookFields } from './models'

/**
 * Check whether a section field is allowed by the firmware's `capabilities.fields`.
 * When `declared` is omitted or empty (`[]`), firmware imposes no field allowlist.
 */
export function fieldDeclared(
  declared: readonly string[] | undefined,
  field: string,
): boolean {
  return !declared || declared.length === 0 || declared.includes(field)
}

/**
 * Firmware C-buffer N-1 UTF-8 byte limits aligned with camthink-ai/NeoLinker
 * PR #28 (`69de70ff`, docs/ct-config-schema.md).
 */
export const CT_FIELD_MAX_BYTES = {
  ssid: 31,
  wifiPasswordMin: 8,
  wifiPasswordMax: 63,
  apn: 31,
  cellularUsername: 63,
  cellularPassword: 127,
  mqttHost: 127,
  mqttClientId: 63,
  mqttUsername: 63,
  mqttPassword: 127,
  mqttTopic: 127,
  webhookUrl: 255,
  webhookSecret: 127,
  webhookHeader: 255,
} as const

export type CtValidationCode =
  | 'nul_char'
  | 'ssid_required'
  | 'ssid_too_long'
  | 'wifi_password_length'
  | 'halow_country_invalid'
  | 'cellular_apn_required'
  | 'cellular_apn_too_long'
  | 'cellular_username_too_long'
  | 'cellular_password_too_long'
  | 'cellular_pin_invalid'
  | 'mqtt_host_required'
  | 'mqtt_host_too_long'
  | 'mqtt_port_invalid'
  | 'mqtt_client_id_too_long'
  | 'mqtt_username_too_long'
  | 'mqtt_password_too_long'
  | 'mqtt_topic_too_long'
  | 'mqtt_topic_invalid'
  | 'mqtt_topic_wildcard'
  | 'webhook_url_required'
  | 'webhook_url_invalid'
  | 'webhook_url_too_long'
  | 'webhook_secret_too_long'
  | 'webhook_header_invalid'
  | 'webhook_header_too_long'

const utf8Encoder = new TextEncoder()

/** UTF-8 byte length (matches firmware C-string buffer checks). */
export function utf8ByteLength(value: string): number {
  return utf8Encoder.encode(value).length
}

/** Embedded NUL truncates C-string buffers on firmware. */
export function containsNul(value: string): boolean {
  return value.includes('\u0000')
}

/**
 * Validate Wi-Fi / HaLow input without trimming SSID or password (leading and
 * trailing spaces can be significant).
 */
export function validateWifiInput(opts: {
  ssid: string
  password?: string
  country?: string
  required?: boolean
}): CtValidationCode | null {
  const ssid = opts.ssid
  const password = opts.password ?? ''
  const country = opts.country ?? ''
  const validateCountry = (): CtValidationCode | null => {
    if (country.length === 0) return null
    if (containsNul(country)) return 'nul_char'
    const trimmed = country.trim()
    if (trimmed.length > 0 && !/^[A-Z]{2}$/.test(trimmed)) return 'halow_country_invalid'
    return null
  }
  if (ssid.length === 0) {
    if (opts.required) return 'ssid_required'
    if (password.length > 0) {
      if (containsNul(password)) return 'nul_char'
      const pwBytes = utf8ByteLength(password)
      if (pwBytes < CT_FIELD_MAX_BYTES.wifiPasswordMin || pwBytes > CT_FIELD_MAX_BYTES.wifiPasswordMax) {
        return 'wifi_password_length'
      }
    }
    return validateCountry()
  }
  if (containsNul(ssid)) return 'nul_char'
  if (utf8ByteLength(ssid) > CT_FIELD_MAX_BYTES.ssid) return 'ssid_too_long'
  if (password.length > 0) {
    if (containsNul(password)) return 'nul_char'
    const pwBytes = utf8ByteLength(password)
    if (pwBytes < CT_FIELD_MAX_BYTES.wifiPasswordMin || pwBytes > CT_FIELD_MAX_BYTES.wifiPasswordMax) {
      return 'wifi_password_length'
    }
  }
  return validateCountry()
}

export function validateCellularInput(
  fields: CellularFields,
  declared?: readonly string[],
): CtValidationCode | null {
  const apn = fields.apn?.trim() ?? ''
  if (fieldDeclared(declared, 'apn')) {
    if (!apn) return 'cellular_apn_required'
    if (containsNul(apn)) return 'nul_char'
    if (utf8ByteLength(apn) > CT_FIELD_MAX_BYTES.apn) return 'cellular_apn_too_long'
  }
  const username = fields.username?.trim() ?? ''
  if (username && fieldDeclared(declared, 'username')) {
    if (containsNul(username)) return 'nul_char'
    if (utf8ByteLength(username) > CT_FIELD_MAX_BYTES.cellularUsername) {
      return 'cellular_username_too_long'
    }
  }
  const password = fields.password ?? ''
  if (password && fieldDeclared(declared, 'password')) {
    if (containsNul(password)) return 'nul_char'
    if (utf8ByteLength(password) > CT_FIELD_MAX_BYTES.cellularPassword) {
      return 'cellular_password_too_long'
    }
  }
  const pin = fields.pin?.trim() ?? ''
  if (pin && fieldDeclared(declared, 'pin')) {
    if (containsNul(pin)) return 'nul_char'
    if (!/^\d{4,8}$/.test(pin)) return 'cellular_pin_invalid'
  }
  return null
}

export function validateCustomMqttInput(opts: {
  enable: boolean
  host: string
  port: string | number
  clientId?: string
  username?: string
  password?: string
  topic?: string
}): CtValidationCode | null {
  const host = opts.host.trim()
  if (opts.enable && !host) return 'mqtt_host_required'
  if (host) {
    if (containsNul(host)) return 'nul_char'
    if (utf8ByteLength(host) > CT_FIELD_MAX_BYTES.mqttHost) return 'mqtt_host_too_long'
  }
  const rawPort = String(opts.port).trim()
  if (opts.enable || rawPort.length > 0) {
    const portNum = typeof opts.port === 'number' ? opts.port : Number(rawPort)
    if (!Number.isInteger(portNum) || portNum < 1 || portNum > 65535) {
      return 'mqtt_port_invalid'
    }
  }
  const clientId = opts.clientId?.trim() ?? ''
  if (clientId) {
    if (containsNul(clientId)) return 'nul_char'
    if (utf8ByteLength(clientId) > CT_FIELD_MAX_BYTES.mqttClientId) {
      return 'mqtt_client_id_too_long'
    }
  }
  const username = opts.username?.trim() ?? ''
  if (username) {
    if (containsNul(username)) return 'nul_char'
    if (utf8ByteLength(username) > CT_FIELD_MAX_BYTES.mqttUsername) {
      return 'mqtt_username_too_long'
    }
  }
  const password = opts.password ?? ''
  if (password) {
    if (containsNul(password)) return 'nul_char'
    if (utf8ByteLength(password) > CT_FIELD_MAX_BYTES.mqttPassword) {
      return 'mqtt_password_too_long'
    }
  }
  const topic = opts.topic?.trim() ?? ''
  if (topic) {
    if (containsNul(topic)) return 'nul_char'
    if (topic.includes('+') || topic.includes('#')) return 'mqtt_topic_wildcard'
    // Match `mqttSectionFromResolve` wire normalization (`/uplink` suffix) so
    // the actual topic written to firmware never exceeds its 127-byte buffer,
    // and reject slash-only inputs like `"///"` that would collapse to empty.
    const prefix = topic.replace(/\/+$/, '')
    if (!prefix || prefix.replace(/^\/+/, '').length === 0) return 'mqtt_topic_invalid'
    const wireTopic = prefix.endsWith('/uplink') ? prefix : `${prefix}/uplink`
    if (utf8ByteLength(wireTopic) > CT_FIELD_MAX_BYTES.mqttTopic) return 'mqtt_topic_too_long'
  }
  return null
}

export function validateWebhookInput(
  fields: WebhookFields,
  declared?: readonly string[],
): CtValidationCode | null {
  const enableDeclared = fieldDeclared(declared, 'enable')
  const url = fields.url.trim()
  const secret = fields.secret?.trim() ?? ''
  const header = fields.header?.trim() ?? ''
  if (enableDeclared) {
    if (!fields.enable) return null
  } else if (!url && !secret && !header) {
    return null
  }
  if (fieldDeclared(declared, 'url')) {
    if (!url) return 'webhook_url_required'
    if (containsNul(url)) return 'nul_char'
    if (utf8ByteLength(url) > CT_FIELD_MAX_BYTES.webhookUrl) return 'webhook_url_too_long'
    try {
      const parsed = new URL(url)
      if ((parsed.protocol !== 'http:' && parsed.protocol !== 'https:') || !parsed.hostname) {
        return 'webhook_url_invalid'
      }
    } catch {
      return 'webhook_url_invalid'
    }
  }
  if (secret && fieldDeclared(declared, 'secret')) {
    if (containsNul(secret)) return 'nul_char'
    if (utf8ByteLength(secret) > CT_FIELD_MAX_BYTES.webhookSecret) {
      return 'webhook_secret_too_long'
    }
  }
  if (header && fieldDeclared(declared, 'header')) {
    if (containsNul(header)) return 'nul_char'
    if (utf8ByteLength(header) > CT_FIELD_MAX_BYTES.webhookHeader) {
      return 'webhook_header_too_long'
    }
    if (!header.includes(':') || !header.split(':')[0]?.trim()) {
      return 'webhook_header_invalid'
    }
  }
  return null
}
