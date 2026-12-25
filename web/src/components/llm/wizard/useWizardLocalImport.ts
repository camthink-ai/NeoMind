import { useCallback, useRef, useState, type MutableRefObject } from 'react'
import { useTranslation } from 'react-i18next'
import { api } from '@/lib/api'
import { notifySuccess } from '@/lib/notify'
import type { BuiltinLlmStatus } from '@/types'
import type { RetryAction } from './types'

interface UseWizardLocalImportParams {
  setStatus: (s: BuiltinLlmStatus) => void
  onActivatedRef: MutableRefObject<(() => void) | undefined>
  reloadModels: () => void
  failWith: (action: RetryAction, error: unknown) => void
}

export function useWizardLocalImport({
  setStatus,
  onActivatedRef,
  reloadModels,
  failWith,
}: UseWizardLocalImportParams) {
  const { t } = useTranslation(['plugins', 'common'])
  const [importBusy, setImportBusy] = useState(false)
  const [importLocalOpen, setImportLocalOpen] = useState(false)
  const [importLocalPath, setImportLocalPath] = useState('')
  const [importLocalRole, setImportLocalRole] = useState<'main' | 'vlm' | 'decision'>('main')
  const importFileRef = useRef<HTMLInputElement>(null)

  const openImportLocalModal = useCallback(() => {
    setImportLocalRole('main')
    setImportLocalPath('')
    setImportLocalOpen(true)
  }, [])

  const openImportDecisionLocalModal = useCallback(() => {
    setImportLocalRole('decision')
    setImportLocalPath('')
    setImportLocalOpen(true)
  }, [])

  const confirmImportLocalModel = useCallback(async () => {
    const trimmed = importLocalPath.trim()
    if (!trimmed) return
    setImportBusy(true)
    try {
      const r = await api.importBuiltinModelLocal(trimmed, { role: importLocalRole })
      notifySuccess(t('plugins:llm.builtinImported', { name: r.name }))
      setImportLocalOpen(false)
      setImportLocalPath('')
      api.getBuiltinLlmStatus().then(setStatus).catch(() => {})
      onActivatedRef.current?.()
      reloadModels()
    } catch (e) {
      failWith('download', e)
    } finally {
      setImportBusy(false)
    }
  }, [importLocalPath, importLocalRole, t, reloadModels, failWith, setStatus, onActivatedRef])

  const uploadModelFile = useCallback(
    async (file: File) => {
      setImportBusy(true)
      try {
        const r = await api.uploadBuiltinModel(file)
        notifySuccess(t('plugins:llm.builtinImported', { name: r.name }))
        reloadModels()
      } catch (e) {
        failWith('download', e)
      } finally {
        setImportBusy(false)
      }
    },
    [t, reloadModels, failWith],
  )

  return {
    importBusy,
    importLocalOpen,
    setImportLocalOpen,
    importLocalPath,
    setImportLocalPath,
    importLocalRole,
    setImportLocalRole,
    importFileRef,
    openImportLocalModal,
    openImportDecisionLocalModal,
    confirmImportLocalModel,
    uploadModelFile,
  }
}
