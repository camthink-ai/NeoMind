import { describe, it, expect, vi, afterEach } from "vitest"
import { render, screen, fireEvent, cleanup } from "@testing-library/react"
import { ActiveBackgroundTasksBar } from "../ActiveBackgroundTasksBar"
import type { BackgroundTaskInfo } from "@/types"

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string) => key,
  }),
}))

afterEach(() => {
  cleanup()
})

describe("ActiveBackgroundTasksBar", () => {
  it("renders nothing when there are no running background tasks", () => {
    const { container } = render(
      <ActiveBackgroundTasksBar tasks={[]} onStop={vi.fn()} />,
    )
    expect(container.firstChild).toBeNull()
  })

  it("renders centered running task row and invokes onStop with task id", () => {
    const onStop = vi.fn()
    const tasks: BackgroundTaskInfo[] = [
      {
        id: "t1",
        sessionId: "s1",
        command: "python3 tmp/scan_lan.py",
        status: "running",
        // Intentionally skewed edge-device timestamp (far in future); elapsedMs must drive display
        startedAtMs: Date.now() + 86_400_000,
        elapsedMs: 22000,
      },
    ]

    render(<ActiveBackgroundTasksBar tasks={tasks} onStop={onStop} />)

    const row = screen.getByTestId("active-bg-task-t1")
    expect(row.className).toContain("items-center")
    expect(row.className).not.toContain("border-")
    expect(screen.getByText("t1")).toBeInTheDocument()
    expect(screen.getByText("python3 tmp/scan_lan.py")).toBeInTheDocument()
    expect(screen.getByText("22s")).toBeInTheDocument()

    const stopBtn = screen.getByRole("button", { name: /backgroundTask\.stop t1/i })
    fireEvent.click(stopBtn)
    expect(onStop).toHaveBeenCalledWith("t1")
  })

  it("resets elapsed anchor when task id is reused with a new startedAtMs", () => {
    const first: BackgroundTaskInfo = {
      id: "t1",
      sessionId: "s1",
      command: "python3 a.py",
      status: "running",
      startedAtMs: 1000,
      elapsedMs: 25000,
    }
    const { rerender } = render(
      <ActiveBackgroundTasksBar tasks={[first]} onStop={vi.fn()} />,
    )
    expect(screen.getByText("25s")).toBeInTheDocument()

    const second: BackgroundTaskInfo = {
      id: "t1",
      sessionId: "s1",
      command: "python3 b.py",
      status: "running",
      startedAtMs: 50000,
      elapsedMs: 3000,
    }
    rerender(<ActiveBackgroundTasksBar tasks={[second]} onStop={vi.fn()} />)
    expect(screen.getByText("3s")).toBeInTheDocument()
  })

  it("renders latest outputTail line for running tasks and handles deferred auto-continue bar", () => {
    const onContinue = vi.fn()
    const runningTask: BackgroundTaskInfo = {
      id: "t2",
      sessionId: "s1",
      command: "python3 scan.py",
      status: "running",
      startedAtMs: Date.now() - 5000,
      elapsedMs: 5000,
      outputTail: "line 1\n[00:05] 192.168.93.14 OPEN\n",
    }
    const { rerender } = render(
      <ActiveBackgroundTasksBar tasks={[runningTask]} onStop={vi.fn()} />,
    )
    expect(screen.getByTestId("active-bg-task-tail-t2")).toHaveTextContent(
      "[00:05] 192.168.93.14 OPEN",
    )

    rerender(
      <ActiveBackgroundTasksBar
        tasks={[]}
        onStop={vi.fn()}
        deferredTaskIds={["t4"]}
        onContinueDeferred={onContinue}
      />,
    )
    expect(screen.getByTestId("deferred-bg-tasks-bar")).toBeInTheDocument()
    const continueBtn = screen.getByRole("button", { name: /backgroundTask\.continueNow/i })
    fireEvent.click(continueBtn)
    expect(onContinue).toHaveBeenCalledTimes(1)
    rerender(
      <ActiveBackgroundTasksBar
        tasks={[]}
        onStop={vi.fn()}
        deferredTaskIds={["t4"]}
        continueDisabled
        onContinueDeferred={onContinue}
      />,
    )
    const disabledBtn = screen.getByRole("button", { name: /backgroundTask\.continueNow/i })
    expect(disabledBtn).toBeDisabled()
    fireEvent.click(disabledBtn)
    expect(onContinue).toHaveBeenCalledTimes(1)
  })
})
