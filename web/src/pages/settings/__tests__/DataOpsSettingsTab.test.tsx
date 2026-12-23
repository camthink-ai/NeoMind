import { describe, expect, it, vi, beforeEach } from "vitest"
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react"

vi.mock("react-i18next", () => ({
  initReactI18next: { type: "3rdParty", init: () => {} },
  useTranslation: () => ({
    t: (key: string, params?: Record<string, unknown>) => {
      if (!params) return key
      if (key === "settings:telemetryStorageShardsCompact") {
        return `${params.count} shards`
      }
      if (key === "settings:telemetryStorageShards") {
        return `${params.count} weekly shards (${params.size}, ${params.range})`
      }
      if (key === "settings:telemetryStorageLegacy") {
        return `Legacy DB ${params.size}`
      }
      if (key === "settings:s3StatsSummary") {
        return `Uploaded ${params.count} objects (${params.size})`
      }
      return key
    },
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

describe("DataOpsSettingsTab telemetry storage stats", () => {
  beforeEach(() => {
    vi.clearAllMocks()
    mockApiGet.mockImplementation((path: string) => {
      if (path === "/settings/retention") {
        return Promise.resolve({
          enabled: true,
          interval_hours: 24,
          default_retention: 168,
          image_retention: 168,
          session_retention_hours: null,
          system_metrics_retention: 336,
          storage: {
            legacy_bytes: 2 * 1024 * 1024,
            shard_count: 3,
            shard_bytes: 512 * 1024,
            total_bytes: 2 * 1024 * 1024 + 512 * 1024,
            oldest_shard: "2026-W48",
            newest_shard: "2026-W50",
          },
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
          endpoint: null,
          region: "us-east-1",
          bucket: null,
          prefix: null,
          access_key_id: null,
          has_secret_access_key: false,
          secret_access_key_hint: null,
          force_path_style: true,
          delete_local_after_upload: true,
          local_grace_secs: 60,
          stats: { active: false, uploaded_count: 0, uploaded_bytes: 0, failed_count: 0 },
        })
      }
      if (path === "/settings/extension-market") {
        return Promise.resolve({ market_url: "", saved_url: null, default_url: "" })
      }
      return Promise.resolve({})
    })
  })

  it("renders weekly shard count, range, and legacy footprint in Data & Maintenance", async () => {
    render(<DataOpsSettingsTab />)

    await waitFor(() => {
      expect(screen.getByText("settings:telemetryStorage")).toBeInTheDocument()
    })
    expect(screen.getByText("2.5 MB")).toBeInTheDocument()
    expect(screen.getByText("3 shards")).toBeInTheDocument()
    expect(
      screen.getByTitle("3 weekly shards (512 KB, 2026-W48 – 2026-W50) · Legacy DB 2.0 MB"),
    ).toBeInTheDocument()
  })

  it("renders images storage, custom path, and low-disk watermark warning", async () => {
    mockApiGet.mockImplementation((path: string) => {
      if (path === "/settings/retention") {
        return Promise.resolve({
          enabled: true,
          interval_hours: 1,
          default_retention: 720,
          image_retention: 72,
          session_retention_hours: null,
          system_metrics_retention: 336,
          max_images_mb: 2048,
          max_telemetry_mb: 1024,
          min_free_disk_percent: 15,
          storage: {
            legacy_bytes: 0,
            shard_count: 1,
            shard_bytes: 1024 * 1024,
            total_bytes: 1024 * 1024,
            oldest_shard: "2026-W50",
            newest_shard: "2026-W50",
          },
          images_storage: {
            path: "/mnt/ssd/cam-images",
            custom_dir: true,
            total_bytes: 4 * 1024 * 1024,
            file_count: 12,
          },
          disk: {
            mount: "/",
            total_bytes: 64 * 1024 * 1024 * 1024,
            available_bytes: 6 * 1024 * 1024 * 1024,
            used_bytes: 58 * 1024 * 1024 * 1024,
            free_percent: 9.4,
            below_watermark: true,
          },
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
          endpoint: null,
          region: "us-east-1",
          bucket: null,
          prefix: null,
          access_key_id: null,
          has_secret_access_key: false,
          secret_access_key_hint: null,
          force_path_style: true,
          delete_local_after_upload: true,
          local_grace_secs: 60,
          stats: { active: false, uploaded_count: 0, uploaded_bytes: 0, failed_count: 0 },
        })
      }
      return Promise.resolve({})
    })

    render(<DataOpsSettingsTab />)

    await waitFor(() => {
      expect(screen.getByText("settings:imagesStorage")).toBeInTheDocument()
    })
    expect(screen.getByTitle("/mnt/ssd/cam-images")).toBeInTheDocument()
    expect(screen.getByText("4.0 MB")).toBeInTheDocument()
    expect(screen.getByText("settings:diskSpace")).toBeInTheDocument()
    expect(screen.getByText("settings:diskBelowWatermark")).toBeInTheDocument()
  })

  it("renders S3 image storage section with masked secret and upload stats", async () => {
    mockApiGet.mockImplementation((path: string) => {
      if (path === "/settings/retention") {
        return Promise.resolve({
          enabled: true,
          interval_hours: 1,
          default_retention: 720,
          image_retention: 72,
          session_retention_hours: null,
          system_metrics_retention: 336,
        })
      }
      if (path === "/settings/image-storage") {
        return Promise.resolve({
          enabled: true,
          endpoint: "http://192.168.1.10:9000",
          region: "us-east-1",
          bucket: "edge-imgs",
          prefix: "box-01",
          access_key_id: "minioadmin",
          has_secret_access_key: true,
          secret_access_key_hint: "••••1234",
          force_path_style: true,
          delete_local_after_upload: true,
          local_grace_secs: 60,
          stats: {
            active: true,
            uploaded_count: 42,
            uploaded_bytes: 2 * 1024 * 1024,
            failed_count: 0,
          },
        })
      }
      if (path === "/settings/backup-config") {
        return Promise.resolve({ enabled: false, interval_secs: 86400, keep: 3 })
      }
      if (path === "/settings/backups") {
        return Promise.resolve({ backups: [] })
      }
      return Promise.resolve({})
    })

    render(<DataOpsSettingsTab />)

    await waitFor(() => {
      expect(screen.getByText("settings:s3ImageStorage")).toBeInTheDocument()
    })
    expect(screen.getByDisplayValue("http://192.168.1.10:9000")).toBeInTheDocument()
    expect(screen.getByDisplayValue("edge-imgs")).toBeInTheDocument()
    expect(screen.getByPlaceholderText("••••1234")).toBeInTheDocument()
    expect(screen.getByText("Uploaded 42 objects (2.0 MB)")).toBeInTheDocument()
  })

  it("allows clearing a saved S3 secret key explicitly on save", async () => {
    const savedConfig = {
      enabled: false,
      endpoint: "http://192.168.1.10:9000",
      region: "us-east-1",
      bucket: "edge-imgs",
      prefix: "box-01",
      access_key_id: "minioadmin",
      has_secret_access_key: true,
      secret_access_key_hint: "••••1234",
      force_path_style: true,
      delete_local_after_upload: true,
      local_grace_secs: 60,
      stats: { active: false, uploaded_count: 0, uploaded_bytes: 0, failed_count: 0 },
    }
    mockApiGet.mockImplementation((path: string) => {
      if (path === "/settings/retention") {
        return Promise.resolve({
          enabled: true,
          interval_hours: 1,
          default_retention: 720,
          image_retention: 72,
          session_retention_hours: null,
          system_metrics_retention: 336,
        })
      }
      if (path === "/settings/image-storage") {
        return Promise.resolve(savedConfig)
      }
      if (path === "/settings/backup-config") {
        return Promise.resolve({ enabled: false, interval_secs: 86400, keep: 3 })
      }
      if (path === "/settings/backups") {
        return Promise.resolve({ backups: [] })
      }
      return Promise.resolve({})
    })
    mockApiPut.mockResolvedValue({
      ...savedConfig,
      has_secret_access_key: false,
      secret_access_key_hint: null,
    })

    render(<DataOpsSettingsTab />)

    await waitFor(() => {
      expect(screen.getByText("settings:s3SecretKeyClear")).toBeInTheDocument()
    })
    fireEvent.click(screen.getByText("settings:s3SecretKeyClear"))
    expect(screen.getByText("settings:s3SecretKeyWillClear")).toBeInTheDocument()

    const s3Section = screen.getByText("settings:s3ImageStorage").closest("section")
    expect(s3Section).not.toBeNull()
    const saveButton = Array.from(s3Section!.querySelectorAll("button")).find(
      (btn) => btn.textContent?.trim() === "common:save",
    )
    expect(saveButton).toBeDefined()
    fireEvent.click(saveButton!)

    await waitFor(() => {
      expect(mockApiPut).toHaveBeenCalledWith(
        "/settings/image-storage",
        expect.objectContaining({ secret_access_key: "" }),
      )
    })
  })

  it("hides watermark warning when disabled and flags separate images partition breaches", async () => {
    mockApiGet.mockImplementation((path: string) => {
      if (path === "/settings/retention") {
        return Promise.resolve({
          enabled: true,
          interval_hours: 1,
          default_retention: 720,
          image_retention: 72,
          session_retention_hours: null,
          system_metrics_retention: 336,
          min_free_disk_percent: null,
          disk: {
            mount: "/",
            total_bytes: 64 * 1024 * 1024 * 1024,
            available_bytes: 6 * 1024 * 1024 * 1024,
            used_bytes: 58 * 1024 * 1024 * 1024,
            free_percent: 9.4,
            below_watermark: true,
          },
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
      return Promise.resolve({})
    })

    const { unmount } = render(<DataOpsSettingsTab />)
    await waitFor(() => {
      expect(screen.getByText("settings:diskSpace")).toBeInTheDocument()
    })
    expect(screen.queryByText("settings:diskBelowWatermark")).not.toBeInTheDocument()
    unmount()

    mockApiGet.mockImplementation((path: string) => {
      if (path === "/settings/retention") {
        return Promise.resolve({
          enabled: true,
          interval_hours: 1,
          default_retention: 720,
          image_retention: 72,
          session_retention_hours: null,
          system_metrics_retention: 336,
          min_free_disk_percent: 15,
          disk: {
            mount: "/",
            total_bytes: 64 * 1024 * 1024 * 1024,
            available_bytes: 32 * 1024 * 1024 * 1024,
            used_bytes: 32 * 1024 * 1024 * 1024,
            free_percent: 50.0,
            below_watermark: false,
          },
          images_disk: {
            mount: "/mnt/ssd",
            total_bytes: 64 * 1024 * 1024 * 1024,
            available_bytes: 4 * 1024 * 1024 * 1024,
            used_bytes: 60 * 1024 * 1024 * 1024,
            free_percent: 6.3,
            below_watermark: true,
          },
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
      return Promise.resolve({})
    })

    render(<DataOpsSettingsTab />)
    await waitFor(() => {
      expect(screen.getByText(/settings:diskBelowWatermark/)).toBeInTheDocument()
    })
    expect(screen.getByText(/\/mnt\/ssd 6\.3%/)).toBeInTheDocument()
  })

  it("renders marketplace preset selector with footer URL preview and custom URL row when custom", async () => {
    const presets = [
      { id: "default", url: "https://extensions.neomind.dev/public", is_default: true },
      { id: "cn-mirror", url: "https://ghfast.top/https://raw.githubusercontent.com/camthink-ai/NeoMind-Extensions" },
      { id: "legacy-github", url: "https://raw.githubusercontent.com/camthink-ai/NeoMind-Extensions" },
    ]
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
        return Promise.resolve({
          market_url: "https://extensions.neomind.dev/public",
          saved_url: null,
          default_url: "https://extensions.neomind.dev/public",
          presets,
        })
      }
      return Promise.resolve({})
    })

    const { unmount } = render(<DataOpsSettingsTab />)
    await waitFor(() => {
      expect(screen.getByText("settings:marketSource")).toBeInTheDocument()
    })
    expect(screen.getByText("settings:marketSourceDefault")).toBeInTheDocument()
    expect(screen.getByText("https://extensions.neomind.dev/public")).toBeInTheDocument()
    expect(screen.queryByText("settings:marketSourceCustomUrl")).not.toBeInTheDocument()
    unmount()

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
        return Promise.resolve({
          market_url: "https://1.2.3.4/public",
          saved_url: "https://1.2.3.4/public",
          default_url: "https://extensions.neomind.dev/public",
          presets,
        })
      }
      return Promise.resolve({})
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
        return Promise.resolve({
          market_url: "https://old.example.com/public",
          saved_url: "https://old.example.com/public",
          default_url: "https://extensions.neomind.dev/public",
          presets,
        })
      }
      return Promise.resolve({})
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
