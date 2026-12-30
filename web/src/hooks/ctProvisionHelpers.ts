/**
 * Helper utilities extracted from `useCtProvision` to keep the hook compact
 * and ensure BLE connect + config section building stay single-source.
 */

import {
  BleGattCtTransport,
  getStashedWebDevice,
  mqttSectionFromResolve,
  openCtGattChannel,
  parseApSsid,
  pruneIncompleteConfigSections,
  setStashedWebDevice,
  softapFailureKind,
  softapHostForModel,
  type CapabilitiesResult,
  type CtGattChannel,
  type CtMqttConfig,
  type CtScanDevice,
  type DeviceInfoResult,
  type JsonObject,
  type NetworkScanItem,
  type SetConfigResult,
} from '@/lib/ct-prov'

export type CtProvisionChannel = 'ble' | 'ap'

export interface UseCtProvisionReturn {
  channel: CtProvisionChannel
  scanning: boolean
  connecting: boolean
  provisioning: boolean
  connected: boolean
  error: string | null
  scannedDevices: CtScanDevice[]
  deviceInfo: DeviceInfoResult | null
  capabilities: CapabilitiesResult | null
  selectedScan: CtScanDevice | null
  provisioningStep: string | null
  /** SoftAP: detected / chosen model hint */
  apModelHint: string | null
  apHost: string
  apSsidInput: string

  checkAdapter: () => Promise<'ok' | 'off' | 'unavailable'>
  scan: () => Promise<CtScanDevice[]>
  selectBleDevice: (device: CtScanDevice) => Promise<boolean>
  /** Re-establish a dropped BLE link to the currently selected device without losing wizard state. */
  reconnectBle: () => Promise<boolean>
  /** SoftAP: set SSID (optional) + model/host, then open HTTP session. */
  connectAp: (opts: {
    ssid?: string
    model?: string
    host?: string
  }) => Promise<{ ok: true } | { ok: false; error: string; kind: ReturnType<typeof softapFailureKind> }>
  setApSsidInput: (v: string) => void
  setApHost: (v: string) => void
  setApModelHint: (v: string | null) => void
  /** Run config.set with wifi/cellular/webhook (+ mqtt from resolve) then session.close. */
  applyConfig: (opts: ApplyConfigOptions) => Promise<SetConfigResult>
  /** Device-side Wi-Fi / HaLow scan when the section is scannable. */
  scanWifiNetworks: (section?: string) => Promise<NetworkScanItem[]>
  disconnect: () => void
  clearError: () => void
}

export interface ResolveSoftapResult {
  model: string | undefined
  host: string
  detectedModelHint: string | null
  updatedHost: string | null
}

/** Resolve SoftAP model hint + host from connect options and existing state. */
export function resolveSoftapConnectTarget(opts: {
  ssid?: string
  model?: string
  host?: string
  apModelHint: string | null
  apHost: string
  apSsidInput: string
}): ResolveSoftapResult {
  let model = opts.model ?? opts.apModelHint ?? undefined
  let host = (opts.host ?? opts.apHost).trim()
  let detectedModelHint: string | null = null
  let updatedHost: string | null = null
  const ssid = opts.ssid ?? opts.apSsidInput
  if (ssid) {
    const parsed = parseApSsid(ssid.trim())
    if (parsed?.modelHint) {
      model = parsed.modelHint
      detectedModelHint = parsed.modelHint
    }
    if (!opts.host && model) {
      host = softapHostForModel(model)
      updatedHost = host
    }
  }
  if (opts.model) {
    detectedModelHint = opts.model
    if (!opts.host) {
      host = softapHostForModel(opts.model)
      updatedHost = host
    }
  }
  if (!host && model) {
    host = softapHostForModel(model)
    updatedHost = host
  }
  return { model, host, detectedModelHint, updatedHost }
}

/** Return true if the error indicates an active BLE link disconnect. */
export function isCtDisconnectError(
  err: unknown,
  formatUserMessage: (e: unknown) => string,
): boolean {
  return formatUserMessage(err) === 'not_connected'
}

export interface ApplyConfigOptions {
  wifiSsid?: string
  wifiPassword?: string
  /** Optional 2-letter uppercase country code for HaLow (when declared). */
  halowCountry?: string
  mqtt: CtMqttConfig
  networkSection?: string
  /** CT comm.type selector when capabilities declare `comm` with multiple networks. */
  commType?: string
  /** CT cellular section when capabilities declare it configurable. */
  cellular?: Record<string, unknown>
  /** CT webhook section when capabilities declare it configurable. */
  webhook?: Record<string, unknown>
}

