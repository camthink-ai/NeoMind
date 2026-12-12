/**
 * Event types and handler signatures for the NeoMind event bus.
 * Extracted from events.ts to keep files focused and concise.
 */

export type EventType =
  | 'DeviceOnline'
  | 'DeviceOffline'
  | 'DeviceTransportOnline'
  | 'DeviceTransportOffline'
  | 'DeviceMetric'
  | 'DeviceCommandResult'
  | 'RuleEvaluated'
  | 'RuleTriggered'
  | 'RuleExecuted'
  | 'AlertCreated'
  | 'AlertAcknowledged'
  | 'MessageCreated'
  | 'AgentExecutionStarted'
  | 'AgentThinking'
  | 'AgentDecision'
  | 'AgentProgress'
  | 'AgentExecutionCompleted'
  | 'AgentMemoryUpdated'
  | 'PeriodicReviewTriggered'
  | 'UserMessage'
  | 'LlmResponse'
  | 'ToolExecutionStart'
  | 'ToolExecutionSuccess'
  | 'ToolExecutionFailure'
  | 'ExtensionOutput'
  | 'ExtensionLifecycle'
  | 'FrontendComponentLifecycle'
  | 'DashboardUpdated'
  | 'DataChanged'
  | 'ModelDownloadProgress'
  | 'SystemUpgradeProgress'
  | 'RuntimeUpgradeProgress'
  | 'Custom'

export interface DataChangedEvent extends NeoMindEvent {
  type: 'DataChanged'
  /** Data domain, from the mutating path segment (e.g. "devices", "automations") */
  domain: string
  /** HTTP method of the mutating request */
  method: string
  /** Full request path */
  path: string
}

export interface CustomEvent extends NeoMindEvent {
  type: 'Custom'
  data: {
    event_type: string
    [key: string]: unknown
  }
}

export type EventCategory = 'device' | 'rule' | 'llm' | 'alert' | 'tool' | 'agent' | 'extension' | 'all'

export interface NeoMindEvent {
  id: string
  type: EventType
  timestamp: number
  source: string
  data: unknown
}

export interface DeviceMetricEvent extends NeoMindEvent {
  type: 'DeviceMetric'
  data: {
    device_id: string
    metric: string
    value: number | string | boolean
    quality?: number
  }
}

// Extension-related events
export interface ExtensionOutputEvent extends NeoMindEvent {
  type: 'ExtensionOutput'
  data: {
    extension_id: string
    output_name: string
    value: number | string | boolean
    quality?: number
    labels?: Record<string, string>
  }
}

export interface ExtensionLifecycleEvent extends NeoMindEvent {
  type: 'ExtensionLifecycle'
  data: {
    extension_id: string
    state: 'registered' | 'unregistered' | 'loaded' | 'started' | 'stopped' | 'error'
    message?: string
  }
}

// Frontend component lifecycle events
export interface FrontendComponentLifecycleEvent extends NeoMindEvent {
  type: 'FrontendComponentLifecycle'
  data: {
    component_id: string
    state: 'installed' | 'uninstalled'
  }
}

// Builtin LLM model download progress events (WS/SSE → progress bar).
// `total`/`error` are `Option` on the backend: `total` serializes as `null`
// when unknown, and `error` is `null`/absent when there is no failure — the
// handler must tolerate both null and missing fields.
export interface ModelDownloadProgressEvent extends NeoMindEvent {
  type: 'ModelDownloadProgress'
  data: {
    model_id: string
    downloaded: number
    total: number | null
    status: 'downloading' | 'complete' | 'error' | 'cancelled'
    error?: string | null
  }
}

// Web-triggered server self-upgrade progress (About page dialog). Like
// ModelDownloadProgress it belongs to no `is_*_event()` category on the
// backend — subscribe on the unfiltered 'all' stream. Optional fields
// (`skip_serializing_if` on the backend) may be absent or null.
export interface SystemUpgradeProgressEvent extends NeoMindEvent {
  type: 'SystemUpgradeProgress'
  data: {
    phase: 'checking' | 'downloading' | 'verifying' | 'staged' | 'applying' | 'restarting' | 'done' | 'error'
    current_version: string
    target_version?: string | null
    downloaded?: number | null
    total?: number | null
    message?: string | null
    error?: string | null
  }
}

// Standalone llama.cpp runtime upgrade progress (builtin-LLM settings card
// → runtime upgrade dialog). Same delivery model as SystemUpgradeProgress:
// unfiltered 'all' stream, optional fields may be absent or null.
export interface RuntimeUpgradeProgressEvent extends NeoMindEvent {
  type: 'RuntimeUpgradeProgress'
  data: {
    phase: 'checking' | 'downloading' | 'verifying' | 'restarting' | 'done' | 'error'
    variant?: string | null
    target_tag?: string | null
    current_tag?: string | null
    downloaded?: number | null
    total?: number | null
    message?: string | null
    error?: string | null
  }
}

export interface RuleTriggeredEvent extends NeoMindEvent {
  type: 'RuleTriggered'
  data: {
    rule_id: string
    rule_name: string
    trigger_value: number
    actions: string[]
  }
}

// Agent-related events
export interface AgentExecutionStartedEvent extends NeoMindEvent {
  type: 'AgentExecutionStarted'
  data: {
    agent_id: string
    agent_name: string
    execution_id: string
    trigger_type: string
  }
}

export interface AgentExecutionCompletedEvent extends NeoMindEvent {
  type: 'AgentExecutionCompleted'
  data: {
    agent_id: string
    execution_id: string
    duration_ms: number
    success: boolean
    error?: string | null
  }
}

export interface AgentThinkingEvent extends NeoMindEvent {
  type: 'AgentThinking'
  data: {
    agent_id: string
    execution_id: string
    step_number: number
    step_type: string
    description: string
    details?: unknown
  }
}

export interface AgentDecisionEvent extends NeoMindEvent {
  type: 'AgentDecision'
  data: {
    agent_id: string
    execution_id: string
    description: string
    rationale: string
    action: string
    confidence: number
  }
}

export interface AgentProgressEvent extends NeoMindEvent {
  type: 'AgentProgress'
  data: {
    agent_id: string
    execution_id: string
    stage: string // 'collecting', 'analyzing', 'executing', 'completed'
    stage_label: string // Human-readable stage name
    progress?: number // 0.0 to 1.0 if available
    details?: string // Additional details about current operation
  }
}

export interface AgentMemoryUpdatedEvent extends NeoMindEvent {
  type: 'AgentMemoryUpdated'
  data: {
    agent_id: string
    memory_type: string
  }
}

export type EventHandler = (event: NeoMindEvent) => void
export type ConnectionHandler = (connected: boolean) => void
export type ErrorHandler = (error: Error) => void

export interface EventsConfig {
  category?: EventCategory
  eventTypes?: EventType[]
  useSSE?: boolean // Use Server-Sent Events instead of WebSocket
  reconnectInterval?: number
  maxReconnectAttempts?: number
}
