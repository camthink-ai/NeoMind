import { beforeEach, describe, expect, it, vi } from "vitest"
import { fireEvent, render, screen, waitFor } from "@testing-library/react"
import { SkillEditorDialog } from "../skills/SkillEditorDialog"
import { SkillMatchTesterDialog } from "../skills/SkillMatchTesterDialog"
import { renderSkillTableCell } from "../skills/SkillTableCells"

const mockValidateSkill = vi.fn()
const mockMatchSkills = vi.fn()
const mockCreateSkill = vi.fn()
const mockToast = vi.fn()

vi.mock("@/lib/api", () => ({
  api: {
    validateSkill: (...args: unknown[]) => mockValidateSkill(...args),
    matchSkills: (...args: unknown[]) => mockMatchSkills(...args),
    createSkill: (...args: unknown[]) => mockCreateSkill(...args),
  },
}))

vi.mock("@/hooks/useErrorHandler", () => ({
  useErrorHandler: () => ({ handleError: vi.fn() }),
}))

vi.mock("@/hooks/useToast", () => ({
  useToast: () => ({ toast: mockToast }),
}))

vi.mock("@/hooks/use-toast", () => ({
  useToast: () => ({ toast: mockToast }),
}))

vi.mock("@uiw/react-codemirror", () => ({
  default: ({
    value,
    onChange,
    editable,
  }: {
    value: string
    onChange?: (val: string) => void
    editable?: boolean
  }) => (
    <textarea
      data-testid="skill-codemirror-mock"
      value={value}
      readOnly={!editable}
      onChange={(e) => onChange?.(e.target.value)}
    />
  ),
}))

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, opts?: Record<string, unknown>) => {
      if (opts && typeof opts.count !== "undefined") return `${key}(${String(opts.count)})`
      if (opts && typeof opts.score !== "undefined") return `${key}:${String(opts.score)}`
      return key
    },
    i18n: { language: "en" },
  }),
}))

