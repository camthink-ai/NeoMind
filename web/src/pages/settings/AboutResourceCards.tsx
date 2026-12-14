import type { ReactNode } from "react"
import { useTranslation } from "react-i18next"
import type { LucideIcon } from "lucide-react"
import {
  Cpu,
  HardDrive,
  Monitor,
  Download,
  Upload,
  Wifi,
  ExternalLink,
  RefreshCw,
  Copy,
} from "lucide-react"
import { Skeleton } from "@/components/ui/skeleton"
import { cn } from "@/lib/utils"
import {
  formatHumanBytes,
  formatUptimeCompact,
  type SystemInfo,
} from "./aboutUtils"
import { settingsGroup, settingsSectionTitle } from "./SettingsRow"

function clampPct(pct: number): number {
  if (!Number.isFinite(pct)) return 0
  return Math.max(0, Math.min(100, Math.round(pct)))
}

function progressTone(pct: number): string {
  if (pct >= 90) return "bg-destructive"
  if (pct >= 75) return "bg-amber-500"
  return "bg-foreground"
}

export function ResourceGaugeCard({
  icon: Icon,
  label,
  pct,
  badge,
  sub,
  rightLabel,
  rightValue,
}: {
  icon: LucideIcon
  label: string
  pct: number
  badge?: string
  sub?: string
  rightLabel?: string
  rightValue?: string
}) {
  const clamped = clampPct(pct)
  return (
    <div className="min-w-0 rounded-xl border border-border bg-card p-4 space-y-2.5">
      <div className="flex min-w-0 items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground">
          <Icon className="h-3.5 w-3.5 shrink-0" />
          <span className="truncate font-medium" title={label}>
            {label}
          </span>
        </div>
        {badge && (
          <span className="shrink-0 rounded-md bg-muted px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">
            {badge}
          </span>
        )}
      </div>

      <div className="flex min-w-0 items-end justify-between gap-3">
        <div className="min-w-0 space-y-0.5">
          <div className="font-mono text-xl font-semibold leading-none tabular-nums">
            {clamped}
            <span className="ml-0.5 text-sm font-normal text-muted-foreground">%</span>
          </div>
          {sub && (
            <div className="truncate text-xs text-muted-foreground tabular-nums">
              {sub}
            </div>
          )}
        </div>
        {rightLabel && rightValue && (
          <div className="shrink-0 text-right">
            <div className="text-[11px] text-muted-foreground">{rightLabel}</div>
            <div className="font-mono text-xs font-medium tabular-nums">
              {rightValue}
            </div>
          </div>
        )}
      </div>

      <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted">
        <div
          className={cn("h-full rounded-full transition-all duration-500", progressTone(clamped))}
          style={{ width: `${clamped}%` }}
        />
      </div>
    </div>
  )
}

function DetailRow({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex min-w-0 items-center justify-between gap-4 py-3">
      <span className="shrink-0 text-sm text-muted-foreground">{label}</span>
      <div className="min-w-0 flex-1 text-right text-sm">{children}</div>
    </div>
  )
}

function ExternalLinkRow({ href, text }: { href: string; text: string }) {
  return (
    <a
      href={href}
      target="_blank"
      rel="noopener noreferrer"
      className="inline-flex max-w-full min-w-0 items-center gap-1.5 font-mono text-sm text-foreground transition-colors hover:underline"
    >
      <span className="min-w-0 truncate">{text}</span>
      <ExternalLink className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
    </a>
  )
}

export function AboutSkeleton() {
  return (
    <div className="space-y-4">
      <div className="rounded-xl border border-border bg-card p-5 space-y-3">
        <Skeleton className="h-6 w-36" />
        <Skeleton className="h-4 w-72 max-w-full" />
        <div className="grid grid-cols-2 sm:grid-cols-4 gap-3 pt-2">
          {Array.from({ length: 4 }).map((_, i) => (
            <Skeleton key={i} className="h-10 rounded-lg" />
          ))}
        </div>
      </div>
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        {Array.from({ length: 2 }).map((_, i) => (
          <div key={i} className="rounded-xl border border-border bg-card p-4 space-y-2.5">
            <Skeleton className="h-3.5 w-20" />
            <Skeleton className="h-6 w-16" />
            <Skeleton className="h-1.5 w-full rounded-full" />
          </div>
        ))}
      </div>
    </div>
  )
}

