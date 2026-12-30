import { render, screen, waitFor } from "@testing-library/react"
import { describe, expect, it, vi, beforeEach } from "vitest"

const getAutomationExecutions = vi.fn()

vi.mock("@/lib/api", () => ({
  api: {
    getAutomationExecutions: (...args: unknown[]) => getAutomationExecutions(...args),
  },
}))

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, fallback?: string | { count?: number; defaultValue?: string }) => {
      if (typeof fallback === "string") return fallback
      if (fallback && typeof fallback === "object") {
        return (fallback.defaultValue ?? key).replace("{{count}}", String(fallback.count ?? ""))
      }
      return key
    },
  }),
}))

vi.mock("@/hooks/useMobile", () => ({
  useIsMobile: () => false,
  useSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
}))

import { TransformHistoryDialog } from "../TransformHistoryDialog"
import {
  formatTransformSubtitle,
  getCodeSummary,
  resolveTransformOrigin,
} from "../transformUtils"
import type { TransformAutomation } from "@/types"

const SAMPLE_TRANSFORM: TransformAutomation = {
  id: "tf-1",
  name: "Cat Detector",
  description: "[vision-hub] detect -> device:9999",
  enabled: true,
  type: "transform",
  scope: { device: "9999" },
  output_prefix: "vision_detect",
  complexity: 2,
  created_at: 1700000000,
  updated_at: 1700000000,
  execution_count: 2,
  last_executed: 1700000100,
  origin: "extension:vision-hub",
}

describe("resolveTransformOrigin", () => {
  it("classifies explicit origins and legacy vision-hub descriptions", () => {
    expect(resolveTransformOrigin({ origin: "extension:vision-hub", description: "" })).toEqual({
      kind: "extension",
      label: "Vision Hub",
      extId: "vision-hub",
    })
    expect(resolveTransformOrigin({ origin: "extension:custom-ext", description: "" })).toEqual({
      kind: "extension",
      label: "custom-ext",
      extId: "custom-ext",
    })
    expect(resolveTransformOrigin({ origin: "agent", description: "" }).kind).toBe("agent")
    expect(resolveTransformOrigin({ origin: "cli", description: "" }).kind).toBe("cli")
    expect(resolveTransformOrigin({ origin: "user", description: "" }).kind).toBe("user")
    expect(resolveTransformOrigin({ origin: undefined, description: "[vision-hub] ocr -> device:1" })).toEqual({
      kind: "extension",
      label: "Vision Hub",
      extId: "vision-hub",
    })
    expect(resolveTransformOrigin({ origin: undefined, description: "plain manual rule" }).kind).toBe("user")
  })
})

describe("formatTransformSubtitle & getCodeSummary", () => {
  it("strips redundant vision-hub marker, scope, and prefix from managed subtitles", () => {
    expect(
      formatTransformSubtitle({
        description: "[vision-hub] pipeline (open_detect -> decision · 2 steps) -> device:9999 [vision_pipeline.*]",
        intent: undefined,
      }),
    ).toBe("pipeline (open_detect -> decision · 2 steps)")
    expect(
      formatTransformSubtitle({
        description: "Convert Celsius to Fahrenheit",
        intent: undefined,
      }),
    ).toBe("Convert Celsius to Fahrenheit")
  })

  it("hides boilerplate code summaries for extension pipelines and keeps formula summaries", () => {
    expect(
      getCodeSummary(
        "const r = extensions.invoke('vision-hub', 'infer', {}); return out;",
        "extension",
      ),
    ).toBeNull()
    expect(
      getCodeSummary("const s = extensions.invoke('vision-hub', 'infer', {}); return s;"),
    ).toBeNull()
    expect(getCodeSummary("return input * 1.8 + 32;")).toBe("input * 1.8 + 32")
  })
})

