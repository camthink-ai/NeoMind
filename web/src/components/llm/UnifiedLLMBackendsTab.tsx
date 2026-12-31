import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { LoadingState } from '@/components/shared'
import { BuiltinModelWizard } from '@/components/llm/BuiltinModelWizard'
import { CloudAiAddDialog } from '@/components/llm/CloudAiAddDialog'
import { RuntimeUpgradeDialog } from '@/components/llm/RuntimeUpgradeDialog'
import { useStore } from '@/store'
import type { LlmBackendInstance } from '@/types'
import { BuiltinEngineDialogs } from './backends/BuiltinEngineDialogs'
import { BuiltinLlmSection } from './backends/BuiltinLlmSection'
import { BackendDetailView } from './backends/BackendDetailView'
import { DecisionCompanionDialog } from './backends/DecisionCompanionDialog'
import { selectDefaultExternalDecisionInstance } from './backends/decisionCompanionMeta'
import { EmptyBackendsState, ProviderCardsGrid } from './backends/ProviderCardsGrid'
import { toUnifiedPluginType } from './backends/providerConfig'
import type { UnifiedLLMBackendsTabProps } from './backends/types'
import { useLLMBackendsState } from './backends/useLLMBackendsState'

export type { UnifiedLLMBackendsTabProps }