export function HostResourcesSection({ info }: { info: SystemInfo }) {
  const { t } = useTranslation(["common", "settings"])
  const memPct =
    info.total_memory > 0 ? (info.used_memory / info.total_memory) * 100 : 0
  const cpuTempBadge =
    info.cpu_temp_c != null ? `${Math.round(info.cpu_temp_c)}°C` : undefined

  return (
    <section>
      <h3 className={settingsSectionTitle}>{t("settings:hostResources")}</h3>
      <div className="space-y-3">
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <ResourceGaugeCard
            icon={Cpu}
            label={t("settings:cpu", "CPU")}
            pct={info.cpu_usage ?? 0}
            badge={cpuTempBadge}
            sub={`${info.cpu_count} ${t("settings:cores")}`}
          />
          <ResourceGaugeCard
            icon={HardDrive}
            label={t("settings:memory")}
            pct={memPct}
            sub={`${formatHumanBytes(info.used_memory)} / ${formatHumanBytes(info.total_memory)}`}
            rightLabel={t("settings:availableMemory")}
            rightValue={formatHumanBytes(info.available_memory)}
          />
          {(info.disks ?? []).map((disk, idx) => (
            <ResourceGaugeCard
              key={`disk-${idx}-${disk.mount}`}
              icon={HardDrive}
              label={disk.mount || disk.name || t("settings:disk", "Disk")}
              pct={disk.total > 0 ? (disk.used / disk.total) * 100 : 0}
              sub={`${formatHumanBytes(disk.used)} / ${formatHumanBytes(disk.total)}`}
              rightLabel={t("settings:free", "free")}
              rightValue={formatHumanBytes(disk.available)}
            />
          ))}
        </div>

        {(info.gpus ?? []).length > 0 && (
          <div className={cn(settingsGroup, "divide-y divide-glass-border")}>
            {info.gpus.map((gpu, idx) => {
              const gpuPct =
                info.gpu_usage != null ? clampPct(info.gpu_usage) : null
              return (
                <div
                  key={`${gpu.name}-${idx}`}
                  className="flex min-w-0 items-center justify-between gap-3 py-3"
                >
                  <div className="flex min-w-0 items-center gap-3">
                    <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-muted text-foreground">
                      <Monitor className="h-4 w-4" />
                    </div>
                    <div className="min-w-0">
                      <div className="truncate text-sm font-medium">{gpu.name}</div>
                      <div className="truncate font-mono text-xs text-muted-foreground">
                        {gpu.vendor}
                        {gpu.driver_version
                          ? ` · ${t("settings:gpuDriver")} ${gpu.driver_version}`
                          : ""}
                      </div>
                    </div>
                  </div>
                  <div className="shrink-0 text-right font-mono tabular-nums">
                    {gpu.total_memory_mb != null && (
                      <div className="text-sm font-semibold">
                        {(gpu.total_memory_mb / 1024).toFixed(1)} GB VRAM
                      </div>
                    )}
                    {gpuPct != null && (
                      <div className="text-xs text-muted-foreground">{gpuPct}%</div>
                    )}
                  </div>
                </div>
              )
            })}
          </div>
        )}

        {(info.networks ?? []).length > 0 && (
          <div className="rounded-xl border border-border bg-card p-4">
            <div className="flex items-center justify-between gap-2 border-b border-glass-border pb-2.5 text-xs text-muted-foreground">
              <span className="inline-flex items-center gap-1.5 font-medium">
                <Wifi className="h-3.5 w-3.5" />
                {t("settings:network", "Network")}
              </span>
              {info.net_rx_kbps != null && info.net_tx_kbps != null && (
                <span className="font-mono tabular-nums">
                  ↓ {info.net_rx_kbps.toFixed(1)} KB/s · ↑ {info.net_tx_kbps.toFixed(1)} KB/s
                </span>
              )}
            </div>
            <div className="divide-y divide-glass-border">
              {info.networks.map((net, idx) => (
                <div
                  key={`net-${idx}-${net.name}`}
                  className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-4 py-2.5 last:pb-0 text-xs"
                >
                  <div className="flex min-w-0 items-center gap-2.5">
                    <span
                      className="w-20 shrink-0 truncate font-medium text-foreground sm:w-24"
                      title={net.name}
                    >
                      {net.name}
                    </span>
                    <span
                      className="min-w-0 flex-1 truncate font-mono text-muted-foreground"
                      title={net.mac ? `${net.ip || "—"} (${net.mac})` : net.ip || undefined}
                    >
                      {net.ip || "—"}
                    </span>
                  </div>
                  <div className="grid shrink-0 grid-cols-2 gap-3 font-mono tabular-nums text-muted-foreground">
                    <span className="inline-flex min-w-[4.75rem] items-center justify-end gap-1 whitespace-nowrap">
                      <Download className="h-3 w-3 shrink-0" />
                      {formatHumanBytes(net.rx_bytes)}
                    </span>
                    <span className="inline-flex min-w-[4.75rem] items-center justify-end gap-1 whitespace-nowrap">
                      <Upload className="h-3 w-3 shrink-0" />
                      {formatHumanBytes(net.tx_bytes)}
                    </span>
                  </div>
                </div>
              ))}
            </div>
          </div>
        )}
      </div>
    </section>
  )
}