describe("TransformHistoryDialog", () => {
  beforeEach(() => {
    getAutomationExecutions.mockReset()
  })

  it("renders rich and legacy execution records cleanly", async () => {
    getAutomationExecutions.mockResolvedValue({
      automation_id: "tf-1",
      count: 3,
      executions: [
        {
          id: "exec-1",
          automation_id: "tf-1",
          automation_type: "transform",
          started_at: 1700000200000,
          ended_at: 1700000200245,
          status: "completed",
          error: null,
          output: {
            device_id: "cam-9999",
            duration_ms: 245,
            metric_count: 1,
            warning_count: 1,
            metrics: [{ metric: "vision_detect.count", value: 2 }],
            warnings: ["fallback model used"],
          },
        },
        {
          id: "exec-2",
          automation_id: "tf-1",
          automation_type: "transform",
          started_at: 1700000100000,
          ended_at: 1700000100010,
          status: "completed",
          error: null,
          output: {
            metric_count: 3,
            warning_count: 1,
          },
        },
        {
          id: "exec-3",
          automation_id: "tf-1",
          automation_type: "transform",
          started_at: 1700000000000,
          ended_at: 1700000000012,
          status: "failed",
          error: "JS syntax error",
          output: null,
        },
      ],
    })

    render(
      <TransformHistoryDialog
        transform={SAMPLE_TRANSFORM}
        open={true}
        onOpenChange={() => {}}
      />,
    )

    await waitFor(() => {
      expect(getAutomationExecutions).toHaveBeenCalledWith("tf-1", 50)
    })

    expect((await screen.findAllByText("cam-9999")).length).toBeGreaterThanOrEqual(1)
    expect(screen.getAllByText("245ms").length).toBeGreaterThanOrEqual(1)
    expect(screen.getAllByText("vision_detect.count=2").length).toBeGreaterThanOrEqual(1)
    expect(screen.getAllByText("fallback model used").length).toBeGreaterThanOrEqual(1)
    expect(screen.getAllByText("3 metric(s)").length).toBeGreaterThanOrEqual(1)
    expect(screen.getAllByText("1 warning(s)").length).toBeGreaterThanOrEqual(1)
    expect(screen.getAllByText("JS syntax error").length).toBeGreaterThanOrEqual(1)
  })

  it("ignores stale slow responses when switching transforms", async () => {
    let resolveFirst!: (val: unknown) => void
    const firstPromise = new Promise((resolve) => {
      resolveFirst = resolve
    })
    getAutomationExecutions
      .mockReturnValueOnce(firstPromise)
      .mockResolvedValueOnce({
        automation_id: "tf-2",
        count: 1,
        executions: [
          {
            id: "exec-new",
            automation_id: "tf-2",
            automation_type: "transform",
            started_at: 1700000300000,
            ended_at: 1700000300050,
            status: "completed",
            error: null,
            output: {
              device_id: "cam-new",
              duration_ms: 50,
              metric_count: 1,
              metrics: [{ metric: "new.ok", value: true }],
            },
          },
        ],
      })

    const { rerender } = render(
      <TransformHistoryDialog
        transform={SAMPLE_TRANSFORM}
        open={true}
        onOpenChange={() => {}}
      />,
    )

    rerender(
      <TransformHistoryDialog
        transform={{ ...SAMPLE_TRANSFORM, id: "tf-2", name: "New Transform" }}
        open={true}
        onOpenChange={() => {}}
      />,
    )

    expect((await screen.findAllByText("cam-new")).length).toBeGreaterThanOrEqual(1)

    // Now resolve the stale tf-1 request — it must NOT overwrite tf-2's history.
    resolveFirst({
      automation_id: "tf-1",
      count: 1,
      executions: [
        {
          id: "exec-stale",
          automation_id: "tf-1",
          automation_type: "transform",
          started_at: 1700000100000,
          ended_at: 1700000100010,
          status: "completed",
          error: null,
          output: {
            device_id: "cam-stale",
            duration_ms: 10,
            metric_count: 1,
            metrics: [{ metric: "stale.bad", value: false }],
          },
        },
      ],
    })

    await Promise.resolve()
    await waitFor(() => {
      expect(screen.queryByText("cam-stale")).toBeNull()
    })
    expect(screen.getAllByText("cam-new").length).toBeGreaterThanOrEqual(1)
  })

  it("normalizes Unix-second timestamps when falling back to ended_at - started_at duration", async () => {
    getAutomationExecutions.mockResolvedValue({
      automation_id: "tf-1",
      count: 1,
      executions: [
        {
          id: "exec-sec",
          automation_id: "tf-1",
          automation_type: "transform",
          started_at: 1700000100,
          ended_at: 1700000102,
          status: "completed",
          error: null,
          output: {
            device_id: "cam-sec",
            metric_count: 1,
          },
        },
      ],
    })

    render(
      <TransformHistoryDialog
        transform={SAMPLE_TRANSFORM}
        open={true}
        onOpenChange={() => {}}
      />,
    )

    expect((await screen.findAllByText("cam-sec")).length).toBeGreaterThanOrEqual(1)
    expect(screen.getAllByText("2000ms").length).toBeGreaterThanOrEqual(1)
  })
})
