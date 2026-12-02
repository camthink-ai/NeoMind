/**
 * useDashboardScreenshot
 *
 * Encapsulates dashboard capture (PNG download / send to AI) and
 * snapshot image link copying (reusing or lazily minting a read-only share token).
 */

import { useState, useRef, useEffect, useCallback, type RefObject } from 'react'
import i18n from '@/i18n/config'
import { fetchAPI } from '@/lib/api'
import { confirm } from '@/hooks/use-confirm'
import { copyPromiseToClipboard, copyToClipboard } from '@/lib/clipboard'
import { toast } from '@/components/ui/use-toast'
import { useStore } from '@/store'
import {
  buildScreenshotFilename,
  captureDashboardElement,
  downloadDataUrl,
} from '@/lib/dashboardScreenshot'
import {
  buildFullSnapshotUrl,
  loadSnapshotPrefs,
  pickReadOnlyShareToken,
  type ShareTokenSummary,
} from '@/lib/dashboardSnapshotUrl'

/** The user declined the "create a share link" confirmation — not a copy failure. */
export class CopyImageUrlCancelled extends Error {
  constructor() {
    super('copy image url cancelled')
    this.name = 'CopyImageUrlCancelled'
  }
}

export interface UseDashboardScreenshotOptions {
  currentDashboardId?: string | null
  currentDashboardName?: string
  shareDialogOpen: boolean
  serverUrl?: string
  captureRef: RefObject<HTMLDivElement | null>
  t: (key: string, params?: Record<string, unknown>) => string
}

export function useDashboardScreenshot({
  currentDashboardId,
  currentDashboardName,
  shareDialogOpen,
  serverUrl,
  captureRef,
  t,
}: UseDashboardScreenshotOptions) {
  const [screenshotBusy, setScreenshotBusy] = useState(false)
  const activeShareRef = useRef<{ dashboardId: string; share: ShareTokenSummary | null } | null>(null)

  useEffect(() => {
    const dashId = currentDashboardId
    if (!dashId || shareDialogOpen) return
    let cancelled = false
    void fetchAPI<ShareTokenSummary[]>(`/dashboards/${dashId}/share`, {
      skipGlobalError: true,
      skipErrorToast: true,
    })
      .then((tokens) => {
        if (!cancelled) {
          activeShareRef.current = {
            dashboardId: dashId,
            share: pickReadOnlyShareToken(tokens || []),
          }
        }
      })
      .catch(() => {
        // Ignore prefetch failures; handleCopyImageUrl handles live fallback/errors.
      })
    return () => {
      cancelled = true
    }
  }, [currentDashboardId, shareDialogOpen])

  const handleScreenshot = useCallback(async (mode: 'download' | 'ai') => {
    const target = captureRef.current
    if (!target || screenshotBusy) return
    setScreenshotBusy(true)
    try {
      const dataUrl = await captureDashboardElement(target, {
        maxWidth: mode === 'ai' ? 1600 : undefined,
      })
      const dashName = currentDashboardName || t('visualDashboard.title')
      const filename = buildScreenshotFilename(dashName)

      if (mode === 'download') {
        downloadDataUrl(dataUrl, filename)
        toast({ title: t('visualDashboard.screenshot.downloadSuccess') })
      } else {
        useStore.getState().openChatPanelWithAttachment({
          images: [{ data: dataUrl, mimeType: 'image/png' }],
          prompt: t('visualDashboard.screenshot.aiPrompt', { name: dashName }),
          references: currentDashboardId
            ? [{ type: 'dashboard', id: currentDashboardId, label: dashName }]
            : undefined,
        })
        toast({ title: t('visualDashboard.screenshot.sentToAi') })
      }
    } catch (error) {
      toast({
        title: t('visualDashboard.screenshot.failed'),
        description: error instanceof Error ? error.message : undefined,
        variant: 'destructive',
      })
    } finally {
      setScreenshotBusy(false)
    }
  }, [captureRef, currentDashboardId, currentDashboardName, screenshotBusy, t])

  const handleCopyImageUrl = useCallback(async () => {
    const dashId = currentDashboardId
    if (!dashId || screenshotBusy) return
    setScreenshotBusy(true)
    const origin = (serverUrl || (typeof window !== 'undefined' ? window.location.origin : '')).replace(/\/+$/, '')
    const prefs = loadSnapshotPrefs(dashId)
    const snapshotLang = i18n.resolvedLanguage || i18n.language

    try {
      const cached =
        activeShareRef.current?.dashboardId === dashId ? activeShareRef.current.share : null
      const cachedActive = cached ? pickReadOnlyShareToken([cached]) : null

      if (cachedActive) {
        const url = buildFullSnapshotUrl(origin, cachedActive, prefs, snapshotLang)
        await copyToClipboard(url)
        toast({
          title: t('visualDashboard.screenshot.copyImageUrlSuccess'),
          description: url,
        })
        return
      }

      const resolveUrlPromise = (async () => {
        const tokens = await fetchAPI<ShareTokenSummary[]>(`/dashboards/${dashId}/share`, {
          skipGlobalError: true,
          skipErrorToast: true,
        })
        let active = pickReadOnlyShareToken(tokens || [])
        if (!active) {
          const confirmed = await confirm({
            title: t('visualDashboard.screenshot.createLinkTitle'),
            description: t('visualDashboard.screenshot.createLinkDesc'),
            confirmText: t('visualDashboard.share.createLink'),
          })
          if (!confirmed) {
            throw new CopyImageUrlCancelled()
          }
          active = await fetchAPI<ShareTokenSummary>(`/dashboards/${dashId}/share`, {
            method: 'POST',
            body: JSON.stringify({
              permissions: { allow_interactive: false },
              expires_in_hours: null,
            }),
            skipGlobalError: true,
            skipErrorToast: true,
          })
        }
        activeShareRef.current = { dashboardId: dashId, share: active }
        return buildFullSnapshotUrl(origin, active, prefs, snapshotLang)
      })()

      await copyPromiseToClipboard(resolveUrlPromise)
      const url = await resolveUrlPromise
      toast({
        title: t('visualDashboard.screenshot.copyImageUrlSuccess'),
        description: url,
      })
    } catch (error) {
      if (error instanceof CopyImageUrlCancelled) return
      toast({
        title: t('visualDashboard.screenshot.copyImageUrlFailed'),
        description: error instanceof Error ? error.message : undefined,
        variant: 'destructive',
      })
    } finally {
      setScreenshotBusy(false)
    }
  }, [currentDashboardId, screenshotBusy, serverUrl, t])

  return {
    screenshotBusy,
    handleScreenshot,
    handleCopyImageUrl,
  }
}
