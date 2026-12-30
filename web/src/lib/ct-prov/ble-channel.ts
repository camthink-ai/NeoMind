/**
 * CT-Prov GATT channel: scan / connect / META read / C2D write / D2C indicate.
 * Tauri uses @mnlphlp/plugin-blec; browser uses Web Bluetooth.
 */

import {
  CT_PROV_SERVICE_UUID_LE,
  CT_PROV_SERVICE_UUID_SPELLINGS,
  normalizeBleUuid,
} from './constants'
import {
  applyScanResponse,
  parseAdvertisingData,
  type CtDiscoveredDevice,
  type CtMetaInfo,
} from './discovery'
import {
  TauriCtGattChannel,
  awaitPendingTauriDisconnect,
} from './ble-tauri-channel'
import {
  CT_PROV_WEB_BLE_NAME_PREFIXES,
  WebBluetoothCtGattChannel,
  ctProvWebBluetoothRequestOptions,
  getStashedWebDevice,
  scanWebBluetooth,
  setStashedWebDevice,
} from './ble-web-channel'

export {
  CT_PROV_WEB_BLE_NAME_PREFIXES,
  ctProvWebBluetoothRequestOptions,
  getStashedWebDevice,
  setStashedWebDevice,
}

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

function deviceHasCtService(d: {
  services?: string[]
  serviceData?: Record<string, number[]>
}): boolean {
  if (d.services?.some((s) => CT_PROV_SERVICE_UUID_SPELLINGS.has(normalizeBleUuid(s)))) return true
  if (d.serviceData) {
    return Object.keys(d.serviceData).some((k) =>
      CT_PROV_SERVICE_UUID_SPELLINGS.has(normalizeBleUuid(k)),
    )
  }
  return false
}

function tryParseAdvFromServiceData(
  serviceData: Record<string, number[]> | undefined,
): CtDiscoveredDevice | undefined {
  if (!serviceData) return undefined
  for (const [key, payload] of Object.entries(serviceData)) {
    if (!CT_PROV_SERVICE_UUID_SPELLINGS.has(normalizeBleUuid(key))) continue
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

/**
 * Stop any active Tauri BLE scan early and wait for native `stopScan()`.
 * Safe no-op in browser mode or when no scan is running.
 */
export async function stopBleScan(): Promise<void> {
  // Bump scan epoch even when no scan is active yet so a `rediscoverBleDevice`
  // currently awaiting `awaitPendingTauriDisconnect()` aborts before calling `startScan`.
  nextTauriScanId += 1
  const current = activeTauriScan
  if (!current) return
  await current.stop(true)
}

/**
 * Briefly scan until `deviceId` is re-discovered (up to `timeoutMs`).
 * Used before reconnecting after a disconnect on macOS CoreBluetooth so
 * `tauri-plugin-blec` holds a live peripheral entry instead of a stale handle.
 * Registered in `activeTauriScan` so `stopBleScan()` cancels it immediately.
 */
export async function rediscoverBleDevice(
  deviceId: string,
  timeoutMs = 6_000,
): Promise<boolean> {
  if (!isTauriEnv()) return true
  await stopBleScan()
  const preWaitEpoch = nextTauriScanId
  await awaitPendingTauriDisconnect()
  if (nextTauriScanId !== preWaitEpoch) return false

  const { startScan, stopScan } = await import('@mnlphlp/plugin-blec')
  if (nextTauriScanId !== preWaitEpoch) return false
  const scanId = ++nextTauriScanId
  let foundTarget = false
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
      await stopScan().catch(() => {})
    })()
    return stopPromise
  }

  activeTauriScan = { id: scanId, stop: stopOnce }

  try {
    startPromise = startScan((found) => {
      if (stopped) return
      if (found.some((d) => d.address === deviceId)) {
        foundTarget = true
        const wake = resolveWait
        resolveWait = null
        wake?.()
      }
    }, timeoutMs)
    await startPromise
    if (!foundTarget && !stopped) {
      await new Promise<void>((resolve) => {
        resolveWait = resolve
        timer = setTimeout(() => {
          timer = null
          resolveWait = null
          resolve()
        }, timeoutMs)
      })
    }
  } catch {
    if (activeTauriScan?.id === scanId) {
      activeTauriScan = null
    }
    return false
  } finally {
    await stopOnce(false)
  }
  return foundTarget && !cancelled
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

// ---------------------------------------------------------------------------
// Channel implementations
// ---------------------------------------------------------------------------

export async function scanCtDevicesWithWebStash(opts?: {
  durationMs?: number
  onDevices?: (devices: CtScanDevice[]) => void
}): Promise<CtScanDevice[]> {
  if (!isTauriEnv() && navigator.bluetooth) {
    // Browser Web Bluetooth: system picker returns a single chosen device.
    const selected = await navigator.bluetooth.requestDevice(ctProvWebBluetoothRequestOptions())
    setStashedWebDevice(selected)
    const one: CtScanDevice[] = [{ id: selected.id, name: selected.name, hasCtService: true }]
    opts?.onDevices?.(one)
    return one
  }
  return scanCtDevices(opts)
}

export async function openCtGattChannel(deviceId: string, onDisconnect?: () => void): Promise<CtGattChannel> {
  if (isTauriEnv()) {
    const ch = new TauriCtGattChannel(stopBleScan, rediscoverBleDevice)
    await ch.connect(deviceId, onDisconnect)
    return ch
  }
  const ch = new WebBluetoothCtGattChannel()
  const stashed = getStashedWebDevice()
  if (stashed && stashed.id === deviceId) {
    ch.attachSelectedDevice(stashed)
  }
  await ch.connect(deviceId, onDisconnect)
  return ch
}

export { isTauriEnv }
