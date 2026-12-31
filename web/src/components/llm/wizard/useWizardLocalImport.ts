import { useCallback, useRef, useState, type MutableRefObject } from 'react'
import { useTranslation } from 'react-i18next'
import { api } from '@/lib/api'
import { notifySuccess } from '@/lib/notify'
import { fetchCache } from '@/lib/utils/async'
import { useStore } from '@/store'
import type { BuiltinLlmStatus } from '@/types'
import { extractErrorMessage, type RetryAction } from './types'

interface UseWizardLocalImportParams {
  setStatus: (s: BuiltinLlmStatus) => void
  onModelsChangedRef: MutableRefObject<(() => void) | undefined>
  reloadModels: () => void
  failWith: (action: RetryAction, error: unknown, modelId?: string | null) => void
}

export function useWizardLocalImport({
  setStatus,
  onModelsChangedRef,
  reloadModels,
  failWith,
}: UseWizardLocalImportParams) {
  const { t } = useTranslation(['plugins', 'common'])
  const [importBusy, setImportBusy] = useState(false)
  const [importLocalOpen, setImportLocalOpen] = useState(false)
  const [importLocalPath, setImportLocalPath] = useState('')
  const [importLocalRole, setImportLocalRole] = useState<'main' | 'vlm' | 'decision'>('main')
  const [importError, setImportError] = useState<string | null>(null)
  const importFileRef = useRef<HTMLInputElement>(null)

  const handleSetImportLocalOpen = useCallback((open: boolean) => {
    setImportLocalOpen(open)
    if (!open) setImportError(null)
  }, [])

  const handleSetImportLocalPath = useCallback((path: string) => {
    setImportLocalPath(path)
    setImportError(null)
  }, [])

  const openImportLocalModal = useCallback(() => {
    setImportLocalRole('main')
    setImportLocalPath('')
    setImportError(null)
    setImportLocalOpen(true)
  }, [])

  const openImportDecisionLocalModal = useCallback(() => {
    setImportLocalRole('decision')
    setImportLocalPath('')
    setImportError(null)
    setImportLocalOpen(true)
  }, [])

  const confirmImportLocalModel = useCallback(async () => {
    const trimmed = importLocalPath.trim()
    if (!trimmed) return
    setImportBusy(true)
    setImportError(null)
    try {
      const r = await api.importBuiltinModelLocal(trimmed, { role: importLocalRole })
      notifySuccess(t('plugins:llm.builtinImported', { name: r.name }))
      setImportLocalOpen(false)
      setImportLocalPath('')
      fetchCache.invalidate('llmBackends')
      api.getBuiltinLlmStatus().then(setStatus).catch(() => {})
      onModelsChangedRef.current?.()
      void useStore.getState().loadBackends?.()
      reloadModels()
    } catch (e) {
      // Keep the import dialog open and render the error inline so the user
      // can fix the path immediately instead of being stranded behind an error phase.
      setImportError(extractErrorMessage(e))
    } finally {
      setImportBusy(false)
    }
  }, [importLocalPath, importLocalRole, t, reloadModels, setStatus, onModelsChangedRef])

  const uploadModelFile = useCallback(
    async (file: File) => {
      setImportBusy(true)
      try {
        const r = await api.uploadBuiltinModel(file)
        notifySuccess(t('plugins:llm.builtinImported', { name: r.name }))
        fetchCache.invalidate('llmBackends')
        onModelsChangedRef.current?.()
        void useStore.getState().loadBackends?.()
        reloadModels()
      } catch (e) {
        failWith('download', e)
      } finally {
        setImportBusy(false)
      }
    },
    [t, reloadModels, failWith, onModelsChangedRef],
  )

  return {
    importBusy,
    importLocalOpen,
    setImportLocalOpen: handleSetImportLocalOpen,
    importLocalPath,
    setImportLocalPath: handleSetImportLocalPath,
    importLocalRole,
    setImportLocalRole,
    importError,
    importFileRef,
    openImportLocalModal,
    openImportDecisionLocalModal,
    confirmImportLocalModel,
    uploadModelFile,
  }
}
