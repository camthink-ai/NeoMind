export interface SessionIdentity {
  sessionId: string
}

export interface MissingSessionRedirectInput {
  urlSessionId?: string
  sessionsLoaded: boolean
  sessions: readonly SessionIdentity[]
  sessionsHasMore: boolean
}

/**
 * Determine whether the current `/chat/:sessionId` URL should redirect back to
 * `/chat` because the session no longer exists.
 *
 * Initial page load only fetches the first page (`pageSize = 10`) of sessions;
 * when `sessionsHasMore` is true, an unloaded older session on page 2+ must NOT
 * be treated as deleted and kicked back to welcome mode.
 */
export function shouldRedirectMissingSession({
  urlSessionId,
  sessionsLoaded,
  sessions,
  sessionsHasMore,
}: MissingSessionRedirectInput): boolean {
  if (!sessionsLoaded || !urlSessionId) return false
  if (sessions.length === 0) return true
  if (sessions.some((s) => s.sessionId === urlSessionId)) return false
  return !sessionsHasMore
}

/**
 * Only prune `neomind:tokenUsage:<id>` localStorage entries once the full
 * session list has been loaded (`!sessionsHasMore`). Pruning while only page 1
 * is in memory would discard cached metrics for older sessions.
 */
export function shouldPruneTokenUsageCache(
  sessions: readonly SessionIdentity[],
  sessionsHasMore: boolean,
): boolean {
  return sessions.length > 0 && !sessionsHasMore
}
