/**
 * Web Bluetooth CT-Prov channel and shared BLE write/error helpers.
 */

import { CT_PROV_UUID_SETS, type CtUuidSet } from './constants'
import { parseMeta, type CtMetaInfo } from './discovery'
import type { CtGattChannel, CtScanDevice } from './ble-channel'

const CT_SERVICE = CT_PROV_UUID_SETS[0]!.service

const SECURITY_WRITE_RETRY_PAUSES_MS = [250, 500, 750, 1000, 1000, 1000] as const

export function isSecurityRetryableError(err: unknown): boolean {
  const msg = (err instanceof Error ? err.message : String(err)).toLowerCase()
  return /insufficient\s*(authentication|encryption)|encryption\s*is\s*insufficient/.test(msg)
}

export function isCharUnavailableError(err: unknown): boolean {
  const msg = (err instanceof Error ? err.message : String(err)).toLowerCase()
  return msg.includes('characteristic') && msg.includes('not available')
}

export async function writeWithSecurityRetry(
  writeFn: () => Promise<void>,
  isClosed: () => boolean,
  waitFn: (ms: number) => Promise<void>,
): Promise<void> {
  for (let retry = 0; retry <= SECURITY_WRITE_RETRY_PAUSES_MS.length; retry += 1) {
    try {
      await writeFn()
      return
    } catch (err) {
      if (
        !isSecurityRetryableError(err) ||
        retry >= SECURITY_WRITE_RETRY_PAUSES_MS.length ||
        isClosed()
      ) {
        throw err
      }
      const pause = SECURITY_WRITE_RETRY_PAUSES_MS[retry]!
      console.warn(
        `[ct-prov] C2D write awaiting link encryption; retry ${retry + 1} in ${pause}ms`,
        err,
      )
      await waitFn(pause)
      if (isClosed()) {
        throw new Error('Not connected')
      }
    }
  }
}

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
    optionalServices: CT_PROV_UUID_SETS.map((s) => s.service),
  }
}

/** Hold the last WebBluetooth device from scan so connect can reuse it. */
let lastWebDevice: BluetoothDevice | null = null

export function getStashedWebDevice(): BluetoothDevice | null {
  return lastWebDevice
}

export function setStashedWebDevice(device: BluetoothDevice | null): void {
  lastWebDevice = device
}

export function clearStashedWebDeviceIfMatches(deviceId: string): void {
  if (lastWebDevice && lastWebDevice.id === deviceId) {
    lastWebDevice = null
  }
}

export async function scanWebBluetooth(): Promise<CtScanDevice[]> {
  if (!navigator.bluetooth) {
    throw new Error('Web Bluetooth is not supported')
  }
  const selected = await navigator.bluetooth.requestDevice(ctProvWebBluetoothRequestOptions())
  setStashedWebDevice(selected)
  return [{ id: selected.id, name: selected.name, hasCtService: true }]
}

/** Track which WebBluetoothCtGattChannel currently owns a shared BluetoothDevice
 *  so a late-settling/timed-out older channel cannot tear down a newer session's
 *  GATT link or wipe the stashed device reference. */
const activeWebDeviceOwner = new WeakMap<BluetoothDevice, WebBluetoothCtGattChannel>()

export class WebBluetoothCtGattChannel implements CtGattChannel {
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
    const dev = this.bleDevice
    const gatt = dev.gatt
    if (!gatt) throw new Error('No GATT server')
    activeWebDeviceOwner.set(dev, this)
    const assertOwner = () => {
      if (this.bleDevice !== dev || activeWebDeviceOwner.get(dev) !== this) {
        throw new Error('Disconnected while connecting')
      }
    }
    if (gatt.connected) {
      try {
        gatt.disconnect()
      } catch {
        /* ignore */
      }
      await new Promise((r) => setTimeout(r, 500))
      assertOwner()
    }
    if (onDisconnect) {
      const wrapped = () => {
        if (activeWebDeviceOwner.get(dev) === this) {
          onDisconnect()
        }
      }
      this.disconnectListener = wrapped
      dev.addEventListener('gattserverdisconnected', wrapped)
    }
    try {
      const server = await gatt.connect()
      assertOwner()
      let service: BluetoothRemoteGATTService | null = null
      let matchedSet: CtUuidSet | null = null
      let lastErr: unknown = null
      for (const set of CT_PROV_UUID_SETS) {
        try {
          service = await server.getPrimaryService(set.service)
          matchedSet = set
          break
        } catch (err) {
          lastErr = err
        }
      }
      assertOwner()
      if (!service || !matchedSet) {
        throw lastErr ?? new Error('CT-Prov service not found')
      }
      const c2d = await service.getCharacteristic(matchedSet.c2d)
      const d2c = await service.getCharacteristic(matchedSet.d2c)
      let meta: BluetoothRemoteGATTCharacteristic | null = null
      try {
        meta = await service.getCharacteristic(matchedSet.meta)
      } catch {
        meta = null
      }
      assertOwner()
      this.c2d = c2d
      this.d2c = d2c
      this.meta = meta
    } catch (err) {
      // Preserve stashed device on connect failure so reconnect retries can reuse it;
      // disconnect() also respects ownership so a superseded attempt never tears down a new session.
      this.disconnectInternal(false)
      throw err
    }
  }

  async writeC2d(frame: Uint8Array): Promise<void> {
    const c2d = this.c2d
    if (!c2d) throw new Error('Not connected')
    await writeWithSecurityRetry(
      () => {
        if (!this.c2d) throw new Error('Not connected')
        return this.c2d.writeValueWithResponse(frame)
      },
      () => !this.c2d || this.c2d !== c2d,
      (ms) => new Promise<void>((r) => setTimeout(r, ms)),
    )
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
    this.disconnectInternal(true)
  }

  private disconnectInternal(clearStash: boolean): void {
    const dev = this.bleDevice
    const isOwner = !dev || activeWebDeviceOwner.get(dev) === this
    if (dev && this.disconnectListener) {
      dev.removeEventListener('gattserverdisconnected', this.disconnectListener)
    }
    if (this.d2c && this.characteristicListener) {
      this.d2c.removeEventListener('characteristicvaluechanged', this.characteristicListener)
      if (isOwner) {
        try {
          void this.d2c.stopNotifications().catch(() => {
            /* ignore */
          })
        } catch {
          /* ignore */
        }
      }
    }
    if (dev && isOwner) {
      activeWebDeviceOwner.delete(dev)
      try {
        dev.gatt?.disconnect()
      } catch {
        /* ignore */
      }
      if (clearStash) {
        clearStashedWebDeviceIfMatches(dev.id)
      }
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
