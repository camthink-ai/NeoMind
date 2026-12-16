// ========== Chat Types ==========

/** Ordered content node for the v1 inline-@ protocol (plan 1.3 iter C). */
export type ChatContentNode =
  | { kind: 'text'; text: string }
  | {
      kind: 'reference'
      type: 'device' | 'rule' | 'transform' | 'agent' | 'dashboard'
      id: string
      labelSnapshot: string
    }

export const CHAT_CONTENT_VERSION_V1 = 1 as const

export type ChatAttachmentKind = 'image' | 'device' | 'rule' | 'transform' | 'agent' | 'dashboard' | 'skill' | 'file'
export type ChatAttachmentAction = 'queried' | 'created' | 'updated' | 'executed' | 'deleted'
export type ChatAttachmentDisplay = 'media' | 'card' | 'chip'

export interface ChatFileEditSnippet {
  oldString: string
  newString: string
}

export interface ChatFilePreview {
  path: string
  fileName: string
  extension?: string | null
  language?: string | null
  mimeType: string
  size: number
  mtimeMs: number
  lineCount?: number | null
  isBinary: boolean
  truncated: boolean
  maxPreviewBytes: number
  content?: string | null
}

export interface ChatAttachmentStatus {
  label: string
  tone: 'ok' | 'warn' | 'error' | 'muted' | 'running'
}

/** Server-extracted structured reply attachment (v1). Never parsed from LLM prose. */
export interface ChatAttachment {
  id: string
  version: number
  kind: ChatAttachmentKind
  action: ChatAttachmentAction
  display: ChatAttachmentDisplay
  entityId?: string
  title: string
  subtitle?: string
  status?: ChatAttachmentStatus
  imageUrl?: string
  deepLink?: string
  snapshot: Record<string, unknown>
}

export interface Message {
  id: string
  role: 'user' | 'assistant' | 'system' | 'tool'
  content: string
  timestamp: number
  /** Reply wall time (first streamed event → end), ms — assistant messages. */
  generationMs?: number
  thinking?: string // Legacy: combined thinking across all rounds
  tool_calls?: ToolCall[]
  images?: ChatImage[]  // Images sent with user messages (multimodal)
  // Indicates if this message is still being streamed (partial)
  isPartial?: boolean
  // Per-round intermediate text for multi-round tool calling
  round_contents?: Record<number, string>
  // Per-round thinking content for grouped rendering
  round_thinking?: Record<number, string>
  // Runtime guard notes for the user (incomplete action, guard budget
  // spent, …) — rendered as a system callout below the content, never
  // merged into it.
  systemNotes?: string[]
  /** System-judged goal status from End.goalStatus (not model NL). */
  goalStatus?: SystemGoalStatus
  /** Why the stream ended (normal / interrupted / …). */
  endReason?: StreamEndReason
  /** Inline-@ nodes for history display (client optimistic + future server). */
  contentNodes?: ChatContentNode[]
  /** Server-extracted structured reply attachments (media / cards / chips). */
  attachments?: ChatAttachment[]
}

/** Evidence ladder from the backend (snake_case wire tags). */
export type GoalEvidenceLevel =
  | 'none'
  | 'config_success'
  | 'command_dispatched'
  | 'device_acknowledged'
  | 'physical_effect_verified'

/**
 * System-judged goal status on End — never derived by scanning reply text.
 * `not_applicable` is NOT verified success.
 */
export type SystemGoalStatus =
  | { status: 'not_applicable' }
  | {
      status: 'incomplete'
      reason: string
      level: GoalEvidenceLevel
      operation_id?: string
      task_complete_ok: boolean
      physical_ok: boolean
    }
  | {
      status: 'complete_eligible'
      level: GoalEvidenceLevel
      operation_id?: string
      device_id?: string
      command?: string
      delivery?: string
      task_complete_ok: boolean
      physical_ok: boolean
    }
  | { status: 'completed'; evidence_id: string }
  | { status: 'halted'; reason: string }
  | { status: 'cancelled' }

export type StreamEndReason =
  | 'normal'
  | 'interrupted'
  | 'timeout'
  | 'error'
  | 'cancelled'
  | 'cannot_continue'

/**
 * All possible message roles including internal tool messages
 */
export type MessageRole = Message['role']

/**
 * Type guard to check if a message is a tool message (internal LLM context).
 * Tool messages should be filtered out from display.
 */
export function isToolMessage(msg: Message): msg is Message & { role: 'tool' } {
  return msg.role === 'tool'
}

export interface ToolCall {
  id: string
  name: string
  arguments: Record<string, unknown>
  result?: unknown
  round?: number // 1-based round number for multi-round tool calling
  /** Live WS ToolCallEnd carries success; persisted history does not. */
  success?: boolean
  /** Client-measured wall time for this turn only (absent after reload). */
  startedAt?: number
  durationMs?: number
  /** Ephemeral live output chunks while tool is running (stripped on completion). */
  liveOutput?: { stdout: string; stderr: string }
}

