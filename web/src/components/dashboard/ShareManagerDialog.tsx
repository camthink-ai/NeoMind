/**
 * ShareManagerDialog
 *
 * Full-screen dialog for managing dashboard share links.
 * Main view: list of active share links.
 * "New Link" opens a secondary UnifiedFormDialog (z-[110]).
 */

import { useState, useCallback, useEffect, useMemo } from 'react'
import { useTranslation } from 'react-i18next'
import { fetchAPI } from '@/lib/api'
import { cn } from '@/lib/utils'
import { notifySuccess, notifyError } from '@/lib/notify'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Label } from '@/components/ui/label'
import { Switch } from '@/components/ui/switch'
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select'
import { UnifiedFormDialog } from '@/components/dialog/UnifiedFormDialog'
import {
  FullScreenDialog,
  FullScreenDialogHeader,
  FullScreenDialogMain,
} from '@/components/automation/dialog'
import {
  Share2,
  Copy,
  Trash2,
  Clock,
  Plus,
  Link2,
  Image as ImageIcon,
  ExternalLink,
} from 'lucide-react'
import { textNano, textMini } from '@/design-system/tokens/typography'
import { copyToClipboard } from '@/lib/clipboard'
import { useServerUrl } from '@/lib/server-url'

// ============================================================================
// Types
// ============================================================================

interface ShareToken {
  token: string
  permissions: { allow_interactive: boolean }
  created_at: number
  expires_at: number | null
  share_url: string
  snapshot_url?: string
}

type ResolutionPreset = 'auto' | '800x480' | '400x300' | '1200x825' | '1280x800'
type SnapshotFitMode = 'auto' | 'full' | 'fit' | 'clip'
type SnapshotFormat = 'png' | 'jpg'
type SnapshotMaxKb = 'none' | '700' | '300'
type SnapshotTheme = 'light' | 'dark'
type SnapshotRotate = '0' | '90' | '180' | '270'

interface SnapshotPrefs {
  resolutionPreset: ResolutionPreset
  snapshotFit: SnapshotFitMode
  snapshotFormat: SnapshotFormat
  snapshotMaxKb: SnapshotMaxKb
  snapshotTheme: SnapshotTheme
  snapshotRotate: SnapshotRotate
}

const DEFAULT_SNAPSHOT_PREFS: SnapshotPrefs = {
  resolutionPreset: 'auto',
  snapshotFit: 'auto',
  snapshotFormat: 'png',
  snapshotMaxKb: 'none',
  snapshotTheme: 'light',
  snapshotRotate: '0',
}

const VALID_RESOLUTIONS = new Set<ResolutionPreset>(['auto', '800x480', '400x300', '1200x825', '1280x800'])
const VALID_FITS = new Set<SnapshotFitMode>(['auto', 'full', 'fit', 'clip'])
const VALID_FORMATS = new Set<SnapshotFormat>(['png', 'jpg'])
const VALID_MAX_KB = new Set<SnapshotMaxKb>(['none', '700', '300'])
const VALID_THEMES = new Set<SnapshotTheme>(['light', 'dark'])
const VALID_ROTATES = new Set<SnapshotRotate>(['0', '90', '180', '270'])

function snapshotPrefsStorageKey(dashboardId: string | null): string {
  return `neomind_dashboard_snapshot_prefs_${dashboardId || 'default'}`
}

