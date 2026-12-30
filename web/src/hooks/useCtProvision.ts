/**
 * CamThink CT-Prov provision hook — BLE GATT or SoftAP HTTP share the same session path.
 */

import { useCallback, useRef, useState } from 'react'

import {
  BleGattCtTransport,
  CtSessionClient,
  SoftapHttpCtTransport,
  SoftapTransportError,
  isTauriEnv,
  CONFIG_SET_TIMEOUT_MS,
  CT_PROV_BLE_SCAN_MS,
  SCAN_NETWORKS_TIMEOUT_MS,
  formatProvUserMessage,
  getStashedWebDevice,
  rediscoverBleDevice,
  retainActiveBleSession,
  scanCtDevicesWithWebStash,
  setStashedWebDevice,
  softapFailureKind,
  softapHostForModel,
  stopBleScan,
  type CapabilitiesResult,
  type CtScanDevice,
  type DeviceInfoResult,
  type NetworkScanItem,
  type ProvTransport,
  type SetConfigResult,
} from '@/lib/ct-prov'
import {
  buildCtConfigSections,
  connectBleGattWithGuard,
  isCtDisconnectError,
  resolveSoftapConnectTarget,
  withTimeout,
  type ApplyConfigOptions,
  type CtProvisionChannel,
  type UseCtProvisionReturn,
} from './ctProvisionHelpers'

export type { CtProvisionChannel, UseCtProvisionReturn }

