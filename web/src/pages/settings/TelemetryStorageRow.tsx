import { useTranslation } from "react-i18next"
import { formatStorageBytes } from "@/lib/utils/format"
import { SettingsRow } from "./SettingsRow"

export interface TelemetryStorageStats {
  legacy_bytes: number
  shard_count: number
  shard_bytes: number
  total_bytes: number
  oldest_shard?: string | null
  newest_shard?: string | null
}

export interface ImageStorageStats {
  path: string
  custom_dir: boolean
  total_bytes: number
  file_count: number
}

export interface PartitionDiskInfo {
  mount: string
  total_bytes: number
  available_bytes: number
  used_bytes: number
  free_percent: number
  below_watermark: boolean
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

  const details = [
    storage.shard_count > 0
      ? t("settings:telemetryStorageShards", {
          count: storage.shard_count,
          size: formatStorageBytes(storage.shard_bytes),
          range: shardRange ?? "",
        })
      : t("settings:telemetryStorageNoShards"),
    storage.legacy_bytes > 0
      ? t("settings:telemetryStorageLegacy", {
          size: formatStorageBytes(storage.legacy_bytes),
        })
      : null,
  ]
    .filter(Boolean)
    .join(" · ")

  return (
    <SettingsRow
      label={t("settings:telemetryStorage")}
      description={t("settings:telemetryStorageDesc")}
    >
      <div className="space-y-1 text-left sm:text-right" title={details}>
        <div className="text-sm font-medium tabular-nums text-foreground">
          {formatStorageBytes(storage.total_bytes)}
        </div>
        {storage.shard_count > 0 && (
          <div className="text-xs text-muted-foreground">
            {t("settings:telemetryStorageShardsCompact", {
              count: storage.shard_count,
            })}
          </div>
        )}
      </div>
    </SettingsRow>
  )
}

export function ImagesStorageRow({
  storage,
}: {
  storage?: ImageStorageStats | null
}) {
  const { t } = useTranslation("settings")
  if (!storage) return null

  return (
    <SettingsRow
      label={t("settings:imagesStorage")}
      description={t("settings:imagesStorageDesc")}
    >
      <div className="space-y-1 text-left sm:text-right" title={storage.path}>
        <div className="text-sm font-medium tabular-nums text-foreground">
          {formatStorageBytes(storage.total_bytes)}
        </div>
        <div className="text-xs text-muted-foreground">
          {t("settings:imagesStorageFiles", { count: storage.file_count })}
          {storage.custom_dir ? ` · ${t("settings:imagesStorageCustomDir")}` : ""}
        </div>
      </div>
    </SettingsRow>
  )
}

export function DiskWatermarkRow({
  disk,
  imagesDisk,
  minFreePercent,
}: {
  disk?: PartitionDiskInfo | null
  imagesDisk?: PartitionDiskInfo | null
  minFreePercent?: number | null
}) {
  const { t } = useTranslation("settings")
  if (!disk) return null

  const separateImagesMount =
    imagesDisk && imagesDisk.mount && imagesDisk.mount !== disk.mount
  const watermarkActive = minFreePercent != null && minFreePercent > 0
  const diskBelow = watermarkActive && disk.below_watermark
  const imagesBelow =
    watermarkActive && Boolean(separateImagesMount && imagesDisk?.below_watermark)
  const anyBelow = diskBelow || imagesBelow

  return (
    <SettingsRow
      label={t("settings:diskSpace")}
      description={t("settings:diskSpaceDesc")}
    >
      <div className="space-y-1 text-left sm:text-right" title={disk.mount}>
        <div
          className={`text-sm font-medium tabular-nums ${
            anyBelow ? "text-error" : "text-foreground"
          }`}
        >
          {formatStorageBytes(disk.available_bytes)} /{" "}
          {formatStorageBytes(disk.total_bytes)}
        </div>
        <div
          className={`text-xs ${
            anyBelow ? "text-error" : "text-muted-foreground"
          }`}
        >
          {anyBelow
            ? t("settings:diskBelowWatermark", {
                threshold: minFreePercent,
              })
            : t("settings:diskFreePercent", {
                percent: disk.free_percent.toFixed(1),
              })}
          {separateImagesMount
            ? ` · ${imagesDisk.mount} ${imagesDisk.free_percent.toFixed(1)}%`
            : ""}
        </div>
      </div>
    </SettingsRow>
  )
}
