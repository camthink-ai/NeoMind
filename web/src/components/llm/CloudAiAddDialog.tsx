/**
 * CloudAiAddDialog — add/edit dialog for the Cloud AI card.
 *
 * Protocol-first design: major cloud vendors now expose both OpenAI-compatible
 * and Anthropic-compatible endpoints, so Protocol (`openai` | `anthropic`) is
 * the top-level selector and vendor pills act as optional dual-protocol quick
 * fill templates (hidden in edit mode).
 */

import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ChevronDown, ChevronRight, Cloud } from 'lucide-react'
import { UnifiedFormDialog } from '@/components/dialog/UnifiedFormDialog'
import { FormField } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { PasswordInput } from '@/components/ui/password-input'
import { API_KEY_MASK } from '@/components/plugins/UniversalPluginConfigDialog'
import { api } from '@/lib/api'
import { cn } from '@/lib/utils'
import type { CreateLlmBackendRequest } from '@/types'

/** An existing instance loaded into the dialog for editing. */
export interface CloudAiEditTarget {
  id: string
  name: string
  /** Concrete stored backend_type ('openai' | 'anthropic' | legacy vendor). */
  backend_type: string
  endpoint: string
  model: string
  api_key_configured: boolean
  /** Stored context window, if any (prefill the ctx field on edit). */
  max_context?: number
}

interface Props {
  open: boolean
  onOpenChange: (open: boolean) => void
  /** Receives the payload plus the instance id when editing. */
  onSubmit: (data: CreateLlmBackendRequest, editingId?: string) => Promise<void>
  /** Present → edit mode. */
  editing?: CloudAiEditTarget | null
}

type Protocol = 'openai' | 'anthropic'

interface CloudPreset {
  id: string
  label: string
  defaultProtocol: Protocol
  defaultName: string
  endpoints: Partial<Record<Protocol, string>>
  models: Partial<Record<Protocol, string>>
}

const DEFAULTS: Record<Protocol, { endpoint: string; model: string }> = {
  openai: { endpoint: 'https://api.openai.com/v1', model: 'gpt-4.1-mini' },
  anthropic: { endpoint: 'https://api.anthropic.com/v1', model: 'claude-sonnet-4-5' },
}

const CLOUD_PRESETS: CloudPreset[] = [
  {
    id: 'openai',
    label: 'OpenAI',
    defaultProtocol: 'openai',
    defaultName: 'OpenAI',
    endpoints: { openai: 'https://api.openai.com/v1' },
    models: { openai: 'gpt-4.1-mini' },
  },
  {
    id: 'anthropic',
    label: 'Anthropic',
    defaultProtocol: 'anthropic',
    defaultName: 'Anthropic',
    endpoints: { anthropic: 'https://api.anthropic.com/v1' },
    models: { anthropic: 'claude-sonnet-4-5' },
  },
  {
    id: 'deepseek',
    label: 'DeepSeek',
    defaultProtocol: 'openai',
    defaultName: 'DeepSeek',
    endpoints: {
      openai: 'https://api.deepseek.com/v1',
      anthropic: 'https://api.deepseek.com/anthropic',
    },
    models: { openai: 'deepseek-chat', anthropic: 'deepseek-chat' },
  },
  {
    id: 'qwen',
    label: 'Qwen',
    defaultProtocol: 'openai',
    defaultName: 'Qwen',
    endpoints: {
      openai: 'https://dashscope.aliyuncs.com/compatible-mode/v1',
      anthropic: 'https://dashscope.aliyuncs.com/apps/anthropic',
    },
    models: { openai: 'qwen3.5-plus', anthropic: 'qwen3.5-plus' },
  },
  {
    id: 'glm',
    label: 'GLM',
    defaultProtocol: 'openai',
    defaultName: 'GLM',
    endpoints: {
      openai: 'https://open.bigmodel.cn/api/paas/v4',
      anthropic: 'https://open.bigmodel.cn/api/anthropic',
    },
    models: { openai: 'glm-5', anthropic: 'glm-5' },
  },
  {
    id: 'kimi',
    label: 'Kimi',
    defaultProtocol: 'openai',
    defaultName: 'Kimi',
    endpoints: {
      openai: 'https://api.moonshot.cn/v1',
      anthropic: 'https://api.moonshot.cn/anthropic',
    },
    models: { openai: 'kimi-k2.5', anthropic: 'kimi-k2.5' },
  },
  {
    id: 'minimax',
    label: 'MiniMax',
    defaultProtocol: 'openai',
    defaultName: 'MiniMax',
    endpoints: {
      openai: 'https://api.minimax.io/v1',
      anthropic: 'https://api.minimax.io/anthropic',
    },
    models: { openai: 'MiniMax-M2.5', anthropic: 'MiniMax-M2.5' },
  },
  {
    id: 'gemini',
    label: 'Gemini',
    defaultProtocol: 'openai',
    defaultName: 'Gemini',
    endpoints: {
      openai: 'https://generativelanguage.googleapis.com/v1beta/openai',
    },
    models: { openai: 'gemini-2.5-flash' },
  },
]

