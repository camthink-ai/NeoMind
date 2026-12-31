/**
 * BuiltinModelWizard — first-run guide for the bundled LLM models.
 *
 * A full-screen dialog (per DESIGN_SPEC: FullScreenDialog, never raw Dialog)
 * that walks a user through downloading + activating the built-in model.
 */

import { useTranslation } from 'react-i18next'
import {
  FullScreenDialog,
  FullScreenDialogContent,
  FullScreenDialogFooter,
  FullScreenDialogHeader,
  FullScreenDialogMain,
} from '@/components/automation/dialog'
import { Button } from '@/components/ui/button'
import { BrainCircuit, Download, HardDrive, WifiOff, Zap } from 'lucide-react'
import type { BuiltinModelWizardProps } from './wizard/types'
import { useBuiltinWizardState } from './wizard/useBuiltinWizardState'
import { WizardModelPicker } from './wizard/WizardModelPicker'
import {
  ImportLocalModelDialog,
  WizardInfoTile,
  WizardStatusPhaseView,
} from './wizard/WizardPhaseViews'

export function BuiltinModelWizard({
  open,
  onOpenChange,
  hasActiveBackend = false,
  isBuiltinActive = false,
  onActivated,
  onModelsChanged,
  startInPicker = false,
}: BuiltinModelWizardProps) {
  const { t } = useTranslation(['plugins', 'common'])
  const state = useBuiltinWizardState({
    open,
    hasActiveBackend,
    isBuiltinActive,
    startInPicker,
    onActivated,
    onModelsChanged,
  })

  const close = () => onOpenChange(false)

  return (
    <FullScreenDialog open={open} onOpenChange={onOpenChange} zIndex={110}>
      <FullScreenDialogHeader
        title={t('plugins:llm.builtinWizardTitle')}
        onClose={close}
      />
      <FullScreenDialogContent>
        <FullScreenDialogMain className="p-4 md:p-6">
          <div className="mx-auto w-full max-w-3xl space-y-6">
            {/* Model identity */}
            <div className="flex items-start gap-3">
              <div className="flex items-center justify-center h-12 w-12 rounded-xl shrink-0 bg-accent-indigo-light text-accent-indigo">
                <BrainCircuit className="h-6 w-6" />
              </div>
              <div className="min-w-0 flex-1">
                <h2 className="text-lg font-semibold text-foreground">
                  {t('plugins:llm.builtinTitle')}
                </h2>
                <p className="mt-1 text-sm text-muted-foreground leading-relaxed">
                  {t('plugins:llm.builtinWizardIntro')}
                </p>
              </div>
            </div>

            {/* Model info tiles */}
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <WizardInfoTile
                icon={<HardDrive className="h-4 w-4" />}
                label={t('plugins:llm.builtinWizardSizeLabel')}
                value={
                  state.shownModel
                    ? `${(state.shownModel.size_bytes / 1e9).toFixed(1)}GB · ${state.shownModel.quant}`
                    : t('plugins:llm.builtinWizardSizeValue')
                }
              />
              <WizardInfoTile
                icon={<Zap className="h-4 w-4" />}
                label={t('plugins:llm.builtinWizardCtxLabel')}
                value={
                  state.shownModel
                    ? `${Math.round((state.shownModel.max_ctx ?? state.shownModel.default_ctx) / 1024)}K context`
                    : ''
                }
              />
              <WizardInfoTile
                icon={<WifiOff className="h-4 w-4" />}
                label={t('plugins:llm.builtinWizardOfflineLabel')}
                value={t('plugins:llm.builtinWizardOfflineValue')}
              />
            </div>

            {state.phase === 'idle' ? (
              <WizardModelPicker
                models={state.models}
                modelsLoaded={state.modelsLoaded}
                catalogFallback={state.catalogFallback}
                status={state.status}
                selectedModelId={state.selectedModelId}
                alsoInstallCompanionId={state.alsoInstallCompanionId}
                importBusy={state.importBusy}
                importFileRef={state.importFileRef}
                onSelectModel={state.setSelectedModelId}
                onAlsoInstallCompanionChange={state.setAlsoInstallCompanionId}
                onReloadModels={state.reloadModels}
                onSwitchModel={(id) => void state.handleSwitchModel(id)}
                onStartDownload={(id, opts) => void state.handleStartDownload(id, opts)}
                onStartCompanionInstall={state.startCompanionInstall}
                onDeleteCompanion={(id) => void state.deleteCompanionModel(id)}
                switchingDecisionId={state.switchingDecisionId}
                deletingCompanionId={state.deletingCompanionId}
                onSwitchDecisionCompanion={(id) => void state.switchDecisionCompanion(id)}
                onOpenImportLocal={state.openImportLocalModal}
                onOpenImportDecisionLocal={state.openImportDecisionLocalModal}
                onUploadFile={(file) => void state.uploadModelFile(file)}
              />
            ) : (
              <WizardStatusPhaseView
                phase={state.phase}
                downloadingModelName={state.downloadingModelName}
                progress={state.progress}
                readyActivated={state.readyActivated}
                canActivateMain={Boolean(state.status?.installed)}
                engineStopped={state.engineStopped}
                errorMsg={state.errorMsg}
                onCancelDownload={state.cancelDownload}
                onRestartEngine={() => void state.handleRestartEngine()}
                onActivate={() => void state.handleActivate()}
                onRetry={state.handleRetry}
                onBackToPicker={state.enterModelPicker}
              />
            )}
          </div>
        </FullScreenDialogMain>
      </FullScreenDialogContent>

      <FullScreenDialogFooter>
        {state.phase === 'ready' ? (
          <>
            <Button
              variant="ghost"
              size="sm"
              onClick={state.enterModelPicker}
              className="gap-1.5"
            >
              <Download className="h-3.5 w-3.5" />
              {t('plugins:llm.switchModel')}
            </Button>
            <Button onClick={close}>{t('common:done')}</Button>
          </>
        ) : (
          <Button variant="ghost" onClick={close}>
            {t('common:skip')}
          </Button>
        )}
      </FullScreenDialogFooter>

      <ImportLocalModelDialog
        open={state.importLocalOpen}
        onOpenChange={state.setImportLocalOpen}
        importBusy={state.importBusy}
        importLocalPath={state.importLocalPath}
        onPathChange={state.setImportLocalPath}
        importRole={state.importLocalRole}
        onRoleChange={state.setImportLocalRole}
        submitError={state.importError}
        onConfirm={state.confirmImportLocalModel}
      />
    </FullScreenDialog>
  )
}
