import { useCallback, useEffect, useState } from "react"
import { useTranslation } from "react-i18next"
import { Loader2, PlugZap } from "lucide-react"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { PasswordInput } from "@/components/ui/password-input"
import { Switch } from "@/components/ui/switch"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { useToast } from "@/hooks/use-toast"
import { api } from "@/lib/api"
import { useStore } from "@/store"
import { cn } from "@/lib/utils"
import { formatStorageBytes } from "@/lib/utils/format"
import {
  SettingsRow,
  settingsFooter,
  settingsGroup,
  settingsSectionTitle,
} from "./SettingsRow"

type S3OffloadStats = {
  active: boolean
  uploaded_count: number
  uploaded_bytes: number
  failed_count: number
  last_upload_at?: number | null
  last_error?: string | null
}

type ImageStorageResponse = {
  enabled: boolean
  endpoint: string | null
  region: string
  bucket: string | null
  prefix: string | null
  access_key_id: string | null
  has_secret_access_key: boolean
  secret_access_key_hint: string | null
  force_path_style: boolean
  delete_local_after_upload: boolean
  local_grace_secs: number
  stats?: S3OffloadStats
}

type TestResult = {
  ok: boolean
  message: string
  latency_ms?: number
}

const graceOptions: { value: string; labelKey: string }[] = [
  { value: "0", labelKey: "settings:s3GraceImmediate" },
  { value: "60", labelKey: "settings:s3Grace60s" },
  { value: "300", labelKey: "settings:s3Grace5m" },
  { value: "900", labelKey: "settings:s3Grace15m" },
  { value: "3600", labelKey: "settings:s3Grace1h" },
]

