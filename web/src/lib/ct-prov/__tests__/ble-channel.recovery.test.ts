import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const blecMock = vi.hoisted(() => {
  const mocks = {
    startScan: vi.fn(),
    stopScan: vi.fn(),
    connect: vi.fn(),
    connection: vi.fn(),
    disconnect: vi.fn(),
    subscribe: vi.fn(),
    unsubscribe: vi.fn(),
    send: vi.fn(),
    read: vi.fn(),
    makeConn(address: string) {
      return {
        address,
        send: (...args: unknown[]) => mocks.send(...args),
        read: (...args: unknown[]) => mocks.read(...args),
        subscribe: (...args: unknown[]) => mocks.subscribe(...args),
        unsubscribe: (...args: unknown[]) => mocks.unsubscribe(...args),
        disconnect: () => mocks.disconnect(address),
      }
    },
  }
  return mocks
})

vi.mock('@mnlphlp/plugin-blec', () => blecMock)

import {
  openCtGattChannel,
  rediscoverBleDevice,
  stopBleScan,
} from '../ble-channel'
import {
  WebBluetoothCtGattChannel,
  getStashedWebDevice,
  setStashedWebDevice,
} from '../ble-web-channel'

describe('BLE channel recovery teardown and ownership safety', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    ;(globalThis as unknown as { window: Record<string, unknown> }).window = {
      __TAURI_INTERNALS__: {},
    }
    blecMock.startScan.mockResolvedValue(undefined)
    blecMock.stopScan.mockResolvedValue(undefined)
    blecMock.connection.mockImplementation((addr: string) => blecMock.makeConn(addr))
    blecMock.connect.mockImplementation(async (addr: string) => blecMock.makeConn(addr))
    blecMock.disconnect.mockResolvedValue(undefined)
    blecMock.subscribe.mockResolvedValue(undefined)
    blecMock.unsubscribe.mockResolvedValue(undefined)
  })

  afterEach(async () => {
    await stopBleScan()
    vi.useRealTimers()
  })

  it('uses address-bound BleConnection returned by connect() rather than address-less module calls', async () => {
    const connSend = vi.fn().mockResolvedValue(undefined)
    const connSubscribe = vi.fn().mockResolvedValue(undefined)
    const connRead = vi.fn().mockResolvedValue([])
    const connUnsubscribe = vi.fn().mockResolvedValue(undefined)
    const connDisconnect = vi.fn().mockResolvedValue(undefined)
    blecMock.connect.mockResolvedValueOnce({
      address: 'DEV-BOUND',
      send: connSend,
      subscribe: connSubscribe,
      read: connRead,
      unsubscribe: connUnsubscribe,
      disconnect: connDisconnect,
    })

    const ch = await openCtGattChannel('DEV-BOUND')
    await ch.subscribeD2c(() => {})
    await ch.writeC2d(new Uint8Array([1, 2, 3]))
    await ch.readMeta()
    await ch.disconnect()

    expect(connSubscribe).toHaveBeenCalledTimes(1)
    expect(connSend).toHaveBeenCalledTimes(1)
    expect(connRead).toHaveBeenCalledTimes(1)
    expect(connUnsubscribe).toHaveBeenCalledTimes(1)
    expect(connDisconnect).toHaveBeenCalledTimes(1)
    // Module-level address-less helpers must NOT be called (prevents blec 0.20 MultipleDevicesConnected).
    expect(blecMock.send).not.toHaveBeenCalled()
    expect(blecMock.subscribe).not.toHaveBeenCalled()
    expect(blecMock.read).not.toHaveBeenCalled()
    expect(blecMock.unsubscribe).not.toHaveBeenCalled()
    expect(blecMock.disconnect).not.toHaveBeenCalled()
  })

  it('aborts active rediscovery scan on disconnect during subscribeD2c recovery', async () => {
    let markRediscoverStarted!: () => void
    const rediscoverStarted = new Promise<void>((r) => {
      markRediscoverStarted = r
    })
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})
    const conn1 = blecMock.makeConn('DEV-RECOV')
    const connDisconnect = vi.spyOn(conn1, 'disconnect').mockResolvedValue(undefined)
    blecMock.connect.mockResolvedValueOnce(conn1)
    blecMock.subscribe.mockRejectedValue(new Error('Characteristic not available'))
    blecMock.startScan.mockImplementationOnce(async () => {
      markRediscoverStarted()
    })

    const ch = await openCtGattChannel('DEV-RECOV')
    const subPromise = ch.subscribeD2c(() => {})
    await rediscoverStarted

    await ch.disconnect()
    await expect(subPromise).rejects.toThrow(/Disconnected while reconnecting/)

    // Original connection was disconnected once (cleared before awaiting), and stopScan stopped rediscovery.
    expect(connDisconnect).toHaveBeenCalledTimes(1)
    expect(blecMock.stopScan).toHaveBeenCalled()
    warnSpy.mockRestore()
  })

  it('waits for in-flight recovery connect teardown inside disconnect() before a new openCtGattChannel connects', async () => {
    vi.useFakeTimers()
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})
    const events: string[] = []

    const conn1 = blecMock.makeConn('DEV-RACE')
    const connRecovered = blecMock.makeConn('DEV-RACE')
    const connFresh = blecMock.makeConn('DEV-RACE')
    vi.spyOn(conn1, 'disconnect').mockImplementation(async () => {
      events.push('conn1.disconnect')
    })
    vi.spyOn(connRecovered, 'disconnect').mockImplementation(async () => {
      events.push('connRecovered.disconnect')
    })

    let resolveRecoveryConnect!: (conn: typeof connRecovered) => void
    const recoveryConnectPromise = new Promise<typeof connRecovered>((resolve) => {
      resolveRecoveryConnect = resolve
    })

    let connectCount = 0
    blecMock.connect.mockImplementation(async () => {
      connectCount += 1
      if (connectCount === 1) {
        events.push('connect#1')
        return conn1
      }
      if (connectCount === 2) {
        events.push('connect#2-start')
        return recoveryConnectPromise
      }
      events.push('connect#3-fresh')
      return connFresh
    })
    blecMock.subscribe.mockRejectedValue(new Error('Characteristic not available'))
    blecMock.startScan.mockImplementationOnce(async (cb: (found: unknown[]) => void) => {
      cb([{ address: 'DEV-RACE', name: 'NE301-RACE', rssi: -50, services: [] }])
    })

    const ch1 = await openCtGattChannel('DEV-RACE')
    const subPromise = ch1.subscribeD2c(() => {})
    await vi.advanceTimersByTimeAsync(300)
    // Recovery has now entered connect#2 and is awaiting OS BLE connect.
    expect(events).toContain('connect#2-start')

    let ch1Disconnected = false
    const disconnectPromise = Promise.resolve(ch1.disconnect()).then(() => {
      ch1Disconnected = true
      events.push('ch1.disconnect-done')
    })
    // Start a fresh connection attempt immediately — must wait for recovery teardown!
    const ch2Promise = openCtGattChannel('DEV-RACE')

    await Promise.resolve()
    await Promise.resolve()
    expect(ch1Disconnected).toBe(false)
    expect(events).not.toContain('connect#3-fresh')

    // Now the stale recovery connect resolves; recovery must tear it down BEFORE ch2 connects.
    resolveRecoveryConnect(connRecovered)
    await disconnectPromise
    await expect(subPromise).rejects.toThrow(/Disconnected while reconnecting/)
    const ch2 = await ch2Promise

    expect(events.indexOf('connRecovered.disconnect')).toBeGreaterThan(-1)
    expect(events.indexOf('connRecovered.disconnect')).toBeLessThan(events.indexOf('connect#3-fresh'))
    await ch2.disconnect()
    warnSpy.mockRestore()
  })

  it('aborts rediscoverBleDevice when stopBleScan is called before startScan resolves', async () => {
    let markEntered!: () => void
    const entered = new Promise<void>((resolve) => {
      markEntered = resolve
    })
    let resolveStartScan!: () => void
    blecMock.startScan.mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          resolveStartScan = resolve
          markEntered()
        }),
    )

    const rediscoverPromise = rediscoverBleDevice('DEV-EARLY-STOP', 5_000)
    await entered
    const stopPromise = stopBleScan()
    resolveStartScan()
    await stopPromise
    expect(await rediscoverPromise).toBe(false)
    expect(blecMock.stopScan).toHaveBeenCalled()
  })

  it('does not resurrect a closed Tauri channel on writeC2d, readMeta, or subscribeD2c after disconnect', async () => {
    const ch = await openCtGattChannel('DEV-CLOSED')
    await ch.disconnect()
    blecMock.connection.mockClear()

    await expect(ch.writeC2d(new Uint8Array([1, 2, 3]))).rejects.toThrow('Not connected')
    await expect(ch.readMeta()).rejects.toThrow('Not connected')
    await expect(ch.subscribeD2c(() => {})).rejects.toThrow('Not connected')
    expect(blecMock.connection).not.toHaveBeenCalled()
  })

  it('prevents a superseded WebBluetooth channel disconnect from tearing down a newer owner or clearing stashed device', async () => {
    const listeners = new Map<string, Set<EventListener>>()
    const gattDisconnect = vi.fn()
    const fakeChar = {
      writeValueWithResponse: vi.fn().mockResolvedValue(undefined),
      startNotifications: vi.fn().mockResolvedValue(undefined),
      stopNotifications: vi.fn().mockResolvedValue(undefined),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      readValue: vi.fn(),
    }
    const fakeService = {
      getCharacteristic: vi.fn().mockResolvedValue(fakeChar),
    }
    const fakeServer = {
      getPrimaryService: vi.fn().mockResolvedValue(fakeService),
    }
    const fakeDevice = {
      id: 'WEB-DEV-1',
      name: 'NE101-WEB',
      gatt: {
        connected: false,
        connect: vi.fn().mockResolvedValue(fakeServer),
        disconnect: gattDisconnect,
      },
      addEventListener: vi.fn((type: string, fn: EventListener) => {
        if (!listeners.has(type)) listeners.set(type, new Set())
        listeners.get(type)!.add(fn)
      }),
      removeEventListener: vi.fn((type: string, fn: EventListener) => {
        listeners.get(type)?.delete(fn)
      }),
    } as unknown as BluetoothDevice

    setStashedWebDevice(fakeDevice)

    const ch1 = new WebBluetoothCtGattChannel()
    ch1.attachSelectedDevice(fakeDevice)
    await ch1.connect('WEB-DEV-1', vi.fn())

    const ch2 = new WebBluetoothCtGattChannel()
    ch2.attachSelectedDevice(fakeDevice)
    await ch2.connect('WEB-DEV-1', vi.fn())

    // Stale ch1 disconnect must NOT tear down ch2's GATT link or wipe stashed device
    ch1.disconnect()
    expect(gattDisconnect).not.toHaveBeenCalled()
    expect(getStashedWebDevice()).toBe(fakeDevice)

    // Active owner ch2 disconnect tears down GATT and clears stashed device
    ch2.disconnect()
    expect(gattDisconnect).toHaveBeenCalledTimes(1)
    expect(getStashedWebDevice()).toBeNull()
  })
})
