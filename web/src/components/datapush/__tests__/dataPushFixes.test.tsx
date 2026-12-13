import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { create } from 'zustand'
import { createDataPushSlice, type DataPushSlice } from '@/store/slices/dataPushSlice'
import { useStore } from '@/store'
import { api } from '@/lib/api'
import { notifyError, notifySuccess } from '@/lib/notify'
import { PushTargetsTab } from '../PushTargetsTab'
import { PushTargetDialog } from '../PushTargetDialog'
import { DeliveryHistoryPanel } from '../DeliveryHistoryPanel'
import type { DeliveryLog, PushTarget } from '@/types'

vi.mock('@/lib/notify', () => ({
  notifySuccess: vi.fn(),
  notifyError: vi.fn(),
}))

vi.mock('@/hooks/useMobile', () => ({
  useIsMobile: () => false,
  useSafeAreaInsets: () => ({ top: 0, bottom: 0, left: 0, right: 0 }),
}))

vi.mock('@/hooks/useDataVersion', () => ({
  useDataVersion: () => 0,
}))

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

function mockDialogLookups() {
  vi.spyOn(api, 'listUnifiedDataSources').mockResolvedValue({
    data: [],
    total: 0,
    source_options: [],
  })
  vi.spyOn(api, 'getBrokers').mockResolvedValue({ brokers: [], count: 0 })
}

function makeTarget(overrides: Partial<PushTarget> = {}): PushTarget {
  return {
    id: 'target-1',
    name: 'Test Target',
    enabled: false,
    target_type: 'webhook',
    config: {
      url: 'https://example.com/hook',
      method: 'PUT',
      timeout_secs: 45,
      headers: { 'X-Custom': 'secret-header' },
      auth_token: 'tok-123',
    },
    schedule: { type: 'event_driven', event_types: ['device_metric'] },
    data_filter: { source_patterns: [], only_changes: true },
    retry_config: { max_retries: 3, backoff_secs: 5, max_backoff_secs: 60 },
    batch_config: { batch_size: 20, batch_interval_ms: 1500, format: 'nested' },
    created_at: 1700000000,
    updated_at: 1700000100,
    ...overrides,
  }
}

function makeLog(overrides: Partial<DeliveryLog> = {}): DeliveryLog {
  return {
    id: 'log-1',
    target_id: 'target-1',
    status: 'success',
    data_source_id: 'device:dev1:temp',
    payload_sent: '{"temp":22}',
    attempts: 1,
    created_at: 1700000200,
    ...overrides,
  }
}

