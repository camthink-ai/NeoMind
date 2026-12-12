import { describe, expect, it, vi, beforeEach } from "vitest"
import { render, screen, waitFor } from "@testing-library/react"

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, params?: Record<string, unknown>) => {
      if (!params) return key
      if (key === "settings:telemetryStorageShards") {
        return `${params.count} weekly shards (${params.size}, ${params.range})`
      }
      if (key === "settings:telemetryStorageLegacy") {
        return `Legacy DB ${params.size}`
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
    expect(
      screen.getByText("3 weekly shards (512 KB, 2026-W48 – 2026-W50) · Legacy DB 2.0 MB"),
    ).toBeInTheDocument()
  })
})