export function ImageStorageSection() {
  const { t } = useTranslation(["common", "settings"])
  const { toast } = useToast()
  const isAdmin = useStore((s) => s.user?.role === "admin")

  const [loading, setLoading] = useState(true)
  const [saving, setSaving] = useState(false)
  const [testing, setTesting] = useState(false)

  const [enabled, setEnabled] = useState(false)
  const [endpoint, setEndpoint] = useState("")
  const [region, setRegion] = useState("us-east-1")
  const [bucket, setBucket] = useState("")
  const [prefix, setPrefix] = useState("")
  const [accessKeyId, setAccessKeyId] = useState("")
  const [secretDraft, setSecretDraft] = useState("")
  const [clearSecret, setClearSecret] = useState(false)
  const [hasSecret, setHasSecret] = useState(false)
  const [secretHint, setSecretHint] = useState<string | null>(null)
  const [forcePathStyle, setForcePathStyle] = useState(true)
  const [deleteLocal, setDeleteLocal] = useState(true)
  const [graceSecs, setGraceSecs] = useState("60")
  const [stats, setStats] = useState<S3OffloadStats | null>(null)

  const applyResponse = useCallback((data: ImageStorageResponse) => {
    setEnabled(Boolean(data.enabled))
    setEndpoint(data.endpoint ?? "")
    setRegion(data.region || "us-east-1")
    setBucket(data.bucket ?? "")
    setPrefix(data.prefix ?? "")
    setAccessKeyId(data.access_key_id ?? "")
    setHasSecret(Boolean(data.has_secret_access_key))
    setSecretHint(data.secret_access_key_hint ?? null)
    setSecretDraft("")
    setClearSecret(false)
    setForcePathStyle(data.force_path_style ?? true)
    setDeleteLocal(data.delete_local_after_upload ?? true)
    setGraceSecs(String(data.local_grace_secs ?? 60))
    setStats(data.stats ?? null)
  }, [])

  useEffect(() => {
    if (!isAdmin) {
      setLoading(false)
      return
    }
    api
      .get<ImageStorageResponse>("/settings/image-storage")
      .then(applyResponse)
      .catch(() => {})
      .finally(() => setLoading(false))
  }, [isAdmin, applyResponse])

  if (!isAdmin) return null
  if (loading) {
    return <div className="h-40 w-full animate-pulse rounded-xl bg-muted" />
  }

  const buildPayload = () => {
    const payload: Record<string, unknown> = {
      enabled,
      endpoint: endpoint.trim(),
      region: region.trim() || "us-east-1",
      bucket: bucket.trim(),
      prefix: prefix.trim(),
      access_key_id: accessKeyId.trim(),
      force_path_style: forcePathStyle,
      delete_local_after_upload: deleteLocal,
      local_grace_secs: Number.parseInt(graceSecs, 10) || 0,
    }
    // Omit secret when empty (and not marked for clearing) so the server
    // preserves the previously stored key.
    if (secretDraft.trim().length > 0) {
      payload.secret_access_key = secretDraft.trim()
    } else if (clearSecret) {
      payload.secret_access_key = ""
    }
    return payload
  }

  const handleSave = async () => {
    setSaving(true)
    try {
      const data = await api.put<ImageStorageResponse>(
        "/settings/image-storage",
        buildPayload(),
      )
      applyResponse(data)
      toast({ title: t("settings:s3Saved") })
    } catch (err) {
      const message = err instanceof Error ? err.message : t("settings:s3SaveFailed")
      toast({ title: message || t("settings:s3SaveFailed"), variant: "destructive" })
    } finally {
      setSaving(false)
    }
  }

  const handleTest = async () => {
    setTesting(true)
    try {
      const res = await api.post<TestResult>(
        "/settings/image-storage/test",
        buildPayload(),
      )
      if (res.ok) {
        toast({
          title: t("settings:s3TestSuccess", { ms: res.latency_ms ?? 0 }),
        })
      } else {
        toast({
          title: res.message || t("settings:s3TestFailed"),
          variant: "destructive",
        })
      }
    } catch (err) {
      const message = err instanceof Error ? err.message : t("settings:s3TestFailed")
      toast({ title: message || t("settings:s3TestFailed"), variant: "destructive" })
    } finally {
      setTesting(false)
    }
  }

  const currentGraceKnown = graceOptions.some((o) => o.value === graceSecs)
  const effectiveGraceOptions = currentGraceKnown
    ? graceOptions
    : [...graceOptions, { value: graceSecs, labelKey: `${graceSecs}s` }]

  return (
    <section>
      <h3 className={settingsSectionTitle}>{t("settings:s3ImageStorage")}</h3>
      <div className={settingsGroup}>
        <SettingsRow
          inlineControl
          label={t("settings:s3Enabled")}
          description={t("settings:s3EnabledDesc")}
        >
          <Switch checked={enabled} onCheckedChange={setEnabled} />
        </SettingsRow>

        <SettingsRow
          label={t("settings:s3Endpoint")}
          description={t("settings:s3EndpointDesc")}
        >
          <Input
            value={endpoint}
            onChange={(e) => setEndpoint(e.target.value)}
            placeholder="http://192.168.1.10:9000"
            className="w-full font-mono text-xs"
            spellCheck={false}
          />
        </SettingsRow>

        <SettingsRow
          label={t("settings:s3Bucket")}
          description={t("settings:s3BucketDesc")}
        >
          <Input
            value={bucket}
            onChange={(e) => setBucket(e.target.value)}
            placeholder="neomind-images"
            className="w-full font-mono text-xs"
            spellCheck={false}
          />
        </SettingsRow>

        <SettingsRow
          label={t("settings:s3Region")}
          description={t("settings:s3RegionDesc")}
        >
          <Input
            value={region}
            onChange={(e) => setRegion(e.target.value)}
            placeholder="us-east-1"
            className="w-full font-mono text-xs"
            spellCheck={false}
          />
        </SettingsRow>

        <SettingsRow
          label={t("settings:s3Prefix")}
          description={t("settings:s3PrefixDesc")}
        >
          <Input
            value={prefix}
            onChange={(e) => setPrefix(e.target.value)}
            placeholder="neomind/edge-01"
            className="w-full font-mono text-xs"
            spellCheck={false}
          />
        </SettingsRow>

        <SettingsRow
          label={t("settings:s3AccessKey")}
          description={t("settings:s3AccessKeyDesc")}
        >
          <Input
            value={accessKeyId}
            onChange={(e) => setAccessKeyId(e.target.value)}
            placeholder="AKIA..."
            className="w-full font-mono text-xs"
            spellCheck={false}
          />
        </SettingsRow>

        <SettingsRow
          label={t("settings:s3SecretKey")}
          description={
            clearSecret
              ? t("settings:s3SecretKeyWillClear")
              : hasSecret
                ? t("settings:s3SecretKeySavedDesc", { hint: secretHint ?? "••••" })
                : t("settings:s3SecretKeyDesc")
          }
        >
          <div className="flex w-full items-center gap-2">
            <PasswordInput
              value={secretDraft}
              onChange={(e) => {
                setSecretDraft(e.target.value)
                if (e.target.value.length > 0) {
                  setClearSecret(false)
                }
              }}
              placeholder={
                hasSecret && !clearSecret
                  ? (secretHint ?? "••••••••")
                  : t("settings:s3SecretKeyPlaceholder")
              }
              className="w-full font-mono text-xs"
              autoComplete="new-password"
            />
            {hasSecret && !secretDraft && (
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="shrink-0"
                onClick={() => setClearSecret((prev) => !prev)}
              >
                {clearSecret ? t("settings:s3SecretKeyKeep") : t("settings:s3SecretKeyClear")}
              </Button>
            )}
          </div>
        </SettingsRow>

        <SettingsRow
          inlineControl
          label={t("settings:s3ForcePathStyle")}
          description={t("settings:s3ForcePathStyleDesc")}
        >
          <Switch checked={forcePathStyle} onCheckedChange={setForcePathStyle} />
        </SettingsRow>

        <SettingsRow
          inlineControl
          label={t("settings:s3DeleteLocal")}
          description={t("settings:s3DeleteLocalDesc")}
        >
          <Switch checked={deleteLocal} onCheckedChange={setDeleteLocal} />
        </SettingsRow>

        {deleteLocal && (
          <SettingsRow
            label={t("settings:s3LocalGrace")}
            description={t("settings:s3LocalGraceDesc")}
          >
            <Select value={graceSecs} onValueChange={setGraceSecs}>
              <SelectTrigger className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {effectiveGraceOptions.map((opt) => (
                  <SelectItem key={opt.value} value={opt.value}>
                    {opt.labelKey.startsWith("settings:") ? t(opt.labelKey) : opt.labelKey}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </SettingsRow>
        )}

        <div
          className={cn(
            settingsFooter,
            "flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between",
          )}
        >
          <div className="space-y-0.5 text-xs">
            {stats?.active ? (
              <div className="text-muted-foreground tabular-nums">
                {t("settings:s3StatsSummary", {
                  count: stats.uploaded_count,
                  size: formatStorageBytes(stats.uploaded_bytes),
                })}
                {stats.failed_count > 0 ? ` · ${t("settings:s3StatsFailed", { count: stats.failed_count })}` : ""}
              </div>
            ) : (
              <div className="text-muted-foreground">{t("settings:s3StatsInactive")}</div>
            )}
            {stats?.last_error && (
              <div className="text-error break-all">{stats.last_error}</div>
            )}
          </div>
          <div className="flex gap-2">
            <Button
              variant="outline"
              size="sm"
              onClick={handleTest}
              disabled={testing || saving}
            >
              {testing ? (
                <Loader2 className="h-4 w-4 animate-spin" />
              ) : (
                <PlugZap className="h-4 w-4" />
              )}
              {t("settings:s3TestConnection")}
            </Button>
            <Button size="sm" onClick={handleSave} disabled={saving || testing}>
              {saving ? <Loader2 className="h-4 w-4 animate-spin" /> : null}
              {t("common:save")}
            </Button>
          </div>
        </div>
      </div>
    </section>
  )
}
