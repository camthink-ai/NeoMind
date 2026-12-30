/**
 * LocalLlmConfigDialog — dedicated add/edit dialog for Ollama & llama.cpp.
 *
 * Matches CloudAiAddDialog's modern monochrome design system (semantic tokens,
 * clean capability rows without rainbow icon colors, single refresh trigger,
 * and collapsible Advanced / Sampling Parameters drawer).
 */

import { useTranslation } from 'react-i18next'
import { Cpu, RefreshCw, Server } from 'lucide-react'
import { UnifiedFormDialog } from '@/components/dialog/UnifiedFormDialog'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import type { PluginInstance } from '@/components/plugins/UniversalPluginConfigDialog'
import { cn } from '@/lib/utils'
import { LocalLlamaCppSection } from './local/LocalLlamaCppSection'
import { LocalOllamaSection } from './local/LocalOllamaSection'
import { LocalSamplingSection } from './local/LocalSamplingSection'
import { formatSamplingDecimal, formatSamplingInt } from './local/types'
import { useLocalLlmDialogState } from './local/useLocalLlmDialogState'

export interface LocalLlmConfigDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  backendType: 'ollama' | 'llamacpp'
  editingInstance?: PluginInstance | null
  onCreate: (name: string, config: Record<string, unknown>) => Promise<unknown>
  onUpdate: (id: string, config: Record<string, unknown>) => Promise<unknown>
  onRefresh: () => Promise<void>
}