// Session Types
export interface ChatSession {
  sessionId: string
  id: string
  createdAt: number
  updatedAt?: number
  messageCount?: number
  // User-defined title for the session
  title?: string | null
  // Preview text from last message
  preview?: string
  // Whether memory injection is enabled
  memoryEnabled?: boolean
}

export interface SessionListResponse {
  sessions: ChatSession[]
  meta: {
    page: number
    pageSize: number
    totalCount: number
    totalPages: number
  }
}

export interface SessionHistoryResponse {
  messages: Message[]
  count: number
  /** Full-history length in raw records; equals count when unpaginated. */
  total?: number
  /** Older records exist beyond the loaded window (paginated request only). */
  has_more?: boolean
}

// Server WebSocket message types (matching backend)
//
// NOTE: These types must match the AgentEvent serialization in crates/agent/src/agent/types.rs
// and the WebSocket message format in crates/api/src/handlers/sessions.rs
export type ServerMessage =
  | { type: 'system'; content?: string; sessionId?: string }
  | { type: 'session_created'; sessionId: string }
  | { type: 'session_switched'; sessionId: string }
  // Thinking content - AI reasoning process
  | { type: 'Thinking'; content: string; sessionId: string }
  // Actual response content
  | { type: 'Content'; content: string; sessionId: string }
  // Tool call starting
  | { type: 'ToolCallStart'; tool: string; arguments: Record<string, unknown>; sessionId: string; round?: number; callId?: string; startedAtMs?: number }
  // Streaming incremental tool output while command runs
  | { type: 'ToolOutputDelta'; callId: string; tool: string; stream: 'stdout' | 'stderr'; chunk: string; round?: number; sessionId: string }
  // Tool call completed - result is a string (JSON or plain text)
  | { type: 'ToolCallEnd'; tool: string; result: string; sessionId: string; success?: boolean; round?: number; callId?: string; durationMs?: number }
  // Intermediate end for multi-round tool calling
  | { type: 'IntermediateEnd'; sessionId: string; transient?: boolean }
  // Progress event during long-running operations
  // Note: stage is optional and can be any string (collecting, analyzing, executing, etc.)
  | { type: 'Progress'; elapsed: number; stage?: string; message?: string; remainingTime?: number; sessionId: string }
  // Warning event when approaching timeout
  | { type: 'Warning'; message: string; elapsed?: number; remainingTime?: number; sessionId: string }
  // Runtime guard note for the user (incomplete action, guard budget
  // spent) — rendered as a callout, never part of the content stream.
  | { type: 'SystemNote'; note: string; sessionId: string }
  // Structured Unknown re-run confirm (JSON fields; fingerprints may contain spaces)
  | {
      type: 'AuthorizeConfirmRequest'
      requestId: string
      priorOperationId: string
      writeFingerprint: string
      toolName?: string
      /** Backend `Option<String>` — JSON null when absent. */
      target?: string | null
      validUntilMs: number
      sessionId: string
    }
  | { type: 'AuthorizeConfirmRemoved'; requestId: string; reason: string; sessionId: string }
  // Behavior-based bulk-delete confirmation card events
  | {
      type: 'BulkDeleteConfirmRequest'
      actionId: string
      domain: string
      targets: string[]
      message: string
      sessionId: string
    }
  | { type: 'BulkDeleteConfirmCleared'; actionId: string; reason: string; sessionId: string }
  /** Server receive-ack for a clientRequestId — NOT the same as local ws.send/queue. */
  | {
      type: 'MessageReceived'
      requestId: string
      status: 'accepted' | 'rejected'
      sessionId?: string
      reason?: string
      /** Server resolve status for @ references on this accepted turn. */
      refResolutions?: Array<{
        index: number
        type: string
        id: string
        ok: boolean
        detail: string
      }>
    }
  // Execution plan step (informational, not displayed in current UI)
  | { type: 'Plan'; step: string; stage: string; sessionId: string }
  // Heartbeat to keep connection alive (not displayed)
  | { type: 'Heartbeat'; timestamp: number; sessionId: string }
  // Ping from server - client auto-responds with pong
  | { type: 'ping'; timestamp: number }
  // Error occurred - sessionId is always included when sent from backend
  | { type: 'Error'; message: string; sessionId: string }
  // Stream ended
  | { type: 'ContextCompacting'; sessionId: string }
  | { type: 'ContextCompacted'; sessionId: string; summarizedMessages: number; fallbackUsed?: boolean; failed?: boolean; tokenUsage?: {
      promptTokens: number
      systemPromptTokens?: number
      toolTokens?: number
      maxContextTokens?: number
    } }
  | { type: 'ContextUsage'; sessionId: string; tokenUsage: { promptTokens: number; systemPromptTokens?: number; toolTokens?: number; maxContextTokens?: number } }
  | {
      type: 'end'
      sessionId: string
      historyTruncated?: boolean
      truncation?: {
        outerDropped: number
        innerDropped: number
        droppedMessages: number
        estimatedBefore: number
        measuredPromptTokens?: number | null
        /** Same-attempt omit usage ratio (0..1); absent → tip is count-only. */
        usageRatio?: number
      }
      tokenUsage?: {
        promptTokens: number
        systemPromptTokens?: number
        toolTokens?: number
        maxContextTokens?: number
        usageRatio?: number
      }
      /** System-judged goal status — `not_applicable` ≠ verified success. */
      goalStatus?: SystemGoalStatus
      endReason?: StreamEndReason
      /** Server-extracted structured reply attachments finalized on End. */
      attachments?: ChatAttachment[]
    }
  // Cancel acknowledged (server-side reply to __CANCEL__); no trailing
  // 'end' is guaranteed on this path, so stream state must reset HERE.
  | { type: 'cancelled'; message?: string; sessionId?: string; autoWakeSuppressed?: boolean }
  // Intermediate end for multi-round tool calling (indicates more content coming)
  | { type: 'intermediate_end'; sessionId: string; transient?: boolean }
  // Non-streaming response (fallback)
  | { type: 'response'; content: string; sessionId: string; toolsUsed?: string[]; processingTimeMs?: number }
  // Session-scoped background shell tasks & idle auto-continuation
  | { type: 'bg_tasks_snapshot'; sessionId: string; tasks: BackgroundTaskInfo[] }
  | { type: 'bg_task_update'; sessionId: string; task: BackgroundTaskInfo }
  | { type: 'auto_continue_start'; sessionId: string; taskIds: string[] }
  | { type: 'auto_continue_deferred'; sessionId: string; taskIds: string[] }
  | { type: 'stream_resync'; sessionId?: string; skipped?: number }

