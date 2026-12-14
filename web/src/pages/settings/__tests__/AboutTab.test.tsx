import { describe, expect, it, vi, beforeEach } from "vitest"
import { fireEvent, render, screen, waitFor } from "@testing-library/react"
import {
  buildDiagnosticsSummary,
  formatHumanBytes,
  formatUptimeCompact,
  normalizeVersion,
} from "../aboutUtils"

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, fallback?: string) =>
      typeof fallback === "string" ? fallback : key,
  }),
}))

const mockGetSystemStats = vi.fn()
const mockRefreshDataDirUsage = vi.fn()
const mockCheckUpdate = vi.fn()
const mockShowSuccess = vi.fn()
const mockSetUpdateDialogOpen = vi.fn()
const mockSetServerUpgradeDialogOpen = vi.fn()

let mockStoreState: Record<string, unknown> = {}

vi.mock("@/lib/api", () => ({
  api: {
    getSystemStats: (...args: unknown[]) => mockGetSystemStats(...args),
    refreshDataDirUsage: (...args: unknown[]) => mockRefreshDataDirUsage(...args),
  },
  isTauriEnv: () => false,
}))

vi.mock("@/hooks/useErrorHandler", () => ({
  useErrorHandler: () => ({
    handleError: vi.fn(),
    showSuccess: mockShowSuccess,
  }),
}))

vi.mock("@/hooks/useUpdateCheck", () => ({
  useUpdateCheck: () => ({
    checkUpdate: mockCheckUpdate,
    getAppVersion: vi.fn().mockResolvedValue("1.5.0"),
  }),
}))

vi.mock("@/store", () => ({
  useAppStore: (selector?: (s: Record<string, unknown>) => unknown) =>
    selector ? selector(mockStoreState) : mockStoreState,
}))

import { AboutTab } from "../AboutTab"

describe("aboutUtils", () => {
  it("formats byte sizes across B, KB, MB, GB, TB without 0.00 GB underflow", () => {
    expect(formatHumanBytes(0)).toBe("0 B")
    expect(formatHumanBytes(-12)).toBe("0 B")
    expect(formatHumanBytes(512)).toBe("512 B")
    expect(formatHumanBytes(512 * 1024)).toBe("512 KB")
    expect(formatHumanBytes(12.5 * 1024 * 1024)).toBe("12.5 MB")
    expect(formatHumanBytes(4 * 1024 * 1024 * 1024)).toBe("4 GB")
    expect(formatHumanBytes(2 * 1024 * 1024 * 1024 * 1024)).toBe("2 TB")
  })

  it("normalizes version tags and formats compact uptime", () => {
    expect(normalizeVersion("v1.5.0")).toBe("1.5.0")
    expect(normalizeVersion("1.5.0")).toBe("1.5.0")
    expect(formatUptimeCompact(90061, "running")).toBe("1d 1h")
    expect(formatUptimeCompact(3720, "running")).toBe("1h 2m")
    expect(formatUptimeCompact(30, "running")).toBe("<1m · running")
  })

  it("builds a complete multi-line diagnostics summary", () => {
    const text = buildDiagnosticsSummary(
      {
        version: "1.5.0",
        uptime: 7200,
        platform: "linux",
        arch: "aarch64",
        cpu_count: 8,
        cpu_usage: 24.4,
        cpu_temp_c: 51.8,
        total_memory: 8 * 1024 * 1024 * 1024,
        used_memory: 3 * 1024 * 1024 * 1024,
        free_memory: 5 * 1024 * 1024 * 1024,
        available_memory: 5 * 1024 * 1024 * 1024,
        gpus: [
          {
            name: "RK3588 NPU",
            vendor: "Rockchip",
            total_memory_mb: 2048,
            driver_version: "0.9.8",
          },
        ],
        disks: [],
        networks: [],
        process: {
          pid: 4242,
          memory_bytes: 128 * 1024 * 1024,
          virtual_memory_bytes: 512 * 1024 * 1024,
          cpu_usage: 12.3,
          threads: 16,
          uptime_secs: 3600,
        },
        data_dir: {
          path: "/var/lib/neomind",
          bytes: 256 * 1024 * 1024,
        },
      },
      "v1.5.0",
    )

    expect(text).toContain("NeoMind v1.5.0")
    expect(text).toContain("OS: linux (aarch64)")
    expect(text).toContain("CPU: 8 cores (24%, 52°C)")
    expect(text).toContain("GPU: RK3588 NPU (Rockchip, 2.0 GB VRAM, driver 0.9.8)")
    expect(text).toContain("PID 4242 · RSS 128 MB · CPU 12.3% · 16 threads")
    expect(text).toContain("Data Dir: 256 MB (/var/lib/neomind)")
  })
})