export function useCtProvision(channel: CtProvisionChannel): UseCtProvisionReturn {
  const [scanning, setScanning] = useState(false)
  const [connecting, setConnecting] = useState(false)
  const [provisioning, setProvisioning] = useState(false)
  const [connected, setConnected] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [scannedDevices, setScannedDevices] = useState<CtScanDevice[]>([])
  const [deviceInfo, setDeviceInfo] = useState<DeviceInfoResult | null>(null)
  const [capabilities, setCapabilities] = useState<CapabilitiesResult | null>(null)
  const [selectedScan, setSelectedScan] = useState<CtScanDevice | null>(null)
  const [provisioningStep, setProvisioningStep] = useState<string | null>(null)
  const [apModelHint, setApModelHint] = useState<string | null>(null)
  const [apHost, setApHost] = useState(softapHostForModel('NE101'))
  const [apSsidInput, setApSsidInput] = useState('')

  const clientRef = useRef<CtSessionClient | null>(null)
  const transportRef = useRef<ProvTransport | null>(null)
  const selectedScanRef = useRef<CtScanDevice | null>(null)
  const connectedRef = useRef(false)
  /** Bumped on disconnect/cancel so in-flight scan/connect ignore late results. */
  const opGenRef = useRef(0)
  /** Active reconnect promise for coalescing concurrent reconnect requests for the same target. */
  const inFlightReconnectRef = useRef<{
    targetId: string
    promoteError: () => void
    promise: Promise<{ ok: boolean; gen: number; cancelled: boolean; error?: string }>
  } | null>(null)
  /** Unregister from the process-wide BLE session registry (does not release). */
  const clearBleRetainRef = useRef<(() => void) | null>(null)
  /** Stable disconnect entry for retainActiveBleSession (avoids stale closures). */
  const disconnectImplRef = useRef<() => void>(() => {})

  const setConnectedState = useCallback((next: boolean) => {
    connectedRef.current = next
    setConnected(next)
  }, [])

  const clearError = useCallback(() => setError(null), [])

  const clearBleRetain = useCallback(() => {
    clearBleRetainRef.current?.()
    clearBleRetainRef.current = null
  }, [])

  const disposeSession = useCallback(async () => {
    const client = clientRef.current
    const transport = transportRef.current
    clientRef.current = null
    transportRef.current = null
    try {
      if (client) {
        await client.dispose()
      } else if (transport) {
        // Close transport directly when openWithTransport failed before CtSessionClient was stored
        // (e.g. D2C subscribe failure such as "Peer removed pairing information").
        await transport.close()
      }
    } catch {
      /* ignore */
    }
  }, [])

  const checkAdapter = useCallback(async (): Promise<'ok' | 'off' | 'unavailable'> => {
    if (channel === 'ap') return 'ok'
    if (!isTauriEnv() && !navigator.bluetooth) return 'unavailable'
    if (isTauriEnv()) {
      try {
        const { getAdapterState } = await import('@mnlphlp/plugin-blec')
        const state = await getAdapterState()
        if (state === 'Off') return 'off'
      } catch {
        return 'unavailable'
      }
    }
    return 'ok'
  }, [channel])

  const scan = useCallback(async (): Promise<CtScanDevice[]> => {
    const gen = ++opGenRef.current
    inFlightReconnectRef.current = null
    setScanning(true)
    setError(null)
    setScannedDevices([])
    await new Promise((r) => setTimeout(r, 0))
    try {
      const devices = await scanCtDevicesWithWebStash({
        durationMs: CT_PROV_BLE_SCAN_MS,
        // Progressive list so a 30s window can show multiple devices as they appear.
        onDevices: (partial) => {
          if (gen !== opGenRef.current) return
          setScannedDevices(partial)
        },
      })
      if (gen !== opGenRef.current) return []
      setScannedDevices(devices)
      return devices
    } catch (err: unknown) {
      if (gen !== opGenRef.current) return []
      if (err instanceof DOMException && err.name === 'NotFoundError') {
        setScannedDevices([])
        return []
      }
      setError(err instanceof Error ? err.message : String(err))
      return []
    } finally {
      if (gen === opGenRef.current) setScanning(false)
    }
  }, [])

  const openWithTransport = useCallback(
    async (transport: ProvTransport, gen?: number): Promise<boolean> => {
      const stale = () => gen !== undefined && gen !== opGenRef.current
      let localClient: CtSessionClient | null = null
      const cleanupLocal = async (): Promise<void> => {
        if (localClient) {
          if (clientRef.current === localClient) clientRef.current = null
          if (transportRef.current === transport) transportRef.current = null
          await localClient.dispose().catch(() => {})
        } else {
          if (transportRef.current === transport) transportRef.current = null
          await transport.close().catch(() => {})
        }
      }
      const abortStale = async (): Promise<boolean> => {
        if (!stale()) return false
        await cleanupLocal()
        return true
      }
      await disposeSession()
      if (await abortStale()) return false
      transportRef.current = transport
      try {
        if (transport instanceof BleGattCtTransport) {
          await withTimeout(transport.start(), 25_000, 'BLE subscribe')
          if (await abortStale()) return false
        }
        localClient = new CtSessionClient(transport)
        await localClient.open()
        if (await abortStale()) return false
        clientRef.current = localClient

        const info = await withTimeout(localClient.fetchDeviceInfo(), 15_000, 'device.info.get')
        if (await abortStale()) return false
        setDeviceInfo(info)
        const caps = await withTimeout(localClient.fetchCapabilities(), 15_000, 'capabilities.get')
        if (await abortStale()) return false
        setCapabilities(caps)
        setConnectedState(true)
      } catch (err) {
        if (stale()) {
          await cleanupLocal()
          return false
        }
        throw err
      }

      // BLE only: advertise this GATT session so route / dialog guards can drop it.
      if (channel === 'ble' && transport instanceof BleGattCtTransport) {
        clearBleRetain()
        clearBleRetainRef.current = retainActiveBleSession(() => {
          disconnectImplRef.current()
        })
      }
      return true
    },
    [channel, clearBleRetain, disposeSession, setConnectedState],
  )

  const selectBleDevice = useCallback(
    async (device: CtScanDevice): Promise<boolean> => {
      const gen = ++opGenRef.current
      inFlightReconnectRef.current = null
      // Selecting mid-scan cancels progressive updates (gen bump) and clears spinner.
      setScanning(false)
      selectedScanRef.current = device
      setSelectedScan(device)
      setConnecting(true)
      setError(null)
      setDeviceInfo(null)
      setCapabilities(null)
      try {
        if (device.discovered?.busy) {
          throw new Error('Device is busy and not provisionable')
        }
        if (device.discovered && device.discovered.provisionable === false) {
          throw new Error('Device is not in provisionable mode')
        }
        // Stop any running BLE scan before attempting GATT connect.
        await stopBleScan()
        if (gen !== opGenRef.current) return false
        const { channelGatt, attachTransport } = await connectBleGattWithGuard(
          device.id,
          30_000,
          () => gen !== opGenRef.current,
          () => setConnectedState(false),
        )
        if (gen !== opGenRef.current) {
          await channelGatt.disconnect()
          return false
        }
        const meta = await channelGatt.readMeta()
        if (gen !== opGenRef.current) {
          await channelGatt.disconnect()
          return false
        }
        if (meta?.busy) {
          await channelGatt.disconnect()
          throw new Error('Device META reports BUSY')
        }
        const transport = new BleGattCtTransport(channelGatt)
        attachTransport(transport)
        return await openWithTransport(transport, gen)
      } catch (err: unknown) {
        if (gen !== opGenRef.current) return false
        setError(err instanceof Error ? err.message : String(err))
        setConnectedState(false)
        await disposeSession()
        return false
      } finally {
        if (gen === opGenRef.current) setConnecting(false)
      }
    },
    [disposeSession, openWithTransport, setConnectedState],
  )

  const reconnectBleInternal = useCallback(
    async (opts?: {
      silentError?: boolean
    }): Promise<{ ok: boolean; gen: number; cancelled: boolean; error?: string }> => {
      if (channel !== 'ble') {
        return { ok: false, gen: opGenRef.current, cancelled: false }
      }
      const target = selectedScanRef.current
      if (!target) {
        return { ok: false, gen: opGenRef.current, cancelled: false }
      }
      // Coalesce concurrent reconnect attempts for the SAME target so rapid clicks
      // or Apply-during-Reconnect do not mutually cancel each other; if any caller
      // wants visible error reporting, promote the in-flight attempt out of silent mode.
      const existing = inFlightReconnectRef.current
      if (existing && existing.targetId === target.id) {
        if (!opts?.silentError) existing.promoteError()
        return await existing.promise
      }
      const gen = ++opGenRef.current
      let silentError = Boolean(opts?.silentError)
      setConnecting(true)
      setError(null)
      const preservedWebDevice = getStashedWebDevice()
      const restoreStashedIfCurrent = () => {
        if (
          gen === opGenRef.current &&
          preservedWebDevice &&
          preservedWebDevice.id === target.id
        ) {
          setStashedWebDevice(preservedWebDevice)
        }
      }
      const run = (async (): Promise<{
        ok: boolean
        gen: number
        cancelled: boolean
        error?: string
      }> => {
        let localTransport: BleGattCtTransport | null = null
        let localClient: CtSessionClient | null = null
        const cleanupLocal = async () => {
          if (localClient) {
            if (clientRef.current === localClient) clientRef.current = null
            if (transportRef.current === localTransport) transportRef.current = null
            await localClient.dispose().catch(() => {})
          } else if (localTransport) {
            if (transportRef.current === localTransport) transportRef.current = null
            await localTransport.close().catch(() => {})
          }
        }
        try {
          await disposeSession()
          restoreStashedIfCurrent()
          if (gen !== opGenRef.current) {
            return { ok: false, gen, cancelled: true }
          }

          const found = await rediscoverBleDevice(target.id, 6_000)
          if (gen !== opGenRef.current) {
            return { ok: false, gen, cancelled: true }
          }
          if (!found) {
            throw new Error('No device connected')
          }

          const { channelGatt, attachTransport } = await connectBleGattWithGuard(
            target.id,
            20_000,
            () => gen !== opGenRef.current,
            () => setConnectedState(false),
          )
          if (gen !== opGenRef.current) {
            await channelGatt.disconnect()
            return { ok: false, gen, cancelled: true }
          }

          localTransport = new BleGattCtTransport(channelGatt)
          attachTransport(localTransport)
          transportRef.current = localTransport
          await withTimeout(localTransport.start(), 25_000, 'BLE subscribe')
          if (gen !== opGenRef.current) {
            await cleanupLocal()
            return { ok: false, gen, cancelled: true }
          }

          localClient = new CtSessionClient(localTransport)
          await localClient.open()
          if (gen !== opGenRef.current) {
            await cleanupLocal()
            return { ok: false, gen, cancelled: true }
          }

          clientRef.current = localClient
          setConnectedState(true)
          clearBleRetain()
          clearBleRetainRef.current = retainActiveBleSession(() => {
            disconnectImplRef.current()
          })
          return { ok: true, gen, cancelled: false }
        } catch (err: unknown) {
          const msg = err instanceof Error ? err.message : String(err)
          if (gen !== opGenRef.current) {
            await cleanupLocal()
            return { ok: false, gen, cancelled: true }
          }
          if (!silentError) {
            setError(msg)
          }
          setConnectedState(false)
          await disposeSession()
          restoreStashedIfCurrent()
          return { ok: false, gen, cancelled: false, error: msg }
        } finally {
          if (gen === opGenRef.current) setConnecting(false)
        }
      })()
      const entry = {
        targetId: target.id,
        promoteError: () => {
          silentError = false
        },
        promise: run,
      }
      inFlightReconnectRef.current = entry
      void run.finally(() => {
        if (inFlightReconnectRef.current === entry) {
          inFlightReconnectRef.current = null
        }
      })
      return await run
    },
    [channel, clearBleRetain, disposeSession, setConnectedState],
  )

  const reconnectBle = useCallback(
    async () => (await reconnectBleInternal()).ok,
    [reconnectBleInternal],
  )

  const connectAp = useCallback(
    async (opts: {
      ssid?: string
      model?: string
      host?: string
    }): Promise<
      { ok: true } | { ok: false; error: string; kind: ReturnType<typeof softapFailureKind> }
    > => {
      const gen = ++opGenRef.current
      inFlightReconnectRef.current = null
      setConnecting(true)
      setError(null)
      setDeviceInfo(null)
      setCapabilities(null)
      try {
        const target = resolveSoftapConnectTarget({
          ssid: opts.ssid,
          model: opts.model,
          host: opts.host,
          apModelHint,
          apHost,
          apSsidInput,
        })
        if (target.detectedModelHint) setApModelHint(target.detectedModelHint)
        if (target.updatedHost) setApHost(target.updatedHost)
        const transport = new SoftapHttpCtTransport({
          host: target.host || undefined,
          model: target.model ?? undefined,
        })
        const opened = await openWithTransport(transport, gen)
        if (gen !== opGenRef.current) {
          return { ok: false, error: 'Cancelled', kind: 'other' }
        }
        if (!opened) {
          const msg = 'Failed to open SoftAP session'
          setError(msg)
          return { ok: false, error: msg, kind: 'other' }
        }
        return { ok: true }
      } catch (err: unknown) {
        const msg =
          err instanceof SoftapTransportError || err instanceof Error
            ? err.message
            : String(err)
        if (gen !== opGenRef.current) {
          return { ok: false, error: msg, kind: softapFailureKind(err) }
        }
        setError(msg)
        setConnectedState(false)
        await disposeSession()
        return { ok: false, error: msg, kind: softapFailureKind(err) }
      } finally {
        if (gen === opGenRef.current) setConnecting(false)
      }
    },
    [apHost, apModelHint, apSsidInput, disposeSession, openWithTransport, setConnectedState],
  )

  const scanWifiNetworks = useCallback(
    async (section = 'wifi'): Promise<NetworkScanItem[]> => {
      const runScan = (c: CtSessionClient) =>
        withTimeout(
          c.scanNetworks(section, { timeoutMs: SCAN_NETWORKS_TIMEOUT_MS }),
          SCAN_NETWORKS_TIMEOUT_MS + 5_000,
          'communication.scan',
        )
      if (channel === 'ble' && (!connectedRef.current || !clientRef.current)) {
        const re = await reconnectBleInternal({ silentError: true })
        if (!re.ok || !clientRef.current) throw new Error('No device connected')
      }
      const client = clientRef.current
      if (!client) throw new Error('Not connected')
      // Do not auto-retry if BLE drops mid-scan: devices with 2.4G Wi-Fi/BLE
      // coexistence contention (e.g. NE301) can drop on every scan, so fall
      // through to manual SSID entry immediately. applyConfig still auto-reconnects.
      return await runScan(client)
    },
    [channel, reconnectBleInternal],
  )

  const applyConfig = useCallback(
    async (opts: ApplyConfigOptions): Promise<SetConfigResult> => {
      let activeGen = opGenRef.current
      const targetDeviceId = selectedScanRef.current?.id ?? null
      const isCancelled = () =>
        activeGen !== opGenRef.current ||
        (channel === 'ble' &&
          targetDeviceId !== null &&
          selectedScanRef.current?.id !== targetDeviceId)
      if (!clientRef.current && channel !== 'ble') {
        const err = new Error('Not connected')
        setError(err.message)
        throw err
      }
      setProvisioning(true)
      setError(null)
      try {
        if (channel === 'ble' && (!connectedRef.current || !clientRef.current)) {
          const re = await reconnectBleInternal()
          if (re.cancelled) throw new Error('Provisioning cancelled')
          activeGen = re.gen
          if (isCancelled()) throw new Error('Provisioning cancelled')
          if (!re.ok || !clientRef.current) {
            throw new Error(re.error || 'No device connected')
          }
        }
        if (isCancelled()) throw new Error('Provisioning cancelled')
        const activeClient = clientRef.current
        if (!activeClient) throw new Error('Not connected')
        setProvisioningStep('writingConfig')
        const pruned = buildCtConfigSections(opts, capabilities)
        let result: SetConfigResult
        let clientForClose: CtSessionClient = activeClient
        try {
          result = await withTimeout(activeClient.setConfig(pruned, CONFIG_SET_TIMEOUT_MS), CONFIG_SET_TIMEOUT_MS + 5_000, 'config.set')
        } catch (err) {
          if (isCancelled()) throw new Error('Provisioning cancelled')
          if (channel !== 'ble' || !isCtDisconnectError(err, formatProvUserMessage)) throw err
          const re = await reconnectBleInternal()
          if (re.cancelled) throw new Error('Provisioning cancelled')
          activeGen = re.gen
          if (isCancelled()) throw new Error('Provisioning cancelled')
          if (!re.ok || !clientRef.current) throw err
          clientForClose = clientRef.current
          result = await withTimeout(clientRef.current.setConfig(pruned, CONFIG_SET_TIMEOUT_MS), CONFIG_SET_TIMEOUT_MS + 5_000, 'config.set')
        }
        if (isCancelled()) throw new Error('Provisioning cancelled')
        setProvisioningStep('closing')
        try {
          await clientForClose.closeSession()
        } catch { /* Device may drop link after close — acceptable */ }
        if (isCancelled()) throw new Error('Provisioning cancelled')
        setProvisioningStep('done')
        setConnectedState(false)
        clearBleRetain()
        await disposeSession()
        return result
      } catch (err: unknown) {
        const msg = err instanceof Error ? err.message : String(err)
        if (!isCancelled()) setError(msg)
        throw err instanceof Error ? err : new Error(msg)
      } finally {
        if (!isCancelled()) {
          setProvisioning(false)
          setProvisioningStep(null)
        }
      }
    },
    [capabilities, channel, clearBleRetain, disposeSession, reconnectBleInternal, setConnectedState],
  )

  const disconnect = useCallback(() => {
    opGenRef.current += 1
    inFlightReconnectRef.current = null
    clearBleRetain()
    void stopBleScan()
    void disposeSession()
    selectedScanRef.current = null
    setScanning(false)
    setConnecting(false)
    setProvisioning(false)
    setConnectedState(false)
    setDeviceInfo(null)
    setCapabilities(null)
    setSelectedScan(null)
    setError(null)
    setProvisioningStep(null)
    setScannedDevices([])
  }, [clearBleRetain, disposeSession, setConnectedState])

  disconnectImplRef.current = disconnect

  return {
    channel,
    scanning,
    connecting,
    provisioning,
    connected,
    error,
    scannedDevices,
    deviceInfo,
    capabilities,
    selectedScan,
    provisioningStep,
    apModelHint,
    apHost,
    apSsidInput,
    checkAdapter,
    scan,
    selectBleDevice,
    reconnectBle,
    connectAp,
    scanWifiNetworks,
    setApSsidInput,
    setApHost,
    setApModelHint,
    applyConfig,
    disconnect,
    clearError,
  }
}