export interface BackgroundTaskInfo {
  id: string
  sessionId: string
  command: string
  status: 'running' | 'completed' | 'failed' | 'timed_out' | 'stopped'
  startedAtMs: number
  finishedAtMs?: number | null
  elapsedMs: number
  exitCode?: number | null
  outputTail?: string
  manuallyStopped?: boolean
  ttlRemainingSecs?: number | null
}

// Stream configuration types (matching backend StreamConfig)
export interface StreamConfig {
  maxThinkingChars: number
  maxThinkingTimeSecs: number
  maxStreamDurationSecs: number
  warningThresholds: number[]
  maxThinkingLoop: number
  progressEnabled: boolean
}

// Stream progress state for UI
export interface StreamProgress {
  elapsed: number
  stage?: string  // Optional stage from backend (collecting, analyzing, executing, etc.)
  warnings: string[]
  remainingTime: number
}

// Image data for multimodal messages
export interface ChatImage {
  data: string  // Base64 data URL (e.g., "data:image/png;base64,...")
  mimeType?: string  // e.g., "image/png", "image/jpeg"
}

/// A structured object reference attached by the composer (@-mention).
/// The id is authoritative; the label is display-only and may go stale.
export interface ChatReference {
  type: 'device' | 'rule' | 'transform' | 'agent' | 'dashboard'
  id: string
  label?: string
}

/** Explicit Unknown re-run authorization submit (request-id keyed). */
export interface AuthorizeNewOperationRequest {
  requestId: string
  priorOperationId: string
  writeFingerprint: string
}

// Client WebSocket message types
export interface ClientChatMessage {
  message: string
  images?: ChatImage[]  // Optional images for multimodal models
  sessionId?: string
  backendId?: string  // Optional LLM backend ID to use for this message
  selectedSkills?: string[]  // Skill IDs pinned by user for this session
  pageContext?: string  // Short neutral page context, sent only on first message
  references?: ChatReference[]  // Legacy chip path — preamble on the server
  /** Protocol version for contentNodes (currently 1). */
  contentVersion?: typeof CHAT_CONTENT_VERSION_V1
  /** Ordered text/reference nodes — preferred over references when present. */
  contentNodes?: ChatContentNode[]
  /** Host/UI confirm target for Unknown re-run (required when multiple Unknowns). */
  authorizeNewOperation?: AuthorizeNewOperationRequest
  /** Correlation id echoed by MessageReceived (draft clears only on accepted). */
  clientRequestId?: string
}

// ========== Chat Input Types ==========

export interface ChatMessage {
  id: string
  role: 'user' | 'assistant' | 'system'
  content: string
  timestamp: number
  thinking?: string
  isStreaming?: boolean
}

// ========== Voice Recognition Types ==========

export interface VoiceRecognitionState {
  isListening: boolean
  transcript: string
  isSupported: boolean
  error?: string
}
