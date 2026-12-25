import { describe, expect, it, vi, beforeEach } from "vitest"
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react"

vi.mock("react-i18next", () => ({
  initReactI18next: { type: "3rdParty", init: () => {} },
  useTranslation: () => ({
    t: (key: string) => key,
  }),
}))

const mockApiGet = vi.fn()
const mockApiPost = vi.fn()
const mockApiPut = vi.fn()

vi.mock("@/lib/api", () => ({
  api: {
    get: (...args: unknown[]) => mockApiGet(...args),
    post: (...args: unknown[]) => mockApiPost(...args),
    put: (...args: unknown[]) => mockApiPut(...args),
    downloadLogs: vi.fn(),
  },
}))

vi.mock("@/store", () => ({
  useStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({ user: { role: "admin" } }),
}))

vi.mock("@/hooks/use-toast", () => ({
  useToast: () => ({ toast: vi.fn() }),
}))

vi.mock("@/hooks/useErrorHandler", () => ({
  useErrorHandler: () => ({ handleError: vi.fn(), showSuccess: vi.fn() }),
}))

import { DataOpsSettingsTab } from "../DataOpsSettingsTab"
import { ApiError } from "@/lib/api/client"

function mockBaseEndpoints(market: unknown) {
  mockApiGet.mockImplementation((path: string) => {
    if (path === "/settings/retention") {
      return Promise.resolve({
        enabled: true,
        interval_hours: 24,
        default_retention: 168,
        image_retention: 168,
        session_retention_hours: null,
        system_metrics_retention: 336,
      })
    }
    if (path === "/settings/backup-config") {
      return Promise.resolve({ enabled: false, interval_secs: 86400, keep: 3 })
    }
    if (path === "/settings/backups") {
      return Promise.resolve({ backups: [] })
    }
    if (path === "/settings/image-storage") {
      return Promise.resolve({
        enabled: false,
        region: "us-east-1",
        has_secret_access_key: false,
        force_path_style: true,
        delete_local_after_upload: true,
        local_grace_secs: 60,
      })
    }
    if (path === "/settings/market") {
      return Promise.resolve(market)
    }
    return Promise.resolve({})
  })
}