export function RuntimeProcessSection({
  info,
  isAdmin,
  refreshingDataDir,
  onRefreshDataDir,
  onCopyPath,
}: {
  info: SystemInfo
  isAdmin: boolean
  refreshingDataDir: boolean
  onRefreshDataDir: () => void
  onCopyPath: (path: string) => void
}) {
  const { t } = useTranslation(["common", "settings"])
  if (!info.process && !info.data_dir) return null

  return (
    <section>
      <h3 className={settingsSectionTitle}>{t("settings:processUsage")}</h3>
      <div className={cn(settingsGroup, "divide-y divide-glass-border")}>
        {info.process && (
          <>
            <DetailRow label={t("settings:residentMemory")}>
              <div className="flex flex-col items-end">
                <span className="font-medium tabular-nums">
                  {formatHumanBytes(info.process.memory_bytes)}
                </span>
                {info.total_memory > 0 && (
                  <span className="text-xs text-muted-foreground tabular-nums">
                    {((info.process.memory_bytes / info.total_memory) * 100).toFixed(1)}%{" "}
                    {t("settings:ofTotalMemory")}
                  </span>
                )}
              </div>
            </DetailRow>

            {info.process.cpu_usage != null && (
              <DetailRow label={t("settings:processCpu")}>
                <div className="flex flex-col items-end">
                  <span className="font-medium tabular-nums">
                    {info.process.cpu_usage.toFixed(1)}%
                  </span>
                  <span className="text-xs text-muted-foreground">
                    {t("settings:ofOneCore")}
                  </span>
                </div>
              </DetailRow>
            )}

            <DetailRow label={t("settings:processId")}>
              <span className="text-sm font-medium tabular-nums text-foreground">
                PID {info.process.pid}
                {info.process.threads != null
                  ? ` · ${info.process.threads} ${t("settings:threads")}`
                  : ""}
              </span>
            </DetailRow>

            <DetailRow label={t("settings:processUptime")}>
              <span className="text-sm font-medium tabular-nums text-foreground">
                {formatUptimeCompact(info.process.uptime_secs, t("common:runStatus.running"))}
              </span>
            </DetailRow>
          </>
        )}

        {info.data_dir && (
          <DetailRow label={t("settings:dataDirUsage")}>
            <div className="flex flex-col items-end gap-1">
              <div className="flex items-center gap-1.5">
                <span className="font-medium tabular-nums">
                  {formatHumanBytes(info.data_dir.bytes)}
                </span>
                {isAdmin && (
                  <button
                    type="button"
                    onClick={onRefreshDataDir}
                    disabled={refreshingDataDir}
                    title={t("common:refresh")}
                    aria-label={t("common:refresh")}
                    className="inline-flex h-6 w-6 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
                  >
                    <RefreshCw
                      className={cn("h-3.5 w-3.5", refreshingDataDir && "animate-spin")}
                    />
                  </button>
                )}
              </div>
              <button
                type="button"
                onClick={() => onCopyPath(info.data_dir!.path)}
                title={info.data_dir.path}
                className="inline-flex max-w-full items-center gap-1 font-mono text-xs text-muted-foreground transition-colors hover:text-foreground"
              >
                <span className="truncate">{info.data_dir.path}</span>
                <Copy className="h-3 w-3 shrink-0" />
              </button>
            </div>
          </DetailRow>
        )}
      </div>
    </section>
  )
}

export function ProjectLinksSection() {
  const { t } = useTranslation(["common", "settings"])

  return (
    <section>
      <h3 className={settingsSectionTitle}>{t("settings:projectInfo")}</h3>
      <div className={cn(settingsGroup, "divide-y divide-glass-border")}>
        <DetailRow label={t("settings:license")}>
          <span className="font-mono text-sm font-medium text-foreground">Apache-2.0</span>
        </DetailRow>
        <DetailRow label={t("settings:releaseNotes")}>
          <ExternalLinkRow
            href="https://github.com/camthink-ai/NeoMind/releases"
            text="github.com/camthink-ai/NeoMind/releases"
          />
        </DetailRow>
        <DetailRow label={t("settings:repository")}>
          <ExternalLinkRow
            href="https://github.com/camthink-ai/NeoMind"
            text="github.com/camthink-ai/NeoMind"
          />
        </DetailRow>
        <DetailRow label={t("settings:documentation")}>
          <ExternalLinkRow
            href="https://wiki.camthink.ai/docs/neomind/product-overview/what-is-neomind"
            text="wiki.camthink.ai"
          />
        </DetailRow>
        <DetailRow label={t("settings:website")}>
          <ExternalLinkRow href="https://www.camthink.ai" text="www.camthink.ai" />
        </DetailRow>
      </div>
    </section>
  )
}