describe("Skills workflow dialogs", () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it("displays SECRET_LEAK error and disables save, while allowing warning-only save", async () => {
    mockValidateSkill.mockResolvedValueOnce({
      valid: false,
      parse_error: null,
      issues: [
        {
          code: "SECRET_LEAK",
          severity: "error",
          message: "Body contains raw API token",
        },
      ],
      warnings: ["[SECRET_LEAK] Body contains raw API token"],
      metadata: null,
    })

    const onSave = vi.fn()
    const { rerender } = render(
      <SkillEditorDialog
        open={true}
        mode="create"
        skill={null}
        content="---\nid: leak\nname: Leak\n---\ntoken=sk-1234567890"
        loading={false}
        saving={false}
        isDark={false}
        onContentChange={vi.fn()}
        onClose={vi.fn()}
        onSwitchToEdit={vi.fn()}
        onSave={onSave}
        onDownload={vi.fn()}
      />,
    )

    await waitFor(() => {
      expect(mockValidateSkill).toHaveBeenCalledTimes(1)
    })

    expect(await screen.findByTestId("skill-validation-panel")).toHaveTextContent(
      "[SECRET_LEAK]",
    )
    expect(screen.getByText("agents:skills.btnCreate").closest("button")).toBeDisabled()

    mockValidateSkill.mockResolvedValueOnce({
      valid: true,
      parse_error: null,
      issues: [
        {
          code: "LOW_DISCOVERABILITY",
          severity: "warning",
          message: "Add aliases for better recall",
        },
      ],
      warnings: ["[LOW_DISCOVERABILITY] Add aliases for better recall"],
      metadata: null,
    })

    rerender(
      <SkillEditorDialog
        open={true}
        mode="create"
        skill={null}
        content="---\nid: clean\nname: Clean\n---\nSafe body content"
        loading={false}
        saving={false}
        isDark={false}
        onContentChange={vi.fn()}
        onClose={vi.fn()}
        onSwitchToEdit={vi.fn()}
        onSave={onSave}
        onDownload={vi.fn()}
      />,
    )

    await waitFor(() => {
      expect(mockValidateSkill).toHaveBeenCalledTimes(2)
    })

    expect(await screen.findByTestId("skill-validation-panel")).toHaveTextContent(
      "[LOW_DISCOVERABILITY]",
    )
    const createButton = screen.getByText("agents:skills.btnCreate").closest("button")
    expect(createButton).toBeEnabled()
    fireEvent.click(createButton!)
    expect(onSave).toHaveBeenCalledTimes(1)
  })

  it("renders match tester results, keywords, and anti-trigger exclusions", async () => {
    mockMatchSkills.mockResolvedValueOnce({
      query: "restart gateway device",
      matches: [
        {
          skill_id: "restart-gw",
          skill_name: "Restart Gateway",
          origin: "user",
          score: 12.5,
          bm25_score: 11.2,
          matched_keywords: ["restart", "gateway"],
          matched_phrases: ["restart gateway"],
          anti_triggered_keywords: [],
          included_in_budget: true,
          body_preview: "Use neomind device restart",
        },
      ],
      excluded_by_anti_trigger: [
        {
          skill_id: "factory-reset",
          skill_name: "Factory Reset",
          origin: "builtin",
          score: 0,
          bm25_score: 4.1,
          matched_keywords: [],
          matched_phrases: [],
          anti_triggered_keywords: ["gateway"],
          included_in_budget: false,
          body_preview: "Wipes configuration",
        },
      ],
    })

    render(<SkillMatchTesterDialog open={true} onOpenChange={vi.fn()} />)

    const input = screen.getByPlaceholderText("agents:skills.matchQueryPlaceholder")
    fireEvent.change(input, { target: { value: "restart gateway device" } })
    fireEvent.submit(input.closest("form")!)

    await waitFor(() => {
      expect(mockMatchSkills).toHaveBeenCalledWith("restart gateway device")
    })

    expect(await screen.findByText("Restart Gateway")).toBeInTheDocument()
    expect(screen.getByText("restart gateway")).toBeInTheDocument()
    expect(screen.getByTestId("skill-match-excluded")).toHaveTextContent(
      "Factory Reset",
    )
    expect(screen.getByTestId("skill-match-excluded")).toHaveTextContent("gateway")
  })

  it("shows idle empty state on open, renders zero-match empty state, and resets state on close", async () => {
    mockMatchSkills.mockResolvedValueOnce({
      query: "no such skill",
      matches: [],
      excluded_by_anti_trigger: [],
    })

    const onOpenChange = vi.fn()
    const { rerender } = render(
      <SkillMatchTesterDialog open={true} onOpenChange={onOpenChange} />,
    )

    expect(screen.getByText("agents:skills.matchIdleTitle")).toBeInTheDocument()
    expect(screen.getByText("agents:skills.matchIdleDesc")).toBeInTheDocument()

    const input = screen.getByPlaceholderText("agents:skills.matchQueryPlaceholder")
    fireEvent.change(input, { target: { value: "no such skill" } })
    fireEvent.submit(input.closest("form")!)

    expect(await screen.findByText("agents:skills.matchEmpty")).toBeInTheDocument()
    expect(screen.getByText("agents:skills.matchEmptyHint")).toBeInTheDocument()

    rerender(<SkillMatchTesterDialog open={false} onOpenChange={onOpenChange} />)
    rerender(<SkillMatchTesterDialog open={true} onOpenChange={onOpenChange} />)

    const reopenedInput = screen.getByPlaceholderText(
      "agents:skills.matchQueryPlaceholder",
    ) as HTMLInputElement
    expect(reopenedInput.value).toBe("")
    expect(screen.queryByText("agents:skills.matchEmpty")).not.toBeInTheDocument()
    expect(screen.getByText("agents:skills.matchIdleTitle")).toBeInTheDocument()
  })

  it("renders skill hit count and zero dash in usage column", () => {
    const t = ((key: string, opts?: Record<string, unknown>) =>
      opts && typeof opts.count !== "undefined" ? `${key}(${String(opts.count)})` : key) as never

    const { rerender } = render(
      <>
        {renderSkillTableCell(
          "usage",
          {
            id: "rule-management",
            name: "Rule Management",
            origin: "builtin",
            category: "rule",
            priority: 80,
            keywords: [],
            body_length: 1024,
            hit_count: 5,
            last_used_at: 1_765_000_000,
          },
          t,
        )}
      </>,
    )
    expect(screen.getByText("agents:skills.hitsCount(5)")).toBeInTheDocument()

    rerender(
      <>
        {renderSkillTableCell(
          "usage",
          {
            id: "unused",
            name: "Unused",
            origin: "user",
            category: "general",
            priority: 50,
            keywords: [],
            body_length: 512,
            hit_count: 0,
            last_used_at: null,
          },
          t,
        )}
      </>,
    )
    expect(screen.getByText("—")).toBeInTheDocument()
  })

  it("shows System One rerank badge and hides BM25 0.00 for semantically rescued matches", async () => {
    mockMatchSkills.mockResolvedValueOnce({
      query: "刚买了个温湿度探头帮我接入",
      matches: [
        {
          skill_id: "device-onboarding",
          skill_name: "Device Onboarding",
          origin: "builtin",
          score: 0.78,
          bm25_score: 0,
          matched_keywords: [],
          matched_phrases: [],
          anti_triggered_keywords: [],
          included_in_budget: true,
          body_preview: "Discover and onboard devices",
          reranked_by_sysone: true,
        },
      ],
      excluded_by_anti_trigger: [],
    })

    render(<SkillMatchTesterDialog open={true} onOpenChange={vi.fn()} />)

    const input = screen.getByPlaceholderText("agents:skills.matchQueryPlaceholder")
    fireEvent.change(input, { target: { value: "刚买了个温湿度探头帮我接入" } })
    fireEvent.submit(input.closest("form")!)

    expect(await screen.findByText("Device Onboarding")).toBeInTheDocument()
    expect(screen.getByText("agents:skills.matchSysoneReranked")).toBeInTheDocument()
    expect(screen.queryByText(/agents:skills\.matchBm25/)).not.toBeInTheDocument()
  })
})
