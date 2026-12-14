/**
 * Shared types and pure formatting helpers for the Settings → About tab.
 */

export interface GpuInfo {
  name: string
  vendor: string
  total_memory_mb: number | null
  driver_version: string | null
}

export interface ProcessInfo {
  pid: number
  memory_bytes: number
  virtual_memory_bytes: number
  cpu_usage?: number | null
  threads?: number | null
  uptime_secs: number
}

export interface DiskInfo {
  name: string
  mount: string
  total: number
  used: number
  available: number
}

export interface NetInfo {
  name: string
  ip: string
  mac: string
  rx_bytes: number
  tx_bytes: number
}

export interface SystemInfo {
  version: string
  uptime: number
  platform: string
  arch: string
  cpu_count: number
  total_memory: number
  used_memory: number
  free_memory: number
  available_memory: number
  cpu_usage: number
  cpu_temp_c?: number | null
  net_rx_kbps?: number | null
  net_tx_kbps?: number | null
  gpu_usage?: number | null
  gpu_memory_percent?: number | null
  gpus: GpuInfo[]
  disks: DiskInfo[]
  networks: NetInfo[]
  process?: ProcessInfo | null
  data_dir?: { path: string; bytes: number } | null
}

/**
 * Format byte counts with automatic B / KB / MB / GB / TB scaling.
 * Clamps non-finite or negative values to `"0 B"`.
 */
export function formatHumanBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B"
  if (bytes < 1024) return `${Math.round(bytes)} B`
  const units = ["KB", "MB", "GB", "TB"]
  let value = bytes / 1024
  let idx = 0
  while (value >= 1024 && idx < units.length - 1) {
    value /= 1024
    idx += 1
  }
  const decimals = value >= 100 ? 0 : value >= 10 ? 1 : 2
  return `${Number(value.toFixed(decimals))} ${units[idx]}`
}

/**
 * Compact duration string suitable for overview strips and diagnostic tables.
 */
export function formatUptimeCompact(seconds: number, runningLabel: string): string {
  if (!Number.isFinite(seconds) || seconds < 0) return runningLabel
  const total = Math.floor(seconds)
  const days = Math.floor(total / 86400)
  const hours = Math.floor((total % 86400) / 3600)
  const minutes = Math.floor((total % 3600) / 60)
  if (days > 0) return `${days}d ${hours}h`
  if (hours > 0) return `${hours}h ${minutes}m`
  if (minutes > 0) return `${minutes}m`
  return `<1m · ${runningLabel}`
}

/**
 * Strip any leading `"v"` for reliable version equality checks across API/update feeds.
 */
export function normalizeVersion(version?: string | null): string {
  if (!version) return ""
  return version.trim().replace(/^v+/i, "")
}

/**
 * Format a normalized display version badge (e.g. `"v1.5.0"` or `"---"`).
 */
export function formatVersionTag(version?: string | null): string {
  const norm = normalizeVersion(version)
  return norm ? `v${norm}` : "---"
}

/**
 * Build a concise multi-line plain-text diagnostic summary for clipboard export.
 */
export function buildDiagnosticsSummary(
  info: SystemInfo | null,
  versionTag: string,
): string {
  const lines: string[] = [`NeoMind ${versionTag}`]
  if (!info) return lines.join("\n")

  lines.push(`OS: ${info.platform} (${info.arch})`)
  lines.push(`Host Uptime: ${formatUptimeCompact(info.uptime, "running")}`)
  const cpuTemp =
    info.cpu_temp_c != null ? `, ${Math.round(info.cpu_temp_c)}°C` : ""
  lines.push(
    `CPU: ${info.cpu_count} cores (${Math.round(info.cpu_usage ?? 0)}%${cpuTemp})`,
  )
  lines.push(
    `Memory: ${formatHumanBytes(info.used_memory)} / ${formatHumanBytes(info.total_memory)} (${formatHumanBytes(info.available_memory)} free)`,
  )

  for (const gpu of info.gpus ?? []) {
    const vram =
      gpu.total_memory_mb != null
        ? `, ${(gpu.total_memory_mb / 1024).toFixed(1)} GB VRAM`
        : ""
    const driver = gpu.driver_version ? `, driver ${gpu.driver_version}` : ""
    lines.push(`GPU: ${gpu.name} (${gpu.vendor}${vram}${driver})`)
  }

  if (info.process) {
    const procParts = [
      `PID ${info.process.pid}`,
      `RSS ${formatHumanBytes(info.process.memory_bytes)}`,
    ]
    if (info.process.cpu_usage != null) {
      procParts.push(`CPU ${info.process.cpu_usage.toFixed(1)}%`)
    }
    if (info.process.threads != null) {
      procParts.push(`${info.process.threads} threads`)
    }
    procParts.push(`uptime ${formatUptimeCompact(info.process.uptime_secs, "running")}`)
    lines.push(`Process: ${procParts.join(" · ")}`)
  }

  if (info.data_dir) {
    lines.push(
      `Data Dir: ${formatHumanBytes(info.data_dir.bytes)} (${info.data_dir.path})`,
    )
  }

  return lines.join("\n")
}
