import { useTranslation } from "react-i18next"
import { SettingsRow } from "./SettingsRow"

export interface TelemetryStorageStats {
  legacy_bytes: number
  shard_count: number
  shard_bytes: number
  total_bytes: number
  oldest_shard?: string | null
  newest_shard?: string | null
}

function formatStorageBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B"
  if (bytes < 1024) return `${bytes} B`
  const units = ["KB", "MB", "GB"]
  let value = bytes / 1024
  let idx = 0
  while (value >= 1024 && idx < units.length - 1) {
    value /= 1024
    idx += 1
  }
  return `${value >= 10 ? value.toFixed(0) : value.toFixed(1)} ${units[idx]}`
}

export function TelemetryStorageRow({
  storage,
}: {
  storage?: TelemetryStorageStats | null
}) {
  const { t } = useTranslation("settings")
  if (!storage) return null

  const shardRange =
    storage.shard_count > 0 && storage.oldest_shard && storage.newest_shard
      ? storage.oldest_shard === storage.newest_shard
        ? storage.oldest_shard
        : `${storage.oldest_shard} – ${storage.newest_shard}`
      : null

  return (
    <SettingsRow
      label={t("settings:telemetryStorage")}
      description={t("settings:telemetryStorageDesc")}
    >
      <div className="space-y-1 text-left sm:text-right">
        <div className="text-sm font-medium tabular-nums text-foreground">
          {formatStorageBytes(storage.total_bytes)}
        </div>
        <div className="text-xs text-muted-foreground">
          {storage.shard_count > 0
            ? t("settings:telemetryStorageShards", {
                count: storage.shard_count,
                size: formatStorageBytes(storage.shard_bytes),
                range: shardRange ?? "",
              })
            : t("settings:telemetryStorageNoShards")}
          {storage.legacy_bytes > 0
            ? ` · ${t("settings:telemetryStorageLegacy", {
                size: formatStorageBytes(storage.legacy_bytes),
              })}`
            : ""}
        </div>
      </div>
    </SettingsRow>
  )
}