export function UnifiedLLMBackendsTab(props: UnifiedLLMBackendsTabProps) {
  const { t } = useTranslation(['common'])
  const state = useLLMBackendsState(props)
  const [selectedDecisionInstance, setSelectedDecisionInstance] =
    useState<LlmBackendInstance | null>(null)

  if (state.loading) {
    return <LoadingState variant="page" text={t('common:loading')} />
  }

  const externalDecisionInstance =
    selectedDecisionInstance ?? selectDefaultExternalDecisionInstance(state.instances)

  const handleDecisionOpenChange = (open: boolean) => {
    state.setDecisionDialogOpen(open)
    if (!open) setSelectedDecisionInstance(null)
  }

  const openWizard = (startInPicker: boolean) => {
    state.setWizardStartInPicker(startInPicker)
    state.setWizardOpen(true)
  }

  const openExternalDecisionSetup = () => {
    const llamacppType = state.backendTypes.find((b) => b.id === 'llamacpp')
    if (!llamacppType) {
      state.setView('list')
      openWizard(true)
      return
    }
    state.setSelectedType(toUnifiedPluginType(llamacppType, t))
    state.setEditingInstance(null)
    state.setView('detail')
    state.setConfigDialogOpen(true)
  }

  if (state.view === 'list') {
    const builtinInstance = state.instances.find(
      (i) => i.is_builtin && i.role !== 'vlm' && i.role !== 'decision'
    )
    const builtinIsActive = !!builtinInstance && builtinInstance.id === state.activeBackendId

    const runtimeDialogElement = (
      <RuntimeUpgradeDialog
        open={state.runtimeDialogOpen}
        onClose={() => state.setRuntimeDialogOpen(false)}
        runtime={state.builtinStatus?.runtime ?? null}
        onChanged={() => {
          void state.refreshBuiltinStatus()
        }}
      />
    )

    const wizardElement = (
      <BuiltinModelWizard
        open={state.wizardOpen}
        onOpenChange={state.setWizardOpen}
        startInPicker={state.wizardStartInPicker}
        hasActiveBackend={!!state.activeBackendId && !builtinIsActive}
        isBuiltinActive={builtinIsActive}
        onActivated={() => {
          void state.loadData(true)
          void state.refreshBuiltinStatus()
        }}
        onModelsChanged={() => {
          void state.loadData(true)
          void state.refreshBuiltinStatus()
        }}
      />
    )

    if (state.backendTypes.length === 0) {
      return (
        <>
          <EmptyBackendsState
            isAdmin={state.isAdmin}
            onDownloadBuiltin={() => openWizard(false)}
            onAddOwnBackend={state.handleAddOwnBackend}
          />
          {wizardElement}
          {runtimeDialogElement}
          <CloudAiAddDialog
            open={state.cloudAddOpen}
            onOpenChange={(open) => {
              state.setCloudAddOpen(open)
              if (!open) state.setCloudEditTarget(null)
            }}
            onSubmit={state.handleCloudAiSubmit}
            editing={state.cloudEditTarget}
          />
        </>
      )
    }

    const hasInstalledDecisionOnDisk =
      (state.builtinStatus?.installed_decision_models?.length ?? 0) > 0
    const hasEnvDecisionRuntime = Boolean(state.systemOneStats?.runtime?.configured)
    const isFirstRunIdle =
      state.builtinStatus != null &&
      !state.builtinStatus.installed &&
      !state.builtinStatus.decision &&
      !hasInstalledDecisionOnDisk &&
      !externalDecisionInstance &&
      !hasEnvDecisionRuntime &&
      state.instances.length === 0 &&
      state.builtinStatus.server_state !== 'downloading'
    const showBuiltinCard = state.builtinStatus != null && !isFirstRunIdle

    return (
      <>
        {showBuiltinCard && state.builtinStatus && (
          <BuiltinLlmSection
            builtinStatus={state.builtinStatus}
            externalDecisionInstance={externalDecisionInstance}
            systemOneStats={state.systemOneStats}
            builtinIsActive={builtinIsActive}
            isAdmin={state.isAdmin}
            builtinBusyAction={state.builtinBusyAction}
            onAction={state.handleBuiltinAction}
            onOpenWizardPicker={() => openWizard(true)}
            onOpenWizardProgress={() => openWizard(false)}
            onOpenMainEngineSettings={() => state.setCtxDialogOpen(true)}
            onOpenCompanionSettings={() => state.setVlmDialogOpen(true)}
            onOpenDecisionSettings={() => {
              setSelectedDecisionInstance(null)
              state.setDecisionDialogOpen(true)
            }}
            onOpenRuntimeDialog={() => state.setRuntimeDialogOpen(true)}
          />
        )}

        <ProviderCardsGrid
          backendTypes={state.backendTypes}
          instances={state.instances}
          activeBackendId={state.activeBackendId}
          builtinStatus={state.builtinStatus}
          isAdmin={state.isAdmin}
          getInstancesForType={state.getInstancesForType}
          onSelectType={(type) => {
            state.setSelectedType(type)
            state.setView('detail')
          }}
          onDownloadBuiltin={() => openWizard(false)}
          onAddOwnBackend={state.handleAddOwnBackend}
        />

        <BuiltinEngineDialogs
          builtinStatus={state.builtinStatus}
          externalDecisionInstance={externalDecisionInstance}
          ctxOpen={state.ctxDialogOpen}
          onCtxOpenChange={state.setCtxDialogOpen}
          vlmOpen={state.vlmDialogOpen}
          onVlmOpenChange={state.setVlmDialogOpen}
          decisionOpen={state.decisionDialogOpen}
          onDecisionOpenChange={handleDecisionOpenChange}
          onOpenWizardPicker={() => openWizard(true)}
          onConnectExternalDecision={openExternalDecisionSetup}
          onRefreshBuiltinStatus={state.refreshBuiltinStatus}
          onReloadBackends={state.loadData}
        />

        {wizardElement}
        {runtimeDialogElement}
      </>
    )
  }

  if (state.view === 'detail' && state.selectedType) {
    return (
      <>
        <BackendDetailView
          selectedType={state.selectedType}
          backendTypes={state.backendTypes}
          instances={state.instances}
          activeBackendId={state.activeBackendId}
          isAdmin={state.isAdmin}
          refreshing={state.refreshing}
          testingId={state.testingId}
          testResults={state.testResults}
          setTestResults={state.setTestResults}
          configDialogOpen={state.configDialogOpen}
          setConfigDialogOpen={state.setConfigDialogOpen}
          editingInstance={state.editingInstance}
          setEditingInstance={state.setEditingInstance}
          cloudAddOpen={state.cloudAddOpen}
          setCloudAddOpen={state.setCloudAddOpen}
          cloudEditTarget={state.cloudEditTarget}
          setCloudEditTarget={state.setCloudEditTarget}
          getInstancesForType={state.getInstancesForType}
          onBack={() => state.setView('list')}
          onRefresh={state.refreshDetail}
          onReloadData={state.loadData}
          onCloudAiSubmit={state.handleCloudAiSubmit}
          onCreate={state.handleCreate}
          onUpdate={state.handleUpdate}
          onDelete={state.handleDelete}
          onTest={state.handleTest}
          onOpenDecisionSettings={(inst) => {
            setSelectedDecisionInstance(inst)
            state.setDecisionDialogOpen(true)
          }}
        />
        <DecisionCompanionDialog
          open={state.decisionDialogOpen}
          onOpenChange={handleDecisionOpenChange}
          builtinStatus={state.builtinStatus}
          externalDecisionInstance={externalDecisionInstance}
          focusExternal={Boolean(selectedDecisionInstance && !selectedDecisionInstance.is_builtin)}
          invalidateAndSyncStore={async () => {
            await state.refreshBuiltinStatus()
            await state.loadData(true)
            const { fetchCache } = await import('@/lib/utils/async')
            fetchCache.invalidate('llmBackends')
            await useStore.getState().loadBackends()
          }}
          onOpenWizardPicker={() => {
            state.setView('list')
            openWizard(true)
          }}
          onConnectExternalDecision={openExternalDecisionSetup}
        />
      </>
    )
  }

  return null
}
