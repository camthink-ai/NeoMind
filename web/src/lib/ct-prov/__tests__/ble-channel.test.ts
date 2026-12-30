import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import {
  CT_PROV_D2C_UUID,
  CT_PROV_SERVICE_UUID,
  CT_PROV_UUID_SETS,
} from '../constants'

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
  scanCtDevices,
  stopBleScan,
} from '../ble-channel'
import {
  WebBluetoothCtGattChannel,
  getStashedWebDevice,
  setStashedWebDevice,
} from '../ble-web-channel'

describe('Tauri BLE channel lifecycle coordination', () => {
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

  it('stops an active Tauri scan before connecting and does not stopScan twice', async () => {
    vi.useFakeTimers()
    const events: string[] = []
    let markScanStarted!: () => void
    const scanStarted = new Promise<void>((r) => {
      markScanStarted = r
    })

    blecMock.startScan.mockImplementation(async (cb: (found: unknown[]) => void) => {
      events.push('startScan')
      cb([
        {
          address: 'AA:BB:CC:DD:EE:FF',
          name: 'NE101-A1B2C3',
          rssi: -52,
          services: [CT_PROV_SERVICE_UUID],
        },
      ])
      markScanStarted()
    })
    blecMock.stopScan.mockImplementation(async () => {
      events.push('stopScan')
    })
    blecMock.connect.mockImplementation(async (addr: string) => {
      events.push('connect')
      return blecMock.makeConn(addr)
    })

    const onDevices = vi.fn()
    const scanPromise = scanCtDevices({ durationMs: 30_000, onDevices })
    await scanStarted
    expect(onDevices).toHaveBeenCalledTimes(1)

    const ch = await openCtGattChannel('AA:BB:CC:DD:EE:FF')
    await scanPromise

    expect(events).toEqual(['startScan', 'stopScan', 'connect'])
    // Advancing past the original 30s scan window must not call stopScan again.
    await vi.advanceTimersByTimeAsync(35_000)
    expect(blecMock.stopScan).toHaveBeenCalledTimes(1)
    // Cancelled scan should not re-fire final onDevices after connect started.
    expect(onDevices).toHaveBeenCalledTimes(1)

    await ch.disconnect()
  })

  it('serializes pending Tauri disconnect before the next connect or scan', async () => {
    const events: string[] = []
    let releaseDisconnect!: () => void
    let markDisconnectStarted!: () => void
    const disconnectStarted = new Promise<void>((r) => {
      markDisconnectStarted = r
    })

    blecMock.connect.mockImplementation(async (addr: string) => {
      events.push('connect')
      return blecMock.makeConn(addr)
    })
    blecMock.subscribe.mockImplementation(async () => {
      events.push('subscribe')
    })
    blecMock.unsubscribe.mockImplementation(async (uuid: string) => {
      events.push(`unsubscribe:${uuid}`)
    })
    blecMock.disconnect.mockImplementation(
      () =>
        new Promise<void>((resolve) => {
          events.push('disconnect:start')
          markDisconnectStarted()
          releaseDisconnect = () => {
            events.push('disconnect:end')
            resolve()
          }
        }),
    )

    const ch1 = await openCtGattChannel('DEV-1')
    await ch1.subscribeD2c(() => {})

    // Trigger disconnect without awaiting (simulating sync UI retry button)
    const d1 = ch1.disconnect()
    // Calling disconnect twice on the same channel is idempotent
    const d2 = ch1.disconnect()
    expect(d2).toBe(d1)

    // Immediately start a new connect while disconnect is still in-flight
    let ch2Connected = false
    const ch2Promise = openCtGattChannel('DEV-1').then((c) => {
      ch2Connected = true
      return c
    })

    await disconnectStarted
    expect(ch2Connected).toBe(false)
    expect(events).toEqual([
      'connect',
      'subscribe',
      `unsubscribe:${CT_PROV_D2C_UUID}`,
      'disconnect:start',
    ])

    releaseDisconnect()
    const ch2 = await ch2Promise
    expect(ch2Connected).toBe(true)
    expect(events).toEqual([
      'connect',
      'subscribe',
      `unsubscribe:${CT_PROV_D2C_UUID}`,
      'disconnect:start',
      'disconnect:end',
      'connect',
    ])

    // ch2 was never subscribed — disconnect should skip unsubscribe
    blecMock.disconnect.mockResolvedValue(undefined)
    await ch2.disconnect()
    expect(blecMock.unsubscribe).toHaveBeenCalledTimes(1)
  })

  it('reconnects once and retries subscribe when D2C characteristic is unavailable', async () => {
    vi.useFakeTimers()
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})
    const events: string[] = []
    let capturedOnDisconnect: (() => void) | null = null
    const callerOnDisconnect = vi.fn()

    blecMock.connect.mockImplementation(async (id: string, onDisconnect: (() => void) | null) => {
      events.push('connect')
      capturedOnDisconnect = onDisconnect
      return blecMock.makeConn(id)
    })
    blecMock.disconnect.mockImplementation(async () => {
      events.push('disconnect')
      capturedOnDisconnect?.()
    })
    blecMock.startScan.mockImplementation(async (cb: (found: unknown[]) => void) => {
      events.push('startScan')
      cb([{ address: 'DEV-RETRY', name: 'NE301-A1B2C3', rssi: -55, services: [CT_PROV_SERVICE_UUID] }])
    })
    blecMock.stopScan.mockImplementation(async () => {
      events.push('stopScan')
    })
    let subCalls = 0
    blecMock.subscribe.mockImplementation(async (uuid: string) => {
      subCalls += 1
      events.push(`subscribe:${subCalls}`)
      if (subCalls <= CT_PROV_UUID_SETS.length) {
        throw new Error(`Characteristic ${uuid} not available`)
      }
    })

    const ch = await openCtGattChannel('DEV-RETRY', callerOnDisconnect)
    const subPromise = ch.subscribeD2c(() => {})
    await vi.advanceTimersByTimeAsync(300)
    await subPromise

    expect(events).toEqual([
      'connect',
      'subscribe:1',
      'subscribe:2',
      'subscribe:3',
      'disconnect',
      'startScan',
      'stopScan',
      'connect',
      'subscribe:4',
    ])
    expect(callerOnDisconnect).not.toHaveBeenCalled()
    warnSpy.mockRestore()
    await ch.disconnect()
  })

  it('retries subscribe only once and rejects when D2C characteristic remains unavailable', async () => {
    vi.useFakeTimers()
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})
    blecMock.subscribe.mockImplementation(async (uuid: string) => {
      throw new Error(`Characteristic ${uuid} not available`)
    })
    blecMock.startScan.mockImplementation(async (cb: (found: unknown[]) => void) => {
      cb([{ address: 'DEV-FAIL', name: 'NE301-A1B2C3', rssi: -55, services: [CT_PROV_SERVICE_UUID] }])
    })

    const ch = await openCtGattChannel('DEV-FAIL')
    const subPromise = ch.subscribeD2c(() => {})
    const expectation = expect(subPromise).rejects.toThrow(`Characteristic ${CT_PROV_D2C_UUID} not available`)
    await vi.advanceTimersByTimeAsync(300)
    await expectation

    expect(blecMock.connect).toHaveBeenCalledTimes(2)
    expect(blecMock.disconnect).toHaveBeenCalledTimes(1)
    expect(blecMock.startScan).toHaveBeenCalledTimes(1)
    expect(blecMock.stopScan).toHaveBeenCalledTimes(1)
    expect(blecMock.subscribe).toHaveBeenCalledTimes(CT_PROV_UUID_SETS.length * 2)
    warnSpy.mockRestore()
  })

  it('aborts reconnect recovery when disconnect is called during the delay', async () => {
    vi.useFakeTimers()
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})
    let markDisconnectCalled!: () => void
    const disconnectCalled = new Promise<void>((r) => {
      markDisconnectCalled = r
    })
    blecMock.subscribe.mockImplementation(async (uuid: string) => {
      throw new Error(`Characteristic ${uuid} not available`)
    })
    blecMock.disconnect.mockImplementationOnce(async () => {
      markDisconnectCalled()
    })

    const ch = await openCtGattChannel('DEV-ABORT')
    const subPromise = ch.subscribeD2c(() => {})
    const expectation = expect(subPromise).rejects.toThrow('Disconnected while reconnecting')
    await disconnectCalled
    void ch.disconnect()
    await vi.advanceTimersByTimeAsync(300)
    await expectation

    expect(blecMock.connect).toHaveBeenCalledTimes(1)
    expect(blecMock.startScan).not.toHaveBeenCalled()
    expect(blecMock.subscribe).toHaveBeenCalledTimes(CT_PROV_UUID_SETS.length)
    warnSpy.mockRestore()
  })

  it('rejects with the original error without reconnecting when rediscovery times out', async () => {
    vi.useFakeTimers()
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})
    blecMock.subscribe.mockImplementation(async (uuid: string) => {
      throw new Error(`Characteristic ${uuid} not available`)
    })
    blecMock.startScan.mockImplementation(async () => {
      // Simulate target device not re-advertising during the rediscovery window
    })

    const ch = await openCtGattChannel('DEV-MISSING')
    const subPromise = ch.subscribeD2c(() => {})
    const expectation = expect(subPromise).rejects.toThrow(`Characteristic ${CT_PROV_D2C_UUID} not available`)
    await vi.advanceTimersByTimeAsync(300)
    await vi.advanceTimersByTimeAsync(5_000)
    await expectation

    expect(blecMock.disconnect).toHaveBeenCalledTimes(1)
    expect(blecMock.startScan).toHaveBeenCalledTimes(1)
    expect(blecMock.stopScan).toHaveBeenCalledTimes(1)
    expect(blecMock.connect).toHaveBeenCalledTimes(1)
    expect(blecMock.subscribe).toHaveBeenCalledTimes(CT_PROV_UUID_SETS.length)
    warnSpy.mockRestore()
  })

  it('discovers and parses Service Data under GUID-swapped NE301/NE302 UUID', async () => {
    vi.useFakeTimers()
    const guidSet = CT_PROV_UUID_SETS[1]!
    blecMock.startScan.mockImplementation(async (cb: (found: unknown[]) => void) => {
      cb([
        {
          address: 'NE302-ADDR',
          name: 'NE302-2681D1',
          rssi: -48,
          services: [],
          serviceData: {
            [guidSet.service.toUpperCase()]: [0x01, 0x05, 0x26, 0x81, 0xd1, 0x02],
          },
        },
      ])
    })

    const scanPromise = scanCtDevices({ durationMs: 500 })
    await vi.advanceTimersByTimeAsync(500)
    const found = await scanPromise

    expect(found).toHaveLength(1)
    expect(found[0]).toMatchObject({
      id: 'NE302-ADDR',
      name: 'NE302-2681D1',
      hasCtService: true,
      discovered: {
        modelCode: 5,
        modelCodeName: 'NE302',
        macSuffix: '2681D1',
        provisionable: true,
      },
    })
  })

  it('falls back to GUID-swapped UUIDs without reconnecting and reuses them for write and unsubscribe', async () => {
    const guidSet = CT_PROV_UUID_SETS[1]!
    blecMock.subscribe.mockImplementation(async (uuid: string) => {
      if (uuid !== guidSet.d2c) {
        throw new Error(`Characteristic ${uuid} not available`)
      }
    })
    blecMock.send.mockResolvedValue(undefined)

    const ch = await openCtGattChannel('DEV-NE301')
    await ch.subscribeD2c(() => {})
    expect(blecMock.connect).toHaveBeenCalledTimes(1)
    expect(blecMock.disconnect).not.toHaveBeenCalled()
    expect(blecMock.subscribe).toHaveBeenCalledWith(
      guidSet.d2c,
      guidSet.service,
      expect.any(Function),
    )

    await ch.writeC2d(new Uint8Array([0xc1, 0x01, 0x00, 0x00, 0x01]))
    expect(blecMock.send).toHaveBeenCalledWith(
      guidSet.c2d,
      [0xc1, 0x01, 0x00, 0x00, 0x01],
      'withResponse',
      guidSet.service,
    )

    await ch.disconnect()
    expect(blecMock.unsubscribe).toHaveBeenCalledWith(guidSet.d2c, guidSet.service)
  })

  it('retries C2D write with backoff when link encryption is still pending', async () => {
    vi.useFakeTimers()
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})
    blecMock.send
      .mockRejectedValueOnce(new Error('Insufficient Authentication'))
      .mockRejectedValueOnce(new Error('Insufficient Encryption'))
      .mockResolvedValueOnce(undefined)

    const ch = await openCtGattChannel('DEV-ENC')
    const writePromise = ch.writeC2d(new Uint8Array([1, 2, 3]))
    await vi.advanceTimersByTimeAsync(250)
    await vi.advanceTimersByTimeAsync(500)
    await writePromise

    expect(blecMock.send).toHaveBeenCalledTimes(3)
    warnSpy.mockRestore()
    await ch.disconnect()
  })

  it('rediscoverBleDevice resolves true when device appears and false on timeout', async () => {
    vi.useFakeTimers()
    blecMock.startScan.mockImplementationOnce(async (cb: (found: unknown[]) => void) => {
      cb([{ address: 'DEV-REDISCOVER', name: 'NE301-2A1D59', rssi: -52, services: [] }])
    })
    const found = await rediscoverBleDevice('DEV-REDISCOVER', 3_000)
    expect(found).toBe(true)
    expect(blecMock.stopScan).toHaveBeenCalledTimes(1)

    blecMock.startScan.mockImplementationOnce(async () => {})
    const missingPromise = rediscoverBleDevice('DEV-GONE', 3_000)
    await vi.advanceTimersByTimeAsync(3_000)
    const missing = await missingPromise
    expect(missing).toBe(false)
    expect(blecMock.stopScan).toHaveBeenCalledTimes(2)
  })

  it('stopBleScan aborts an in-flight rediscoverBleDevice immediately', async () => {
    vi.useFakeTimers()
    let markStarted!: () => void
    const started = new Promise<void>((r) => {
      markStarted = r
    })
    blecMock.startScan.mockImplementationOnce(async () => {
      markStarted()
    })

    const rediscoverPromise = rediscoverBleDevice('DEV-CANCEL', 6_000)
    await started
    await stopBleScan()
    const found = await rediscoverPromise
    expect(found).toBe(false)
    expect(blecMock.stopScan).toHaveBeenCalledTimes(1)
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
