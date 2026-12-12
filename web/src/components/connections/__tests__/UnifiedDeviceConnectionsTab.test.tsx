import { describe, it, expect, vi, beforeEach } from 'vitest'
import { render, screen, fireEvent, waitFor } from '@testing-library/react'
import { UnifiedDeviceConnectionsTab } from '../UnifiedDeviceConnectionsTab'

vi.mock('@/lib/server-url', () => ({
  useServerUrl: () => 'http://192.168.1.50:9375',
}))

vi.mock('@/hooks/use-toast', () => ({
  useToast: () => ({ toast: vi.fn() }),
}))

vi.mock('@/hooks/useErrorHandler', () => ({
  useErrorHandler: () => ({ handleError: vi.fn() }),
}))

vi.mock('@/components/plugins/UniversalPluginConfigDialog', () => ({
  UniversalPluginConfigDialog: () => null,
}))

vi.mock('../EmbeddedBrokerConfigDialog', () => ({
  EmbeddedBrokerConfigDialog: () => null,
}))

vi.mock('@/lib/api', () => ({
  api: {
    getMqttStatus: vi.fn(),
    getBrokers: vi.fn(),
    getDevices: vi.fn(),
    deleteBroker: vi.fn(),
    testBroker: vi.fn(),
    createBroker: vi.fn(),
    updateBroker: vi.fn(),
  },
}))

import { api } from '@/lib/api'

describe('UnifiedDeviceConnectionsTab', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    vi.mocked(api.getMqttStatus).mockResolvedValue({
      status: {
        connected: true,
        listen_address: '0.0.0.0',
        listen_port: 1883,
        server_ip: '192.168.1.50',
        subscriptions_count: 0,
        devices_count: 0,
        clients_count: 0,
        tls_enabled: false,
      },
    })
    vi.mocked(api.getBrokers).mockResolvedValue({
      brokers: [
        {
          id: 'broker-ext-1',
          name: 'Factory EMQX',
          broker: '10.0.0.12',
          port: 1883,
          tls: false,
          enabled: true,
          connected: true,
          updated_at: 0,
        },
      ],
      count: 1,
    })
    vi.mocked(api.getDevices).mockResolvedValue({
      devices: [
        {
          id: 'dev-1',
          device_id: 'dev-1',
          name: 'Meter 1',
          device_type: 'meter',
          status: 'online',
          last_seen: '',
          plugin_id: 'builtin',
          adapter_type: 'mqtt',
          online: true,
        },
        {
          id: 'dev-wh-1',
          device_id: 'dev-wh-1',
          name: 'Webhook Sensor',
          device_type: 'sensor',
          status: 'online',
          last_seen: '',
          adapter_type: 'webhook',
          online: true,
          config: { webhook_token: 'whsec_1234567890abcdef' },
        },
      ],
      count: 2,
    })
    vi.mocked(api.deleteBroker).mockResolvedValue({})
  })

  it('renders a 2-column monochrome list with matching h-11 footers and zero colored icon tiles', async () => {
    const { container } = render(<UnifiedDeviceConnectionsTab />)

    await waitFor(() => {
      expect(api.getMqttStatus).toHaveBeenCalledTimes(1)
    })

    expect(container.querySelector('.sm\\:grid-cols-2')).toBeTruthy()
    expect(container.querySelectorAll('.h-11').length).toBe(2)
    expect(container.querySelector('.border-success')).toBeNull()
    expect(container.querySelector('.bg-info-light')).toBeNull()
    expect(container.querySelector('.bg-success-light')).toBeNull()

    expect(await screen.findByText('MQTT')).toBeTruthy()
    expect(screen.getByText('Webhook')).toBeTruthy()
    expect(screen.getByText('settings:connections.manage')).toBeTruthy()
    expect(screen.getByText('settings:connections.viewGuide')).toBeTruthy()
  })

  it('shows built-in and external MQTT brokers and deletes external broker on first click', async () => {
    render(<UnifiedDeviceConnectionsTab />)

    const mqttCard = await screen.findByText('MQTT')
    fireEvent.click(mqttCard)

    expect(await screen.findByText('settings:connections.brokersTitle')).toBeTruthy()
    expect(screen.getByText('devices:mqtt.builtinMqtt.name')).toBeTruthy()
    expect(screen.getByText('Factory EMQX')).toBeTruthy()
    expect(screen.getByText('10.0.0.12:1883')).toBeTruthy()

    // First-click delete must open confirmation dialog immediately and delete the exact broker
    fireEvent.click(screen.getByRole('button', { name: 'plugins:delete' }))
    expect(await screen.findByText('Delete Broker?')).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: 'Delete' }))
    await waitFor(() => {
      expect(api.deleteBroker).toHaveBeenCalledWith('broker-ext-1')
    })
  })

  it('renders Webhook endpoint, request/response format blocks, and webhook devices', async () => {
    render(<UnifiedDeviceConnectionsTab />)

    const webhookCard = await screen.findByText('Webhook')
    fireEvent.click(webhookCard)

    expect(await screen.findByText('settings:connections.endpointTitle')).toBeTruthy()
    expect(screen.getByDisplayValue('http://192.168.1.50:9375/api/devices/{device_id}/webhook')).toBeTruthy()
    expect(screen.getByText('settings:connections.requestFormat')).toBeTruthy()
    expect(screen.getByText('settings:connections.responseFormat')).toBeTruthy()
    expect(screen.getByText('Webhook Sensor')).toBeTruthy()
  })
})
