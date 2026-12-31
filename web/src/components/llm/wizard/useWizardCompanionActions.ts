import { useCallback, useState, type MutableRefObject } from 'react'
import { useTranslation } from 'react-i18next'
import { confirm } from '@/hooks/use-confirm'
import { toast } from '@/hooks/use-toast'
import { api } from '@/lib/api'
import { fetchCache } from '@/lib/utils/async'
import { useStore } from '@/store'
import type { BuiltinLlmStatus, BuiltinModelDef } from '@/types'
import { extractErrorMessage, type RetryAction, type WizardPhase } from './types'

interface UseWizardCompanionActionsParams {
  setStatus: (s: BuiltinLlmStatus) => void
  setModels: (m: BuiltinModelDef[]) => void
  setCatalogFallback: (v: boolean) => void
  setErrorMsg: (msg: string | null) => void
  setPhase: (phase: WizardPhase) => void
  browsingPickerRef: MutableRefObject<boolean>
  downloadFailedRef: MutableRefObject<boolean>
  onModelsChangedRef: MutableRefObject<(() => void) | undefined>
  failWith: (action: RetryAction, error: unknown, modelId?: string | null) => void
}

export function useWizardCompanionActions({
  setStatus,
  setModels,
  setCatalogFallback,
  setErrorMsg,
  setPhase,
  browsingPickerRef,
  downloadFailedRef,
  onModelsChangedRef,
  failWith,
}: UseWizardCompanionActionsParams) {
  const { t } = useTranslation(['plugins', 'common'])
  const [switchingDecisionId, setSwitchingDecisionId] = useState<string | null>(null)
  const [deletingCompanionId, setDeletingCompanionId] = useState<string | null>(null)

  const switchDecisionCompanion = useCallback(
    async (modelId: string) => {
      downloadFailedRef.current = false
      setErrorMsg(null)
      setSwitchingDecisionId(modelId)
      try {
        await api.switchDecisionCompanion(modelId)
        fetchCache.invalidate('llmBackends')
        const [s, r] = await Promise.all([api.getBuiltinLlmStatus(), api.getBuiltinModels()])
        setStatus(s)
        setModels(r.models)
        setCatalogFallback(r.catalog_fallback === true)
        onModelsChangedRef.current?.()
        void useStore.getState().loadBackends?.()
        browsingPickerRef.current = true
        setPhase('idle')
      } catch (error) {
        failWith('switch-decision', error, modelId)
      } finally {
        setSwitchingDecisionId(null)
      }
    },
    [
      browsingPickerRef,
      downloadFailedRef,
      failWith,
      onModelsChangedRef,
      setCatalogFallback,
      setErrorMsg,
      setModels,
      setPhase,
      setStatus,
    ],
  )

  const deleteCompanionModel = useCallback(
    async (modelId: string) => {
      if (deletingCompanionId) return
      const confirmed = await confirm({
        title: t('plugins:llm.decisionCompanionSettings'),
        description: t('plugins:llm.decisionCompanionConfirmDelete'),
        confirmText: t('common:delete', { defaultValue: 'Delete' }),
        cancelText: t('common:cancel', { defaultValue: 'Cancel' }),
        variant: 'destructive',
      })
      if (!confirmed) return
      setErrorMsg(null)
      setDeletingCompanionId(modelId)
      try {
        await api.deleteBuiltinLlmModel(modelId)
        fetchCache.invalidate('llmBackends')
        const [s, r] = await Promise.all([api.getBuiltinLlmStatus(), api.getBuiltinModels()])
        setStatus(s)
        setModels(r.models)
        setCatalogFallback(r.catalog_fallback === true)
        toast({ title: t('plugins:llm.decisionCompanionDeleted') })
        onModelsChangedRef.current?.()
        void useStore.getState().loadBackends?.()
      } catch (error) {
        const msg = extractErrorMessage(error)
        setErrorMsg(msg)
        toast({ title: msg, variant: 'destructive' })
      } finally {
        setDeletingCompanionId(null)
      }
    },
    [
      deletingCompanionId,
      onModelsChangedRef,
      setCatalogFallback,
      setErrorMsg,
      setModels,
      setStatus,
      t,
    ],
  )

  return {
    switchingDecisionId,
    deletingCompanionId,
    switchDecisionCompanion,
    deleteCompanionModel,
  }
}