/** Map a stored backend_type onto a protocol path. Legacy vendor types
 *  (qwen/deepseek/glm/…) are all OpenAI-compatible endpoints. */
function protocolOf(backendType: string): Protocol {
  return backendType === 'anthropic' ? 'anthropic' : 'openai'
}

function formatCtxValue(raw: string): string | null {
  const n = Math.floor(Number(raw.trim()))
  if (!raw.trim() || !Number.isFinite(n) || n <= 0) return null
  if (n === 32768) return '32K'
  if (n === 131072) return '128K'
  if (n === 200000) return '200K'
  if (n % 1000 === 0 && n >= 10000) return `${n / 1000}K`
  if (n % 1024 === 0 && n >= 16384) return `${n / 1024}K`
  return String(n)
}

function formatCompactContext(tokens: number): string {
  if (tokens >= 1_000_000) {
    const m = tokens / 1_000_000
    if (tokens === 1_048_576 || tokens === 1_047_576 || Math.abs(m - Math.round(m)) < 0.05) {
      return `${Math.round(m)}M`
    }
    return `${m.toFixed(1)}M`
  }
  if (tokens >= 1000) return `${Math.round(tokens / 1000)}K`
  return String(tokens)
}

interface ModelCapabilityPreview {
  model: string
  matched_registry: boolean
  max_context: number
  supports_multimodal: boolean
  supports_thinking: boolean
  supports_tools: boolean
}

