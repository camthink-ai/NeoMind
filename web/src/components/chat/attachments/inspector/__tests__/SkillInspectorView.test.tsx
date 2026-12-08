import { describe, it, expect, vi } from "vitest"
import { render, screen, fireEvent } from "@testing-library/react"
import type { SkillDetail } from "@/types/skill"
import { SkillInspectorView } from "../SkillInspectorView"

vi.mock("react-i18next", async (importOriginal) => {
  const actual = await importOriginal<typeof import("react-i18next")>()
  return {
    ...actual,
    useTranslation: () => ({
      t: (k: string, d?: string) => (typeof d === "string" ? d : k),
      i18n: { language: "zh-CN" },
    }),
  }
})

function makeSkill(overrides: Partial<SkillDetail> = {}): SkillDetail {
  return {
    id: "daily-inspection",
    name: "每日巡检指南",
    description: "按固定流程巡检离线设备与告警规则",
    summary: "设备离线与告警每日巡检 SOP",
    category: "device",
    origin: "user",
    priority: 80,
    token_budget: 1200,
    aliases: ["inspection-sop"],
    not_for: ["不要用于创建扩展插件"],
    keywords: ["巡检", "inspection"],
    body_length: 140,
    tool_targets: [
      { tool: "shell", actions: ["device list", "rule list"] },
    ],
    anti_trigger_keywords: ["extension"],
    body: `# 巡检步骤

- 检查离线设备列表
- 汇总最近告警

\`\`\`bash
neomind device list --json
\`\`\``,
    ...overrides,
  }
}

describe("SkillInspectorView", () => {
  it("renders hero metadata and Markdown body preview by default", () => {
    render(
      <SkillInspectorView
        skill={makeSkill()}
        entityId="daily-inspection"
        isZh={true}
      />
    )

    expect(screen.getByText("自定义")).toBeTruthy()
    expect(screen.getAllByText("设备").length).toBeGreaterThanOrEqual(1)
    expect(screen.getByText("80")).toBeTruthy()
    expect(screen.getByText("1200")).toBeTruthy()
    expect(screen.getByText("daily-inspection")).toBeTruthy()
    expect(screen.getByText("设备离线与告警每日巡检 SOP")).toBeTruthy()

    // Markdown headings, list items, and code blocks render in Preview tab
    expect(screen.getByRole("heading", { name: "巡检步骤" })).toBeTruthy()
    expect(screen.getByText("检查离线设备列表")).toBeTruthy()
    expect(screen.getByText(/neomind device list --json/)).toBeTruthy()
  })

  it("switches to Metadata tab to display triggers, aliases, boundaries, and raw YAML", () => {
    render(
      <SkillInspectorView
        skill={makeSkill({ origin: "builtin" })}
        entityId="daily-inspection"
        isZh={true}
      />
    )

    expect(screen.getByText("内置")).toBeTruthy()

    fireEvent.click(screen.getByRole("tab", { name: "元数据与触发" }))

    expect(screen.getByText("巡检")).toBeTruthy()
    expect(screen.getByText("inspection")).toBeTruthy()
    expect(screen.getByText("inspection-sop")).toBeTruthy()
    expect(screen.getByText("shell")).toBeTruthy()
    expect(screen.getByText("device list")).toBeTruthy()
    expect(screen.getByText("extension")).toBeTruthy()
    expect(screen.getByText("不要用于创建扩展插件")).toBeTruthy()
    expect(screen.getByText(/完整源文件/)).toBeTruthy()
  })
})