function loadSnapshotPrefs(dashboardId: string | null): SnapshotPrefs {
  if (typeof window === 'undefined') return DEFAULT_SNAPSHOT_PREFS
  try {
    const raw = window.localStorage.getItem(snapshotPrefsStorageKey(dashboardId))
    if (!raw) return DEFAULT_SNAPSHOT_PREFS
    const parsed = JSON.parse(raw) as Partial<SnapshotPrefs>
    return {
      resolutionPreset: parsed.resolutionPreset && VALID_RESOLUTIONS.has(parsed.resolutionPreset)
        ? parsed.resolutionPreset
        : DEFAULT_SNAPSHOT_PREFS.resolutionPreset,
      snapshotFit: parsed.snapshotFit && VALID_FITS.has(parsed.snapshotFit)
        ? parsed.snapshotFit
        : DEFAULT_SNAPSHOT_PREFS.snapshotFit,
      snapshotFormat: parsed.snapshotFormat && VALID_FORMATS.has(parsed.snapshotFormat)
        ? parsed.snapshotFormat
        : DEFAULT_SNAPSHOT_PREFS.snapshotFormat,
      snapshotMaxKb: parsed.snapshotMaxKb && VALID_MAX_KB.has(parsed.snapshotMaxKb)
        ? parsed.snapshotMaxKb
        : DEFAULT_SNAPSHOT_PREFS.snapshotMaxKb,
      snapshotTheme: parsed.snapshotTheme && VALID_THEMES.has(parsed.snapshotTheme)
        ? parsed.snapshotTheme
        : DEFAULT_SNAPSHOT_PREFS.snapshotTheme,
      snapshotRotate: parsed.snapshotRotate && VALID_ROTATES.has(parsed.snapshotRotate)
        ? parsed.snapshotRotate
        : DEFAULT_SNAPSHOT_PREFS.snapshotRotate,
    }
  } catch {
    return DEFAULT_SNAPSHOT_PREFS
  }
}

function saveSnapshotPrefs(dashboardId: string | null, prefs: SnapshotPrefs): void {
  if (typeof window === 'undefined') return
  try {
    window.localStorage.setItem(snapshotPrefsStorageKey(dashboardId), JSON.stringify(prefs))
  } catch {
    // ignore storage quota errors
  }
}

interface ShareManagerDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  dashboardId: string | null
  dashboardName?: string
}

// ============================================================================
// Component
// ============================================================================

