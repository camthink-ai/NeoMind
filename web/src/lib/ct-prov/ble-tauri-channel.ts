/**
 * Tauri BLE GATT channel implementation (`@mnlphlp/plugin-blec`) and shared
 * disconnect serialization guard so scans/connects always wait for teardown.
 */

import type { BleConnection } from '@mnlphlp/plugin-blec'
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
  private conn: BleConnection | null = null
  private wrappedOnDisconnect: (() => void) | null = null
  private reconnecting = false
  private recoveryPromise: Promise<void> | null = null
  private closed = false
  private cancelReconnectWait: (() => void) | null = null
  private activeUuids: CtUuidSet = CT_PROV_UUID_SETS[0]!
  private readonly stopActiveScan: () => Promise<void>
  private readonly rediscoverTracked: (deviceId: string, timeoutMs?: number) => Promise<boolean>

  constructor(
    stopActiveScan: () => Promise<void>,
    rediscoverTracked: (deviceId: string, timeoutMs?: number) => Promise<boolean>,
  ) {
    this.stopActiveScan = stopActiveScan
    this.rediscoverTracked = rediscoverTracked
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

  private async ensureConn(): Promise<BleConnection> {
    if (this.closed) throw new Error('Not connected')
    if (this.conn) return this.conn
    if (!this.deviceId) throw new Error('No device connected')
    const { connection } = await import('@mnlphlp/plugin-blec')
    if (this.closed) throw new Error('Not connected')
    this.conn = connection(this.deviceId)
    return this.conn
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
    this.conn = await connect(deviceId, this.wrappedOnDisconnect)
    // blec does not expose negotiated MTU; 23 is always safe for slicing.
    this.mtu = 23
  }

  async writeC2d(frame: Uint8Array): Promise<void> {
    if (this.closed) throw new Error('Not connected')
    const conn = await this.ensureConn()
    await writeWithSecurityRetry(
      () => {
        if (this.closed) return Promise.reject(new Error('Not connected'))
        return conn.send(
          this.activeUuids.c2d,
          Array.from(frame),
          'withResponse',
          this.activeUuids.service,
        )
      },
      () => this.closed,
      (ms) => this.waitMs(ms),
    )
  }

  async subscribeD2c(handler: (frame: Uint8Array) => void): Promise<void> {
    if (this.closed) throw new Error('Not connected')
    this.d2cHandler = handler
    const { connect } = await import('@mnlphlp/plugin-blec')
    const trySubscribeAnySpelling = async () => {
      if (this.closed) throw new Error('Disconnected while reconnecting')
      const conn = await this.ensureConn()
      let firstCharErr: unknown = null
      for (const set of this.orderedUuidSets()) {
        if (this.closed) throw new Error('Disconnected while reconnecting')
        try {
          await conn.subscribe(set.d2c, set.service, (data) => {
            if (!this.closed) this.d2cHandler?.(new Uint8Array(data))
          })
          if (this.closed) {
            await conn.unsubscribe(set.d2c, set.service).catch(() => {})
            throw new Error('Disconnected while reconnecting')
          }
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
      // Re-scan via the shared tracked `rediscoverBleDevice` so cancel/rescan stops it cleanly.
      console.warn(
        '[ct-prov] D2C characteristic unavailable after connect; attempting one clean reconnect',
        err,
      )
      this.reconnecting = true
      const runRecovery = (async () => {
        try {
          const currentConn = this.conn
          // Clear `this.conn` before awaiting disconnect so a concurrent `disconnect()`
          // does not tear down the same connection a second time.
          this.conn = null
          if (currentConn) {
            await this.enqueueDisconnectTask(async () => {
              await currentConn.disconnect().catch(() => {})
            })
          }
          await this.waitMs(300)
          if (this.closed) {
            throw new Error('Disconnected while reconnecting')
          }
          const rediscovered = await this.rediscoverTracked(this.deviceId!, 5_000)
          if (this.closed) {
            throw new Error('Disconnected while reconnecting')
          }
          if (!rediscovered) {
            throw err
          }
          const nextConn = await connect(this.deviceId!, this.wrappedOnDisconnect)
          if (this.closed) {
            // Tear down the aborted connection before `disconnect()` finishes waiting
            // on `recoveryPromise` so a new session never races this disconnect.
            await nextConn.disconnect().catch(() => {})
            throw new Error('Disconnected while reconnecting')
          }
          this.conn = nextConn
        } finally {
          this.reconnecting = false
        }
      })()
      const settled = runRecovery.catch(() => {})
      this.recoveryPromise = settled
      try {
        await runRecovery
      } finally {
        if (this.recoveryPromise === settled) {
          this.recoveryPromise = null
        }
      }
      if (this.closed) {
        throw new Error('Disconnected while reconnecting')
      }
      await trySubscribeAnySpelling()
    }
  }

  async readMeta(): Promise<CtMetaInfo | null> {
    if (this.closed) throw new Error('Not connected')
    const conn = await this.ensureConn()
    for (const set of this.orderedUuidSets()) {
      if (this.closed) throw new Error('Not connected')
      try {
        const bytes = await conn.read(set.meta, set.service)
        this.activeUuids = set
        return parseMeta(bytes)
      } catch (err) {
        if (isCharUnavailableError(err)) continue
        return null
      }
    }
    return null
  }

  private enqueueDisconnectTask(run: () => Promise<void>): Promise<void> {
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
        await run()
      } catch {
        /* ignore */
      }
    })()
    const tracked = task.finally(() => {
      if (pendingTauriDisconnect === tracked) {
        pendingTauriDisconnect = null
      }
    })
    pendingTauriDisconnect = tracked
    return tracked
  }

  disconnect(): Promise<void> {
    this.closed = true
    this.cancelReconnectWait?.()
    this.cancelReconnectWait = null
    if (this.disconnectPromise) return this.disconnectPromise
    this.d2cHandler = null
    const wasSubscribed = this.subscribed
    this.subscribed = false
    const conn = this.conn
    this.conn = null
    const deviceId = this.deviceId
    const inFlightRecovery = this.recoveryPromise

    const tracked = this.enqueueDisconnectTask(async () => {
      // Stop and await any active rediscovery scan before waiting on recovery exit.
      await this.stopActiveScan().catch(() => {})
      if (inFlightRecovery) {
        await inFlightRecovery
      }
      const activeConn = conn ?? this.conn
      this.conn = null
      if (activeConn) {
        if (wasSubscribed) {
          try {
            await activeConn.unsubscribe(this.activeUuids.d2c, this.activeUuids.service)
          } catch {
            /* ignore */
          }
        }
        try {
          await activeConn.disconnect()
        } catch {
          /* ignore */
        }
      } else if (deviceId && !inFlightRecovery) {
        const { disconnect } = await import('@mnlphlp/plugin-blec')
        try {
          await disconnect(deviceId)
        } catch {
          /* ignore */
        }
      }
    })
    this.disconnectPromise = tracked
    return tracked
  }
}