export function LocalLlmConfigDialog({
  open,
  onOpenChange,
  backendType,
  editingInstance,
  onCreate,
  onUpdate,
  onRefresh,
}: LocalLlmConfigDialogProps) {
  const { t } = useTranslation(['plugins', 'common'])
  const state = useLocalLlmDialogState({
    open,
    onOpenChange,
    backendType,
    editingInstance,
    onCreate,
    onUpdate,
    onRefresh,
  })

  const isActiveStatus = editingInstance
    ? editingInstance.status?.connected ??
      editingInstance.status?.active ??
      editingInstance.running ??
      editingInstance.enabled
    : false

  const title = state.isOllama
    ? state.isEditing
      ? t('plugins:llm.ollamaEditTitle', { defaultValue: 'Edit Ollama Instance' })
      : t('plugins:llm.ollamaAddTitle', { defaultValue: 'Add Ollama Instance' })
    : state.isEditing
      ? t('plugins:llm.llamacppEditTitle', { defaultValue: 'Edit llama.cpp Server' })
      : t('plugins:llm.llamacppAddTitle', { defaultValue: 'Add llama.cpp Server' })

  const IconComp = state.isOllama ? Server : Cpu

  const tempPreview = formatSamplingDecimal(state.temperature, '0.7')
  const topPPreview = formatSamplingDecimal(state.topP, '0.9')
  const topKPreview = formatSamplingInt(state.topK, '20')
  const samplingSummary = state.isOllama
    ? `temp ${tempPreview} · top-p ${topPPreview} · k ${topKPreview}`
    : `${state.apiKey.trim() ? t('plugins:llm.localApiKeySet', { defaultValue: 'Key set' }) : t('plugins:llm.localNoApiKey', { defaultValue: 'No key' })} · temp ${tempPreview} · top-p ${topPPreview}`

  const llamaModelName =
    (state.llamacppServerInfo?.status === 'ok'
      ? state.llamacppServerInfo.server.model_name
      : undefined) ||
    (!state.endpointChanged ? (editingInstance?.config?.model as string | undefined) : undefined)

  return (
    <UnifiedFormDialog
      open={open}
      onOpenChange={onOpenChange}
      title={title}
      icon={
        <span className="inline-flex h-7 w-7 items-center justify-center rounded-md border border-border bg-muted text-foreground">
          <IconComp className="h-4 w-4" />
        </span>
      }
      width="md"
      className="z-[110]"
      isSubmitting={state.saving}
      onSubmit={state.handleSubmit}
      submitLabel={
        state.isEditing
          ? t('common:save', { defaultValue: 'Save' })
          : t('common:create', { defaultValue: 'Create' })
      }
      cancelLabel={t('common:cancel', { defaultValue: 'Cancel' })}
      submitDisabled={
        state.saving || !state.endpoint.trim() || (state.isOllama && !state.selectedModel.trim())
      }
      submitError={state.submitError}
    >
      <div className="space-y-4">
        <div className="space-y-1.5">
          <div className="flex items-center justify-between gap-2">
            <label className="text-sm font-medium text-foreground">
              {t('plugins:llm.endpoint')}
            </label>
            {state.isOllama && state.ollamaConnected === true && (
              <span className="inline-flex items-center gap-1.5 text-[11px] font-medium text-success">
                <span className="h-1.5 w-1.5 rounded-full bg-success" />
                {t('plugins:llm.localConnectedModels', {
                  count: state.ollamaModels.length,
                  defaultValue: 'Connected · {{count}} models',
                })}
              </span>
            )}
            {state.isOllama && state.ollamaConnected === false && (
              <span className="text-[11px] font-medium text-error">
                {t('plugins:llm.serverUnreachable', { defaultValue: 'Server Unreachable' })}
              </span>
            )}
          </div>

          <div className="flex items-center gap-2">
            <Input
              value={state.endpoint}
              onChange={(e) => state.setEndpoint(e.target.value)}
              placeholder={state.isOllama ? 'http://localhost:11434' : 'http://127.0.0.1:8080'}
              className="flex-1 font-mono text-sm"
              disabled={state.saving}
            />
            {state.isOllama ? (
              <Button
                type="button"
                variant="outline"
                size="icon"
                onClick={() =>
                  state.fetchOllamaModels(state.endpoint, state.selectedModel, !state.nameDirty)
                }
                disabled={state.saving || !state.endpoint.trim()}
                aria-label={t('common:refresh', { defaultValue: 'Refresh' })}
                title={t('common:refresh', { defaultValue: 'Refresh' })}
              >
                <RefreshCw className={cn('h-4 w-4', state.loadingModels && 'animate-spin')} />
              </Button>
            ) : (
              <Button
                type="button"
                variant="outline"
                onClick={() =>
                  state.fetchLlamacppServerInfo(state.endpoint, state.apiKey, !state.nameDirty)
                }
                disabled={state.saving || !state.endpoint.trim()}
                className="shrink-0 gap-1.5 px-3"
              >
                <RefreshCw
                  className={cn('h-3.5 w-3.5', state.loadingLlamacppInfo && 'animate-spin')}
                />
                <span>{t('plugins:llm.localDetect', { defaultValue: 'Detect' })}</span>
              </Button>
            )}
          </div>
        </div>

        {state.isOllama ? (
          <LocalOllamaSection
            isEditing={state.isEditing}
            isActiveStatus={isActiveStatus}
            saving={state.saving}
            ollamaModels={state.ollamaModels}
            selectedModel={state.selectedModel}
            name={state.name}
            nameDirty={state.nameDirty}
            nameError={state.nameError}
            detectedCapabilities={state.detectedCapabilities}
            overrideState={state.overrideState}
            thinkingState={state.thinkingState}
            onModelChange={state.handleOllamaModelChange}
            onManualModelChange={state.setSelectedModel}
            onNameChange={state.setName}
            onNameDirtyChange={state.setNameDirty}
            onClearNameError={() => state.setNameError(null)}
            onPatchMultimodalOverride={state.patchMultimodalOverride}
            onPatchEffort={state.patchEffort}
          />
        ) : (
          <LocalLlamaCppSection
            isEditing={state.isEditing}
            isActiveStatus={isActiveStatus}
            saving={state.saving}
            llamacppServerInfo={state.llamacppServerInfo}
            llamacppProbeFailed={state.llamacppProbeFailed}
            llamaModelName={llamaModelName}
            name={state.name}
            nameError={state.nameError}
            detectedCapabilities={state.detectedCapabilities}
            overrideState={state.overrideState}
            thinkingState={state.thinkingState}
            onNameChange={state.setName}
            onNameDirtyChange={state.setNameDirty}
            onClearNameError={() => state.setNameError(null)}
            onPatchMultimodalOverride={state.patchMultimodalOverride}
            onPatchEffort={state.patchEffort}
          />
        )}

        <LocalSamplingSection
          isOllama={state.isOllama}
          isEditing={state.isEditing}
          apiKeyConfigured={Boolean(
            (editingInstance as { api_key_configured?: boolean })?.api_key_configured
          )}
          saving={state.saving}
          advancedOpen={state.advancedOpen}
          samplingSummary={samplingSummary}
          apiKey={state.apiKey}
          temperature={state.temperature}
          topP={state.topP}
          topK={state.topK}
          onToggleOpen={() => state.setAdvancedOpen((prev) => !prev)}
          onApiKeyChange={state.setApiKey}
          onTemperatureChange={state.setTemperature}
          onTopPChange={state.setTopP}
          onTopKChange={state.setTopK}
        />
      </div>
    </UnifiedFormDialog>
  )
}