describe("AboutTab", () => {
  beforeEach(() => {
    vi.clearAllMocks()
    mockStoreState = {
      user: { role: "admin" },
      updateInfo: null,
      setUpdateDialogOpen: mockSetUpdateDialogOpen,
      setServerUpgradeDialogOpen: mockSetServerUpgradeDialogOpen,
    }
    mockGetSystemStats.mockResolvedValue({
      version: "1.5.0",
      uptime: 5400,
      platform: "macos",
      arch: "aarch64",
      cpu_count: 10,
      cpu_usage: 18,
      cpu_temp_c: 48.2,
      total_memory: 16 * 1024 * 1024 * 1024,
      used_memory: 8 * 1024 * 1024 * 1024,
      free_memory: 8 * 1024 * 1024 * 1024,
      available_memory: 8 * 1024 * 1024 * 1024,
      gpus: [
        {
          name: "Apple M4",
          vendor: "Apple",
          total_memory_mb: 16384,
          driver_version: null,
        },
      ],
      disks: [
        {
          name: "Macintosh HD",
          mount: "/",
          total: 500 * 1024 * 1024 * 1024,
          used: 200 * 1024 * 1024 * 1024,
          available: 300 * 1024 * 1024 * 1024,
        },
      ],
      networks: [
        {
          name: "en0",
          ip: "192.168.1.25",
          mac: "00:11:22:33:44:55",
          rx_bytes: 512 * 1024,
          tx_bytes: 2 * 1024 * 1024,
        },
      ],
      process: {
        pid: 888,
        memory_bytes: 96 * 1024 * 1024,
        virtual_memory_bytes: 400 * 1024 * 1024,
        cpu_usage: 6.5,
        threads: 12,
        uptime_secs: 600,
      },
      data_dir: {
        path: "/Users/test/NeoMind/data",
        bytes: 12.5 * 1024 * 1024,
      },
    })
  })

  it("renders version, human-scaled metrics, temperature, PID, and copies diagnostics", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    })

    render(<AboutTab />)

    await waitFor(() => {
      expect(screen.getByText("v1.5.0")).toBeInTheDocument()
    })
    expect(screen.getByText("48°C")).toBeInTheDocument()
    expect(screen.getByText("512 KB")).toBeInTheDocument()
    expect(screen.getByText("12.5 MB")).toBeInTheDocument()
    expect(screen.getByText("PID 888 · 12 settings:threads")).toBeInTheDocument()

    fireEvent.click(screen.getByRole("button", { name: "settings:copySystemInfo" }))
    await waitFor(() => {
      expect(writeText).toHaveBeenCalledTimes(1)
    })
    expect(writeText.mock.calls[0][0]).toContain("NeoMind v1.5.0")
    expect(mockShowSuccess).toHaveBeenCalledWith("settings:systemInfoCopied")
  })

  it("normalizes v-prefix when comparing available update version without changing label", async () => {
    mockStoreState.updateInfo = {
      available: true,
      version: "v1.5.0",
    }

    render(<AboutTab />)
    await waitFor(() => {
      expect(screen.getByText("v1.5.0")).toBeInTheDocument()
    })
    // Same version even with `v` prefix mismatch keeps steady label and never shows "Update Now"
    expect(screen.getByText("settings:checkForUpdates")).toBeInTheDocument()
    expect(screen.queryByText(/settings:updateNow/)).not.toBeInTheDocument()
  })

  it("keeps Check for Updates label stable while check is pending (no width flicker)", async () => {
    let resolveCheck!: () => void
    mockCheckUpdate.mockImplementation(
      () =>
        new Promise<void>((resolve) => {
          resolveCheck = resolve
        }),
    )

    render(<AboutTab />)
    await waitFor(() => {
      expect(screen.getByText("v1.5.0")).toBeInTheDocument()
    })

    const btn = screen.getByRole("button", { name: "settings:checkForUpdates" })
    fireEvent.click(btn)

    await waitFor(() => {
      expect(btn).toHaveAttribute("aria-busy", "true")
    })
    expect(btn).toHaveTextContent("settings:checkForUpdates")

    resolveCheck()
    await waitFor(() => {
      expect(btn).toHaveAttribute("aria-busy", "false")
    })
    expect(btn).toHaveTextContent("settings:checkForUpdates")
  })

  it("opens server upgrade dialog when a newer version is available", async () => {
    mockStoreState.updateInfo = {
      available: true,
      version: "1.5.1",
    }

    render(<AboutTab />)
    await waitFor(() => {
      expect(screen.getByText("v1.5.0")).toBeInTheDocument()
    })
    const btn = screen.getByRole("button", {
      name: /settings:updateNow · v1\.5\.1/,
    })
    fireEvent.click(btn)
    expect(mockSetServerUpgradeDialogOpen).toHaveBeenCalledWith(true)
  })
})
