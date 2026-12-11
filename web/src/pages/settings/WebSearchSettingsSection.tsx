import { useCallback, useEffect, useRef, useState } from "react"
import { useTranslation } from "react-i18next"
import { Check, ChevronDown, ChevronRight, Loader2, Search, X } from "lucide-react"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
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
import {
  SettingsRow,
  settingsFooter,
  settingsGroup,
  settingsSectionTitle,
} from "./SettingsRow"

interface WebSearchConfigResponse {
  provider: string
  searxng_url: string | null
  has_bocha_key: boolean
  bocha_key_hint: string | null
  has_tavily_key: boolean
  tavily_key_hint: string | null
  has_brave_key: boolean
  brave_key_hint: string | null
}

interface WebSearchTestResponse {
  ok: boolean
  engine: string
  count: number
  rejected_count: number
  latency_ms: number
  sample_titles: string[]
  error: string | null
}

type ProviderRowId = "bocha" | "tavily" | "brave" | "searxng"

function extractErrorMessage(err: unknown, fallback: string): string {
  if (err instanceof Error && err.message) return err.message
  if (typeof err === "object" && err !== null && "message" in err) {
    const msg = (err as { message?: unknown }).message
    if (typeof msg === "string" && msg) return msg
  }
  return fallback
}

export function WebSearchSettingsSection({ standalone = false }: { standalone?: boolean }) {
  const { t } = useTranslation(["common", "settings"])
  const { toast } = useToast()
  const isAdmin = useStore((s) => s.user?.role === "admin")

  const [config, setConfig] = useState<WebSearchConfigResponse | null>(null)
  const [loading, setLoading] = useState(true)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [saving, setSaving] = useState(false)
  const [testing, setTesting] = useState(false)
  const [testResult, setTestResult] = useState<WebSearchTestResponse | null>(null)

  const [provider, setProvider] = useState("auto")
  const [expandedProvider, setExpandedProvider] = useState<ProviderRowId | null>("bocha")
  const [searxngUrl, setSearxngUrl] = useState("")
  const [bochaKey, setBochaKey] = useState("")
  const [tavilyKey, setTavilyKey] = useState("")
  const [braveKey, setBraveKey] = useState("")
  const [clearBocha, setClearBocha] = useState(false)
  const [clearTavily, setClearTavily] = useState(false)
  const [clearBrave, setClearBrave] = useState(false)
  const testSeqRef = useRef(0)

  const invalidateTest = useCallback(() => {
    testSeqRef.current += 1
  }, [])

  const applyResponse = useCallback(
    (data: WebSearchConfigResponse) => {
      invalidateTest()
      setConfig(data)
      const nextProvider = data.provider || "auto"
      setProvider(nextProvider)
      if (
        nextProvider === "bocha" ||
        nextProvider === "tavily" ||
        nextProvider === "brave" ||
        nextProvider === "searxng"
      ) {
        setExpandedProvider(nextProvider)
      }
      setSearxngUrl(data.searxng_url ?? "")
      setBochaKey("")
      setTavilyKey("")
      setBraveKey("")
      setClearBocha(false)
      setClearTavily(false)
      setClearBrave(false)
    },
    [invalidateTest],
  )

  const fetchConfig = useCallback(() => {
    setLoading(true)
    setLoadError(null)
    api
      .get<WebSearchConfigResponse>("/settings/web-search", { skipErrorToast: true })
      .then((data) => applyResponse(data))
      .catch((err: unknown) => {
        setLoadError(extractErrorMessage(err, t("common:failed")))
      })
      .finally(() => setLoading(false))
  }, [applyResponse, t])

  useEffect(() => {
    if (!isAdmin) {
      setLoading(false)
      return
    }
    fetchConfig()
  }, [fetchConfig, isAdmin])

  useEffect(() => {
    return () => {
      testSeqRef.current += 1
    }
  }, [])

  if (!isAdmin) return null
  if (loading) {
    return <div className="h-44 w-full animate-pulse rounded-xl bg-muted" />
  }
  if (!config || loadError) {
    return (
      <section>
        {!standalone && (
          <h3 className={settingsSectionTitle}>{t("settings:webSearchTitle")}</h3>
        )}
        <div className={cn(settingsGroup, "flex items-center justify-between gap-3 p-4 text-sm")}>
          <span className="text-destructive">{loadError || t("common:failed")}</span>
          <Button type="button" variant="outline" size="sm" onClick={fetchConfig}>
            {t("common:retry")}
          </Button>
        </div>
      </section>
    )
  }

  const hasChanges =
    provider !== (config.provider || "auto") ||
    searxngUrl.trim() !== (config.searxng_url ?? "") ||
    bochaKey.trim().length > 0 ||
    tavilyKey.trim().length > 0 ||
    braveKey.trim().length > 0 ||
    clearBocha ||
    clearTavily ||
    clearBrave

  const buildDraftPayload = () => {
    const payload: Record<string, unknown> = {
      provider,
      searxng_url: searxngUrl.trim(),
    }
    if (clearBocha) payload.bocha_api_key = ""
    else if (bochaKey.trim()) payload.bocha_api_key = bochaKey.trim()

    if (clearTavily) payload.tavily_api_key = ""
    else if (tavilyKey.trim()) payload.tavily_api_key = tavilyKey.trim()

    if (clearBrave) payload.brave_api_key = ""
    else if (braveKey.trim()) payload.brave_api_key = braveKey.trim()
    return payload
  }

  const save = async (): Promise<boolean> => {
    invalidateTest()
    setSaving(true)
    try {
      const data = await api.put<WebSearchConfigResponse>(
        "/settings/web-search",
        buildDraftPayload(),
        { skipErrorToast: true },
      )
      applyResponse(data)
      setTestResult(null)
      toast({ title: t("settings:webSearchSaved") })
      return true
    } catch (err: unknown) {
      toast({
        title: extractErrorMessage(err, t("common:failed")),
        variant: "destructive",
      })
      return false
    } finally {
      setSaving(false)
    }
  }

  const runTest = async () => {
    const seq = ++testSeqRef.current
    setTesting(true)
    setTestResult(null)
    try {
      const data = await api.post<WebSearchTestResponse>(
        "/settings/web-search/test",
        {
          query: "NeoMind",
          ...buildDraftPayload(),
        },
        { skipErrorToast: true },
      )
      if (seq !== testSeqRef.current) return
      setTestResult(data)
    } catch (err: unknown) {
      if (seq !== testSeqRef.current) return
      setTestResult({
        ok: false,
        engine: provider,
        count: 0,
        rejected_count: 0,
        latency_ms: 0,
        sample_titles: [],
        error: extractErrorMessage(err, t("common:failed")),
      })
    } finally {
      if (seq === testSeqRef.current) {
        setTesting(false)
      }
    }
  }

  const providerOptions = [
    { value: "auto", label: t("settings:webSearchProviderAuto") },
    { value: "bocha", label: t("settings:webSearchProviderBocha") },
    { value: "tavily", label: t("settings:webSearchProviderTavily") },
    { value: "brave", label: t("settings:webSearchProviderBrave") },
    { value: "searxng", label: t("settings:webSearchProviderSearxng") },
    { value: "disabled", label: t("settings:webSearchProviderDisabled") },
  ]

  const keyProviders: Array<{
    id: Exclude<ProviderRowId, "searxng">
    title: string
    description: string
    hasSaved: boolean
    hint: string | null
    value: string
    setValue: (v: string) => void
    clearing: boolean
    setClearing: (v: boolean) => void
    placeholder: string
  }> = [
    {
      id: "bocha",
      title: t("settings:webSearchBochaKey"),
      description: t("settings:webSearchBochaKeyDesc"),
      hasSaved: config.has_bocha_key,
      hint: config.bocha_key_hint,
      value: bochaKey,
      setValue: setBochaKey,
      clearing: clearBocha,
      setClearing: setClearBocha,
      placeholder: "sk-...",
    },
    {
      id: "tavily",
      title: t("settings:webSearchTavilyKey"),
      description: t("settings:webSearchTavilyKeyDesc"),
      hasSaved: config.has_tavily_key,
      hint: config.tavily_key_hint,
      value: tavilyKey,
      setValue: setTavilyKey,
      clearing: clearTavily,
      setClearing: setClearTavily,
      placeholder: "tvly-...",
    },
    {
      id: "brave",
      title: t("settings:webSearchBraveKey"),
      description: t("settings:webSearchBraveKeyDesc"),
      hasSaved: config.has_brave_key,
      hint: config.brave_key_hint,
      value: braveKey,
      setValue: setBraveKey,
      clearing: clearBrave,
      setClearing: setClearBrave,
      placeholder: "BSA...",
    },
  ]

  return (
    <section className="pb-8">
      {!standalone && (
        <h3 className={settingsSectionTitle}>{t("settings:webSearchTitle")}</h3>
      )}
      <div className={settingsGroup}>
        <SettingsRow
          label={t("settings:webSearchProvider")}
          description={t("settings:webSearchProviderDesc")}
        >
          <Select
            value={provider}
            onValueChange={(v) => {
              invalidateTest()
              setProvider(v)
              if (v === "bocha" || v === "tavily" || v === "brave" || v === "searxng") {
                setExpandedProvider(v)
              }
            }}
          >
            <SelectTrigger className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {providerOptions.map((opt) => (
                <SelectItem key={opt.value} value={opt.value}>
                  {opt.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </SettingsRow>

        {/* Collapsible API-key provider rows */}
        {keyProviders.map((item) => {
          const isOpen = expandedProvider === item.id
          const hasDraft = item.value.trim().length > 0
          return (
            <div key={item.id} className="-mx-4 sm:-mx-5 border-t border-glass-border">
              <button
                type="button"
                aria-expanded={isOpen}
                onClick={() =>
                  setExpandedProvider((cur) => (cur === item.id ? null : item.id))
                }
                className={cn(
                  "flex w-full items-center justify-between gap-3 px-4 py-3 text-left transition-colors sm:px-5",
                  isOpen ? "bg-muted-30" : "hover:bg-muted-30",
                )}
              >
                <span className="flex min-w-0 items-center gap-2.5">
                  {isOpen ? (
                    <ChevronDown className="h-4 w-4 shrink-0 text-muted-foreground" />
                  ) : (
                    <ChevronRight className="h-4 w-4 shrink-0 text-muted-foreground" />
                  )}
                  <span className="min-w-0">
                    <span className="block truncate text-sm font-medium text-foreground">
                      {item.title}
                    </span>
                    <span className="block truncate text-xs text-muted-foreground">
                      {item.description}
                    </span>
                  </span>
                </span>

                <span className="inline-flex shrink-0 items-center gap-1.5 rounded-full border border-border bg-background px-2.5 py-0.5 text-[11px] font-mono text-muted-foreground">
                  {item.clearing ? (
                    <>
                      <span className="h-1.5 w-1.5 rounded-full bg-warning" />
                      <span>{t("settings:webSearchStatusWillClear")}</span>
                    </>
                  ) : hasDraft ? (
                    <>
                      <span className="h-1.5 w-1.5 rounded-full bg-foreground" />
                      <span>{t("settings:webSearchStatusUnsaved")}</span>
                    </>
                  ) : item.hasSaved ? (
                    <>
                      <span className="h-1.5 w-1.5 rounded-full bg-success" />
                      <span className="text-foreground">
                        {item.hint || t("settings:im.configured")}
                      </span>
                    </>
                  ) : (
                    <span className="font-sans">{t("settings:im.notConfigured")}</span>
                  )}
                </span>
              </button>

              {isOpen && (
                <div className="bg-muted-30 px-4 pb-4 pt-1 sm:px-5 space-y-2">
                  <div className="flex items-center gap-2">
                    <Input
                      type="password"
                      value={item.value}
                      onChange={(e) => {
                        invalidateTest()
                        item.setValue(e.target.value)
                        if (e.target.value.trim()) item.setClearing(false)
                      }}
                      placeholder={
                        item.hasSaved && !item.clearing
                          ? t("settings:webSearchKeyConfigured", {
                              hint: item.hint ?? "••••",
                            })
                          : item.placeholder
                      }
                      className="w-full font-mono text-xs"
                      autoComplete="off"
                      spellCheck={false}
                    />
                    {item.hasSaved && !item.clearing && (
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        onClick={() => {
                          invalidateTest()
                          item.setValue("")
                          item.setClearing(true)
                        }}
                      >
                        {t("common:clear")}
                      </Button>
                    )}
                    {item.clearing && (
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        onClick={() => {
                          invalidateTest()
                          item.setClearing(false)
                        }}
                      >
                        {t("settings:webSearchUndoClear")}
                      </Button>
                    )}
                  </div>
                  {item.hasSaved && !item.clearing && !item.value && (
                    <span className="block text-xs text-muted-foreground">
                      {t("settings:webSearchKeyKeepHint", {
                        hint: item.hint ?? "••••",
                      })}
                    </span>
                  )}
                  {item.clearing && (
                    <span className="block text-xs text-warning">
                      {t("settings:webSearchKeyWillClear")}
                    </span>
                  )}
                </div>
              )}
            </div>
          )
        })}

        {/* Collapsible SearXNG URL row */}
        <div className="-mx-4 sm:-mx-5 border-t border-glass-border">
          <button
            type="button"
            aria-expanded={expandedProvider === "searxng"}
            onClick={() =>
              setExpandedProvider((cur) => (cur === "searxng" ? null : "searxng"))
            }
            className={cn(
              "flex w-full items-center justify-between gap-3 px-4 py-3 text-left transition-colors sm:px-5",
              expandedProvider === "searxng" ? "bg-muted-30" : "hover:bg-muted-30",
            )}
          >
            <span className="flex min-w-0 items-center gap-2.5">
              {expandedProvider === "searxng" ? (
                <ChevronDown className="h-4 w-4 shrink-0 text-muted-foreground" />
              ) : (
                <ChevronRight className="h-4 w-4 shrink-0 text-muted-foreground" />
              )}
              <span className="min-w-0">
                <span className="block truncate text-sm font-medium text-foreground">
                  {t("settings:webSearchSearxngUrl")}
                </span>
                <span className="block truncate text-xs text-muted-foreground">
                  {t("settings:webSearchSearxngUrlDesc")}
                </span>
              </span>
            </span>

            <span className="inline-flex shrink-0 items-center gap-1.5 rounded-full border border-border bg-background px-2.5 py-0.5 text-[11px] font-mono text-muted-foreground">
              {searxngUrl.trim() ? (
                <>
                  <span className="h-1.5 w-1.5 rounded-full bg-success" />
                  <span className="max-w-[140px] truncate text-foreground">
                    {searxngUrl.trim()}
                  </span>
                </>
              ) : (
                <span className="font-sans">{t("settings:im.notConfigured")}</span>
              )}
            </span>
          </button>

          {expandedProvider === "searxng" && (
            <div className="bg-muted-30 px-4 pb-4 pt-1 sm:px-5">
              <Input
                value={searxngUrl}
                onChange={(e) => {
                  invalidateTest()
                  setSearxngUrl(e.target.value)
                }}
                placeholder="http://127.0.0.1:8080"
                className="w-full font-mono text-xs"
                spellCheck={false}
              />
            </div>
          )}
        </div>

        <div className={cn(settingsFooter, "flex flex-col gap-3")}>
          <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
            <span className="text-xs text-muted-foreground">
              {t("settings:webSearchFooterHint")}
            </span>
            <div className="flex gap-2">
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={runTest}
                disabled={testing || saving || provider === "disabled"}
              >
                {testing ? (
                  <Loader2 className="h-4 w-4 animate-spin" />
                ) : (
                  <Search className="h-4 w-4" />
                )}
                {t("settings:webSearchTest")}
              </Button>
              <Button
                type="button"
                size="sm"
                onClick={save}
                disabled={saving || testing || !hasChanges}
              >
                {saving ? <Loader2 className="h-4 w-4 animate-spin" /> : null}
                {t("common:save")}
              </Button>
            </div>
          </div>

          {testResult && (
            <div
              role="status"
              aria-live="polite"
              className={cn(
                "rounded-md border px-3 py-2 text-xs break-words",
                testResult.ok
                  ? "border-border bg-muted-30 text-foreground"
                  : "border-destructive bg-destructive-light text-destructive",
              )}
            >
              <div className="flex items-start gap-1.5 font-medium">
                {testResult.ok ? (
                  <Check className="mt-0.5 h-3.5 w-3.5 shrink-0 text-success" />
                ) : (
                  <X className="mt-0.5 h-3.5 w-3.5 shrink-0 text-destructive" />
                )}
                <span className="min-w-0 break-words">
                  {testResult.ok
                    ? t("settings:webSearchTestPass", {
                        engine: testResult.engine,
                        count: testResult.count,
                        ms: testResult.latency_ms,
                      })
                    : t("settings:webSearchTestFail", {
                        error: testResult.error || t("common:failed"),
                      })}
                </span>
              </div>
              {(testResult.sample_titles?.length ?? 0) > 0 && (
                <ul className="mt-1 list-disc space-y-0.5 pl-4 text-muted-foreground">
                  {testResult.sample_titles.map((title, idx) => (
                    <li key={idx} className="truncate">
                      {title}
                    </li>
                  ))}
                </ul>
              )}
            </div>
          )}
        </div>
      </div>
    </section>
  )
}
