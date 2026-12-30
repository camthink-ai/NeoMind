import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { BrainCircuit, Eye } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select'
import { FormField } from '@/components/ui/field'
import { UnifiedFormDialog } from '@/components/dialog/UnifiedFormDialog'
import { toast } from '@/hooks/use-toast'
import { api } from '@/lib/api'
import { useStore } from '@/store'
import type { BuiltinLlmStatus, GpuOffloadDecision, LlmBackendInstance } from '@/types'
import { BUILTIN_CTX_PRESETS } from './types'
import { DecisionCompanionDialog } from './DecisionCompanionDialog'

interface BuiltinEngineDialogsProps {
  builtinStatus: BuiltinLlmStatus | null
  externalDecisionInstance?: LlmBackendInstance | null
  ctxOpen: boolean
  onCtxOpenChange: (open: boolean) => void
  vlmOpen: boolean
  onVlmOpenChange: (open: boolean) => void
  decisionOpen: boolean
  onDecisionOpenChange: (open: boolean) => void
  onOpenWizardPicker?: () => void
  onConnectExternalDecision?: () => void
  onRefreshBuiltinStatus: () => Promise<void>
  onReloadBackends: (quiet?: boolean) => Promise<void>
}

interface CtxPresetFieldProps {
  customMode: boolean
  customText: string
  presetValue: number | null
  defaultCtx?: number
  onCustomModeChange: (custom: boolean) => void
  onCustomTextChange: (text: string) => void
  onPresetValueChange: (val: number) => void
}

function CtxPresetField({
  customMode,
  customText,
  presetValue,
  defaultCtx,
  onCustomModeChange,
  onCustomTextChange,
  onPresetValueChange,
}: CtxPresetFieldProps) {
  const { t } = useTranslation(['plugins'])
  return (
    <FormField label={t('plugins:llm.builtinCtx')} helpText={t('plugins:llm.builtinCtxHelp')}>
      <Select
        value={customMode ? 'custom' : String(presetValue ?? '')}
        onValueChange={(v) => {
          if (v === 'custom') {
            if (customText === '') onCustomTextChange(String(presetValue ?? ''))
            onCustomModeChange(true)
          } else {
            onCustomModeChange(false)
            onPresetValueChange(Number(v))
          }
        }}
      >
        <SelectTrigger className="w-full font-mono">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {BUILTIN_CTX_PRESETS.map((n) => (
            <SelectItem key={n} value={String(n)}>
              {(n / 1024).toFixed(0)}K
              {defaultCtx != null && n === defaultCtx ? ` · ${t('plugins:llm.builtinCtxDefault')}` : ''}
            </SelectItem>
          ))}
          <SelectItem value="custom">
            {customMode && customText
              ? `${t('plugins:llm.builtinCtxCustom')} · ${(Number(customText) / 1024).toFixed(1)}K`
              : t('plugins:llm.builtinCtxCustom')}
          </SelectItem>
        </SelectContent>
      </Select>
      {customMode && (
        <Input
          type="number"
          min={1024}
          max={1_048_576}
          step={1024}
          value={customText}
          onChange={(e) => onCustomTextChange(e.target.value)}
          className="mt-2 font-mono"
          placeholder="1024 – 1048576"
        />
      )}
    </FormField>
  )
}

interface NglPinFieldProps {
  mode: 'auto' | 'custom'
  text: string
  fallbackNgl?: number | null
  onModeChange: (mode: 'auto' | 'custom') => void
  onTextChange: (text: string) => void
}

function NglPinField({ mode, text, fallbackNgl, onModeChange, onTextChange }: NglPinFieldProps) {
  const { t } = useTranslation(['plugins'])
  return (
    <FormField label={t('plugins:llm.builtinNgl')} helpText={t('plugins:llm.builtinNglHelp')}>
      <Select
        value={mode}
        onValueChange={(v) => {
          const nextMode = v as 'auto' | 'custom'
          onModeChange(nextMode)
          if (nextMode === 'custom' && text === '' && fallbackNgl != null) {
            onTextChange(String(fallbackNgl))
          }
        }}
      >
        <SelectTrigger className="w-full font-mono">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="auto">{t('plugins:llm.builtinNglAuto')}</SelectItem>
          <SelectItem value="custom">{t('plugins:llm.builtinNglCustom')}</SelectItem>
        </SelectContent>
      </Select>
      {mode === 'custom' && (
        <Input
          type="number"
          min={0}
          max={65_535}
          value={text}
          onChange={(e) => onTextChange(e.target.value)}
          className="mt-2 font-mono"
          placeholder="0 – 65535"
        />
      )}
    </FormField>
  )
}

