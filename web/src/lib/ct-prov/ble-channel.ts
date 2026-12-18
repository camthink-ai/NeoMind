/**
 * CT-Prov GATT channel: scan / connect / META read / C2D write / D2C indicate.
 * Tauri uses @mnlphlp/plugin-blec; browser uses Web Bluetooth.
 */

import {
  CT_PROV_C2D_UUID,
  CT_PROV_D2C_UUID,
  CT_PROV_META_UUID,
  CT_PROV_SERVICE_UUID,
  CT_PROV_SERVICE_UUID_LE,
  normalizeBleUuid,
} from './constants'
import {
  applyScanResponse,
  parseAdvertisingData,
  parseMeta,
  type CtDiscoveredDevice,
  type CtMetaInfo,
} from './discovery'

export interface CtScanDevice {
  id: string
  name?: string
  rssi?: number
  discovered?: CtDiscoveredDevice
  /** True when CT Service UUID was observed on the advertisement. */
  hasCtService: boolean
}

export interface CtGattChannel {
  readonly mtu: number
  writeC2d(frame: Uint8Array): Promise<void>
  /** Subscribe once; handler receives each D2C ATT payload (with 5B fragment header). */
  subscribeD2c(handler: (frame: Uint8Array) => void): Promise<void>
  readMeta(): Promise<CtMetaInfo | null>
  disconnect(): Promise<void> | void
}

