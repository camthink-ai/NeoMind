/**
 * Async BLE reconnect and config.set execution helpers extracted from `useCtProvision`
 * to keep the hook under the 500-line lint budget while preserving ref semantics.
 */

import type { MutableRefObject } from 'react'

import {
  BleGattCtTransport,
  CONFIG_SET_TIMEOUT_MS,
  CtSessionClient,
  formatProvUserMessage,
  getStashedWebDevice,
  rediscoverBleDevice,
  retainActiveBleSession,
  setStashedWebDevice,
  type CapabilitiesResult,
  type CtScanDevice,
  type ProvTransport,
  type SetConfigResult,
} from '@/lib/ct-prov'
import {
  buildCtConfigSections,
  connectBleGattWithGuard,
  isCtDisconnectError,
  withTimeout,
  type ApplyConfigOptions,
  type CtProvisionChannel,
} from './ctProvisionHelpers'

export interface BleReconnectOutcome {
  ok: boolean
  gen: number
  cancelled: boolean
  error?: string
}

export interface InFlightBleReconnect {
  targetId: string
  promoteError: () => void
  promise: Promise<BleReconnectOutcome>
}

export interface CtProvisionBleContext {
  channel: CtProvisionChannel
  clientRef: MutableRefObject<CtSessionClient | null>
  transportRef: MutableRefObject<ProvTransport | null>
  selectedScanRef: MutableRefObject<CtScanDevice | null>
  connectedRef: MutableRefObject<boolean>
  opGenRef: MutableRefObject<number>
  inFlightReconnectRef: MutableRefObject<InFlightBleReconnect | null>
  clearBleRetainRef: MutableRefObject<(() => void) | null>
  disconnectImplRef: MutableRefObject<() => void>
  disposeSession: () => Promise<void>
  clearBleRetain: () => void
  setConnectedState: (next: boolean) => void
  setConnecting: (next: boolean) => void
  setProvisioning: (next: boolean) => void
  setProvisioningStep: (next: string | null) => void
  setError: (next: string | null) => void
}

export async function runBleReconnectAttempt(
  ctx: CtProvisionBleContext,
  opts?: { silentError?: boolean },
): Promise<BleReconnectOutcome> {
  if (ctx.channel !== 'ble') {
    return { ok: false, gen: ctx.opGenRef.current, cancelled: false }
  }
  const target = ctx.selectedScanRef.current
  if (!target) {
    return { ok: false, gen: ctx.opGenRef.current, cancelled: false }
  }
  // Coalesce concurrent reconnect attempts for the SAME target so rapid clicks
  // or Apply-during-Reconnect do not mutually cancel each other; if any caller
  // wants visible error reporting, promote the in-flight attempt out of silent mode.
  const existing = ctx.inFlightReconnectRef.current
  if (existing && existing.targetId === target.id) {
    if (!opts?.silentError) existing.promoteError()
    return await existing.promise
  }
  const gen = ++ctx.opGenRef.current
  let silentError = Boolean(opts?.silentError)
  ctx.setConnecting(true)
  ctx.setError(null)
  const preservedWebDevice = getStashedWebDevice()
  const restoreStashedIfCurrent = () => {
    if (
      gen === ctx.opGenRef.current &&
      preservedWebDevice &&
      preservedWebDevice.id === target.id
    ) {
      setStashedWebDevice(preservedWebDevice)
    }
  }
  const run = (async (): Promise<BleReconnectOutcome> => {
    let localTransport: BleGattCtTransport | null = null
    let localClient: CtSessionClient | null = null
    const cleanupLocal = async () => {
      if (localClient) {
        if (ctx.clientRef.current === localClient) ctx.clientRef.current = null
        if (ctx.transportRef.current === localTransport) ctx.transportRef.current = null
        await localClient.dispose().catch(() => {})
      } else if (localTransport) {
        if (ctx.transportRef.current === localTransport) ctx.transportRef.current = null
        await localTransport.close().catch(() => {})
      }
    }
    try {
      await ctx.disposeSession()
      restoreStashedIfCurrent()
      if (gen !== ctx.opGenRef.current) return { ok: false, gen, cancelled: true }

      const found = await rediscoverBleDevice(target.id, 6_000)
      if (gen !== ctx.opGenRef.current) return { ok: false, gen, cancelled: true }
      if (!found) throw new Error('No device connected')

      const { channelGatt, attachTransport } = await connectBleGattWithGuard(
        target.id,
        20_000,
        () => gen !== ctx.opGenRef.current,
        () => ctx.setConnectedState(false),
      )
      if (gen !== ctx.opGenRef.current) {
        await channelGatt.disconnect()
        return { ok: false, gen, cancelled: true }
      }

      localTransport = new BleGattCtTransport(channelGatt)
      attachTransport(localTransport)
      ctx.transportRef.current = localTransport
      await withTimeout(localTransport.start(), 25_000, 'BLE subscribe')
      if (gen !== ctx.opGenRef.current) {
        await cleanupLocal()
        return { ok: false, gen, cancelled: true }
      }

      localClient = new CtSessionClient(localTransport)
      await localClient.open()
      if (gen !== ctx.opGenRef.current) {
        await cleanupLocal()
        return { ok: false, gen, cancelled: true }
      }

      ctx.clientRef.current = localClient
      ctx.setConnectedState(true)
      ctx.clearBleRetain()
      ctx.clearBleRetainRef.current = retainActiveBleSession(() => {
        ctx.disconnectImplRef.current()
      })
      return { ok: true, gen, cancelled: false }
    } catch (err: unknown) {
      const msg = err instanceof Error ? err.message : String(err)
      if (gen !== ctx.opGenRef.current) {
        await cleanupLocal()
        return { ok: false, gen, cancelled: true }
      }
      if (!silentError) ctx.setError(msg)
      ctx.setConnectedState(false)
      await ctx.disposeSession()
      restoreStashedIfCurrent()
      return { ok: false, gen, cancelled: false, error: msg }
    } finally {
      if (gen === ctx.opGenRef.current) ctx.setConnecting(false)
    }
  })()

  const entry: InFlightBleReconnect = {
    targetId: target.id,
    promoteError: () => {
      silentError = false
    },
    promise: run,
  }
  ctx.inFlightReconnectRef.current = entry
  void run.finally(() => {
    if (ctx.inFlightReconnectRef.current === entry) {
      ctx.inFlightReconnectRef.current = null
    }
  })
  return await run
}