function initGpuPin(gpu?: GpuOffloadDecision | null): { mode: 'auto' | 'custom'; text: string } {
  const gpuPinned = gpu?.ngl != null && (gpu.note ?? '').includes('pinned')
  return {
    mode: gpuPinned ? 'custom' : 'auto',
    text: gpuPinned ? String(gpu!.ngl) : '',
  }
}

export function BuiltinEngineDialogs({
  builtinStatus,
  externalDecisionInstance,
  ctxOpen,
  onCtxOpenChange,
  vlmOpen,
  onVlmOpenChange,
  decisionOpen,
  onDecisionOpenChange,
  onOpenWizardPicker,
  onConnectExternalDecision,
  onRefreshBuiltinStatus,
  onReloadBackends,
}: BuiltinEngineDialogsProps) {
  const { t } = useTranslation(['plugins', 'common'])

  // Main engine dialog state
  const [ctxDialogInput, setCtxDialogInput] = useState<number | null>(null)
  const [ctxCustomMode, setCtxCustomMode] = useState(false)
  const [ctxCustomText, setCtxCustomText] = useState('')
  const [parallelInput, setParallelInput] = useState<number | 'auto'>('auto')
  const [kvInput, setKvInput] = useState<'q8_0' | 'f16'>('q8_0')
  const [nglMode, setNglMode] = useState<'auto' | 'custom'>('auto')
  const [nglText, setNglText] = useState('')
  const [ctxDialogSaving, setCtxDialogSaving] = useState(false)
  const [ctxDialogError, setCtxDialogError] = useState<string | null>(null)

  // Companion VLM engine dialog state
  const [vlmDialogInput, setVlmDialogInput] = useState<number | null>(null)
  const [vlmCustomMode, setVlmCustomMode] = useState(false)
  const [vlmCustomText, setVlmCustomText] = useState('')
  const [vlmKvInput, setVlmKvInput] = useState<'q8_0' | 'f16'>('q8_0')
  const [vlmNglMode, setVlmNglMode] = useState<'auto' | 'custom'>('auto')
  const [vlmNglText, setVlmNglText] = useState('')
  const [vlmDialogSaving, setVlmDialogSaving] = useState(false)
  const [vlmDialogError, setVlmDialogError] = useState<string | null>(null)

  const ctxSeededRef = useRef(false)
  const vlmSeededRef = useRef(false)

  // Seed main engine fields once per dialog open (ignore background 3s status polls).
  useEffect(() => {
    if (!ctxOpen) {
      ctxSeededRef.current = false
      return
    }
    if (!builtinStatus || ctxSeededRef.current) return
    ctxSeededRef.current = true
    const cur = builtinStatus.ctx_override ?? builtinStatus.ctx ?? builtinStatus.default_ctx ?? 32768
    const onPreset = BUILTIN_CTX_PRESETS.includes(cur)
    setCtxCustomMode(!onPreset)
    setCtxCustomText(onPreset ? '' : String(cur))
    setCtxDialogInput(onPreset ? cur : null)
    const pin = initGpuPin(builtinStatus.gpu_offload)
    setNglMode(pin.mode)
    setNglText(pin.text)
    setParallelInput(builtinStatus.parallel == null ? 'auto' : builtinStatus.parallel)
    setKvInput(builtinStatus.kv_cache === 'f16' ? 'f16' : 'q8_0')
    setCtxDialogError(null)
  }, [ctxOpen, builtinStatus])

  // Seed companion VLM fields once per dialog open (preserve configured kv_cache).
  useEffect(() => {
    if (!vlmOpen) {
      vlmSeededRef.current = false
      return
    }
    if (!builtinStatus || vlmSeededRef.current) return
    vlmSeededRef.current = true
    const cur = builtinStatus.companion?.ctx ?? 32768
    const onPreset = BUILTIN_CTX_PRESETS.includes(cur)
    setVlmCustomMode(!onPreset)
    setVlmCustomText(onPreset ? '' : String(cur))
    setVlmDialogInput(onPreset ? cur : null)
    const pin = initGpuPin(builtinStatus.companion?.gpu_offload)
    setVlmNglMode(pin.mode)
    setVlmNglText(pin.text)
    setVlmKvInput(builtinStatus.companion?.kv_cache === 'f16' ? 'f16' : 'q8_0')
    setVlmDialogError(null)
  }, [vlmOpen, builtinStatus])

  const invalidateAndSyncStore = async () => {
    await onRefreshBuiltinStatus()
    await onReloadBackends(true)
    const { fetchCache } = await import('@/lib/utils/async')
    fetchCache.invalidate('llmBackends')
    await useStore.getState().loadBackends()
  }

  return (
    <>
      <UnifiedFormDialog
        open={ctxOpen}
        onOpenChange={(o) => {
          onCtxOpenChange(o)
          if (!o) setCtxDialogError(null)
        }}
        title={t('plugins:llm.builtinEngineSettings')}
        icon={<BrainCircuit className="h-5 w-5 text-muted-foreground" />}
        className="z-[110]"
        isSubmitting={ctxDialogSaving}
        onSubmit={async () => {
          const v = ctxCustomMode ? Number(ctxCustomText) : ctxDialogInput
          if (v == null || !Number.isFinite(v) || v < 1024 || v > 1_048_576) {
            setCtxDialogError(t('plugins:llm.builtinCtxInvalid'))
            return
          }
          if (nglMode === 'custom') {
            const pin = Number(nglText)
            if (nglText.trim() === '' || !Number.isInteger(pin) || pin < 0 || pin > 65_535) {
              setCtxDialogError(t('plugins:llm.builtinNglInvalid'))
              return
            }
          }
          const ngl: number | 'auto' = nglMode === 'custom' ? Number(nglText) : 'auto'
          setCtxDialogSaving(true)
          setCtxDialogError(null)
          try {
            await api.restartBuiltinLlm({ ctx: v, parallel: parallelInput, kv: kvInput, ngl })
            toast({ title: t('plugins:llm.builtinEngineApplied') })
            onCtxOpenChange(false)
            await invalidateAndSyncStore()
          } catch (e) {
            setCtxDialogError(e instanceof Error ? e.message : String(e))
          } finally {
            setCtxDialogSaving(false)
          }
        }}
        submitLabel={t('plugins:llm.builtinCtxApply')}
        submitDisabled={ctxDialogSaving}
        submitError={ctxDialogError ?? undefined}
        footerPrefix={
          builtinStatus != null &&
          (builtinStatus.ctx_override != null ||
            builtinStatus.parallel == null ||
            builtinStatus.parallel !== 1 ||
            builtinStatus.kv_cache === 'f16') ? (
            <Button
              size="sm"
              variant="ghost"
              type="button"
              disabled={ctxDialogSaving}
              onClick={async () => {
                setCtxDialogSaving(true)
                try {
                  await api.restartBuiltinLlm({
                    ctx: builtinStatus.default_ctx!,
                    parallel: 1,
                    kv: 'q8_0',
                    ngl: 'auto',
                  })
                  toast({ title: t('plugins:llm.builtinCtxReset') })
                  onCtxOpenChange(false)
                  setCtxDialogInput(null)
                  await invalidateAndSyncStore()
                } catch (e) {
                  setCtxDialogError(e instanceof Error ? e.message : String(e))
                } finally {
                  setCtxDialogSaving(false)
                }
              }}
            >
              {t('plugins:llm.builtinCtxResetBtn')}
            </Button>
          ) : undefined
        }
      >
        <div className="space-y-4">
          <CtxPresetField
            customMode={ctxCustomMode}
            customText={ctxCustomText}
            presetValue={ctxDialogInput}
            defaultCtx={builtinStatus?.default_ctx ?? 32768}
            onCustomModeChange={setCtxCustomMode}
            onCustomTextChange={setCtxCustomText}
            onPresetValueChange={setCtxDialogInput}
          />
          <FormField
            label={t('plugins:llm.builtinParallel')}
            helpText={t('plugins:llm.builtinParallelHelp')}
          >
            <Select
              value={String(parallelInput)}
              onValueChange={(v) => setParallelInput(v === 'auto' ? 'auto' : Number(v))}
            >
              <SelectTrigger className="w-full font-mono">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="auto">{t('plugins:llm.builtinParallelAuto')}</SelectItem>
                {[1, 2, 4].map((n) => (
                  <SelectItem key={n} value={String(n)}>
                    {String(n)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FormField>
          <FormField label={t('plugins:llm.builtinKv')} helpText={t('plugins:llm.builtinKvHelp')}>
            <Select value={kvInput} onValueChange={(v) => setKvInput(v as 'q8_0' | 'f16')}>
              <SelectTrigger className="w-full font-mono">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="q8_0">q8_0</SelectItem>
                <SelectItem value="f16">f16</SelectItem>
              </SelectContent>
            </Select>
          </FormField>
          <NglPinField
            mode={nglMode}
            text={nglText}
            fallbackNgl={builtinStatus?.gpu_offload?.ngl}
            onModeChange={setNglMode}
            onTextChange={setNglText}
          />
        </div>
      </UnifiedFormDialog>

      <UnifiedFormDialog
        open={vlmOpen}
        onOpenChange={(o) => {
          onVlmOpenChange(o)
          if (!o) setVlmDialogError(null)
        }}
        title={t('plugins:llm.companionSettings')}
        icon={<Eye className="h-5 w-5 text-muted-foreground" />}
        className="z-[110]"
        isSubmitting={vlmDialogSaving}
        onSubmit={async () => {
          const v = vlmCustomMode ? Number(vlmCustomText) : vlmDialogInput
          if (v == null || !Number.isFinite(v) || v < 1024 || v > 1_048_576) {
            setVlmDialogError(t('plugins:llm.builtinCtxInvalid'))
            return
          }
          if (vlmNglMode === 'custom') {
            const pin = Number(vlmNglText)
            if (vlmNglText.trim() === '' || !Number.isInteger(pin) || pin < 0 || pin > 65_535) {
              setVlmDialogError(t('plugins:llm.builtinNglInvalid'))
              return
            }
          }
          const vlmNgll: number | 'auto' = vlmNglMode === 'custom' ? Number(vlmNglText) : 'auto'
          setVlmDialogSaving(true)
          setVlmDialogError(null)
          try {
            await api.restartBuiltinLlm({ vlm_ctx: v, vlm_kv: vlmKvInput, vlm_ngl: vlmNgll })
            toast({ title: t('plugins:llm.builtinEngineApplied') })
            onVlmOpenChange(false)
            await onRefreshBuiltinStatus()
          } catch (e) {
            setVlmDialogError(e instanceof Error ? e.message : String(e))
          } finally {
            setVlmDialogSaving(false)
          }
        }}
        submitLabel={t('plugins:llm.companionApply')}
        submitDisabled={vlmDialogSaving}
        submitError={vlmDialogError ?? undefined}
      >
        <div className="space-y-4">
          <CtxPresetField
            customMode={vlmCustomMode}
            customText={vlmCustomText}
            presetValue={vlmDialogInput}
            onCustomModeChange={setVlmCustomMode}
            onCustomTextChange={setVlmCustomText}
            onPresetValueChange={setVlmDialogInput}
          />
          <FormField label={t('plugins:llm.builtinKv')} helpText={t('plugins:llm.builtinKvHelp')}>
            <Select value={vlmKvInput} onValueChange={(v) => setVlmKvInput(v as 'q8_0' | 'f16')}>
              <SelectTrigger className="w-full font-mono">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="q8_0">q8_0</SelectItem>
                <SelectItem value="f16">f16</SelectItem>
              </SelectContent>
            </Select>
          </FormField>
          <NglPinField
            mode={vlmNglMode}
            text={vlmNglText}
            fallbackNgl={builtinStatus?.companion?.gpu_offload?.ngl}
            onModeChange={setVlmNglMode}
            onTextChange={setVlmNglText}
          />
        </div>
      </UnifiedFormDialog>

      <DecisionCompanionDialog
        open={decisionOpen}
        onOpenChange={onDecisionOpenChange}
        builtinStatus={builtinStatus}
        externalDecisionInstance={externalDecisionInstance}
        invalidateAndSyncStore={invalidateAndSyncStore}
        onOpenWizardPicker={onOpenWizardPicker}
        onConnectExternalDecision={onConnectExternalDecision}
      />
    </>
  )
}
