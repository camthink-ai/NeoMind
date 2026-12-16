import { describe, it, expect, vi, afterEach } from "vitest"
import { render, screen, fireEvent, cleanup } from "@testing-library/react"
import { InlineBackgroundTaskNotice } from "../InlineBackgroundTaskNotice"
import type { BackgroundTaskInfo } from "@/types"

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, opts?: Record<string, unknown>) =>
      opts?.ids ? `${key}:${String(opts.ids)}` : key,
  }),
}))

afterEach(() => {
  cleanup()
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

    const stopBtn = screen.getByRole("button", { name: /t1/i })
    expect(stopBtn.className).toContain("border")
    expect(stopBtn.className).toContain("cursor-pointer")

    fireEvent.click(stopBtn)
    expect(onStop).toHaveBeenCalledTimes(1)
    expect(onStop).toHaveBeenCalledWith("t1")
    expect(screen.queryByTestId("inline-bg-task-output-t1")).toBeNull()
  })

  it("renders collapsed single-line latest output preview and expands on click with live updates", () => {
    const { rerender } = render(
      <InlineBackgroundTaskNotice task={baseTask} onStop={vi.fn()} />,
    )

    const preview = screen.getByTestId("inline-bg-task-preview-t1")
    expect(preview).toHaveTextContent("step 3: 2")

    // Clicking preview expands full output panel
    fireEvent.click(preview)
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
    const headerToggle = screen.getByRole("button", {
      name: "chat:backgroundTask.toggleOutput",
    })
    fireEvent.click(headerToggle)
    expect(screen.queryByTestId("inline-bg-task-output-t1")).toBeNull()
    expect(screen.getByTestId("inline-bg-task-preview-t1")).toHaveTextContent("step 4: 3")
  })

  it("shows waitingOutput placeholder when expanded with empty outputTail", () => {
    render(
      <InlineBackgroundTaskNotice
        task={{ ...baseTask, outputTail: "" }}
        onStop={vi.fn()}
      />,
    )

    expect(screen.queryByTestId("inline-bg-task-preview-t1")).toBeNull()
    fireEvent.click(
      screen.getByRole("button", { name: "chat:backgroundTask.toggleOutput" }),
    )
    expect(screen.getByTestId("inline-bg-task-output-t1")).toHaveTextContent(
      "chat:backgroundTask.waitingOutput",
    )
  })
})