describe("DataOpsSettingsTab marketplace source settings", () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it("renders marketplace preset selector with footer URL preview and custom URL row when custom", async () => {
    const presets = [
      { id: "default", url: "https://extensions.neomind.dev/public", is_default: true },
      { id: "cn-mirror", url: "https://ghfast.top/https://raw.githubusercontent.com/camthink-ai/NeoMind-Extensions" },
      { id: "legacy-github", url: "https://raw.githubusercontent.com/camthink-ai/NeoMind-Extensions" },
    ]
    mockBaseEndpoints({
      market_url: "https://extensions.neomind.dev/public",
      saved_url: null,
      default_url: "https://extensions.neomind.dev/public",
      presets,
    })

    const { unmount } = render(<DataOpsSettingsTab />)
    await waitFor(() => {
      expect(screen.getByText("settings:marketSource")).toBeInTheDocument()
    })
    expect(screen.getByText("settings:marketSourceDefault")).toBeInTheDocument()
    expect(screen.getByText("https://extensions.neomind.dev/public")).toBeInTheDocument()
    expect(screen.queryByText("settings:marketSourceCustomUrl")).not.toBeInTheDocument()
    unmount()

    mockBaseEndpoints({
      market_url: "https://1.2.3.4/public",
      saved_url: "https://1.2.3.4/public",
      default_url: "https://extensions.neomind.dev/public",
      presets,
    })

    render(<DataOpsSettingsTab />)
    await waitFor(() => {
      expect(screen.getByText("settings:marketSourceCustomUrl")).toBeInTheDocument()
    })
    expect(screen.getByDisplayValue("https://1.2.3.4/public")).toBeInTheDocument()
    expect(screen.getByText("settings:marketSourceCustom")).toBeInTheDocument()
  })

  it("validates custom market URL format, tests connectivity, and offers force-save on probe failure", async () => {
    const presets = [
      { id: "default", url: "https://extensions.neomind.dev/public", is_default: true },
    ]
    mockBaseEndpoints({
      market_url: "https://old.example.com/public",
      saved_url: "https://old.example.com/public",
      default_url: "https://extensions.neomind.dev/public",
      presets,
    })

    render(<DataOpsSettingsTab />)
    await waitFor(() => {
      expect(screen.getByDisplayValue("https://old.example.com/public")).toBeInTheDocument()
    })

    const marketHeading = screen.getByText("settings:marketSource")
    const marketSection = marketHeading.closest("section")!
    const input = within(marketSection).getByDisplayValue("https://old.example.com/public")
    const testBtn = within(marketSection).getByRole("button", { name: "settings:marketSourceTestConnection" })
    const saveBtn = within(marketSection).getByRole("button", { name: "common:save" })

    // Invalid URL format (including query/fragment/userinfo) shows inline error and disables Test & Save
    for (const invalidUrl of [
      "not-a-url",
      "https://new.example.com/public?foo=1",
      "https://new.example.com/public#frag",
      "https://user:pass@new.example.com/public",
    ]) {
      fireEvent.change(input, { target: { value: invalidUrl } })
      expect(screen.getByText("settings:marketSourceInvalidUrl")).toBeInTheDocument()
      expect(testBtn).toBeDisabled()
      expect(saveBtn).toBeDisabled()
    }

    // Valid URL enables Test & Save; test pass renders feedback
    fireEvent.change(input, { target: { value: "https://new.example.com/public" } })
    expect(screen.queryByText("settings:marketSourceInvalidUrl")).not.toBeInTheDocument()
    expect(testBtn).not.toBeDisabled()
    expect(saveBtn).not.toBeDisabled()

    mockApiPost.mockResolvedValueOnce({
      ok: true,
      market_url: "https://new.example.com/public",
      index_url: "https://new.example.com/public/main/extensions/index.json",
      latency_ms: 42,
      extension_count: 4,
      message: "Connected",
    })
    fireEvent.click(testBtn)
    await waitFor(() => {
      expect(mockApiPost).toHaveBeenCalledWith(
        "/settings/market/test",
        { market_url: "https://new.example.com/public" },
        { skipErrorToast: true },
      )
      expect(screen.getByText("settings:marketSourceTestPass")).toBeInTheDocument()
    })

    // Empty extension list renders warning state
    mockApiPost.mockResolvedValueOnce({
      ok: true,
      market_url: "https://new.example.com/public",
      index_url: "https://new.example.com/public/main/extensions/index.json",
      latency_ms: 35,
      extension_count: 0,
      message: "Connected, but marketplace returned 0 extensions",
    })
    fireEvent.click(testBtn)
    await waitFor(() => {
      expect(screen.getByText("settings:marketSourceTestEmpty")).toBeInTheDocument()
    })

    // Failed test (not_found) on dirty URL reveals force-save directly
    mockApiPost.mockResolvedValueOnce({
      ok: false,
      market_url: "https://new.example.com/public",
      index_url: "https://new.example.com/public/main/extensions/index.json",
      latency_ms: 18,
      error_code: "not_found",
      message: "Not found",
    })
    fireEvent.click(testBtn)
    await waitFor(() => {
      expect(screen.getByText("settings:marketSourceTestFail")).toBeInTheDocument()
      expect(screen.getByRole("button", { name: "settings:marketSourceForceSave" })).toBeInTheDocument()
    })

    // SSRF-blocked test must NOT reveal force-save
    mockApiPost.mockResolvedValueOnce({
      ok: false,
      market_url: "https://new.example.com/public",
      index_url: "https://new.example.com/public/main/extensions/index.json",
      latency_ms: 12,
      error_code: "ssrf_blocked",
      message: "Blocked",
    })
    fireEvent.click(testBtn)
    await waitFor(() => {
      expect(screen.getByText("settings:marketSourceTestFail")).toBeInTheDocument()
      expect(screen.queryByRole("button", { name: "settings:marketSourceForceSave" })).not.toBeInTheDocument()
    })

    // Changing input while test is pending discards the stale response
    let resolveStale!: (value: unknown) => void
    mockApiPost.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveStale = resolve
        }),
    )
    fireEvent.click(testBtn)
    fireEvent.change(input, { target: { value: "https://latest.example.com/public" } })
    resolveStale({
      ok: true,
      market_url: "https://new.example.com/public",
      index_url: "https://new.example.com/public/main/extensions/index.json",
      latency_ms: 9,
      extension_count: 7,
      message: "Connected",
    })
    await Promise.resolve()
    expect(screen.queryByText("settings:marketSourceTestPass")).not.toBeInTheDocument()

    // Save probe failure reveals force-save button, which retries with skip_verify: true
    mockApiPut.mockRejectedValueOnce(
      new ApiError("HTTP 404 not found", 400, { code: "MARKET_PROBE_FAILED" }),
    )
    fireEvent.click(saveBtn)
    await waitFor(() => {
      expect(screen.getByText("settings:marketSourceTestFail")).toBeInTheDocument()
      expect(screen.getByRole("button", { name: "settings:marketSourceForceSave" })).toBeInTheDocument()
    })

    mockApiPut.mockResolvedValueOnce({
      market_url: "https://latest.example.com/public",
      saved_url: "https://latest.example.com/public",
      verified: false,
    })
    fireEvent.click(screen.getByRole("button", { name: "settings:marketSourceForceSave" }))
    await waitFor(() => {
      expect(mockApiPut).toHaveBeenLastCalledWith(
        "/settings/market",
        { market_url: "https://latest.example.com/public", skip_verify: true },
        { skipErrorToast: true },
      )
    })
  })
})