export function withTimeout<T>(promise: Promise<T>, ms: number, label: string): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`${label} timed out after ${ms}ms`)), ms)
    promise.then(
      (v) => {
        clearTimeout(timer)
        resolve(v)
      },
      (e) => {
        clearTimeout(timer)
        reject(e)
      },
    )
  })
}

export function buildCtConfigSections(
  opts: ApplyConfigOptions,
  capabilities: CapabilitiesResult | null,
): Record<string, JsonObject> {
  const sections: Record<string, JsonObject> = {}
  const mqttCap = capabilities?.sections.find((s) => s.name === 'mqtt')
  if (!capabilities?.sections.length || mqttCap?.configurable) {
    sections.mqtt = mqttSectionFromResolve(opts.mqtt, mqttCap?.fields)
  }
  const network = opts.networkSection ?? 'wifi'
  const wifiCap = capabilities?.sections.find((s) => s.name === network && s.configurable)
  if (wifiCap && opts.wifiSsid) {
    const wifiBody: JsonObject = { ssid: opts.wifiSsid }
    if (
      opts.wifiPassword &&
      (!wifiCap.fields.length || wifiCap.fields.includes('password'))
    ) {
      wifiBody.password = opts.wifiPassword
    }
    if (network === 'halow' && opts.halowCountry) {
      const country = opts.halowCountry.trim().toUpperCase()
      if (country && (!wifiCap.fields.length || wifiCap.fields.includes('country'))) {
        wifiBody.country = country
      }
    }
    sections[network] = wifiBody
  }
  const cellularCapable = capabilities?.sections.some(
    (s) => s.name === 'cellular' && s.configurable,
  )
  if (cellularCapable && opts.cellular && Object.keys(opts.cellular).length > 0) {
    sections.cellular = opts.cellular as JsonObject
  }
  const webhookCapable = capabilities?.sections.some(
    (s) => s.name === 'webhook' && s.configurable,
  )
  if (webhookCapable && opts.webhook && Object.keys(opts.webhook).length > 0) {
    sections.webhook = opts.webhook as JsonObject
  }
  const commCap = capabilities?.sections.find(
    (s) =>
      s.name === 'comm' &&
      s.configurable &&
      (s.fields.length === 0 || s.fields.includes('type')),
  )
  const declaredNetworks = new Set(
    (capabilities?.sections ?? []).filter((s) => s.kind === 'network').map((s) => s.name),
  )
  if (commCap && opts.commType && declaredNetworks.has(opts.commType)) {
    sections.comm = { type: opts.commType }
  }

  // Unified gate: never send stub optional sections (empty APN / webhook
  // without URL / wifi without SSID) — devices reject those as
  // INVALID_ARGUMENT "<section>.<field>: required field missing".
  return pruneIncompleteConfigSections(sections)
}

export interface BleGattGuardResult {
  channelGatt: CtGattChannel
  attachTransport: (transport: BleGattCtTransport) => void
}

/**
 * Open a CT-Prov BLE GATT channel with timeout cleanup and early-disconnect
 * forwarding onto the `BleGattCtTransport` created right after connect.
 */
export async function connectBleGattWithGuard(
  deviceId: string,
  timeoutMs: number,
  isStale: () => boolean,
  onDisconnect: () => void,
): Promise<BleGattGuardResult> {
  let connectTimedOut = false
  let bleTransport: BleGattCtTransport | null = null
  let disconnectedEarly = false
  const channelGatt = await withTimeout(
    openCtGattChannel(deviceId, () => {
      disconnectedEarly = true
      bleTransport?.notifyDisconnected()
      if (!isStale()) onDisconnect()
    }).then(async (ch) => {
      if (connectTimedOut || isStale()) {
        // Preserve any restored Web Bluetooth device stash if this cleanup came from a
        // late timeout rather than an explicit disconnect/device switch.
        const stashedBefore = connectTimedOut && !isStale() ? getStashedWebDevice() : null
        await Promise.resolve(ch.disconnect()).catch(() => {})
        if (stashedBefore && stashedBefore.id === deviceId && !isStale()) {
          setStashedWebDevice(stashedBefore)
        }
      }
      return ch
    }),
    timeoutMs,
    'BLE connect',
  ).catch((err) => {
    connectTimedOut = true
    throw err
  })

  return {
    channelGatt,
    attachTransport: (transport: BleGattCtTransport) => {
      bleTransport = transport
      if (disconnectedEarly) transport.notifyDisconnected()
    },
  }
}