export function ShareManagerDialog({
  open,
  onOpenChange,
  dashboardId,
  dashboardName,
}: ShareManagerDialogProps) {
  const { t } = useTranslation('dashboardComponents')
  const serverUrl = useServerUrl()
  const resolvedOrigin = useMemo(
    () => (serverUrl || (typeof window !== 'undefined' ? window.location.origin : '')).replace(/\/+$/, ''),
    [serverUrl],
  )

  const [tokens, setTokens] = useState<ShareToken[]>([])
  const [createOpen, setCreateOpen] = useState(false)
  const [loading, setLoading] = useState(false)
  const [permissionInteractive, setPermissionInteractive] = useState(false)
  const [expiresHours, setExpiresHours] = useState<number | ''>('')
  const [snapshotPrefs, setSnapshotPrefs] = useState<SnapshotPrefs>(() => loadSnapshotPrefs(dashboardId))
  const {
    resolutionPreset,
    snapshotFit,
    snapshotFormat,
    snapshotMaxKb,
    snapshotTheme,
    snapshotRotate,
  } = snapshotPrefs

  const updateSnapshotPref = useCallback(
    <K extends keyof SnapshotPrefs>(key: K, value: SnapshotPrefs[K]) => {
      setSnapshotPrefs((prev) => {
        const next = { ...prev, [key]: value }
        saveSnapshotPrefs(dashboardId, next)
        return next
      })
    },
    [dashboardId],
  )

  // Fetch share tokens
  const fetchTokens = useCallback(async () => {
    if (!dashboardId) return
    try {
      const data = await fetchAPI<ShareToken[]>(`/dashboards/${dashboardId}/share`, {
        skipGlobalError: true,
        skipErrorToast: true,
      })
      setTokens(data || [])
    } catch {
      // silently fail
    }
  }, [dashboardId])

  // Load tokens & restore snapshot URL builder prefs when dialog opens or dashboard switches
  useEffect(() => {
    if (open) {
      fetchTokens()
      setSnapshotPrefs(loadSnapshotPrefs(dashboardId))
    }
  }, [open, dashboardId, fetchTokens])

  // Create share link
  const handleCreate = useCallback(async () => {
    if (!dashboardId) return
    setLoading(true)
    try {
      await fetchAPI(`/dashboards/${dashboardId}/share`, {
        method: 'POST',
        body: JSON.stringify({
          permissions: { allow_interactive: permissionInteractive },
          expires_in_hours: expiresHours || null,
        }),
      })
      notifySuccess(t('visualDashboard.share.linkCreated'))
      setCreateOpen(false)
      setPermissionInteractive(false)
      setExpiresHours('')
      await fetchTokens()
    } catch {
      notifyError(t('visualDashboard.share.createFailed'))
    } finally {
      setLoading(false)
    }
  }, [dashboardId, permissionInteractive, expiresHours, fetchTokens, notifySuccess, notifyError, t])

  // Revoke share link
  const handleRevoke = useCallback(async (token: string) => {
    if (!dashboardId) return
    try {
      await fetchAPI(`/dashboards/${dashboardId}/share/${token}`, { method: 'DELETE' })
      notifySuccess(t('visualDashboard.share.linkRevoked'))
      await fetchTokens()
    } catch {
      notifyError(t('visualDashboard.share.revokeFailed'))
    }
  }, [dashboardId, fetchTokens, notifySuccess, notifyError, t])

  // Copy share link
  const handleCopy = useCallback(async (token: string) => {
    const url = `${resolvedOrigin}/share/${token}`
    try {
      await copyToClipboard(url)
      notifySuccess(t('visualDashboard.share.linkCopied'))
    } catch {
      notifyError(t('visualDashboard.share.copyFailed'))
    }
  }, [resolvedOrigin, notifySuccess, notifyError, t])

  const snapshotQueryString = useMemo(() => {
    const params = new URLSearchParams()
    if (resolutionPreset !== 'auto') {
      const [w, h] = resolutionPreset.split('x')
      params.set('w', w)
      params.set('h', h)
    } else {
      params.set('w', '1200')
    }
    if (snapshotFit !== 'auto') {
      params.set('fit', snapshotFit)
    }
    params.set('format', snapshotFormat)
    if (snapshotMaxKb !== 'none') {
      params.set('max_kb', snapshotMaxKb)
    }
    if (snapshotTheme !== 'light') {
      params.set('theme', snapshotTheme)
    }
    if (snapshotRotate !== '0') {
      params.set('rotate', snapshotRotate)
    }
    return params.toString()
  }, [resolutionPreset, snapshotFit, snapshotFormat, snapshotMaxKb, snapshotTheme, snapshotRotate])

  const buildSnapshotUrl = useCallback(
    (st: ShareToken) => {
      const basePath = st.snapshot_url || `/api/share/${st.token}/snapshot`
      return `${resolvedOrigin}${basePath}?${snapshotQueryString}`
    },
    [resolvedOrigin, snapshotQueryString],
  )

  const handleCopySnapshotUrl = useCallback(
    async (st: ShareToken) => {
      const url = buildSnapshotUrl(st)
      try {
        await copyToClipboard(url)
        notifySuccess(t('visualDashboard.share.snapshot.imageUrlCopied'))
      } catch {
        notifyError(t('visualDashboard.share.copyFailed'))
      }
    },
    [buildSnapshotUrl, notifySuccess, notifyError, t],
  )

  return (
    <FullScreenDialog open={open} onOpenChange={onOpenChange}>
      <FullScreenDialogHeader
        icon={<Share2 className="w-5 h-5" />}
        iconBg="bg-success-light"
        iconColor="text-success"
        title={t('visualDashboard.share.title')}
        onClose={() => onOpenChange(false)}
      />
      <FullScreenDialogMain className="p-4 md:p-6 lg:p-8">
        <div className="max-w-xl mx-auto space-y-4">
          {/* Snapshot Image URL parameter builder (Device / AI) */}
          <div className="rounded-xl border border-border bg-muted-20 p-3.5 space-y-3">
            <div className="flex items-start gap-2.5">
              <ImageIcon className="h-4 w-4 text-primary shrink-0 mt-0.5" />
              <div className="min-w-0">
                <div className="text-xs font-medium text-foreground">
                  {t('visualDashboard.share.snapshot.title')}
                </div>
                <p className={cn(textNano, 'text-muted-foreground mt-0.5')}>
                  {t('visualDashboard.share.snapshot.hint')}
                </p>
              </div>
            </div>
            <div className="grid grid-cols-2 sm:grid-cols-3 gap-2">
              <div className="space-y-1">
                <Label className={cn(textNano, 'text-muted-foreground')}>
                  {t('visualDashboard.share.snapshot.resolution')}
                </Label>
                <Select
                  value={resolutionPreset}
                  onValueChange={(v) => updateSnapshotPref('resolutionPreset', v as ResolutionPreset)}
                >
                  <SelectTrigger className="h-8 text-xs">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="auto">{t('visualDashboard.share.snapshot.presetAuto')}</SelectItem>
                    <SelectItem value="800x480">{t('visualDashboard.share.snapshot.preset800x480')}</SelectItem>
                    <SelectItem value="400x300">{t('visualDashboard.share.snapshot.preset400x300')}</SelectItem>
                    <SelectItem value="1200x825">{t('visualDashboard.share.snapshot.preset1200x825')}</SelectItem>
                    <SelectItem value="1280x800">{t('visualDashboard.share.snapshot.preset1280x800')}</SelectItem>
                  </SelectContent>
                </Select>
              </div>
              <div className="space-y-1">
                <Label className={cn(textNano, 'text-muted-foreground')}>
                  {t('visualDashboard.share.snapshot.fit')}
                </Label>
                <Select
                  value={snapshotFit}
                  onValueChange={(v) => updateSnapshotPref('snapshotFit', v as SnapshotFitMode)}
                >
                  <SelectTrigger className="h-8 text-xs">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="auto">{t('visualDashboard.share.snapshot.fitAuto')}</SelectItem>
                    <SelectItem value="full">{t('visualDashboard.share.snapshot.fitFull')}</SelectItem>
                    <SelectItem value="fit">{t('visualDashboard.share.snapshot.fitContain')}</SelectItem>
                    <SelectItem value="clip">{t('visualDashboard.share.snapshot.fitClip')}</SelectItem>
                  </SelectContent>
                </Select>
              </div>
              <div className="space-y-1">
                <Label className={cn(textNano, 'text-muted-foreground')}>
                  {t('visualDashboard.share.snapshot.format')}
                </Label>
                <Select
                  value={snapshotFormat}
                  onValueChange={(v) => updateSnapshotPref('snapshotFormat', v as SnapshotFormat)}
                >
                  <SelectTrigger className="h-8 text-xs">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="png">PNG</SelectItem>
                    <SelectItem value="jpg">JPEG</SelectItem>
                  </SelectContent>
                </Select>
              </div>
              <div className="space-y-1">
                <Label className={cn(textNano, 'text-muted-foreground')}>
                  {t('visualDashboard.share.snapshot.maxSize')}
                </Label>
                <Select
                  value={snapshotMaxKb}
                  onValueChange={(v) => updateSnapshotPref('snapshotMaxKb', v as SnapshotMaxKb)}
                >
                  <SelectTrigger className="h-8 text-xs">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="none">{t('visualDashboard.share.snapshot.maxSizeNone')}</SelectItem>
                    <SelectItem value="700">{t('visualDashboard.share.snapshot.maxSize700')}</SelectItem>
                    <SelectItem value="300">{t('visualDashboard.share.snapshot.maxSize300')}</SelectItem>
                  </SelectContent>
                </Select>
              </div>
              <div className="space-y-1">
                <Label className={cn(textNano, 'text-muted-foreground')}>
                  {t('visualDashboard.share.snapshot.theme')}
                </Label>
                <Select
                  value={snapshotTheme}
                  onValueChange={(v) => updateSnapshotPref('snapshotTheme', v as SnapshotTheme)}
                >
                  <SelectTrigger className="h-8 text-xs">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="light">{t('visualDashboard.share.snapshot.themeLight')}</SelectItem>
                    <SelectItem value="dark">{t('visualDashboard.share.snapshot.themeDark')}</SelectItem>
                  </SelectContent>
                </Select>
              </div>
              <div className="space-y-1">
                <Label className={cn(textNano, 'text-muted-foreground')}>
                  {t('visualDashboard.share.snapshot.rotate')}
                </Label>
                <Select
                  value={snapshotRotate}
                  onValueChange={(v) => updateSnapshotPref('snapshotRotate', v as SnapshotRotate)}
                >
                  <SelectTrigger className="h-8 text-xs">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="0">0°</SelectItem>
                    <SelectItem value="90">90°</SelectItem>
                    <SelectItem value="180">180°</SelectItem>
                    <SelectItem value="270">270°</SelectItem>
                  </SelectContent>
                </Select>
              </div>
            </div>
          </div>

          <div className="space-y-2">
            {tokens.map((st) => {
              const isExpired = st.expires_at ? st.expires_at * 1000 < Date.now() : false
              const expiresLabel = st.expires_at
                ? new Date(st.expires_at * 1000).toLocaleDateString()
                : t('visualDashboard.share.expires.never')
              const snapshotUrl = buildSnapshotUrl(st)

              return (
                <div
                  key={st.token}
                  className="rounded-xl border border-border p-3.5 space-y-2.5 hover:bg-muted-20 transition-colors"
                >
                  <div className="flex items-center gap-3">
                    <div className="shrink-0 w-9 h-9 rounded-lg bg-muted-30 flex items-center justify-center">
                      <Link2 className="h-4 w-4 text-muted-foreground" />
                    </div>
                    <div className="flex-1 min-w-0 space-y-1">
                      <div className="flex items-center gap-2">
                        <Badge
                          variant={st.permissions.allow_interactive ? 'default' : 'secondary'}
                          className={`${textNano} px-1.5 py-0`}
                        >
                          {st.permissions.allow_interactive
                            ? t('visualDashboard.share.permission.interactive')
                            : t('visualDashboard.share.permission.readOnly')}
                        </Badge>
                        <span className={cn(
                          `${textMini} flex items-center gap-0.5`,
                          isExpired ? "text-error" : "text-muted-foreground"
                        )}>
                          <Clock className="h-3 w-3" />
                          {expiresLabel}
                        </span>
                      </div>
                      <div className="font-mono text-xs text-muted-foreground break-all select-all">
                        {resolvedOrigin}/share/{st.token}
                      </div>
                    </div>
                    <div className="flex items-center gap-0.5 shrink-0">
                      <Button
                        variant="ghost"
                        size="icon"
                        className="h-8 w-8 sm:h-8 sm:w-8"
                        onClick={() => handleCopy(st.token)}
                        aria-label="Copy link"
                      >
                        <Copy className="h-3.5 w-3.5" />
                      </Button>
                      <Button
                        variant="ghost"
                        size="icon"
                        className="h-8 w-8 text-error sm:h-8 sm:w-8"
                        onClick={() => handleRevoke(st.token)}
                        aria-label={t('visualDashboard.share.revokeConfirm')}
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </Button>
                    </div>
                  </div>

                  {/* Snapshot Image URL row */}
                  <div className="flex items-center gap-2 rounded-lg border border-border bg-card px-2.5 py-1.5">
                    <ImageIcon className="h-3.5 w-3.5 text-muted-foreground shrink-0" />
                    <span className={cn(textNano, 'text-muted-foreground shrink-0 font-medium')}>
                      {t('visualDashboard.share.snapshot.imageUrlLabel')}
                    </span>
                    <span className="flex-1 min-w-0 font-mono text-[11px] text-foreground truncate select-all">
                      {snapshotUrl}
                    </span>
                    <Button
                      variant="ghost"
                      size="icon"
                      className="h-7 w-7 sm:h-7 sm:w-7 shrink-0"
                      onClick={() => handleCopySnapshotUrl(st)}
                      title={t('visualDashboard.share.snapshot.copyImageUrl')}
                      aria-label={t('visualDashboard.share.snapshot.copyImageUrl')}
                    >
                      <Copy className="h-3 w-3" />
                    </Button>
                    <Button
                      variant="ghost"
                      size="icon"
                      className="h-7 w-7 sm:h-7 sm:w-7 shrink-0"
                      onClick={() => window.open(snapshotUrl, '_blank', 'noopener,noreferrer')}
                      title={t('visualDashboard.share.snapshot.previewImage')}
                      aria-label={t('visualDashboard.share.snapshot.previewImage')}
                    >
                      <ExternalLink className="h-3 w-3" />
                    </Button>
                  </div>
                </div>
              )
            })}

            {/* Add Share — dashed card matching InstanceManager pattern */}
            <button
              onClick={() => setCreateOpen(true)}
              className="w-full rounded-xl border-2 border-dashed border-border p-4 text-sm text-muted-foreground hover:border-primary hover:text-primary transition-colors cursor-pointer"
            >
              <Plus className="h-5 w-5 mx-auto mb-1" />
              {t('visualDashboard.share.createLink')}
            </button>
          </div>
        </div>
      </FullScreenDialogMain>

      {/* Nested create dialog — z-[110] per design spec */}
      <UnifiedFormDialog
        open={createOpen}
        onOpenChange={setCreateOpen}
        title={t('visualDashboard.share.createLink')}
        icon={<Plus className="h-5 w-5" />}
        width="sm"
        className="z-[110]"
        onSubmit={handleCreate}
        submitLabel={loading ? t('visualDashboard.share.create') + '...' : t('visualDashboard.share.create')}
        submitDisabled={loading}
      >
        <div className="space-y-4">
          {/* Permission toggle */}
          <div className="flex items-center justify-between">
            <div className="space-y-0.5">
              <Label className="text-sm">{t('visualDashboard.share.permission.label')}</Label>
              <p className="text-xs text-muted-foreground">
                {permissionInteractive
                  ? t('visualDashboard.share.permission.interactive')
                  : t('visualDashboard.share.permission.readOnly')}
              </p>
            </div>
            <Switch
              checked={permissionInteractive}
              onCheckedChange={setPermissionInteractive}
            />
          </div>

          {/* Expiration select */}
          <div className="space-y-1.5">
            <Label className="text-sm">{t('visualDashboard.share.expires.label')}</Label>
            <Select
              value={String(expiresHours || '')}
              onValueChange={(v) => setExpiresHours(v === 'never' ? '' : Number(v))}
            >
              <SelectTrigger className="w-full">
                <SelectValue placeholder={t('visualDashboard.share.expires.never')} />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="never">{t('visualDashboard.share.expires.never')}</SelectItem>
                <SelectItem value="1">{t('visualDashboard.share.expires.1h')}</SelectItem>
                <SelectItem value="24">{t('visualDashboard.share.expires.24h')}</SelectItem>
                <SelectItem value="72">{t('visualDashboard.share.expires.72h')}</SelectItem>
                <SelectItem value="168">{t('visualDashboard.share.expires.168h')}</SelectItem>
                <SelectItem value="720">{t('visualDashboard.share.expires.720h')}</SelectItem>
              </SelectContent>
            </Select>
          </div>
        </div>
      </UnifiedFormDialog>
    </FullScreenDialog>
  )
}
