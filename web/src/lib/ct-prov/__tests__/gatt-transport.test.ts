import { describe, expect, it } from 'vitest'

import { BleGattCtTransport } from '../gatt-transport'
import type { CtGattChannel } from '../ble-channel'
import { FragmentAssembler, slicePacket } from '../fragment'
import { encodeResponse } from '../envelope'
import { makeRequest } from '../transport'
import { ProvOp, resultOpName } from '../ops'
import { CtSessionClient } from '../session'

class FakeGattChannel implements CtGattChannel {
  mtu = 23
  private d2c: ((frame: Uint8Array) => void) | null = null
  private assembler = new FragmentAssembler(23)
  written: Uint8Array[] = []
  disconnected = false

  async writeC2d(frame: Uint8Array): Promise<void> {
    this.written.push(frame)
    const result = this.assembler.feed(frame)
    if (result.type !== 'assembled') return
    // Echo a device.info / capabilities / config.set / close response.
    const text = new TextDecoder().decode(result.packet.bytes)
    const req = JSON.parse(text) as { id: number; op: string; data: Record<string, unknown> }
    let data: Record<string, unknown> = {}
    if (req.op === ProvOp.deviceInfoGet) {
      data = {
        device_name: 'NE101-A1B2C3',
        serial_number: 'SN1',
        model: 'NE101',
        firmware: '1.8.0',
        power: ['battery'],
        protocol_version: 1,
      }
    } else if (req.op === ProvOp.communicationCapabilitiesGet) {
      data = {
        sections: [
          {
            name: 'wifi',
            kind: 'network',
            configurable: true,
            scannable: true,
            fields: ['ssid', 'password'],
          },
          {
            name: 'mqtt',
            kind: 'service',
            configurable: true,
            fields: ['enable', 'host', 'port'],
          },
        ],
        current: { network: null },
      }
    } else if (req.op === ProvOp.configSet) {
      data = { stored: Object.keys(req.data), apply: 'reconnect' }
    }
    const json = encodeResponse({
      id: req.id,
      op: resultOpName(req.op),
      ok: true,
      data,
    })
    const frames = slicePacket({
      mtu: this.mtu,
      kind: 'response',
      messageId: 1,
      jsonText: json,
    })
    // Deliver asynchronously like a real indicate stream.
    queueMicrotask(() => {
      for (const f of frames) this.d2c?.(f)
    })
  }

  async subscribeD2c(handler: (frame: Uint8Array) => void): Promise<void> {
    this.d2c = handler
  }

  async readMeta() {
    return null
  }

  disconnect(): void {
    this.disconnected = true
  }
}

