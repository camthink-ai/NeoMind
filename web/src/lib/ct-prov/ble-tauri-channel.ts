/**
 * Tauri BLE GATT channel implementation (`@mnlphlp/plugin-blec`) and shared
 * disconnect serialization guard so scans/connects always wait for teardown.
 */

import { CT_PROV_UUID_SETS, type CtUuidSet } from './constants'
import { parseMeta, type CtMetaInfo } from './discovery'
import type { CtGattChannel } from './ble-channel'
import { isCharUnavailableError, writeWithSecurityRetry } from './ble-web-channel'

let pendingTauriDisconnect: Promise<void> | null = null

export async function awaitPendingTauriDisconnect(): Promise<void> {
  const pending = pendingTauriDisconnect
  if (!pending) return
  try {
    await pending
  } catch {
    /* ignore */
  }
}

export class TauriCtGattChannel implements CtGattChannel {
  mtu = 23
  private d2cHandler: ((frame: Uint8Array) => void) | null = null
  private subscribed = false
  private disconnectPromise: Promise<void> | null = null
  private deviceId: string | null = null
  private wrappedOnDisconnect: (() => void) | null = null
  private reconnecting = false
  private closed = false
  private cancelReconnectWait: (() => void) | null = null
  private activeUuids: CtUuidSet = CT_PROV_UUID_SETS[0]!
  private readonly stopActiveScan: () => Promise<void>

  constructor(stopActiveScan: () => Promise<void>) {
    this.stopActiveScan = stopActiveScan
  }

  private orderedUuidSets(): CtUuidSet[] {
    return [
      this.activeUuids,
      ...CT_PROV_UUID_SETS.filter((s) => s.service !== this.activeUuids.service),
    ]
  }

  private waitMs(ms: number): Promise<void> {
    if (this.closed) return Promise.resolve()
    return new Promise<void>((resolve) => {
      let done = false
      const finish = () => {
        if (done) return
        done = true
        clearTimeout(timer)
        if (this.cancelReconnectWait === finish) {
          this.cancelReconnectWait = null
        }
        resolve()
      }
      const timer = setTimeout(finish, ms)
      this.cancelReconnectWait = finish
    })
  }

  private async rediscoverDevice(deviceId: string, timeoutMs = 5_000): Promise<boolean> {
    if (this.closed) return false
    const { startScan, stopScan } = await import('@mnlphlp/plugin-blec')
    if (this.closed) return false

    let foundTarget = false
    let resolveWait!: () => void
    let timer: ReturnType<typeof setTimeout> | null = null
    const wake = () => {
      if (timer != null) {
        clearTimeout(timer)
        timer = null
      }
      resolveWait?.()
    }
    const waitPromise = new Promise<void>((resolve) => {
      resolveWait = resolve
      timer = setTimeout(() => {
        timer = null
        resolve()
      }, timeoutMs)
    })
    this.cancelReconnectWait = wake

    try {
      await startScan((found) => {
        if (this.closed) {
          wake()
          return
        }
        if (found.some((d) => d.address === deviceId)) {
          foundTarget = true
          wake()
        }
      }, timeoutMs)
      if (!foundTarget && !this.closed) {
        await waitPromise
      }
    } catch {
      return false
    } finally {
      if (timer != null) {
        clearTimeout(timer)
        timer = null
      }
      if (this.cancelReconnectWait === wake) {
        this.cancelReconnectWait = null
      }
      await stopScan().catch(() => {})
    }
    return foundTarget && !this.closed
  }

  async connect(deviceId: string, onDisconnect?: () => void): Promise<void> {
    // Stop any in-flight scan and wait for prior disconnect teardown before connecting.
    await this.stopActiveScan()
    await awaitPendingTauriDisconnect()
    this.deviceId = deviceId
    this.closed = false
    this.activeUuids = CT_PROV_UUID_SETS[0]!
    this.wrappedOnDisconnect = onDisconnect
      ? () => {
          if (!this.reconnecting && !this.closed) onDisconnect()
        }
      : null
    const { connect } = await import('@mnlphlp/plugin-blec')
    await connect(deviceId, this.wrappedOnDisconnect)
    // blec does not expose negotiated MTU; 23 is always safe for slicing.
    this.mtu = 23
  }

  async writeC2d(frame: Uint8Array): Promise<void> {
    const { send } = await import('@mnlphlp/plugin-blec')
    await writeWithSecurityRetry(
      () => send(this.activeUuids.c2d, Array.from(frame), 'withResponse', this.activeUuids.service),
      () => this.closed,
      (ms) => this.waitMs(ms),
    )
  }

  async subscribeD2c(handler: (frame: Uint8Array) => void): Promise<void> {
    this.d2cHandler = handler
    const { subscribe, connect, disconnect } = await import('@mnlphlp/plugin-blec')
    const trySubscribeAnySpelling = async () => {
      let firstCharErr: unknown = null
      for (const set of this.orderedUuidSets()) {
        try {
          await subscribe(set.d2c, set.service, (data) => {
            this.d2cHandler?.(new Uint8Array(data))
          })
          this.activeUuids = set
          this.subscribed = true
          return
        } catch (err) {
          if (!isCharUnavailableError(err)) {
            throw err
          }
          firstCharErr ??= err
        }
      }
      throw firstCharErr ?? new Error(`Characteristic ${CT_PROV_UUID_SETS[0]!.d2c} not available`)
    }
    try {
      await trySubscribeAnySpelling()
    } catch (err) {
      if (!isCharUnavailableError(err) || !this.deviceId || this.closed) {
        throw err
      }
      // Work around tauri-plugin-blec 5s timeout-retry leaving characs empty on macOS.
      // Re-scan before reconnecting because btleplug removes disconnected peripherals
      // from its CoreBluetooth map; calling connect() on the stale entry deadlocks is_connected().
      console.warn(
        '[ct-prov] D2C characteristic unavailable after connect; attempting one clean reconnect',
        err,
      )
      this.reconnecting = true
      try {
        await disconnect(this.deviceId).catch(() => {})
        await this.waitMs(300)
        if (this.closed) {
          throw new Error('Disconnected while reconnecting')
        }
        const rediscovered = await this.rediscoverDevice(this.deviceId, 5_000)
        if (this.closed) {
          throw new Error('Disconnected while reconnecting')
        }
        if (!rediscovered) {
          throw err
        }
        await connect(this.deviceId, this.wrappedOnDisconnect)
        if (this.closed) {
          await disconnect(this.deviceId).catch(() => {})
          throw new Error('Disconnected while reconnecting')
        }
      } finally {
        this.reconnecting = false
      }
      await trySubscribeAnySpelling()
    }
  }

  async readMeta(): Promise<CtMetaInfo | null> {
    const { read } = await import('@mnlphlp/plugin-blec')
    for (const set of this.orderedUuidSets()) {
      try {
        const bytes = await read(set.meta, set.service)
        this.activeUuids = set
        return parseMeta(bytes)
      } catch (err) {
        if (isCharUnavailableError(err)) continue
        return null
      }
    }
    return null
  }

  disconnect(): Promise<void> {
    this.closed = true
    this.cancelReconnectWait?.()
    this.cancelReconnectWait = null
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
            await unsubscribe(this.activeUuids.d2c, this.activeUuids.service)
          } catch {
            /* ignore */
          }
        }
        try {
          await disconnect(this.deviceId ?? undefined)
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
