/** sessions api — split from api.ts 2026-09. */
import type { ChatFilePreview, ChatSession, SessionHistoryResponse, ToolCall } from '@/types'
import { fetchAPI, getApiBase, getApiKey, tokenManager, triggerUnauthorizedCallbacks, type FetchOptions } from "./client"

export const sessionsApi = {
  /** Sessions with an in-flight generation (for the list's live spinner).
   *  Silent: this is a background indicator poll — an old backend without
   *  the endpoint must not surface error toasts (the legacy router even
   *  matches /sessions/:id with id="pending" → "Session not found"). */
  listPendingSessions: () =>
    fetchAPI<{ sessionIds: string[]; count: number }>(`/sessions/pending`, { skipErrorToast: true }),

  // Sessions
  // Note: Backend returns paginated response with data as array (auto-unwrapped by fetchAPI)
  listSessions: (page = 1, pageSize = 10) =>
    fetchAPI<ChatSession[]>(`/sessions?page=${page}&page_size=${pageSize}`),
  createSession: (sessionConfig?: { systemPromptSuffix?: string; allowedTools?: string[] }) =>
    fetchAPI<{ sessionId: string }>('/sessions', {
      method: 'POST',
      body: sessionConfig ? JSON.stringify({ sessionConfig }) : undefined,
    }),
  getSession: (id: string) => fetchAPI<{ sessionId: string; state: { id: string; created_at: number; last_activity: number; message_count: number }; isCompacting?: boolean }>(`/sessions/${id}`),
  updateSession: (id: string, title?: string) =>
    fetchAPI<{ sessionId: string; updated: boolean }>(`/sessions/${id}`, {
      method: 'PUT',
      body: JSON.stringify({ title }),
    }),
  getSessionHistory: (id: string, query?: { limit?: number; before?: number }, options?: FetchOptions) => {
    const qs = query
      ? new URLSearchParams(
          Object.entries(query)
            .filter(([, v]) => v != null)
            .map(([k, v]) => [k, String(v)])
        ).toString()
      : ''
    return fetchAPI<SessionHistoryResponse>(`/sessions/${id}/history${qs ? `?${qs}` : ''}`, options)
  },
  deleteSession: (id: string) =>
    fetchAPI<{ deleted: boolean; sessionId: string }>(`/sessions/${id}`, {
      method: 'DELETE',
    }),

  // Manual context compaction — force a conversation summary now, bypassing
  // the auto 60% threshold (the "/compact" analog for when the model starts
  // forgetting).
  compactSession: (id: string) =>
    fetchAPI<{
      sessionId: string
      summarizedMessages: number
      newUpToIndex: number
      fallbackUsed: boolean
      /** Post-compact next-turn estimate — apply to the usage ring immediately. */
      tokenUsage?: {
        promptTokens: number
        systemPromptTokens?: number
        toolTokens?: number
        maxContextTokens?: number
      }
    }>(`/sessions/${id}/compact`, {
      method: 'POST',
    }),

  // Clear conversation history but keep the session (the "/clear" analog).
  // Also resets any stored summary server-side.
  clearSessionHistory: (id: string) =>
    fetchAPI<{ sessionId: string; cleared: boolean }>(`/sessions/${id}/clear`, {
      method: 'POST',
    }),

  // Pending stream recovery (for WebSocket reconnection). Silent: the 3s
  // poll would fire an error toast per tick against a struggling backend.
  getPendingStream: (id: string) =>
    fetchAPI<{ hasPending: boolean; isActive?: boolean; sessionId: string; userMessage?: string; isAutoContinue?: boolean; autoWakeSuppressed?: boolean; content?: string; thinking?: string; toolCalls?: ToolCall[]; roundContents?: Record<number, string>; currentRound?: number; stage?: string; elapsed?: number; startedAt?: number; runningBackgroundTasks?: import('@/types').BackgroundTaskInfo[] }>(`/sessions/${id}/pending`, { skipErrorToast: true }),

  /** Read-only preview of a workspace file touched by file_write / file_edit. */
  previewChatFile: (path: string, options?: FetchOptions) =>
    fetchAPI<ChatFilePreview>(`/chat-files/preview?path=${encodeURIComponent(path)}`, options),

  /** Download a workspace file touched by file_write / file_edit via blob URL. */
  downloadChatFile: async (
    path: string,
    fallbackFileName?: string
  ): Promise<{ filename: string; bytes: number }> => {
    const headers: Record<string, string> = {}
    const token = tokenManager.getToken()
    if (token) headers['Authorization'] = `Bearer ${token}`
    const apiKey = getApiKey()
    if (apiKey) headers['X-API-Key'] = apiKey

    const response = await fetch(
      `${getApiBase()}/chat-files/download?path=${encodeURIComponent(path)}`,
      { headers }
    )
    if (!response.ok) {
      if (response.status === 401) {
        triggerUnauthorizedCallbacks()
      }
      const fallback = `Failed to download file (${response.status})`
      let message = fallback
      try {
        const text = await response.text()
        if (text) {
          try {
            const body = JSON.parse(text)
            message = body?.error?.message || body?.message || fallback
          } catch {
            // Non-JSON proxy/gateway response (e.g. nginx HTML error page).
          }
        }
      } catch {
        // Ignore body read error and fall back to status message.
      }
      throw new Error(message)
    }

    const cd = response.headers.get('content-disposition') || ''
    const rfc5987 = cd.match(/filename\*\s*=\s*UTF-8''([^;]+)/i)
    const quoted = cd.match(/filename\s*=\s*"([^"]+)"/i) || cd.match(/filename\s*=\s*([^;]+)/i)
    let filename = fallbackFileName || path.split('/').pop() || 'file'
    if (rfc5987?.[1]) {
      try {
        filename = decodeURIComponent(rfc5987[1].trim())
      } catch {
        filename = rfc5987[1].trim()
      }
    } else if (quoted?.[1]) {
      filename = quoted[1].trim()
    }

    const blob = await response.blob()
    const url = URL.createObjectURL(blob)
    const a = document.createElement('a')
    a.href = url
    a.download = filename
    document.body.appendChild(a)
    a.click()
    a.remove()
    setTimeout(() => URL.revokeObjectURL(url), 1000)

    return { filename, bytes: blob.size }
  },
}
