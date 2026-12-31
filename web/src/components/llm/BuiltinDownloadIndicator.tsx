/**
 * BuiltinDownloadIndicator — persistent top-right affordance while the
 * builtin model is downloading.
 *
 * The download continues server-side even if the wizard is closed; this
 * compact pill (next to the theme/language/alerts cluster) shows live
 * progress and reopens the wizard on click, so a dismissed dialog never
 * strands the user without a way back to the progress.
 */

import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Download } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { BuiltinModelWizard } from '@/components/llm/BuiltinModelWizard'
import { api } from '@/lib/api'
import { useStore } from '@/store'
import type { BuiltinLlmStatus } from '@/types'

const POLL_MS = 3000

export function BuiltinDownloadIndicator() {
  const { t } = useTranslation('common')
  const llmBackends = useStore((s) => s.llmBackends)
  const activeBackendId = useStore((s) => s.activeBackendId)
  const loadBackends = useStore((s) => s.loadBackends)
  const [status, setStatus] = useState<BuiltinLlmStatus | null>(null)
  const [wizardOpen, setWizardOpen] = useState(false)

  useEffect(() => {
    let cancelled = false
    const poll = async () => {
      try {
        const s = await api.getBuiltinLlmStatus()
        if (!cancelled) setStatus(s)
      } catch {
        // Transient — next tick retries.
      }
    }
    poll()
    const timer = window.setInterval(poll, POLL_MS)
    return () => {
      cancelled = true
      window.clearInterval(timer)
    }
  }, [])

  const downloading = status?.server_state === 'downloading'
  if (!downloading && !wizardOpen) return null

  const builtinInstance = llmBackends.find(
    (b) => b.is_builtin && b.role !== 'vlm' && b.role !== 'decision',
  )
  const isBuiltinActive = Boolean(builtinInstance && builtinInstance.id === activeBackendId)
  const hasActiveBackend = Boolean(activeBackendId && !isBuiltinActive)

  const percent =
    status?.total_bytes && status?.total_bytes > 0 && status.downloaded_bytes != null
      ? Math.min(100, Math.round((status.downloaded_bytes / status.total_bytes) * 100))
      : null

  return (
    <>
      {downloading && (
        <Button
          variant="ghost"
          size="sm"
          className="gap-1.5 text-muted-foreground hover:text-foreground no-press-scale"
          onClick={() => setWizardOpen(true)}
          aria-label={t('common:llmGuide.downloadingTitle')}
        >
          <Download className="h-3.5 w-3.5 animate-pulse" />
          <span className="tabular-nums">
            {percent != null ? `${percent}%` : t('common:llmGuide.downloading')}
          </span>
        </Button>
      )}
      <BuiltinModelWizard
        open={wizardOpen}
        onOpenChange={setWizardOpen}
        hasActiveBackend={hasActiveBackend}
        isBuiltinActive={isBuiltinActive}
        onActivated={() => {
          setWizardOpen(false)
          void loadBackends()
        }}
        onModelsChanged={() => {
          void loadBackends()
        }}
      />
    </>
  )
}