export function CloudAiAddDialog({ open, onOpenChange, onSubmit, editing }: Props) {
  const { t } = useTranslation(['plugins'])
  const [selectedPresetId, setSelectedPresetId] = useState<string>('openai')
  const [protocol, setProtocol] = useState<Protocol>('openai')
  const [name, setName] = useState('')
  const [endpoint, setEndpoint] = useState(DEFAULTS.openai.endpoint)
  const [model, setModel] = useState(DEFAULTS.openai.model)
  const [apiKey, setApiKey] = useState('')
  const [ctx, setCtx] = useState<string>('')
  const [advancedOpen, setAdvancedOpen] = useState(false)

  // Dirty flags prevent automatic preset/protocol updates from overwriting
  // values the user has manually customized.
  const [nameDirty, setNameDirty] = useState(false)
  const [endpointDirty, setEndpointDirty] = useState(false)
  const [modelDirty, setModelDirty] = useState(false)

  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [preview, setPreview] = useState<ModelCapabilityPreview | null>(null)
  const lookupSeqRef = useRef(0)

  useEffect(() => {
    if (!open) {
      lookupSeqRef.current += 1
      setPreview(null)
      return
    }
    const trimmed = model.trim()
    if (!trimmed) {
      lookupSeqRef.current += 1
      setPreview(null)
      return
    }
    const reqId = ++lookupSeqRef.current
    const timer = window.setTimeout(() => {
      const promise = api.lookupModelCapabilities?.(trimmed, protocol)
      if (!promise) return
      promise
        .then((res) => {
          if (reqId === lookupSeqRef.current) {
            setPreview(res ?? null)
          }
        })
        .catch(() => {
          if (reqId === lookupSeqRef.current) {
            setPreview(null)
          }
        })
    }, 220)
    return () => window.clearTimeout(timer)
  }, [open, model, protocol])

  useEffect(() => {
    if (!open) return
    setError(null)
    if (editing) {
      const p = protocolOf(editing.backend_type)
      setSelectedPresetId('custom')
      setProtocol(p)
      setName(editing.name)
      setEndpoint(editing.endpoint)
      setModel(editing.model)
      setCtx(editing.max_context ? String(editing.max_context) : '')
      setAdvancedOpen(Boolean(editing.max_context))
      // Never returned by the API — sentinel mask says "configured".
      setApiKey(editing.api_key_configured ? API_KEY_MASK : '')
      setNameDirty(true)
      setEndpointDirty(true)
      setModelDirty(true)
    } else {
      setSelectedPresetId('openai')
      setProtocol('openai')
      setName('')
      setEndpoint(DEFAULTS.openai.endpoint)
      setModel(DEFAULTS.openai.model)
      setApiKey('')
      setCtx('')
      setAdvancedOpen(false)
      setNameDirty(false)
      setEndpointDirty(false)
      setModelDirty(false)
    }
  }, [open, editing])

  const applyPreset = (presetId: string) => {
    setError(null)
    setSelectedPresetId(presetId)
    if (presetId === 'custom') return
    const preset = CLOUD_PRESETS.find((p) => p.id === presetId)
    if (!preset) return

    // Preserve active protocol when the vendor exposes both OpenAI & Anthropic.
    const nextProtocol: Protocol = preset.endpoints[protocol] ? protocol : preset.defaultProtocol
    setProtocol(nextProtocol)
    const nextEndpoint = preset.endpoints[nextProtocol] ?? DEFAULTS[nextProtocol].endpoint
    const nextModel = preset.models[nextProtocol] ?? DEFAULTS[nextProtocol].model
    setEndpoint(nextEndpoint)
    setModel(nextModel)
    setEndpointDirty(false)
    setModelDirty(false)
    if (!nameDirty) {
      setName(preset.defaultName)
    }
  }

  const switchProtocol = (nextProtocol: Protocol) => {
    setProtocol(nextProtocol)
    setError(null)
    if (editing) return

    const preset = CLOUD_PRESETS.find((p) => p.id === selectedPresetId)
    if (preset && !preset.endpoints[nextProtocol]) {
      setSelectedPresetId(endpointDirty ? 'custom' : nextProtocol)
    }
    if (!endpointDirty) {
      setEndpoint(preset?.endpoints[nextProtocol] ?? DEFAULTS[nextProtocol].endpoint)
    }
    if (!modelDirty) {
      const presetModel = preset?.models[nextProtocol]
      setModel(presetModel ?? DEFAULTS[nextProtocol].model)
    }
  }

  const keyProvided =
    apiKey.trim() && apiKey !== API_KEY_MASK ? apiKey.trim() : undefined

  const handleSubmit = async () => {
    if (!name.trim() || !endpoint.trim() || !model.trim() || (!editing && !keyProvided)) {
      setError(t('plugins:llm.cloudFillRequired'))
      return
    }
    setSaving(true)
    const trimmedCtx = ctx.trim()
    const parsedCtx = Number(trimmedCtx)
    const validCtx =
      trimmedCtx !== '' && Number.isFinite(parsedCtx) && Math.floor(parsedCtx) > 0
        ? Math.floor(parsedCtx)
        : undefined
    try {
      await onSubmit(
        {
          name: name.trim(),
          backend_type: protocol,
          endpoint: endpoint.trim(),
          model: model.trim(),
          ...(keyProvided ? { api_key: keyProvided } : {}),
          temperature: 0.7,
          ...(protocol === 'openai' ? { top_p: 0.9 } : {}),
          ...(validCtx !== undefined ? { max_context: validCtx } : {}),
        },
        editing?.id
      )
      onOpenChange(false)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setSaving(false)
    }
  }

  const activePreview = preview && preview.model === model.trim() ? preview : null
  const ctxFormatted = formatCtxValue(ctx)
  const ctxBadgeLabel = ctxFormatted
    ? t('plugins:llm.cloudCtxBadgeCustom', {
        defaultValue: 'Context: {{value}}',
        value: ctxFormatted,
      })
    : activePreview
      ? t('plugins:llm.cloudCtxBadgeAutoDetected', {
          defaultValue: 'Context: Auto ({{value}})',
          value: formatCompactContext(activePreview.max_context),
        })
      : t('plugins:llm.cloudCtxBadgeAuto', { defaultValue: 'Context: Auto' })

  return (
    <UnifiedFormDialog
      open={open}
      onOpenChange={onOpenChange}
      title={editing ? t('plugins:llm.cloudEditTitle') : t('plugins:llm.cloudAddTitle')}
      icon={
        <span className="inline-flex h-7 w-7 items-center justify-center rounded-md border border-border bg-muted text-foreground">
          <Cloud className="h-4 w-4" />
        </span>
      }
      width="md"
      className="z-[110]"
      loading={false}
      isSubmitting={saving}
      onSubmit={handleSubmit}
      submitLabel={editing ? t('common:save', { defaultValue: 'Save' }) : t('common:add', { defaultValue: 'Add' })}
      cancelLabel={t('common:cancel', { defaultValue: 'Cancel' })}
      submitDisabled={!name.trim() || !endpoint.trim() || !model.trim() || (!editing && !keyProvided) || saving}
      submitError={error ?? undefined}
    >
      <div className="space-y-4">
        {/* Provider quick-fill presets (add mode only) */}
        {!editing && (
          <div className="space-y-1.5">
            <div className="text-xs font-medium text-muted-foreground">
              {t('plugins:llm.cloudProvider', { defaultValue: 'Provider preset' })}
            </div>
            <div className="flex flex-wrap gap-1.5" role="group" aria-label={t('plugins:llm.cloudProvider', { defaultValue: 'Provider preset' })}>
              {CLOUD_PRESETS.map((preset) => {
                const active = selectedPresetId === preset.id
                return (
                  <button
                    key={preset.id}
                    type="button"
                    aria-pressed={active}
                    onClick={() => applyPreset(preset.id)}
                    className={cn(
                      'inline-flex h-7 items-center rounded-full border px-2.5 text-xs font-medium transition-colors',
                      active
                        ? 'border-primary bg-primary text-primary-foreground'
                        : 'border-border bg-background text-muted-foreground hover:bg-muted hover:text-foreground'
                    )}
                  >
                    {preset.label}
                  </button>
                )
              })}
              <button
                type="button"
                aria-pressed={selectedPresetId === 'custom'}
                onClick={() => applyPreset('custom')}
                className={cn(
                  'inline-flex h-7 items-center rounded-full border px-2.5 text-xs font-medium transition-colors',
                  selectedPresetId === 'custom'
                    ? 'border-primary bg-primary text-primary-foreground'
                    : 'border-border bg-background text-muted-foreground hover:bg-muted hover:text-foreground'
                )}
              >
                {t('plugins:llm.cloudProviderCustom', { defaultValue: 'Custom' })}
              </button>
            </div>
          </div>
        )}

        {/* Protocol selector (segmented toggle) */}
        <div className="space-y-1.5">
          <div className="text-sm font-medium text-foreground">
            {t('plugins:llm.cloudProtocol')}
          </div>
          <div
            role="radiogroup"
            aria-label={t('plugins:llm.cloudProtocol')}
            className="grid grid-cols-2 gap-1 rounded-lg border border-border bg-muted p-1"
          >
            {(['openai', 'anthropic'] as const).map((p) => {
              const active = protocol === p
              return (
                <button
                  key={p}
                  type="button"
                  role="radio"
                  aria-checked={active}
                  onClick={() => switchProtocol(p)}
                  className={cn(
                    'h-8 rounded-md px-3 text-xs font-medium transition-all',
                    active
                      ? 'border border-border bg-card text-foreground shadow-sm'
                      : 'border border-transparent text-muted-foreground hover:text-foreground'
                  )}
                >
                  {t(`plugins:llm.protocol.${p}.name`)}
                </button>
              )
            })}
          </div>
        </div>

        {/* Name + Model side-by-side */}
        <div className="space-y-1.5">
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <FormField label={t('plugins:llm.name')}>
              <Input
                value={name}
                onChange={(e) => {
                  setName(e.target.value)
                  setNameDirty(e.target.value.trim().length > 0)
                }}
                placeholder="my-cloud-llm"
              />
            </FormField>

            <FormField label={t('plugins:llm.model')}>
              <Input
                value={model}
                onChange={(e) => {
                  setModel(e.target.value)
                  setModelDirty(true)
                }}
                className="font-mono text-sm"
              />
            </FormField>
          </div>
          {activePreview && (
            <div
              data-testid="cloud-model-preview"
              className="flex flex-wrap items-center gap-1.5 pt-0.5 text-[11px] text-muted-foreground"
            >
              <span>
                {t('plugins:llm.cloudDetectedPrefix', { defaultValue: 'Detected' })}
              </span>
              <span className="rounded border border-border bg-muted px-1.5 py-0.5 font-mono font-medium leading-none text-foreground">
                {formatCompactContext(activePreview.max_context)}
              </span>
              {activePreview.supports_multimodal && (
                <span className="rounded bg-muted px-1.5 py-0.5 leading-none text-muted-foreground">
                  {t('plugins:llm.cloudCapVision', { defaultValue: 'Vision' })}
                </span>
              )}
              {activePreview.supports_thinking && (
                <span className="rounded bg-muted px-1.5 py-0.5 leading-none text-muted-foreground">
                  {t('plugins:llm.cloudCapThinking', { defaultValue: 'Thinking' })}
                </span>
              )}
              {activePreview.supports_tools && (
                <span className="rounded bg-muted px-1.5 py-0.5 leading-none text-muted-foreground">
                  {t('plugins:llm.cloudCapTools', { defaultValue: 'Tools' })}
                </span>
              )}
            </div>
          )}
        </div>

        {/* Endpoint */}
        <div className="space-y-1.5">
          <div className="flex items-center justify-between gap-2">
            <label className="text-sm font-medium text-foreground">
              {t('plugins:llm.endpoint')}
            </label>
            {protocol === 'anthropic' && (
              <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[11px] font-medium text-muted-foreground">
                {t('plugins:llm.cloudEndpointAutoV1', { defaultValue: '/v1 auto' })}
              </span>
            )}
          </div>
          <Input
            value={endpoint}
            onChange={(e) => {
              setEndpoint(e.target.value)
              setEndpointDirty(true)
            }}
            placeholder="https://…"
            className="font-mono text-sm"
          />
        </div>

        {/* API Key */}
        <FormField label={t('plugins:llm.apiKey')}>
          <PasswordInput
            value={apiKey}
            onChange={(e) => setApiKey(e.target.value)}
            placeholder={
              editing && editing.api_key_configured
                ? t('plugins:llm.apiKeyKeepHint')
                : 'sk-…'
            }
          />
        </FormField>

        {/* Collapsible Advanced: Context window override */}
        <div className="overflow-hidden rounded-lg border border-border bg-background">
          <button
            type="button"
            aria-expanded={advancedOpen}
            onClick={() => setAdvancedOpen((prev) => !prev)}
            className="flex w-full items-center justify-between px-3 py-2.5 text-left text-xs font-medium text-foreground transition-colors hover:bg-muted-30"
          >
            <span className="flex items-center gap-1.5">
              {advancedOpen ? (
                <ChevronDown className="h-3.5 w-3.5 text-muted-foreground" />
              ) : (
                <ChevronRight className="h-3.5 w-3.5 text-muted-foreground" />
              )}
              <span>{t('plugins:llm.cloudAdvanced', { defaultValue: 'Advanced' })}</span>
            </span>
            <span className="rounded-full bg-muted px-2 py-0.5 text-[11px] font-medium text-muted-foreground">
              {ctxBadgeLabel}
            </span>
          </button>

          {advancedOpen && (
            <div className="space-y-1.5 border-t border-border bg-muted-30 px-3 py-3">
              <div className="flex items-center justify-between gap-2">
                <label className="text-xs font-medium text-foreground">
                  {t('plugins:llm.cloudCtx')}
                </label>
                {ctx.trim() !== '' && (
                  <button
                    type="button"
                    onClick={() => setCtx('')}
                    className="text-[11px] font-medium text-muted-foreground transition-colors hover:text-foreground"
                  >
                    {t('plugins:llm.cloudCtxAuto', { defaultValue: 'Auto' })}
                  </button>
                )}
              </div>
              <Input
                data-testid="cloud-ctx-input"
                value={ctx}
                onChange={(e) => setCtx(e.target.value)}
                placeholder={t('plugins:llm.cloudCtxPlaceholder', { defaultValue: 'Auto' })}
                inputMode="numeric"
                className="h-8 font-mono text-xs"
              />
              <p className="text-[11px] text-muted-foreground">
                {t('plugins:llm.cloudCtxHelp')}
              </p>
            </div>
          )}
        </div>
      </div>
    </UnifiedFormDialog>
  )
}
