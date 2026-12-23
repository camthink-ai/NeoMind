/**
 * Store state type definitions
 *
 * This file contains all the state interfaces for the Zustand store slices.
 */

import type {
  Device,
  DeviceType,
  Alert,
  Message,
  TelemetryDataResponse,
  TelemetrySummaryResponse,
  DeviceCurrentStateResponse,
  CommandHistoryResponse,
  ChatSession,
  ChatImage,
  ChatReference,
  UserInfo,
} from '@/types'

// ============================================================================
// Auth State
// ============================================================================

export interface AuthState {
  apiKey: string | null
  isAuthenticated: boolean
  // User authentication (JWT)
  user: UserInfo | null
  token: string | null
}

// ============================================================================
// Session State
// ============================================================================

export interface SessionState {
  sessionId: string | null
  messages: Message[]
  sessions: ChatSession[]
  // Pagination state for sessions
  sessionsPage: number
  sessionsHasMore: boolean
  sessionsLoading: boolean
  // Loading state for switching sessions
  isLoadingSession: boolean
  // History pagination — the loaded window is the newest `earlierCursor`-to-
  // end slice of the RAW server history. 0 = everything loaded.
  hasEarlierHistory: boolean
  earlierCursor: number
  // An older page is being fetched (store-level in-flight guard + spinner)
  isLoadingEarlier: boolean
  // Session id of a turn JUST sent from the welcome page. The send
  // navigates to /chat/:id which REMOUNTS the page (separate route) — this
  // hint tells the fresh mount that a turn is already in flight so it can
  // show the streaming spinner immediately (the pending fetch or the first
  // live event arrives a beat later). Consumed on first read.
  pendingTurnHint: string | null
}

// ============================================================================
// Device State
// ============================================================================

export interface DeviceState {
  devices: Device[]
  /** Real-time telemetry split from devices array to avoid cascading re-renders.
   *  Keyed by device ID, value is a flat map of metric→value. */
  deviceTelemetry: Record<string, Record<string, unknown>>
  deviceTypes: DeviceType[]
  selectedDevice: Device | null
  selectedDeviceId: string | null
  deviceDetails: Device | null
  deviceTypeDetails: DeviceType | null
  devicesLoading: boolean
  deviceTypesLoading: boolean

  // Dialog states
  addDeviceDialogOpen: boolean
  addDeviceTypeDialogOpen: boolean
  deviceDetailsDialogOpen: boolean
}

// ============================================================================
// Telemetry State
// ============================================================================

export interface TelemetryState {
  telemetryData: TelemetryDataResponse | null
  telemetrySummary: TelemetrySummaryResponse | null
  deviceCurrentState: DeviceCurrentStateResponse | null  // Unified device + metrics data
  commandHistory: CommandHistoryResponse | null
  telemetryLoading: boolean
}

// ============================================================================
// Alert State
// ============================================================================

export interface AlertState {
  alerts: Alert[]
  alertsLoading: boolean
}

// ============================================================================
// Settings State
// ============================================================================
// LLM/MQTT/Device settings are now managed via the Plugin system.
// Only general system settings remain here.

export type BuiltinSettingsSection =
  | "general"
  | "instances"
  | "llm"
  | "ai-memory"
  | "web-search"
  | "extensions"
  | "connections"
  | "device-policy"
  | "im"
  | "data-ops"
  | "about"
  // Legacy alias kept for external callers; normalized to "general".
  | "preferences"

export type ExtensionSettingsSection = `ext:${string}`

export type SettingsSection = BuiltinSettingsSection | ExtensionSettingsSection

export interface SettingsState {
  settingsDialogOpen: boolean
  settingsSection: SettingsSection
  onboardingDialogOpen: boolean
}

// ============================================================================
// UI State
// ============================================================================

export type PageName =
  | 'dashboard'
  | 'visual-dashboard'
  | 'devices'
  | 'alerts'
  | 'automation'
  | 'commands'
  | 'decisions'
  | 'plugins'
  | 'settings'
  | 'events'
  | 'agents'

export interface PendingChatAttachment {
  images?: ChatImage[]
  prompt?: string
  references?: ChatReference[]
}

export interface UIState {
  wsConnected: boolean
  /**
   * Per-domain data version counters. Bumped whenever a DataChanged event
   * arrives for that domain (any actor: AI agent, another client, background
   * job). Pages loading data locally add the counter to their fetch-effect
   * deps to refetch without a manual reload.
   */
  dataVersions: Record<string, number>
  /**
   * Request counter for opening the global chat side panel (GlobalChatFab).
   * Any page can call openChatPanel() — e.g. the dashboard empty state's
   * "Ask AI" CTA — without navigating to /chat. The FAB owns the actual
   * open/close state; it subscribes to this counter and opens on change.
   */
  chatPanelRequest: number
  /** Pending attachment queued when opening the chat panel from another view. */
  pendingChatAttachment: PendingChatAttachment | null
}

// ============================================================================
// WebSocket State
// ============================================================================

export interface WebSocketState {
  wsConnected: boolean
}

// ============================================================================
// Combined Root State
// ============================================================================

export interface RootState
  extends AuthState,
    SessionState,
    DeviceState,
    TelemetryState,
    AlertState,
    SettingsState,
    UIState {}

// ============================================================================
// Page Titles Mapping
// ============================================================================

