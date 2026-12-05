import { describe, it, expect } from 'vitest'
import {
  shouldPruneTokenUsageCache,
  shouldRedirectMissingSession,
} from '../sessionRedirect'

describe('shouldRedirectMissingSession', () => {
  const page1Sessions = [
    { sessionId: 'sess-1' },
    { sessionId: 'sess-2' },
  ]

  it('does not redirect before sessions have loaded', () => {
    expect(
      shouldRedirectMissingSession({
        urlSessionId: 'sess-page-2',
        sessionsLoaded: false,
        sessions: [],
        sessionsHasMore: false,
      }),
    ).toBe(false)
  })

  it('does not redirect when there is no sessionId in the URL', () => {
    expect(
      shouldRedirectMissingSession({
        urlSessionId: undefined,
        sessionsLoaded: true,
        sessions: page1Sessions,
        sessionsHasMore: false,
      }),
    ).toBe(false)
  })

  it('does not redirect a deep-linked older session when more pages remain unloaded', () => {
    expect(
      shouldRedirectMissingSession({
        urlSessionId: 'sess-page-2',
        sessionsLoaded: true,
        sessions: page1Sessions,
        sessionsHasMore: true,
      }),
    ).toBe(false)
  })

  it('redirects when all sessions are loaded and urlSessionId is absent', () => {
    expect(
      shouldRedirectMissingSession({
        urlSessionId: 'deleted-session',
        sessionsLoaded: true,
        sessions: page1Sessions,
        sessionsHasMore: false,
      }),
    ).toBe(true)
  })

  it('does not redirect when urlSessionId is present on loaded page', () => {
    expect(
      shouldRedirectMissingSession({
        urlSessionId: 'sess-2',
        sessionsLoaded: true,
        sessions: page1Sessions,
        sessionsHasMore: true,
      }),
    ).toBe(false)
  })

  it('redirects to welcome mode when the user has zero sessions', () => {
    expect(
      shouldRedirectMissingSession({
        urlSessionId: 'deleted-session',
        sessionsLoaded: true,
        sessions: [],
        sessionsHasMore: false,
      }),
    ).toBe(true)
  })
})

describe('shouldPruneTokenUsageCache', () => {
  const sessions = [{ sessionId: 'sess-1' }]

  it('skips pruning while only a partial page of sessions is loaded', () => {
    expect(shouldPruneTokenUsageCache(sessions, true)).toBe(false)
  })

  it('skips pruning when sessions list is empty', () => {
    expect(shouldPruneTokenUsageCache([], false)).toBe(false)
  })

  it('prunes once all sessions are loaded', () => {
    expect(shouldPruneTokenUsageCache(sessions, false)).toBe(true)
  })
})
