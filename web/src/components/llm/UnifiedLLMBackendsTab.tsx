import { useTranslation } from 'react-i18next'
import { LoadingState } from '@/components/shared'
import { BuiltinModelWizard } from '@/components/llm/BuiltinModelWizard'
import { CloudAiAddDialog } from '@/components/llm/CloudAiAddDialog'
import { RuntimeUpgradeDialog } from '@/components/llm/RuntimeUpgradeDialog'
import { BuiltinEngineDialogs } from './backends/BuiltinEngineDialogs'
import { BuiltinLlmSection } from './backends/BuiltinLlmSection'
import { BackendDetailView } from './backends/BackendDetailView'
import { EmptyBackendsState, ProviderCardsGrid } from './backends/ProviderCardsGrid'
import type { UnifiedLLMBackendsTabProps } from './backends/types'
import { useLLMBackendsState } from './backends/useLLMBackendsState'

export type { UnifiedLLMBackendsTabProps }

export function UnifiedLLMBackendsTab(props: UnifiedLLMBackendsTabProps) {
  const { t } = useTranslation(['common'])
  const state = useLLMBackendsState(props)

  if (state.loading) {
    return <LoadingState variant="page" text={t('common:loading')} />
  }

  if (state.view === 'list') {
    const builtinInstance = state.instances.find(
      (i) => i.is_builtin && i.role !== 'vlm' && i.role !== 'decision'
    )
    const builtinIsActive = !!builtinInstance && builtinInstance.id === state.activeBackendId

    const openWizard = (startInPicker: boolean) => {
      state.setWizardStartInPicker(startInPicker)
      state.setWizardOpen(true)
    }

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

    const isFirstRunIdle =
      state.builtinStatus != null &&
      !state.builtinStatus.installed &&
      !state.builtinStatus.decision &&
      state.instances.length === 0 &&
      state.builtinStatus.server_state !== 'downloading'
    const showBuiltinCard = state.builtinStatus != null && !isFirstRunIdle

    return (
      <>
        {showBuiltinCard && state.builtinStatus && (
          <BuiltinLlmSection
            builtinStatus={state.builtinStatus}
            builtinIsActive={builtinIsActive}
            isAdmin={state.isAdmin}
            builtinBusyAction={state.builtinBusyAction}
            onAction={state.handleBuiltinAction}
            onOpenWizardPicker={() => openWizard(true)}
            onOpenWizardProgress={() => openWizard(false)}
            onOpenMainEngineSettings={() => state.setCtxDialogOpen(true)}
            onOpenCompanionSettings={() => state.setVlmDialogOpen(true)}
            onOpenDecisionSettings={() => state.setDecisionDialogOpen(true)}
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
          ctxOpen={state.ctxDialogOpen}
          onCtxOpenChange={state.setCtxDialogOpen}
          vlmOpen={state.vlmDialogOpen}
          onVlmOpenChange={state.setVlmDialogOpen}
          decisionOpen={state.decisionDialogOpen}
          onDecisionOpenChange={state.setDecisionDialogOpen}
          onOpenWizardPicker={() => openWizard(true)}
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
      />
    )
  }

  return null
}
