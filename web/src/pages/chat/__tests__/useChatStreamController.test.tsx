import { describe, it, expect, vi, beforeEach } from "vitest"
import { render, act } from "@testing-library/react"
import { useChatStreamController } from "../useChatStreamController"
import type { ServerMessage } from "@/types"

type Listener = (data: ServerMessage) => void
const listeners = new Set<Listener>()
const mockGetPendingStream = vi.fn()
const mockGetSession = vi.fn().mockResolvedValue({ isCompacting: false })

vi.mock("@/lib/websocket", () => ({
  ws: {
    onMessage: (fn: Listener) => {
      listeners.add(fn)
      return () => listeners.delete(fn)
    },
    onConnectionChange: (fn: (s: { status: string }) => void) => {
      fn({ status: "connected" })
      return () => {}
    },
    onConnection: () => () => {},
    onStateChange: () => () => {},
    getConnectionState: () => ({ status: "connected" }),
    stopTask: vi.fn(),
  },
}))

vi.mock("@/lib/api", () => ({
  api: {
    getPendingStream: (...args: unknown[]) => mockGetPendingStream(...args),
    getSession: (...args: unknown[]) => mockGetSession(...args),
  },
}))

vi.mock("@/hooks/use-toast", () => ({
  useToast: () => ({ toast: vi.fn() }),
}))

vi.mock("@/store", () => ({
  useStore: {
    getState: () => ({}),
  },
}))

// eslint-disable-next-line @typescript-eslint/no-explicit-any
let latest: any = null
const mockAddMessage = vi.fn()
const mockSwitchSession = vi.fn().mockResolvedValue(undefined)
const mockRefreshCurrentSession = vi.fn().mockResolvedValue(undefined)
const mockSetLastTokenUsage = vi.fn()
const mockSetIsCompacting = vi.fn()
const mockSetContextAction = vi.fn()

function ControllerHarness({ sessionId }: { sessionId: string }) {
  latest = useChatStreamController({
    sessionId,
    urlSessionId: sessionId,
    addMessage: mockAddMessage,
    switchSession: mockSwitchSession,
    refreshCurrentSession: mockRefreshCurrentSession,
    setLastTokenUsage: mockSetLastTokenUsage,
    isCompacting: false,
    setIsCompacting: mockSetIsCompacting,
    contextAction: null,
    setContextAction: mockSetContextAction,
  })
  return null
}

describe("useChatStreamController stream_resync isolation", () => {
  beforeEach(() => {
    listeners.clear()
    mockGetPendingStream.mockReset()
    mockRefreshCurrentSession.mockReset().mockResolvedValue(undefined)
  })

  it("ignores stale getPendingStream resync response after switching sessions", async () => {
    let resolvePending!: (val: unknown) => void
    let trapResync = false
    mockGetPendingStream.mockImplementation(() => {
      if (trapResync) {
        trapResync = false
        return new Promise((resolve) => {
          resolvePending = resolve
        })
      }
      return Promise.resolve({ hasPending: false, runningBackgroundTasks: [] })
    })

    const { rerender } = render(<ControllerHarness sessionId="s1" />)
    await act(async () => {
      await Promise.resolve()
    })

    // Trigger resync while on session s1.
    trapResync = true
    act(() => {
      listeners.forEach((fn) => fn({ type: "stream_resync", sessionId: "s1" } as ServerMessage))
    })
    expect(mockGetPendingStream).toHaveBeenLastCalledWith("s1")

    // User switches to s2 BEFORE s1's getPendingStream resync resolves.
    rerender(<ControllerHarness sessionId="s2" />)
    await act(async () => {
      await Promise.resolve()
    })

    await act(async () => {
      resolvePending({
        hasPending: true,
        content: "stale s1 text",
        runningBackgroundTasks: [
          {
            id: "t1",
            sessionId: "s1",
            command: "sleep 30",
            status: "running",
            startedAtMs: 1000,
            elapsedMs: 5000,
          },
        ],
      })
      await Promise.resolve()
    })

    expect(latest.streamingContent).toBe("")
    expect(latest.isStreaming).toBe(false)
    expect(latest.activeBackgroundTasks).toEqual([])
  })

  it("refreshes idle session when stream_resync arrives with no pending stream", async () => {
    mockGetPendingStream.mockResolvedValue({
      hasPending: false,
      runningBackgroundTasks: [],
    })

    render(<ControllerHarness sessionId="s1" />)
    await act(async () => {
      await Promise.resolve()
    })
    mockRefreshCurrentSession.mockClear()

    await act(async () => {
      listeners.forEach((fn) =>
        fn({ type: "stream_resync", sessionId: "s1", source: "extension" } as ServerMessage),
      )
      await Promise.resolve()
      await Promise.resolve()
    })

    expect(mockGetPendingStream).toHaveBeenLastCalledWith("s1")
    expect(mockRefreshCurrentSession).toHaveBeenCalledTimes(1)
  })
})
