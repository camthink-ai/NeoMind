import { describe, it, expect, vi, afterEach, beforeEach } from "vitest"
import { render, screen, fireEvent, cleanup, act } from "@testing-library/react"
import { InlineBackgroundTaskNotice } from "../InlineBackgroundTaskNotice"
import type { BackgroundTaskInfo } from "@/types"

const mockCopyToClipboard = vi.fn<() => Promise<void>>()

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, opts?: Record<string, unknown>) =>
      opts?.ids ? `${key}:${String(opts.ids)}` : key,
  }),
}))

vi.mock("@/lib/clipboard", () => ({
  copyToClipboard: (...args: unknown[]) => mockCopyToClipboard(...(args as [])),
}))

beforeEach(() => {
  mockCopyToClipboard.mockReset()
  mockCopyToClipboard.mockResolvedValue()
})

afterEach(() => {
  cleanup()
  vi.useRealTimers()
})

describe("InlineBackgroundTaskNotice", () => {
  const baseTask: BackgroundTaskInfo = {
    id: "t1",
    sessionId: "s1",
    command: "python3 timer.py",
    status: "running",
    startedAtMs: Date.now() - 4000,
    elapsedMs: 4000,
    outputTail: "step 1: 0\nstep 2: 1\nstep 3: 2\n",
  }

  it("renders a distinct clickable Stop button and invokes onStop without expanding output", () => {
    const onStop = vi.fn()
    render(<InlineBackgroundTaskNotice task={baseTask} onStop={onStop} />)

    const stopBtn = screen.getByRole("button", { name: /^chat:backgroundTask\.stop t1$/i })
    expect(stopBtn.className).toContain("border-border")
    expect(stopBtn.className).toContain("cursor-pointer")

    fireEvent.click(stopBtn)
    expect(onStop).toHaveBeenCalledTimes(1)
    expect(onStop).toHaveBeenCalledWith("t1")
    expect(screen.queryByTestId("inline-bg-task-output-t1")).toBeNull()
  })

  it("exposes distinct accessible names while collapsed, toggles aria-expanded, and expands cleanly", () => {
    const { rerender } = render(
      <InlineBackgroundTaskNotice task={baseTask} onStop={vi.fn()} />,
    )

    const headerToggle = screen.getByRole("button", {
      name: /chat:backgroundTask\.pendingConclusion:t1/i,
    })
    expect(headerToggle).toHaveAttribute("aria-expanded", "false")

    const preview = screen.getByTestId("inline-bg-task-preview-t1")
    expect(preview).toHaveTextContent("step 3: 2")
    expect(preview).toHaveAttribute("aria-expanded", "false")
    expect(preview.getAttribute("aria-label")).toContain("step 3: 2")

    // Clicking preview expands full output panel
    fireEvent.click(preview)
    expect(headerToggle).toHaveAttribute("aria-expanded", "true")
    const panel = screen.getByTestId("inline-bg-task-output-t1")
    expect(panel).toHaveTextContent("$ python3 timer.py")
    expect(panel).toHaveTextContent("step 1: 0")
    expect(panel).toHaveTextContent("step 3: 2")
    expect(screen.queryByTestId("inline-bg-task-preview-t1")).toBeNull()

    // Live update reflects new lines immediately
    rerender(
      <InlineBackgroundTaskNotice
        task={{ ...baseTask, outputTail: "step 1: 0\nstep 2: 1\nstep 3: 2\nstep 4: 3\n" }}
        onStop={vi.fn()}
      />,
    )
    expect(screen.getByTestId("inline-bg-task-output-t1")).toHaveTextContent("step 4: 3")

    // Header toggle collapses back
    fireEvent.click(headerToggle)
    expect(headerToggle).toHaveAttribute("aria-expanded", "false")
    expect(screen.queryByTestId("inline-bg-task-output-t1")).toBeNull()
    expect(screen.getByTestId("inline-bg-task-preview-t1")).toHaveTextContent("step 4: 3")
  })

  it("shows waitingOutput placeholder without Copy button when outputTail is empty", () => {
    render(
      <InlineBackgroundTaskNotice
        task={{ ...baseTask, outputTail: "" }}
      />,
    )

    expect(screen.queryByRole("button", { name: /chat:backgroundTask\.stop/i })).toBeNull()
    expect(screen.queryByTestId("inline-bg-task-preview-t1")).toBeNull()
    fireEvent.click(
      screen.getByRole("button", { name: /chat:backgroundTask\.pendingConclusion:t1/i }),
    )
    const panel = screen.getByTestId("inline-bg-task-output-t1")
    expect(panel).toHaveTextContent("chat:backgroundTask.waitingOutput")
    expect(screen.queryByRole("button", { name: /chat:code\.copy/i })).toBeNull()
  })

  it("handles autoWakeSuppressed copy and Copy button state reset cleanly", async () => {
    vi.useFakeTimers()
    render(
      <InlineBackgroundTaskNotice task={baseTask} autoWakeSuppressed onStop={vi.fn()} />,
    )

    const headerToggle = screen.getByRole("button", {
      name: /chat:backgroundTask\.runningAutoWakePaused:t1/i,
    })
    const labelSpan = screen.getByText("chat:backgroundTask.runningAutoWakePaused:t1")
    expect(labelSpan.className).not.toContain("chat-shimmer-text")

    fireEvent.click(headerToggle)
    const copyBtn = screen.getByRole("button", { name: /chat:code\.copy/i })
    await act(async () => {
      fireEvent.click(copyBtn)
    })
    expect(mockCopyToClipboard).toHaveBeenCalledWith("step 1: 0\nstep 2: 1\nstep 3: 2")
    expect(screen.getByText("chat:code.copied")).toBeInTheDocument()

    act(() => {
      vi.advanceTimersByTime(1700)
    })
    expect(screen.getByText("chat:code.copy")).toBeInTheDocument()
  })

  it("hides Stop button, disables double-click stop while stopping, and renders stopped text when not running", () => {
    const onStop = vi.fn()
    const { rerender } = render(
      <InlineBackgroundTaskNotice task={baseTask} onStop={onStop} />,
    )
    const stopBtn = screen.getByRole("button", { name: /^chat:backgroundTask\.stop t1$/i })
    expect(stopBtn.className).toContain("min-h-[24px]")
    fireEvent.click(stopBtn)
    expect(stopBtn).toBeDisabled()
    fireEvent.click(stopBtn)
    expect(onStop).toHaveBeenCalledTimes(1)

    rerender(
      <InlineBackgroundTaskNotice
        task={{ ...baseTask, status: "stopped" }}
        onStop={onStop}
      />,
    )
    expect(screen.queryByRole("button", { name: /^chat:backgroundTask\.stop t1$/i })).toBeNull()
    expect(screen.getByText(/chat:backgroundTask\.stopped.*t1/)).toBeInTheDocument()
  })
})