function isTauriEnv(): boolean {
  return !!(window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__
}

const CT_SERVICE = normalizeBleUuid(CT_PROV_SERVICE_UUID)
const CT_C2D = normalizeBleUuid(CT_PROV_C2D_UUID)
const CT_D2C = normalizeBleUuid(CT_PROV_D2C_UUID)
const CT_META = normalizeBleUuid(CT_PROV_META_UUID)

/**
 * CamThink CT-Prov ADV puts the service UUID in **Service Data (AD type 0x21)**,
 * not in Complete List of 128-bit Service UUIDs (0x07). Chrome's
 * `filters.services` often ignores Service Data → empty picker even though
 * Tauri blec matches `serviceData` and finds the device.
 *
 * Legacy web path used `namePrefix: 'NE'`. Keep a services filter (for stacks
 * that do match Service Data / UUID lists) and OR name prefixes for families.
 */
export const CT_PROV_WEB_BLE_NAME_PREFIXES = ['NE', 'EK'] as const

/** Shared `requestDevice` options for scan + connect re-request. */
export function ctProvWebBluetoothRequestOptions(): BluetoothRequestDeviceOptions {
  return {
    filters: [
      { services: [CT_SERVICE] },
      ...CT_PROV_WEB_BLE_NAME_PREFIXES.map((namePrefix) => ({ namePrefix })),
    ],
    optionalServices: [CT_SERVICE],
  }
}

function deviceHasCtService(d: {
  services?: string[]
  serviceData?: Record<string, number[]>
}): boolean {
  if (d.services?.some((s) => normalizeBleUuid(s) === CT_SERVICE)) return true
  if (d.serviceData) {
    return Object.keys(d.serviceData).some((k) => normalizeBleUuid(k) === CT_SERVICE)
  }
  return false
}

function tryParseAdvFromServiceData(
  serviceData: Record<string, number[]> | undefined,
): CtDiscoveredDevice | undefined {
  if (!serviceData) return undefined
  for (const [key, payload] of Object.entries(serviceData)) {
    if (normalizeBleUuid(key) !== CT_SERVICE) continue
    // WinRT/Apple: payload is the 6B discovery fields; Android may prepend UUID.
    // Rebuild full 27B AD for parseAdvertisingData.
    let fields = payload
    if (payload.length === 22) {
      // length includes UUID — take last 6
      fields = payload.slice(16)
    }
    if (fields.length < 6) continue
    const adv = [
      0x02, 0x01, 0x06, 0x17, 0x21,
      ...Array.from(CT_PROV_SERVICE_UUID_LE),
      ...fields.slice(0, 6),
    ]
    const parsed = parseAdvertisingData(adv)
    if (parsed) return parsed
  }
  return undefined
}

// ---------------------------------------------------------------------------
// Scan & Tauri BLE lifecycle coordination
// ---------------------------------------------------------------------------

/** Default BLE scan window (Tauri). Web Bluetooth uses the system picker instead. */
export const CT_PROV_BLE_SCAN_MS = 30_000

let activeTauriScan: {
  id: number
  stop: (cancelled: boolean) => Promise<void>
} | null = null
let nextTauriScanId = 0
let pendingTauriDisconnect: Promise<void> | null = null

async function awaitPendingTauriDisconnect(): Promise<void> {
  const pending = pendingTauriDisconnect
  if (!pending) return
  try {
    await pending
  } catch {
    /* ignore */
  }
}

/**
 * Stop any active Tauri BLE scan early and wait for native `stopScan()`.
 * Safe no-op in browser mode or when no scan is running.
 */
export async function stopBleScan(): Promise<void> {
  const current = activeTauriScan
  if (!current) return
  await current.stop(true)
}

function encodeCompleteLocalNameAd(rawName: string | undefined): number[] | null {
  const trimmed = rawName?.trim()
  if (!trimmed) return null
  const encoder = new TextEncoder()
  const bytes: number[] = []
  for (const ch of trimmed) {
    const encoded = encoder.encode(ch)
    if (bytes.length + encoded.length > 253) break
    bytes.push(...encoded)
  }
  return bytes.length > 0 ? [1 + bytes.length, 0x09, ...bytes] : null
}

export async function scanCtDevices(opts?: {
  durationMs?: number
  /** Fired whenever the discovered list grows (Tauri progressive UI). */
  onDevices?: (devices: CtScanDevice[]) => void
}): Promise<CtScanDevice[]> {
  if (isTauriEnv()) {
    return scanTauri(opts?.durationMs ?? CT_PROV_BLE_SCAN_MS, opts?.onDevices)
  }
  return scanWebBluetooth()
}

async function scanTauri(
  durationMs: number,
  onDevices?: (devices: CtScanDevice[]) => void,
): Promise<CtScanDevice[]> {
  await stopBleScan()
  await awaitPendingTauriDisconnect()

  const { startScan, stopScan } = await import('@mnlphlp/plugin-blec')
  const devices: CtScanDevice[] = []
  const seen = new Set<string>()
  const scanId = ++nextTauriScanId

  let stopped = false
  let cancelled = false
  let timer: ReturnType<typeof setTimeout> | null = null
  let resolveWait: (() => void) | null = null
  let startPromise: Promise<void> | null = null
  let stopPromise: Promise<void> | null = null

  const stopOnce = (wasCancelled: boolean): Promise<void> => {
    if (wasCancelled) cancelled = true
    if (stopPromise) return stopPromise
    stopped = true
    if (timer != null) {
      clearTimeout(timer)
      timer = null
    }
    if (activeTauriScan?.id === scanId) {
      activeTauriScan = null
    }
    const wake = resolveWait
    resolveWait = null
    wake?.()

    stopPromise = (async () => {
      if (startPromise) {
        try {
          await startPromise
        } catch {
          return
        }
      }
      try {
        await stopScan()
      } catch {
        /* ignore when adapter already stopped scanning */
      }
    })()
    return stopPromise
  }

  activeTauriScan = { id: scanId, stop: stopOnce }

  const publish = () => {
    if (stopped) return
    const sorted = [...devices]
      .filter((d) => d.hasCtService)
      .sort((a, b) => (b.rssi ?? -100) - (a.rssi ?? -100))
    onDevices?.(sorted)
  }

  startPromise = startScan((found) => {
    if (stopped) return
    let added = false
    for (const d of found) {
      const trimmedName = d.name?.trim()
      if (seen.has(d.address)) {
        const idx = devices.findIndex((item) => item.id === d.address)
        if (idx >= 0) {
          const existing = devices[idx]
          let next: CtScanDevice = existing
          let changed = false
          if (typeof d.rssi === 'number' && d.rssi !== existing.rssi) {
            next = { ...next, rssi: d.rssi }
            changed = true
          }
          if (!next.discovered && d.serviceData) {
            const lateParsed = tryParseAdvFromServiceData(d.serviceData)
            if (lateParsed) {
              const nameAd = encodeCompleteLocalNameAd(next.name || trimmedName)
              const withName = nameAd ? applyScanResponse(lateParsed, nameAd) : lateParsed
              next = { ...next, discovered: withName, name: next.name || withName.displayName, hasCtService: true }
              changed = true
            }
          }
          if (
            trimmedName &&
            (!next.name ||
              (next.name === next.discovered?.displayName && !next.discovered?.advertisedName))
          ) {
            const nameAd = encodeCompleteLocalNameAd(trimmedName)
            const updatedDiscovered = next.discovered && nameAd ? applyScanResponse(next.discovered, nameAd) : next.discovered
            next = { ...next, name: trimmedName, discovered: updatedDiscovered }
            changed = true
          }
          if (changed) {
            devices[idx] = next
            added = true
          }
        }
        continue
      }
      const hasCt = deviceHasCtService(d)
      const fromAdv = tryParseAdvFromServiceData(d.serviceData)
      let discovered = fromAdv
      const nameAd = encodeCompleteLocalNameAd(trimmedName)
      if (discovered && nameAd) {
        discovered = applyScanResponse(discovered, nameAd)
      }
      // Accept CT service matches; also keep named NE* while migrating firmwares
      // are not yet advertising service data on every platform — but only if CT
      // service is present (hard cut: no legacy 0xFFFE path).
      if (!hasCt && !discovered) continue
      seen.add(d.address)
      devices.push({
        id: d.address,
        name: trimmedName || discovered?.displayName,
        rssi: d.rssi,
        discovered,
        hasCtService: hasCt || !!discovered,
      })
      added = true
    }
    if (added) publish()
  }, durationMs)

  try {
    await startPromise
  } catch (err) {
    if (activeTauriScan?.id === scanId) {
      activeTauriScan = null
    }
    throw err
  }

  if (!stopped) {
    await new Promise<void>((resolve) => {
      resolveWait = resolve
      timer = setTimeout(() => {
        timer = null
        resolveWait = null
        resolve()
      }, durationMs)
    })
  }

  await stopOnce(false)
  devices.sort((a, b) => (b.rssi ?? -100) - (a.rssi ?? -100))
  const finalList = devices.filter((d) => d.hasCtService)
  if (!cancelled) {
    onDevices?.(finalList)
  }
  return finalList
}

async function scanWebBluetooth(): Promise<CtScanDevice[]> {
  if (!navigator.bluetooth) {
    throw new Error('Web Bluetooth is not supported')
  }
  const selected = await navigator.bluetooth.requestDevice(ctProvWebBluetoothRequestOptions())
  return [{ id: selected.id, name: selected.name, hasCtService: true }]
}

// ---------------------------------------------------------------------------
// Channel implementations
// ---------------------------------------------------------------------------

class TauriCtGattChannel implements CtGattChannel {
  mtu = 23
  private d2cHandler: ((frame: Uint8Array) => void) | null = null
  private subscribed = false
  private disconnectPromise: Promise<void> | null = null

  async connect(deviceId: string, onDisconnect?: () => void): Promise<void> {
    // Stop any in-flight scan and wait for prior disconnect teardown before connecting.
    await stopBleScan()
    await awaitPendingTauriDisconnect()
    const { connect } = await import('@mnlphlp/plugin-blec')
    await connect(deviceId, onDisconnect ?? null)
    // blec does not expose negotiated MTU; 23 is always safe for slicing.
    this.mtu = 23
  }

  async writeC2d(frame: Uint8Array): Promise<void> {
    const { send } = await import('@mnlphlp/plugin-blec')
    await send(CT_C2D, Array.from(frame), 'withResponse', CT_SERVICE)
  }

  async subscribeD2c(handler: (frame: Uint8Array) => void): Promise<void> {
    this.d2cHandler = handler
    const { subscribe } = await import('@mnlphlp/plugin-blec')
    await subscribe(CT_D2C, (data) => {
      this.d2cHandler?.(new Uint8Array(data))
    })
    this.subscribed = true
  }

  async readMeta(): Promise<CtMetaInfo | null> {
    const { read } = await import('@mnlphlp/plugin-blec')
    try {
      const bytes = await read(CT_META, CT_SERVICE)
      return parseMeta(bytes)
    } catch {
      return null
    }
  }

  disconnect(): Promise<void> {
    if (this.disconnectPromise) return this.disconnectPromise
    this.d2cHandler = null
    const wasSubscribed = this.subscribed
    this.subscribed = false

    const prev = pendingTauriDisconnect
    const task = (async () => {
      if (prev) {
        try {
          await prev
        } catch {
          /* ignore */
        }
      }
      try {
        const { unsubscribe, disconnect } = await import('@mnlphlp/plugin-blec')
        if (wasSubscribed) {
          try {
            await unsubscribe(CT_D2C)
          } catch {
            /* ignore */
          }
        }
        try {
          await disconnect()
        } catch {
          /* ignore */
        }
      } catch {
        /* ignore */
      }
    })()

    const tracked = task.finally(() => {
      if (pendingTauriDisconnect === tracked) {
        pendingTauriDisconnect = null
      }
    })
    this.disconnectPromise = tracked
    pendingTauriDisconnect = tracked
    return tracked
  }
}

class WebBluetoothCtGattChannel implements CtGattChannel {
  mtu = 23
  private bleDevice: BluetoothDevice | null = null
  private c2d: BluetoothRemoteGATTCharacteristic | null = null
  private d2c: BluetoothRemoteGATTCharacteristic | null = null
  private meta: BluetoothRemoteGATTCharacteristic | null = null
  private d2cHandler: ((frame: Uint8Array) => void) | null = null
  private disconnectListener: (() => void) | null = null
  private characteristicListener: EventListener | null = null

  /** Web picker already selected the device during scan — reuse it. */
  attachSelectedDevice(device: BluetoothDevice): void {
    this.bleDevice = device
  }

  async connect(_deviceId: string, onDisconnect?: () => void): Promise<void> {
    if (!this.bleDevice) {
      // Re-request if scan did not stash the device (rare)
      if (!navigator.bluetooth) throw new Error('Web Bluetooth is not supported')
      this.bleDevice = await navigator.bluetooth.requestDevice(
        ctProvWebBluetoothRequestOptions(),
      )
    }
    const gatt = this.bleDevice.gatt
    if (!gatt) throw new Error('No GATT server')
    if (gatt.connected) {
      try {
        gatt.disconnect()
      } catch {
        /* ignore */
      }
      await new Promise((r) => setTimeout(r, 500))
    }
    if (onDisconnect) {
      this.disconnectListener = onDisconnect
      this.bleDevice.addEventListener('gattserverdisconnected', onDisconnect)
    }
    try {
      const server = await gatt.connect()
      const service = await server.getPrimaryService(CT_SERVICE)
      this.c2d = await service.getCharacteristic(CT_C2D)
      this.d2c = await service.getCharacteristic(CT_D2C)
      try {
        this.meta = await service.getCharacteristic(CT_META)
      } catch {
        this.meta = null
      }
    } catch (err) {
      this.disconnect()
      throw err
    }
  }

  async writeC2d(frame: Uint8Array): Promise<void> {
    if (!this.c2d) throw new Error('Not connected')
    await this.c2d.writeValueWithResponse(frame)
  }

  async subscribeD2c(handler: (frame: Uint8Array) => void): Promise<void> {
    const d2c = this.d2c
    if (!d2c) throw new Error('Not connected')
    this.d2cHandler = handler
    if (this.characteristicListener) {
      d2c.removeEventListener('characteristicvaluechanged', this.characteristicListener)
      this.characteristicListener = null
    }
    await d2c.startNotifications()
    if (this.d2c !== d2c) {
      try {
        void d2c.stopNotifications().catch(() => {})
      } catch { /* ignore */ }
      throw new Error('Disconnected while subscribing to notifications')
    }
    const listener: EventListener = (ev: Event) => {
      const target = ev.target as BluetoothRemoteGATTCharacteristic
      const view = target.value
      if (!view) return
      this.d2cHandler?.(new Uint8Array(view.buffer, view.byteOffset, view.byteLength))
    }
    this.characteristicListener = listener
    d2c.addEventListener('characteristicvaluechanged', listener)
  }

  async readMeta(): Promise<CtMetaInfo | null> {
    if (!this.meta) return null
    try {
      const view = await this.meta.readValue()
      return parseMeta(new Uint8Array(view.buffer, view.byteOffset, view.byteLength))
    } catch {
      return null
    }
  }

  disconnect(): void {
    if (this.bleDevice && this.disconnectListener) {
      this.bleDevice.removeEventListener('gattserverdisconnected', this.disconnectListener)
    }
    if (this.d2c && this.characteristicListener) {
      this.d2c.removeEventListener('characteristicvaluechanged', this.characteristicListener)
      try {
        void this.d2c.stopNotifications().catch(() => {
          /* ignore */
        })
      } catch {
        /* ignore */
      }
    }
    try {
      this.bleDevice?.gatt?.disconnect()
    } catch {
      /* ignore */
    }
    if (lastWebDevice && this.bleDevice && lastWebDevice.id === this.bleDevice.id) {
      lastWebDevice = null
    }
    this.bleDevice = null
    this.c2d = null
    this.d2c = null
    this.meta = null
    this.d2cHandler = null
    this.disconnectListener = null
    this.characteristicListener = null
  }
}

/** Hold the last WebBluetooth device from scan so connect can reuse it. */
let lastWebDevice: BluetoothDevice | null = null

export async function scanCtDevicesWithWebStash(opts?: {
  durationMs?: number
  onDevices?: (devices: CtScanDevice[]) => void
}): Promise<CtScanDevice[]> {
  if (!isTauriEnv() && navigator.bluetooth) {
    // Browser Web Bluetooth: system picker returns a single chosen device.
    const selected = await navigator.bluetooth.requestDevice(ctProvWebBluetoothRequestOptions())
    lastWebDevice = selected
    const one: CtScanDevice[] = [{ id: selected.id, name: selected.name, hasCtService: true }]
    opts?.onDevices?.(one)
    return one
  }
  return scanCtDevices(opts)
}

export async function openCtGattChannel(deviceId: string, onDisconnect?: () => void): Promise<CtGattChannel> {
  if (isTauriEnv()) {
    const ch = new TauriCtGattChannel()
    await ch.connect(deviceId, onDisconnect)
    return ch
  }
  const ch = new WebBluetoothCtGattChannel()
  if (lastWebDevice && lastWebDevice.id === deviceId) {
    ch.attachSelectedDevice(lastWebDevice)
  }
  await ch.connect(deviceId, onDisconnect)
  return ch
}

export { isTauriEnv }
