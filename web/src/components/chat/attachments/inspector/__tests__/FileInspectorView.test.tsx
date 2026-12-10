import { describe, it, expect, vi } from "vitest"
import { render, screen, fireEvent } from "@testing-library/react"
import type { ChatAttachment, ChatFilePreview } from "@/types"
import { FileInspectorView } from "../FileInspectorView"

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

function makeFile(overrides: Partial<ChatFilePreview> = {}): ChatFilePreview {
  return {
    path: "reports/daily.md",
    fileName: "daily.md",
    extension: "md",
    language: "markdown",
    mimeType: "text/markdown; charset=utf-8",
    size: 1024,
    mtimeMs: 1733817600000,
    lineCount: 12,
    isBinary: false,
    truncated: false,
    maxPreviewBytes: 262144,
    content: "# 每日巡检报告\n\n- 一切正常\n",
    ...overrides,
  }
}

function makeAttachment(overrides: Partial<ChatAttachment> = {}): ChatAttachment {
  return {
    id: "file:reports/daily.md",
    version: 1,
    kind: "file",
    action: "created",
    display: "card",
    entityId: "reports/daily.md",
    title: "daily.md",
    subtitle: "reports · 1.0 KB",
    snapshot: {
      path: "reports/daily.md",
      fileName: "daily.md",
      extension: "md",
      language: "markdown",
      size: 1024,
      mtimeMs: 1733817600000,
      editCount: 0,
    },
    ...overrides,
  }
}

describe("FileInspectorView", () => {
  it("renders Markdown preview by default and switches to Source tab", () => {
    render(
      <FileInspectorView
        file={makeFile()}
        attachment={makeAttachment()}
        isZh={true}
      />
    )

    expect(screen.getByText("已创建")).toBeTruthy()
    expect(screen.getByText("MARKDOWN")).toBeTruthy()
    expect(screen.getByText("reports/daily.md")).toBeTruthy()
    expect(screen.getByText("1.0 KB")).toBeTruthy()
    expect(screen.getByText("12")).toBeTruthy()

    expect(screen.getByRole("heading", { name: "每日巡检报告" })).toBeTruthy()
    expect(screen.getByText("一切正常")).toBeTruthy()

    fireEvent.click(screen.getByRole("tab", { name: "源码" }))
    expect(screen.getByText("换行")).toBeTruthy()
    expect(screen.getByText(/# 每日巡检报告/)).toBeTruthy()
  })

  it("renders Content and Changes tabs when file_edit snippets exist", () => {
    const file = makeFile({
      path: "widgets/clock.json",
      fileName: "clock.json",
      extension: "json",
      language: "json",
      mimeType: "application/json; charset=utf-8",
      content: '{\n  "title": "New Clock"\n}\n',
      lineCount: 3,
    })
    const attachment = makeAttachment({
      id: "file:widgets/clock.json",
      action: "updated",
      entityId: "widgets/clock.json",
      title: "clock.json",
      snapshot: {
        edits: [
          { oldString: '"title": "Old Clock"', newString: '"title": "New Clock"' },
          { oldString: "", newString: '// appended note' },
        ],
      },
    })

    render(<FileInspectorView file={file} attachment={attachment} isZh={true} />)

    expect(screen.getByText("已更新")).toBeTruthy()
    expect(screen.getByRole("tab", { name: "文件内容" })).toBeTruthy()
    const changesTab = screen.getByRole("tab", { name: /本次变更/ })
    expect(changesTab).toBeTruthy()

    fireEvent.click(changesTab)
    expect(screen.getByTestId("file-inspector-changes")).toBeTruthy()
    expect(screen.getByText(/- "title": "Old Clock"/)).toBeTruthy()
    expect(screen.getByText(/\+ "title": "New Clock"/)).toBeTruthy()
    expect(screen.getByText("追加")).toBeTruthy()
    expect(screen.getByText(/\+ \/\/ appended note/)).toBeTruthy()
  })

  it("omits tab chrome for plain code files without edits", () => {
    const file = makeFile({
      path: "scripts/check.py",
      fileName: "check.py",
      extension: "py",
      language: "python",
      content: "print('ok')\n",
      lineCount: 1,
    })

    render(
      <FileInspectorView
        file={file}
        attachment={makeAttachment({ snapshot: {} })}
        isZh={true}
      />
    )

    expect(screen.queryByRole("tablist")).toBeNull()
    expect(screen.getByText(/print/)).toBeTruthy()
  })

  it("renders binary notice and truncated preview banner appropriately", () => {
    const { rerender } = render(
      <FileInspectorView
        file={makeFile({
          path: "assets/data.bin",
          fileName: "data.bin",
          extension: "bin",
          language: null,
          isBinary: true,
          lineCount: null,
          content: null,
        })}
        attachment={makeAttachment({ snapshot: {} })}
        isZh={true}
      />
    )

    expect(screen.getByText("二进制")).toBeTruthy()
    expect(screen.getByText(/二进制文件，不支持文本预览/)).toBeTruthy()

    rerender(
      <FileInspectorView
        file={makeFile({
          path: "logs/big.txt",
          fileName: "big.txt",
          extension: "txt",
          language: "plaintext",
          truncated: true,
          lineCount: 5000,
          content: "line 1\nline 2\n",
        })}
        attachment={makeAttachment({ snapshot: {} })}
        isZh={true}
      />
    )

    expect(screen.getByText("5000+")).toBeTruthy()
    expect(screen.getByText(/当前仅预览前 256.0 KB/)).toBeTruthy()
  })
})
