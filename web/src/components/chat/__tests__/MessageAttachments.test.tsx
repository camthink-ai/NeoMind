import { describe, it, expect, vi } from "vitest"
import { render, screen, fireEvent } from "@testing-library/react"
import { MemoryRouter } from "react-router-dom"
import { MessageAttachments } from "../attachments/MessageAttachments"
import { mergeMessagesForDisplay } from "@/lib/messageUtils"
import type { ChatAttachment, Message } from "@/types"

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

function makeAttachment(overrides: Partial<ChatAttachment>): ChatAttachment {
  return {
    id: "device:d1",
    version: 1,
    kind: "device",
    action: "queried",
    display: "chip",
    entityId: "d1",
    title: "温室传感器",
    snapshot: {},
    ...overrides,
  }
}

describe("MessageAttachments", () => {
  it("renders media, result cards, and entity chips in separate tiers", () => {
    const attachments: ChatAttachment[] = [
      makeAttachment({
        id: "image:/api/images/cam-1.jpg",
        kind: "image",
        action: "created",
        display: "media",
        entityId: undefined,
        title: "前门抓拍",
        imageUrl: "/api/images/cam-1.jpg",
      }),
      makeAttachment({
        id: "rule:r1",
        kind: "rule",
        action: "created",
        display: "card",
        entityId: "r1",
        title: "高温告警规则",
        status: { label: "enabled", tone: "ok" },
      }),
      makeAttachment({
        id: "device:d1",
        kind: "device",
        action: "queried",
        display: "chip",
        entityId: "d1",
        title: "温室传感器",
      }),
    ]

    render(
      <MemoryRouter>
        <MessageAttachments attachments={attachments} content="已完成配置。" />
      </MemoryRouter>
    )

    expect(screen.getByTestId("attachments-media")).toBeTruthy()
    expect(screen.getByTestId("attachment-card-rule")).toBeTruthy()
    expect(screen.getByTestId("attachment-chip-device")).toBeTruthy()
  })

  it("dedupes image attachment when the same /api/images url is already inlined in markdown", () => {
    const attachments: ChatAttachment[] = [
      makeAttachment({
        id: "image:/api/images/cam-1.jpg",
        kind: "image",
        action: "created",
        display: "media",
        entityId: undefined,
        title: "前门抓拍",
        imageUrl: "/api/images/cam-1.jpg",
      }),
    ]

    const { container } = render(
      <MemoryRouter>
        <MessageAttachments
          attachments={attachments}
          content="抓拍如下：![前门](http://127.0.0.1:9375/api/images/cam-1.jpg)"
        />
      </MemoryRouter>
    )

    expect(container.querySelector('[data-testid="attachments-media"]')).toBeNull()
  })

  it("groups 2+ entity cards into a collapsible list card (default 5 rows) and collapses chips beyond 6", () => {
    const onAttach = vi.fn()
    const cards = Array.from({ length: 7 }, (_, i) =>
      makeAttachment({
        id: `rule:r${i}`,
        kind: "rule",
        action: i < 2 ? "created" : "updated",
        display: "card",
        entityId: `r${i}`,
        title: `规则 ${i + 1}`,
      })
    )
    const chips = Array.from({ length: 8 }, (_, i) =>
      makeAttachment({
        id: `device:d${i}`,
        kind: "device",
        action: "queried",
        display: "chip",
        entityId: `d${i}`,
        title: `设备 ${i + 1}`,
      })
    )

    render(
      <MemoryRouter>
        <MessageAttachments attachments={[...cards, ...chips]} onAttachReference={onAttach} />
      </MemoryRouter>
    )

    expect(screen.getByTestId("attachment-entity-list-card")).toBeTruthy()
    const toggle = screen.getByTestId("attachment-entity-list-toggle")
    expect(toggle.textContent).toContain("变更资源")
    expect(toggle.textContent).toContain("7")
    expect(screen.getByText("2 新建 · 5 修改")).toBeTruthy()
    expect(screen.getAllByTestId("attachment-card-rule")).toHaveLength(5)
    expect(screen.getAllByTestId("attachment-chip-device")).toHaveLength(6)

    // Inline @ mention works inside grouped Entity List Card
    fireEvent.click(screen.getByLabelText("引用 规则 1"))
    expect(onAttach).toHaveBeenCalledWith({
      type: "rule",
      id: "r0",
      label: "规则 1",
    })

    // Expand 5 -> 7 then collapse back to 5
    fireEvent.click(screen.getByText("展开其余 2 项"))
    expect(screen.getAllByTestId("attachment-card-rule")).toHaveLength(7)
    fireEvent.click(screen.getByText("收起"))
    expect(screen.getAllByTestId("attachment-card-rule")).toHaveLength(5)

    // Collapse & re-expand whole Entity List Card via header toggle
    fireEvent.click(toggle)
    expect(toggle.getAttribute("aria-expanded")).toBe("false")
    expect(screen.queryAllByTestId("attachment-card-rule")).toHaveLength(0)
    fireEvent.click(toggle)
    expect(toggle.getAttribute("aria-expanded")).toBe("true")
    expect(screen.getAllByTestId("attachment-card-rule")).toHaveLength(5)

    fireEvent.click(screen.getByText("+2"))
    expect(screen.getAllByTestId("attachment-chip-device")).toHaveLength(8)
  })

  it("triggers onAttachReference when clicking the @ button", () => {
    const onAttach = vi.fn()
    render(
      <MemoryRouter>
        <MessageAttachments
          attachments={[
            makeAttachment({
              id: "agent:ag1",
              kind: "agent",
              action: "executed",
              display: "card",
              entityId: "ag1",
              title: "巡检代理",
            }),
          ]}
          onAttachReference={onAttach}
        />
      </MemoryRouter>
    )

    fireEvent.click(screen.getByLabelText("引用 巡检代理"))
    expect(onAttach).toHaveBeenCalledWith({
      type: "agent",
      id: "ag1",
      label: "巡检代理",
    })
  })

  it("renders skill cards without an @ mention button and opens inspector on click", () => {
    const onAttach = vi.fn()
    const onInspect = vi.fn()
    const skillCard = makeAttachment({
      id: "skill:daily-inspection",
      kind: "skill",
      action: "created",
      display: "card",
      entityId: "daily-inspection",
      title: "每日巡检指南",
      subtitle: "生成设备异常汇总与巡检报告",
      status: { label: "custom", tone: "ok" },
      deepLink: "/agents/skills",
    })

    render(
      <MemoryRouter>
        <MessageAttachments
          attachments={[skillCard]}
          onAttachReference={onAttach}
          onInspectAttachment={onInspect}
        />
      </MemoryRouter>
    )

    const cardBtn = screen.getByTestId("attachment-card-skill")
    expect(cardBtn).toBeTruthy()
    expect(screen.getByText("每日巡检指南")).toBeTruthy()
    expect(screen.getByText("已创建")).toBeTruthy()
    expect(screen.getByText("自定义")).toBeTruthy()
    expect(screen.queryByLabelText("引用 每日巡检指南")).toBeNull()

    fireEvent.click(cardBtn)
    expect(onInspect).toHaveBeenCalledWith(skillCard)
  })

  it("renders file cards without an @ mention button and opens inspector on click", () => {
    const onAttach = vi.fn()
    const onInspect = vi.fn()
    const fileCard = makeAttachment({
      id: "file:widgets/clock.json",
      kind: "file",
      action: "created",
      display: "card",
      entityId: "widgets/clock.json",
      title: "clock.json",
      subtitle: "widgets · 1.2 KB",
      status: undefined,
      deepLink: undefined,
    })

    render(
      <MemoryRouter>
        <MessageAttachments
          attachments={[fileCard]}
          onAttachReference={onAttach}
          onInspectAttachment={onInspect}
        />
      </MemoryRouter>
    )

    const cardBtn = screen.getByTestId("attachment-card-file")
    expect(cardBtn).toBeTruthy()
    expect(screen.queryByTestId("attachment-file-list-card")).toBeNull()
    expect(screen.getByText("clock.json")).toBeTruthy()
    expect(screen.getByText("已创建")).toBeTruthy()
    expect(screen.getByText("widgets · 1.2 KB")).toBeTruthy()
    expect(screen.queryByLabelText("引用 clock.json")).toBeNull()

    fireEvent.click(cardBtn)
    expect(onInspect).toHaveBeenCalledWith(fileCard)
  })

  it("groups 2+ file attachments into a compact list card with 5-row default collapse", () => {
    const onInspect = vi.fn()
    const files: ChatAttachment[] = Array.from({ length: 7 }, (_, i) =>
      makeAttachment({
        id: `file:dir-${i}/file-${i}.ts`,
        kind: "file",
        action: i < 3 ? "created" : "updated",
        display: "card",
        entityId: `dir-${i}/file-${i}.ts`,
        title: `file-${i}.ts`,
        subtitle: `dir-${i} · ${(i + 1) * 100} B`,
        status: undefined,
        deepLink: undefined,
        snapshot: {
          path: `dir-${i}/file-${i}.ts`,
          size: (i + 1) * 100,
        },
      })
    )

    render(
      <MemoryRouter>
        <MessageAttachments
          attachments={files}
          onInspectAttachment={onInspect}
          activeAttachmentId="file:dir-1/file-1.ts"
        />
      </MemoryRouter>
    )

    expect(screen.getByTestId("attachment-file-list-card")).toBeTruthy()
    const toggleBtn = screen.getByTestId("attachment-file-list-toggle")
    expect(toggleBtn.textContent).toContain("变更文件")
    expect(toggleBtn.textContent).toContain("7")
    expect(screen.getByText("3 新建 · 4 修改")).toBeTruthy()
    expect(screen.getAllByTestId("attachment-card-file")).toHaveLength(5)

    fireEvent.click(screen.getByText("展开其余 2 个文件"))
    expect(screen.getAllByTestId("attachment-card-file")).toHaveLength(7)

    fireEvent.click(screen.getByText("file-6.ts"))
    expect(onInspect).toHaveBeenCalledWith(files[6])

    // Collapse extra rows back to 5
    fireEvent.click(screen.getByText("收起"))
    expect(screen.getAllByTestId("attachment-card-file")).toHaveLength(5)

    // Collapse & re-expand the whole list card via header toggle
    const toggle = screen.getByTestId("attachment-file-list-toggle")
    expect(toggle.getAttribute("aria-expanded")).toBe("true")
    fireEvent.click(toggle)
    expect(toggle.getAttribute("aria-expanded")).toBe("false")
    expect(screen.queryAllByTestId("attachment-card-file")).toHaveLength(0)

    fireEvent.click(toggle)
    expect(toggle.getAttribute("aria-expanded")).toBe("true")
    expect(screen.getAllByTestId("attachment-card-file")).toHaveLength(5)
  })

  it("renders count-aware full-width media grids and supports bidirectional image expand/collapse", () => {
    const mkImg = (i: number): ChatAttachment =>
      makeAttachment({
        id: `image:/api/images/cam-${i}.jpg`,
        kind: "image",
        action: "created",
        display: "media",
        entityId: undefined,
        title: `相机 ${i}`,
        imageUrl: `/api/images/cam-${i}.jpg`,
      })

    const { rerender } = render(
      <MemoryRouter>
        <MessageAttachments attachments={[mkImg(1), mkImg(2)]} />
      </MemoryRouter>
    )
    const grid2 = screen.getByTestId("attachments-media-grid")
    expect(grid2.className).toContain("grid-cols-2")
    expect(grid2.className).not.toContain("max-w-md")

    rerender(
      <MemoryRouter>
        <MessageAttachments attachments={[mkImg(1), mkImg(2), mkImg(3)]} />
      </MemoryRouter>
    )
    expect(screen.getByTestId("attachments-media-grid").className).toContain("@[500px]:grid-cols-3")

    rerender(
      <MemoryRouter>
        <MessageAttachments
          attachments={[mkImg(1), mkImg(2), mkImg(3), mkImg(4), mkImg(5), mkImg(6)]}
        />
      </MemoryRouter>
    )
    const grid6 = screen.getByTestId("attachments-media-grid")
    expect(grid6.className).toContain("@[560px]:grid-cols-4")
    expect(screen.getAllByRole("img")).toHaveLength(4)

    fireEvent.click(screen.getByText("展开其余 2 张图片"))
    expect(screen.getAllByRole("img")).toHaveLength(6)

    fireEvent.click(screen.getByText("收起图片"))
    expect(screen.getAllByRole("img")).toHaveLength(4)
  })
})

describe("mergeMessagesForDisplay attachments", () => {
  it("preserves and dedupes attachments across assistant turn fragments", () => {
    const messages: Message[] = [
      { id: "u1", role: "user", content: "检查并创建规则", timestamp: 1000 },
      {
        id: "a1",
        role: "assistant",
        content: "",
        timestamp: 1001,
        tool_calls: [{ id: "tc1", name: "shell", arguments: {} }],
        attachments: [makeAttachment({ id: "device:d1", title: "传感器A" })],
      },
      {
        id: "a2",
        role: "assistant",
        content: "已创建规则。",
        timestamp: 1002,
        attachments: [
          makeAttachment({ id: "device:d1", title: "传感器A(最新)" }),
          makeAttachment({ id: "rule:r1", kind: "rule", action: "created", display: "card", entityId: "r1", title: "规则1" }),
        ],
      },
    ]

    const merged = mergeMessagesForDisplay(messages)
    expect(merged).toHaveLength(2)
    expect(merged[1].attachments).toHaveLength(2)
    expect(merged[1].attachments?.[0].title).toBe("传感器A(最新)")
    expect(merged[1].attachments?.[1].id).toBe("rule:r1")
  })
})