export async function runApplyCtConfig(
  ctx: CtProvisionBleContext,
  opts: ApplyConfigOptions,
  capabilities: CapabilitiesResult | null,
  reconnectBleInternal: (o?: { silentError?: boolean }) => Promise<BleReconnectOutcome>,
): Promise<SetConfigResult> {
  let activeGen = ctx.opGenRef.current
  const targetDeviceId = ctx.selectedScanRef.current?.id ?? null
  const isCancelled = () =>
    activeGen !== ctx.opGenRef.current ||
    (ctx.channel === 'ble' &&
      targetDeviceId !== null &&
      ctx.selectedScanRef.current?.id !== targetDeviceId)

  if (!ctx.clientRef.current && ctx.channel !== 'ble') {
    const err = new Error('Not connected')
    ctx.setError(err.message)
    throw err
  }
  ctx.setProvisioning(true)
  ctx.setError(null)
  try {
    if (ctx.channel === 'ble' && (!ctx.connectedRef.current || !ctx.clientRef.current)) {
      const re = await reconnectBleInternal()
      if (re.cancelled) throw new Error('Provisioning cancelled')
      activeGen = re.gen
      if (isCancelled()) throw new Error('Provisioning cancelled')
      if (!re.ok || !ctx.clientRef.current) {
        throw new Error(re.error || 'No device connected')
      }
    }
    if (isCancelled()) throw new Error('Provisioning cancelled')
    const activeClient = ctx.clientRef.current
    if (!activeClient) throw new Error('Not connected')

    ctx.setProvisioningStep('writingConfig')
    const pruned = buildCtConfigSections(opts, capabilities)
    let result: SetConfigResult
    let clientForClose: CtSessionClient = activeClient
    try {
      result = await withTimeout(
        activeClient.setConfig(pruned, CONFIG_SET_TIMEOUT_MS),
        CONFIG_SET_TIMEOUT_MS + 5_000,
        'config.set',
      )
    } catch (err) {
      if (isCancelled()) throw new Error('Provisioning cancelled')
      if (ctx.channel !== 'ble' || !isCtDisconnectError(err, formatProvUserMessage)) throw err
      const re = await reconnectBleInternal()
      if (re.cancelled) throw new Error('Provisioning cancelled')
      activeGen = re.gen
      if (isCancelled()) throw new Error('Provisioning cancelled')
      if (!re.ok || !ctx.clientRef.current) throw err
      clientForClose = ctx.clientRef.current
      result = await withTimeout(
        ctx.clientRef.current.setConfig(pruned, CONFIG_SET_TIMEOUT_MS),
        CONFIG_SET_TIMEOUT_MS + 5_000,
        'config.set',
      )
    }
    if (isCancelled()) throw new Error('Provisioning cancelled')
    ctx.setProvisioningStep('closing')
    try {
      await clientForClose.closeSession()
    } catch {
      /* Device may drop link after close — acceptable */
    }
    if (isCancelled()) throw new Error('Provisioning cancelled')
    ctx.setProvisioningStep('done')
    ctx.setConnectedState(false)
    ctx.clearBleRetain()
    await ctx.disposeSession()
    return result
  } catch (err: unknown) {
    const msg = err instanceof Error ? err.message : String(err)
    if (!isCancelled()) ctx.setError(msg)
    throw err instanceof Error ? err : new Error(msg)
  } finally {
    if (!isCancelled()) {
      ctx.setProvisioning(false)
      ctx.setProvisioningStep(null)
    }
  }
}
