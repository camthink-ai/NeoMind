import { useEffect, useState } from "react"
import { useTranslation } from "react-i18next"
import {
  AlertCircle,
  Check,
  Globe,
  Info,
  Loader2,
  Pencil,
  Plus,
  Server,
  ShieldCheck,
  Trash2,
  Wifi,
  WifiOff,
} from "lucide-react"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { confirm as confirmDialog } from "@/components/ui/use-confirm"
import { UnifiedFormDialog } from "@/components/dialog/UnifiedFormDialog"
import { cn } from "@/lib/utils"
import { useStore } from "@/store"
import type { InstanceInfo } from "@/store/slices/instanceSlice"

export function InstancesSettingsTab() {
  const { t } = useTranslation("instances")
  const instances = useStore((s) => s.instances)
  const fetchInstances = useStore((s) => s.fetchInstances)
  const addInstance = useStore((s) => s.addInstance)
  const updateInstance = useStore((s) => s.updateInstance)
  const deleteInstance = useStore((s) => s.deleteInstance)
  const testInstance = useStore((s) => s.testInstance)
  const currentInstanceId = useStore((s) => s.currentInstanceId)
  const switchInstance = useStore((s) => s.switchInstance)
  const switchingState = useStore((s) => s.switchingState)
  const isRemote = currentInstanceId !== "local-default"

  const [formOpen, setFormOpen] = useState(false)
  const [editingInstance, setEditingInstance] = useState<InstanceInfo | null>(null)
  const [testingId, setTestingId] = useState<string | null>(null)
  const [testResults, setTestResults] = useState<
    Record<string, { success: boolean; latency_ms?: number; error?: string }>
  >({})

  useEffect(() => {
    void fetchInstances()
  }, [fetchInstances])

  // Form state
  const [formName, setFormName] = useState("")
  const [formUrl, setFormUrl] = useState("")
  const [formApiKey, setFormApiKey] = useState("")
  const [clearApiKey, setClearApiKey] = useState(false)
  const [formErrors, setFormErrors] = useState<Record<string, string>>({})
  const [apiKeyValidation, setApiKeyValidation] = useState<
    "idle" | "testing" | "valid" | "invalid"
  >("idle")

  const openAddForm = (e?: React.MouseEvent) => {
    e?.stopPropagation()
    setEditingInstance(null)
    setFormName("")
    setFormUrl("")
    setFormApiKey("")
    setFormErrors({})
    setApiKeyValidation("idle")
    setClearApiKey(false)
    setFormOpen(true)
  }

  const openEditForm = (e: React.MouseEvent, instance: InstanceInfo) => {
    e.stopPropagation()
    setEditingInstance(instance)
    setFormName(instance.name)
    setFormUrl(instance.url)
    setFormApiKey("")
    setFormErrors({})
    setApiKeyValidation("idle")
    setClearApiKey(false)
    setFormOpen(true)
  }

  const validateForm = () => {
    const errors: Record<string, string> = {}
    if (!formName.trim()) errors.name = t("validation.nameRequired")
    if (!formUrl.trim()) errors.url = t("validation.urlRequired")
    else if (!formUrl.startsWith("http://") && !formUrl.startsWith("https://")) {
      errors.url = t("validation.urlInvalid")
    }
    setFormErrors(errors)
    return Object.keys(errors).length === 0
  }

  const handleSave = async () => {
    if (!validateForm()) return

    if (formApiKey.trim()) {
      setApiKeyValidation("testing")
      try {
        const apiUrl = formUrl.replace(/\/+$/, "") + "/api"
        const res = await fetch(`${apiUrl}/auth/verify`, {
          headers: { "X-API-Key": formApiKey.trim() },
          signal: AbortSignal.timeout(5000),
        })
        if (res.ok) {
          setApiKeyValidation("valid")
        } else {
          setApiKeyValidation("invalid")
          setFormErrors({ apiKey: t("apiKeyInvalid.description") })
          return
        }
      } catch {
        setApiKeyValidation("idle")
      }
    } else {
      setApiKeyValidation("idle")
    }

    if (editingInstance) {
      const updateData: { name: string; url: string; api_key?: string } = {
        name: formName,
        url: formUrl,
      }
      if (clearApiKey) {
        updateData.api_key = ""
      } else if (formApiKey.trim()) {
        updateData.api_key = formApiKey.trim()
      }
      await updateInstance(editingInstance.id, updateData)
    } else {
      await addInstance({
        name: formName,
        url: formUrl,
        api_key: formApiKey.trim() || undefined,
      })
    }
    setFormOpen(false)
  }

  const handleDelete = async (e: React.MouseEvent, id: string) => {
    e.stopPropagation()
    if (
      await confirmDialog({
        title: t("delete"),
        description: t("deleteDesc", {
          defaultValue:
            "Are you sure you want to delete this instance? This action cannot be undone.",
        }),
        confirmText: t("delete"),
        variant: "destructive",
      })
    ) {
      await deleteInstance(id)
    }
  }

  const handleTest = async (e: React.MouseEvent, id: string) => {
    e.stopPropagation()
    setTestingId(id)
    try {
      const result = await testInstance(id)
      setTestResults((prev) => ({ ...prev, [id]: result }))
    } catch (err) {
      setTestResults((prev) => ({
        ...prev,
        [id]: {
          success: false,
          error: err instanceof Error ? err.message : "Unknown error",
        },
      }))
    }
    setTestingId(null)
    void fetchInstances()
  }

  const handleSwitch = async (instance: InstanceInfo) => {
    if (instance.id === currentInstanceId) return
    if (switchingState === "switching") return

    const confirmed = await confirmDialog({
      title: t("switch.title"),
      description: t("switch.connecting", { name: instance.name }),
      confirmText: t("switchTo"),
    })
    if (!confirmed) return

    switchInstance(instance.id)
  }

  const getStatusColor = (status: string) => {
    switch (status) {
      case "online":
        return "bg-success"
      case "offline":
        return "bg-destructive"
      default:
        return "bg-muted-foreground"
    }
  }

  return (
    <div className="space-y-4 pb-8">
      {isRemote && (
        <div className="flex items-start gap-2.5 rounded-xl border border-border bg-muted px-4 py-3">
          <Info className="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground" />
          <p className="text-xs leading-relaxed text-muted-foreground">
            {t("remoteHint")}
          </p>
        </div>
      )}

      <div className="space-y-2.5">
        {instances.map((instance) => {
          const isCurrent = instance.id === currentInstanceId
          const isLocal = instance.is_local

          return (
            <div
              key={instance.id}
              role="button"
              tabIndex={0}
              onClick={() => handleSwitch(instance)}
              onKeyDown={(e) => {
                if (e.key === "Enter" || e.key === " ") {
                  e.preventDefault()
                  void handleSwitch(instance)
                }
              }}
              className={cn(
                "rounded-xl border px-4 py-3.5 transition-colors",
                isCurrent
                  ? "border-foreground bg-muted-30"
                  : "border-border bg-card hover:bg-muted-30 cursor-pointer",
              )}
            >
              <div className="flex items-center gap-3.5">
                <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-lg border border-border bg-background text-muted-foreground">
                  {isLocal ? (
                    <Server className="h-4 w-4" />
                  ) : (
                    <Globe className="h-4 w-4" />
                  )}
                </div>

                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-2">
                    <span className="truncate text-sm font-medium text-foreground">
                      {instance.name}
                    </span>
                    {isCurrent && (
                      <Badge
                        variant="outline"
                        className="shrink-0 gap-1 border-foreground text-foreground text-[11px]"
                      >
                        <Check className="h-3 w-3" />
                        {t("current")}
                      </Badge>
                    )}
                    {isLocal && !isCurrent && (
                      <Badge variant="outline" className="shrink-0 text-[11px]">
                        {t("localBadge")}
                      </Badge>
                    )}
                  </div>

                  <div className="mt-0.5 flex items-center gap-2">
                    <span className="truncate font-mono text-xs text-muted-foreground">
                      {instance.url}
                    </span>
                    <span
                      className={cn(
                        "h-1.5 w-1.5 shrink-0 rounded-full",
                        getStatusColor(instance.last_status),
                      )}
                    />
                  </div>

                  {testResults[instance.id] && (
                    <p
                      className={cn(
                        "mt-1 text-xs",
                        testResults[instance.id].success ? "text-success" : "text-error",
                      )}
                    >
                      {testResults[instance.id].success
                        ? t("testSuccess", {
                            latency: testResults[instance.id].latency_ms,
                          })
                        : t("testFailed", {
                            error: testResults[instance.id].error,
                          })}
                    </p>
                  )}
                </div>

                <div className="flex shrink-0 items-center gap-1">
                  {isCurrent ? (
                    <Wifi className="h-4 w-4 text-success" />
                  ) : (
                    !isLocal &&
                    !isRemote && (
                      <>
                        <Button
                          variant="ghost"
                          size="icon"
                          className="h-8 w-8 sm:h-8 sm:w-8"
                          disabled={testingId === instance.id}
                          onClick={(e) => handleTest(e, instance.id)}
                          aria-label={t("test")}
                        >
                          {testingId === instance.id ? (
                            <Loader2 className="h-4 w-4 animate-spin" />
                          ) : instance.last_status === "online" ? (
                            <Wifi className="h-4 w-4 text-success" />
                          ) : (
                            <WifiOff className="h-4 w-4 text-error" />
                          )}
                        </Button>
                        <Button
                          variant="ghost"
                          size="icon"
                          className="h-8 w-8 sm:h-8 sm:w-8"
                          onClick={(e) => openEditForm(e, instance)}
                          aria-label={t("edit")}
                        >
                          <Pencil className="h-4 w-4" />
                        </Button>
                        <Button
                          variant="ghost"
                          size="icon"
                          className="h-8 w-8 text-error sm:h-8 sm:w-8"
                          onClick={(e) => handleDelete(e, instance.id)}
                          aria-label={t("delete")}
                        >
                          <Trash2 className="h-4 w-4" />
                        </Button>
                      </>
                    )
                  )}
                </div>
              </div>
            </div>
          )
        })}

        {!isRemote && (
          <button
            type="button"
            onClick={openAddForm}
            className="flex w-full items-center justify-center gap-2 rounded-xl border border-dashed border-border py-3.5 text-sm text-muted-foreground transition-colors hover:border-foreground hover:text-foreground cursor-pointer"
          >
            <Plus className="h-4 w-4" />
            <span>{t("add")}</span>
          </button>
        )}
      </div>

      {/* Add/Edit Form Dialog */}
      <UnifiedFormDialog
        open={formOpen}
        onOpenChange={setFormOpen}
        title={editingInstance ? t("edit") : t("add")}
        onSubmit={handleSave}
        submitLabel={editingInstance ? t("edit") : t("add")}
        className="z-[110]"
      >
        <div className="space-y-4">
          <div className="space-y-2">
            <Label>
              {t("name")} <span className="text-error">*</span>
            </Label>
            <Input
              value={formName}
              onChange={(e) => setFormName(e.target.value)}
              placeholder={t("namePlaceholder")}
            />
            {formErrors.name && <p className="text-xs text-error">{formErrors.name}</p>}
          </div>
          <div className="space-y-2">
            <Label>
              {t("url")} <span className="text-error">*</span>
            </Label>
            <Input
              value={formUrl}
              onChange={(e) => setFormUrl(e.target.value)}
              placeholder={t("urlPlaceholder")}
            />
            {!formErrors.url && (
              <p className="text-xs text-muted-foreground">{t("urlHint")}</p>
            )}
            {formErrors.url && <p className="text-xs text-error">{formErrors.url}</p>}
          </div>
          <div className="space-y-2">
            <Label className="flex items-center gap-1.5">
              {t("apiKey")}
              <span className="text-xs font-normal text-muted-foreground">
                ({t("optional")})
              </span>
            </Label>
            {editingInstance && editingInstance.api_key && !clearApiKey && !formApiKey ? (
              <div className="flex items-center gap-2">
                <div className="flex-1 rounded-md border border-border bg-muted px-3 py-2 text-xs text-muted-foreground">
                  {editingInstance.api_key}
                </div>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={() => setClearApiKey(true)}
                  className="shrink-0 text-error"
                >
                  {t("apiKeyClear", { ns: "instances" }) || t("delete")}
                </Button>
              </div>
            ) : (
              <div className="relative">
                <Input
                  type="password"
                  value={formApiKey}
                  onChange={(e) => {
                    setFormApiKey(e.target.value)
                    setApiKeyValidation("idle")
                    setClearApiKey(false)
                  }}
                  placeholder={
                    editingInstance ? t("apiKeyEditPlaceholder") : t("apiKeyPlaceholder")
                  }
                  className="pr-8"
                />
                {apiKeyValidation === "valid" && (
                  <ShieldCheck className="absolute right-2.5 top-1/2 h-4 w-4 -translate-y-1/2 text-success" />
                )}
                {apiKeyValidation === "invalid" && (
                  <AlertCircle className="absolute right-2.5 top-1/2 h-4 w-4 -translate-y-1/2 text-error" />
                )}
                {apiKeyValidation === "testing" && (
                  <Loader2 className="absolute right-2.5 top-1/2 h-4 w-4 -translate-y-1/2 animate-spin text-muted-foreground" />
                )}
              </div>
            )}
            <p className="text-xs text-muted-foreground">{t("apiKeyHint")}</p>
          </div>
        </div>
      </UnifiedFormDialog>
    </div>
  )
}