describe('Data Push P0 + P1 fixes', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    HTMLElement.prototype.scrollIntoView = vi.fn()
    HTMLElement.prototype.hasPointerCapture = vi.fn(() => false)
    HTMLElement.prototype.setPointerCapture = vi.fn()
    HTMLElement.prototype.releasePointerCapture = vi.fn()
    useStore.setState({
      user: { id: 'u1', username: 'admin', role: 'admin', created_at: 0 },
      pushTargets: [],
      pushTargetsLoading: false,
      pushTargetError: null,
      pushTargetDialogOpen: false,
      editingPushTarget: null,
      deliveryLogs: [],
      deliveryLogsTotal: 0,
      deliveryLogsLoading: false,
      deliveryLogsTargetId: null,
    })
  })

  afterEach(() => {
    vi.restoreAllMocks()
  })

  describe('dataPushSlice concurrency and error state', () => {
    it('does not drop concurrent fetchPushTargets and ignores stale responses', async () => {
      const slice = create<DataPushSlice>()(createDataPushSlice)
      const first = deferred<{ targets: PushTarget[]; total: number }>()
      const second = deferred<{ targets: PushTarget[]; total: number }>()

      const spy = vi
        .spyOn(api, 'listPushTargets')
        .mockReturnValueOnce(first.promise)
        .mockReturnValueOnce(second.promise)

      const p1 = slice.getState().fetchPushTargets()
      const p2 = slice.getState().fetchPushTargets()

      expect(spy).toHaveBeenCalledTimes(2)
      expect(slice.getState().pushTargetsLoading).toBe(true)

      const freshTarget = makeTarget({ id: 'fresh', name: 'Fresh Target' })
      second.resolve({ targets: [freshTarget], total: 1 })
      await p2

      expect(slice.getState().pushTargets).toEqual([freshTarget])
      expect(slice.getState().pushTargetsLoading).toBe(false)

      const staleTarget = makeTarget({ id: 'stale', name: 'Stale Target' })
      first.resolve({ targets: [staleTarget], total: 1 })
      await p1

      expect(slice.getState().pushTargets).toEqual([freshTarget])
      expect(slice.getState().pushTargetsLoading).toBe(false)
    })

    it('keeps latest fetchDeliveryLogs response when switching targets and clears on clearDeliveryLogs', async () => {
      const slice = create<DataPushSlice>()(createDataPushSlice)
      const first = deferred<{ logs: DeliveryLog[]; total: number }>()
      const second = deferred<{ logs: DeliveryLog[]; total: number }>()

      vi.spyOn(api, 'listPushDeliveryLogs')
        .mockReturnValueOnce(first.promise)
        .mockReturnValueOnce(second.promise)

      const p1 = slice.getState().fetchDeliveryLogs('target-a', 10, 0)
      const p2 = slice.getState().fetchDeliveryLogs('target-b', 10, 0)

      expect(slice.getState().deliveryLogsTargetId).toBe('target-b')

      const logB = makeLog({ id: 'log-b', target_id: 'target-b' })
      second.resolve({ logs: [logB], total: 1 })
      await p2

      expect(slice.getState().deliveryLogs).toEqual([logB])
      expect(slice.getState().deliveryLogsTotal).toBe(1)

      const logA = makeLog({ id: 'log-a', target_id: 'target-a' })
      first.resolve({ logs: [logA], total: 1 })
      await p1

      expect(slice.getState().deliveryLogs).toEqual([logB])

      slice.getState().clearDeliveryLogs()
      expect(slice.getState().deliveryLogs).toEqual([])
      expect(slice.getState().deliveryLogsTotal).toBe(0)
      expect(slice.getState().deliveryLogsTargetId).toBeNull()
    })

    it('captures formatted pushTargetError when createPushTarget fails', async () => {
      const slice = create<DataPushSlice>()(createDataPushSlice)
      vi.spyOn(api, 'createPushTarget').mockRejectedValueOnce(new Error('Blocked private SSRF address'))

      const ok = await slice.getState().createPushTarget({
        name: 'Bad',
        target_type: 'webhook',
        config: { url: 'http://127.0.0.1/hook' },
        schedule: { type: 'event_driven', event_types: ['device_metric'] },
        data_filter: { source_patterns: [], only_changes: false },
      })

      expect(ok).toBe(false)
      expect(slice.getState().pushTargetError).toContain('Blocked private SSRF address')
    })
  })

  describe('PushTargetsTab', () => {
    it('shows error toast with result.error when testPushTarget returns status failed', async () => {
      const target = makeTarget({ id: 't-fail', name: 'Broken Webhook', enabled: true })
      useStore.setState({
        pushTargets: [target],
        fetchPushTargets: vi.fn().mockResolvedValue(undefined),
        testPushTarget: vi.fn().mockResolvedValue(
          makeLog({ target_id: 't-fail', status: 'failed', error: 'Connection refused' })
        ),
      })
      mockDialogLookups()

      const user = userEvent.setup()
      const { container } = render(<PushTargetsTab />)

      // Open the desktop row dropdown menu and click Test
      const actionsTrigger = container.querySelector('tbody button[aria-label]') as HTMLButtonElement
      expect(actionsTrigger).toBeTruthy()
      await user.click(actionsTrigger)

      const testMenuItem = await screen.findByText('common:dataPush.test')
      await user.click(testMenuItem)

      await waitFor(() => {
        expect(notifyError).toHaveBeenCalledWith(
          'common:dataPush.testFailed',
          expect.stringContaining('Connection refused')
        )
      })
      expect(notifySuccess).not.toHaveBeenCalled()
    })

    it('filters targets by config.url, config.broker, and config.topic', () => {
      const webhook = makeTarget({
        id: 'w1',
        name: 'Alpha Hook',
        target_type: 'webhook',
        config: { url: 'https://hooks.acme.io/ingest' },
      })
      const mqtt = makeTarget({
        id: 'm1',
        name: 'Beta Telemetry',
        target_type: 'mqtt',
        config: { broker: 'mqtt.telemetry.local', topic: 'factory/floor1/temp', port: 1883 },
      })

      useStore.setState({
        pushTargets: [webhook, mqtt],
        fetchPushTargets: vi.fn().mockResolvedValue(undefined),
      })
      mockDialogLookups()

      const { rerender } = render(<PushTargetsTab searchQuery="hooks.acme.io" />)
      expect(screen.getAllByText('Alpha Hook').length).toBeGreaterThan(0)
      expect(screen.queryByText('Beta Telemetry')).toBeNull()

      rerender(<PushTargetsTab searchQuery="mqtt.telemetry.local" />)
      expect(screen.getAllByText('Beta Telemetry').length).toBeGreaterThan(0)
      expect(screen.queryByText('Alpha Hook')).toBeNull()

      rerender(<PushTargetsTab searchQuery="factory/floor1/temp" />)
      expect(screen.getAllByText('Beta Telemetry').length).toBeGreaterThan(0)
      expect(screen.queryByText('Alpha Hook')).toBeNull()
    })
  })

  describe('PushTargetDialog edit round-trip', () => {
    it('preserves hidden webhook config + only_changes, drops switched auth, and disables batching with batch_size: 1', async () => {
      const updatePushTarget = vi.fn().mockResolvedValue(true)
      const editing = makeTarget({
        id: 'wh-edit',
        name: 'Webhook Target',
        target_type: 'webhook',
        config: {
          url: 'https://example.com/hook',
          method: 'PUT',
          timeout_secs: 45,
          headers: { 'X-Custom': 'keep-me' },
          auth_token: 'old-token',
        },
        data_filter: { source_patterns: [], only_changes: true },
        batch_config: { batch_size: 25, batch_interval_ms: 3000, format: 'nested' },
      })

      useStore.setState({
        pushTargetDialogOpen: true,
        editingPushTarget: editing,
        updatePushTarget,
      })
      mockDialogLookups()

      const user = userEvent.setup()
      render(<PushTargetDialog />)

      // Switch webhook auth to None and batching to Immediate
      const comboboxes = screen.getAllByRole('combobox')
      // combobox[0] = webhookAuthType, combobox[1] = scheduleType, combobox[2] = batchEnabled, combobox[3] = batchFormat
      await user.click(comboboxes[0])
      await user.click(await screen.findByText('common:dataPush.webhookNoAuth'))

      await user.click(comboboxes[2])
      await user.click(await screen.findByText('common:dataPush.batchOff'))

      const saveBtn = screen.getByRole('button', { name: 'common:save' })
      await user.click(saveBtn)

      await waitFor(() => {
        expect(updatePushTarget).toHaveBeenCalledTimes(1)
      })

      const [id, payload] = updatePushTarget.mock.calls[0]
      expect(id).toBe('wh-edit')
      expect(payload.config).toEqual({
        url: 'https://example.com/hook',
        method: 'PUT',
        timeout_secs: 45,
        headers: { 'X-Custom': 'keep-me' },
      })
      expect(payload.config).not.toHaveProperty('auth_token')
      expect(payload.data_filter).toEqual({
        source_patterns: [],
        only_changes: true,
      })
      expect(payload.batch_config).toEqual({
        batch_size: 1,
        batch_interval_ms: 1000,
        format: 'flat',
      })
    })

    it('preserves masked MQTT password ***** when untouched and omits password when cleared', async () => {
      const updatePushTarget = vi.fn().mockResolvedValue(true)
      const editingMqtt = makeTarget({
        id: 'mqtt-edit',
        name: 'MQTT Target',
        target_type: 'mqtt',
        config: {
          broker: 'broker.example.com',
          port: 8883,
          topic: 'sensors/data',
          qos: 1,
          username: 'device-user',
          password: '*****',
          client_id: 'neomind-client-42',
        },
        data_filter: { source_patterns: [], only_changes: false },
        batch_config: { batch_size: 1, batch_interval_ms: 1000, format: 'flat' },
      })

      useStore.setState({
        pushTargetDialogOpen: true,
        editingPushTarget: editingMqtt,
        updatePushTarget,
      })
      mockDialogLookups()

      render(<PushTargetDialog />)

      // Save without touching password
      const saveBtn = screen.getByRole('button', { name: 'common:save' })
      expect(saveBtn).not.toBeDisabled()

      await act(async () => {
        fireEvent.click(saveBtn)
      })

      await waitFor(() => {
        expect(updatePushTarget).toHaveBeenCalledTimes(1)
      })

      expect(updatePushTarget.mock.calls[0][1].config).toEqual({
        broker: 'broker.example.com',
        port: 8883,
        topic: 'sensors/data',
        qos: 1,
        username: 'device-user',
        password: '*****',
        client_id: 'neomind-client-42',
      })

      // Re-open in edit mode, clear password explicitly, and save again
      act(() => {
        useStore.setState({
          pushTargetDialogOpen: true,
          editingPushTarget: editingMqtt,
        })
      })

      const passwordInput = await screen.findByPlaceholderText('common:dataPush.mqttPassword')
      fireEvent.change(passwordInput, { target: { value: '' } })

      await act(async () => {
        fireEvent.click(screen.getByRole('button', { name: 'common:save' }))
      })

      await waitFor(() => {
        expect(updatePushTarget).toHaveBeenCalledTimes(2)
      })
      expect(updatePushTarget.mock.calls[1][1].config).not.toHaveProperty('password')
      expect(updatePushTarget.mock.calls[1][1].config.client_id).toBe('neomind-client-42')
    })

    it('disables Save for MQTT when broker or topic is empty', async () => {
      const user = userEvent.setup()
      useStore.setState({
        pushTargetDialogOpen: true,
        editingPushTarget: null,
      })
      mockDialogLookups()

      render(<PushTargetDialog />)

      fireEvent.change(screen.getByPlaceholderText('common:dataPush.namePlaceholder'), {
        target: { value: 'New MQTT' },
      })
      fireEvent.click(screen.getByRole('button', { name: /MQTT/i }))

      const createBtn = screen.getByRole('button', { name: 'common:create' })
      expect(createBtn).toBeDisabled()

      // Switch to manual mode and fill broker without topic -> still disabled
      await user.click(screen.getAllByRole('combobox')[0])
      await user.click(await screen.findByText('common:dataPush.mqttManualInput'))
      fireEvent.change(screen.getByPlaceholderText('broker.example.com'), {
        target: { value: 'broker.hivemq.com' },
      })
      expect(createBtn).toBeDisabled()

      // Fill topic -> enabled
      fireEvent.change(screen.getByPlaceholderText('neomind/data'), {
        target: { value: 'neomind/test' },
      })
      expect(createBtn).not.toBeDisabled()
    })
  })

  describe('DeliveryHistoryPanel', () => {
    it('renders log.error, uses localized status/time/refresh keys, and clears logs on close', () => {
      const fetchDeliveryLogs = vi.fn().mockResolvedValue(undefined)
      const clearDeliveryLogs = vi.fn()

      useStore.setState({
        deliveryLogs: [
          makeLog({ id: 'l1', status: 'failed', payload_sent: '{"a":1}', error: 'HTTP 502 Bad Gateway' }),
        ],
        deliveryLogsTotal: 1,
        deliveryLogsLoading: false,
        fetchDeliveryLogs,
        clearDeliveryLogs,
      })

      const { rerender } = render(
        <DeliveryHistoryPanel targetId="t1" open onOpenChange={vi.fn()} />
      )

      expect(screen.getAllByText('common:dataPush.statusFailed').length).toBeGreaterThan(0)
      expect(screen.getAllByText('HTTP 502 Bad Gateway').length).toBeGreaterThan(0)
      expect(screen.getByText('common:dataPush.time')).toBeInTheDocument()
      expect(screen.getByRole('button', { name: 'common:dataPush.refreshLogs' })).toBeInTheDocument()

      rerender(<DeliveryHistoryPanel targetId="t1" open={false} onOpenChange={vi.fn()} />)
      expect(clearDeliveryLogs).toHaveBeenCalled()
    })
  })
})