describe('BleGattCtTransport + session over fake GATT', () => {
  it('runs info → capabilities → config.set → close over fragmented GATT', async () => {
    const channel = new FakeGattChannel()
    const transport = new BleGattCtTransport(channel)
    await transport.start()
    const client = new CtSessionClient(transport)
    const result = await client.runProvisioningPath({
      wifi: { ssid: 'Office', password: 'secret' },
      mqtt: { enable: true, host: 'mqtt.example.com', port: 1883 },
    })
    expect(result.deviceInfo.model).toBe('NE101')
    expect(result.capabilities.sections.map((s) => s.name)).toContain('wifi')
    expect(result.configSet.stored).toEqual(['wifi', 'mqtt'])
    expect(channel.written.length).toBeGreaterThan(1) // MTU 23 → multi-frame
    await client.dispose()
    expect(channel.disconnected).toBe(true)
  })

  it('rejects unmatched single-frame request timeout path is covered by FakeTransport elsewhere', async () => {
    const channel = new FakeGattChannel()
    const transport = new BleGattCtTransport(channel)
    await transport.start()
    const resp = await transport.sendRequest(makeRequest(42, ProvOp.sessionClose), {
      timeoutMs: 2000,
    })
    expect(resp.ok).toBe(true)
    expect(resp.id).toBe(42)
  })

  it('awaits async channel.disconnect() during transport.close()', async () => {
    let finishDisconnect!: () => void
    let resolved = false
    const channel: CtGattChannel = {
      mtu: 23,
      async writeC2d() {},
      async subscribeD2c() {},
      async readMeta() {
        return null
      },
      disconnect() {
        return new Promise<void>((resolve) => {
          finishDisconnect = () => {
            resolved = true
            resolve()
          }
        })
      },
    }
    const transport = new BleGattCtTransport(channel)
    let closeDone = false
    const closePromise = transport.close().then(() => {
      closeDone = true
    })
    await Promise.resolve()
    expect(closeDone).toBe(false)
    expect(resolved).toBe(false)
    finishDisconnect()
    await closePromise
    expect(resolved).toBe(true)
    expect(closeDone).toBe(true)
  })

  it('rejects in-flight and subsequent requests immediately on notifyDisconnected()', async () => {
    let disconnected = false
    const channel: CtGattChannel = {
      mtu: 23,
      async writeC2d() {
        // Simulate a dropped link where no D2C response ever arrives.
      },
      async subscribeD2c() {},
      async readMeta() {
        return null
      },
      disconnect() {
        disconnected = true
      },
    }
    const transport = new BleGattCtTransport(channel)
    await transport.start()

    const inFlight = transport.sendRequest(
      makeRequest(1, ProvOp.communicationScan, { section: 'wifi' }),
      { timeoutMs: 30_000 },
    )
    // Wait until writeC2d resolves and the request is awaiting a response.
    await Promise.resolve()
    transport.notifyDisconnected()

    await expect(inFlight).rejects.toThrow('Device disconnected')
    await expect(
      transport.sendRequest(makeRequest(2, ProvOp.communicationScan, { section: 'wifi' }), {
        timeoutMs: 30_000,
      }),
    ).rejects.toThrow('Device disconnected')

    await transport.close()
    expect(disconnected).toBe(true)
  })

  it('serializes concurrent sendRequest C2D multi-frame writes without interleaving', async () => {
    const writtenSeqs: Array<{ msgId: number; seq: number }> = []
    let d2cHandler: ((frame: Uint8Array) => void) | null = null
    const assembler = new FragmentAssembler(23)

    const channel: CtGattChannel = {
      mtu: 23,
      async writeC2d(frame: Uint8Array) {
        // Record fragment header (byte 2 = messageId, byte 3 = index) and yield asynchronously
        // so concurrent writers without serialization would interleave here.
        writtenSeqs.push({ msgId: frame[2]!, seq: frame[3]! })
        await new Promise((r) => setTimeout(r, 1))
        const result = assembler.feed(frame)
        if (result.type === 'assembled') {
          const req = JSON.parse(new TextDecoder().decode(result.packet.bytes)) as {
            id: number
            op: string
          }
          const json = encodeResponse({
            id: req.id,
            op: resultOpName(req.op),
            ok: true,
            data: { echoed: req.id },
          })
          const frames = slicePacket({
            mtu: 23,
            kind: 'response',
            messageId: req.id,
            jsonText: json,
          })
          queueMicrotask(() => {
            for (const f of frames) d2cHandler?.(f)
          })
        }
      },
      async subscribeD2c(handler) {
        d2cHandler = handler
      },
      async readMeta() {
        return null
      },
      disconnect() {},
    }

    const transport = new BleGattCtTransport(channel)
    await transport.start()

    const [r1, r2] = await Promise.all([
      transport.sendRequest(
        makeRequest(10, ProvOp.configSet, { wifi: { ssid: 'Office-Long-SSID-One', password: 'secret-password-1' } }),
        { timeoutMs: 5_000 },
      ),
      transport.sendRequest(
        makeRequest(11, ProvOp.configSet, { wifi: { ssid: 'Office-Long-SSID-Two', password: 'secret-password-2' } }),
        { timeoutMs: 5_000 },
      ),
    ])

    expect(r1.ok).toBe(true)
    expect(r2.ok).toBe(true)
    // Verify wire frames are strictly grouped by messageId (zero interleaving).
    const msgIds = writtenSeqs.map((f) => f.msgId)
    const firstMsgId = msgIds[0]!
    const lastIdxOfFirst = msgIds.lastIndexOf(firstMsgId)
    const firstIdxOfSecond = msgIds.findIndex((id) => id !== firstMsgId)
    expect(firstIdxOfSecond).toBeGreaterThan(1)
    expect(lastIdxOfFirst).toBe(firstIdxOfSecond - 1)
    await transport.close()
  })
})
