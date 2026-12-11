import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { TFunction } from 'i18next'
import { Send, Plus, Trash2, Copy, QrCode, Check, X, MessageSquare, Settings, ExternalLink, RotateCcw } from 'lucide-react'
import { QRCodeSVG } from 'qrcode.react'
import { Card, CardContent, CardDescription, CardTitle } from '@/components/ui/card'
import { Badge } from '@/components/ui/badge'
import { Button, IconButton } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { FormField } from '@/components/ui/field'
import { EmptyState, LoadingState, ListToolbar } from '@/components/shared'
import { confirm } from '@/hooks/use-confirm'
import { useErrorHandler } from '@/hooks/useErrorHandler'
import { notifySuccess, notifyError } from '@/lib/notify'
import { api, type ImBridge, type ImInvite, type ImInviteCreated, type ImSession } from '@/lib/api'
import { useStore } from '@/store'
import { cn } from '@/lib/utils'
import { formatTimestamp } from '@/lib/utils/format'
import { IM_PLATFORMS, getPlatformDef, type ImPlatformDef, type ImPlatformField } from './platforms'
import { copyToClipboard } from '@/lib/clipboard'

type View = 'list' | 'detail' | 'configure'

/** Display name for a platform id, resolved from the registry (falls back to capitalized id). */
function platformDisplayName(platform: string, t: TFunction): string {
  const def = getPlatformDef(platform)
  if (def) return t(def.nameKey)
  return platform.charAt(0).toUpperCase() + platform.slice(1)
}

/**
 * Copy-to-clipboard icon button with its own "copied" check feedback.
 * Per-instance state so several of these (one per invite row, plus the
 * bind-command cards) can coexist without stealing each other's checkmark.
 */
function CopyIconButton({ text, label, copiedToast }: { text: string; label: string; copiedToast: string }) {
  const { t } = useTranslation(['settings'])
  const [copied, setCopied] = useState(false)

  const handleCopy = async () => {
    try {
      await copyToClipboard(text)
      setCopied(true)
      notifySuccess(copiedToast)
      setTimeout(() => setCopied(false), 2000)
    } catch {
      notifyError(t('settings:im.copyFailed'))
    }
  }

  return (
    <IconButton size="sm" aria-label={label} onClick={handleCopy}>
      {copied ? <Check className="h-4 w-4 text-success" /> : <Copy className="h-4 w-4" />}
    </IconButton>
  )
}

/** Normalize a backend bridge status into { label, className } for a Badge. */
function statusBadge(status: string): { label: string; className: string } {
  const s = (status || '').toLowerCase()
  const active = s === 'connected' || s === 'active' || s === 'online' || s === 'running' || s === 'ok'
  const label = active ? 'connected' : s || 'unknown'
  const cls = active
    ? 'bg-success-light text-success border-success-light'
    : 'bg-muted-30 text-muted-foreground border-border'
  return { label: label.charAt(0).toUpperCase() + label.slice(1), className: cls }
}

export function ImBridgesTab() {
  const { t, i18n } = useTranslation(['settings', 'common'])
  const { handleError } = useErrorHandler()
  const isAdmin = useStore((s) => s.user?.role === 'admin')

  // Resolve a per-locale docs map to one URL (zh* → zh, anything else → en,
  // falling back to en). Same convention as the notification-channel editor.
  const docsUrl = (docs?: { en: string; zh: string }) =>
    docs ? ((i18n.language.toLowerCase().startsWith('zh') ? docs.zh : docs.en) || docs.en) : null

  const [view, setView] = useState<View>('list')
  const [loading, setLoading] = useState(true)
  const [bridges, setBridges] = useState<ImBridge[]>([])
  const [selectedBridge, setSelectedBridge] = useState<ImBridge | null>(null)

  // Detail-view data
  const [invites, setInvites] = useState<ImInvite[]>([])
  const [allowlist, setAllowlist] = useState<string[]>([])
  const [sessions, setSessions] = useState<ImSession[]>([])
  const [detailLoading, setDetailLoading] = useState(false)
  const [lastInvite, setLastInvite] = useState<ImInviteCreated | null>(null)
  const [resettingChatId, setResettingChatId] = useState<string | null>(null)

  // Add-flow state: select-platform → configure. The form field values live
  // inside <PlatformConfigForm/>; here we only track which platform was
  // picked and whether the create request is in flight.
  const [selectedPlatform, setSelectedPlatform] = useState<ImPlatformDef | null>(null)
  const [creating, setCreating] = useState(false)

  // Invite generation
  const [generating, setGenerating] = useState(false)

  useEffect(() => {
    if (!isAdmin) {
      setLoading(false)
      return
    }
    loadBridges()
  }, [isAdmin])

  const loadBridges = async () => {
    if (!isAdmin) {
      setLoading(false)
      return
    }
    setLoading(true)
    try {
      const res = await api.listImBridges()
      setBridges(res.bridges || [])
    } catch (error) {
      handleError(error, { operation: 'Load IM bridges', showToast: false })
      setBridges([])
    } finally {
      setLoading(false)
    }
  }

  const loadDetail = async (id: string) => {
    setDetailLoading(true)
    try {
      const [invRes, allowRes, sessRes] = await Promise.all([
        api.listImInvites(id).catch(() => ({ invites: [] as ImInvite[] })),
        api.listImAllowlist(id).catch(() => ({ allowlist: [] as string[] })),
        api.listImSessions(id).catch(() => ({ sessions: [] as ImSession[] })),
      ])
      setInvites(invRes.invites || [])
      setAllowlist(allowRes.allowlist || [])
      setSessions(sessRes.sessions || [])
    } finally {
      setDetailLoading(false)
    }
  }

  const openDetail = (bridge: ImBridge) => {
    setSelectedBridge(bridge)
    setLastInvite(null)
    setView('detail')
    loadDetail(bridge.id)
  }

  const handlePlatformSelect = (def: ImPlatformDef) => {
    setSelectedPlatform(def)
    setView('configure')
  }

  // Builds the create payload purely from the selected platform id + the
  // field-driven values collected by <PlatformConfigForm/>. No
  // Telegram-specific keys are referenced here — the field definitions are
  // the single source of truth.
  const handleCreate = async (values: Record<string, string>) => {
    if (!selectedPlatform) return
    setCreating(true)
    try {
      const payload = {
        platform: selectedPlatform.id,
        ...values,
      }
      await api.createImBridge(payload)
      notifySuccess(t('settings:im.bridgeCreated'))
      setSelectedPlatform(null)
      setView('list')
      await loadBridges()
    } catch (error) {
      handleError(error, { operation: 'Create IM bridge' })
    } finally {
      setCreating(false)
    }
  }

  const handleDelete = async (bridge: ImBridge) => {
    const confirmed = await confirm({
      title: t('settings:im.deleteBridge'),
      description: t('settings:im.confirmDelete'),
      confirmText: t('common:delete', { defaultValue: 'Delete' }),
      cancelText: t('common:cancel', { defaultValue: 'Cancel' }),
      variant: 'destructive',
    })
    if (!confirmed) return
    try {
      await api.deleteImBridge(bridge.id)
      notifySuccess(t('settings:im.bridgeDeleted'))
      if (selectedBridge?.id === bridge.id) {
        setSelectedBridge(null)
        setView('list')
      }
      await loadBridges()
    } catch (error) {
      handleError(error, { operation: 'Delete IM bridge' })
    }
  }

  const handleGenerateInvite = async () => {
    if (!selectedBridge) return
    setGenerating(true)
    try {
      const created = await api.createImInvite(selectedBridge.id)
      setLastInvite(created)
      notifySuccess(t('settings:im.inviteGenerated'))
      await loadDetail(selectedBridge.id)
    } catch (error) {
      handleError(error, { operation: 'Generate invite' })
    } finally {
      setGenerating(false)
    }
  }

  const handleRevoke = async (token: string) => {
    if (!selectedBridge) return
    const confirmed = await confirm({
      title: t('settings:im.revoke'),
      description: t('settings:im.confirmRevoke'),
      confirmText: t('settings:im.revoke', { defaultValue: 'Revoke' }),
      cancelText: t('common:cancel', { defaultValue: 'Cancel' }),
      variant: 'destructive',
    })
    if (!confirmed) return
    try {
      await api.revokeImInvite(selectedBridge.id, token)
      notifySuccess(t('settings:im.inviteRevoked'))
      setLastInvite(null)
      await loadDetail(selectedBridge.id)
    } catch (error) {
      handleError(error, { operation: 'Revoke invite' })
    }
  }

  const handleRemoveAllowed = async (chatId: string) => {
    if (!selectedBridge) return
    const confirmed = await confirm({
      title: t('settings:im.remove'),
      description: t('settings:im.confirmRemove'),
      confirmText: t('settings:im.remove', { defaultValue: 'Remove' }),
      cancelText: t('common:cancel', { defaultValue: 'Cancel' }),
      variant: 'destructive',
    })
    if (!confirmed) return
    try {
      await api.removeImAllowed(selectedBridge.id, chatId)
      notifySuccess(t('settings:im.chatRemoved'))
      setAllowlist(prev => prev.filter(c => c !== chatId))
      setSessions(prev => prev.filter(s => s.chat_id !== chatId))
    } catch (error) {
      handleError(error, { operation: 'Remove allowed chat' })
    }
  }

  const handleResetSession = async (chatId: string) => {
    if (!selectedBridge) return
    const confirmed = await confirm({
      title: t('settings:im.resetSession'),
      description: t('settings:im.confirmResetSession', { chatId }),
      confirmText: t('settings:im.resetSession'),
      cancelText: t('common:cancel', { defaultValue: 'Cancel' }),
      variant: 'destructive',
    })
    if (!confirmed) return
    setResettingChatId(chatId)
    try {
      await api.resetImSession(selectedBridge.id, chatId)
      notifySuccess(t('settings:im.sessionReset'))
      setSessions(prev => prev.filter(s => s.chat_id !== chatId))
    } catch (error) {
      handleError(error, { operation: 'Reset IM session' })
    } finally {
      setResettingChatId(null)
    }
  }

  if (!isAdmin) {
    return (
      <Card className="border-dashed bg-muted-20">
        <CardContent className="py-10">
          <EmptyState
            title={t('settings:im.adminOnlyTitle', { defaultValue: 'Administrator Access Required' })}
            description={t('settings:im.adminOnlyDesc', {
              defaultValue: 'Only administrators can view and configure IM bridges.',
            })}
          />
        </CardContent>
      </Card>
    )
  }

  if (loading) {
    return <LoadingState variant="page" text={t('common:loading', { defaultValue: 'Loading...' })} />
  }

  // ========== CONFIGURE VIEW (add-flow step 2) ==========
  if (view === 'configure' && selectedPlatform) {
    const PlatformIcon = selectedPlatform.icon
    const guideUrl = docsUrl(selectedPlatform.docs)
    return (
      <>
        <ListToolbar
          onBack={() => setView('list')}
          backLabel={t('settings:im.back', { defaultValue: 'Back' })}
          icon={<PlatformIcon className="h-5 w-5" />}
          iconBg={selectedPlatform.iconBg}
          title={t('settings:im.configurePlatform', { platform: t(selectedPlatform.nameKey) })}
          description={t('settings:im.addBridgeDesc')}
        />
        <Card>
          <CardContent className="pt-6">
            {/* How to obtain the credential values this form asks for */}
            {guideUrl && (
              <a
                href={guideUrl}
                target="_blank"
                rel="noopener noreferrer"
                className="flex items-center gap-1.5 text-xs text-info hover:underline mb-4"
              >
                <ExternalLink className="h-3.5 w-3.5 shrink-0" />
                {t('settings:im.howToGet')}
              </a>
            )}
            <PlatformConfigForm
              fields={selectedPlatform.fields}
              onSubmit={handleCreate}
              submitting={creating}
              submitLabel={t('settings:im.create', { defaultValue: 'Create' })}
            />
          </CardContent>
        </Card>
      </>
    )
  }

  // ========== LIST VIEW ==========
  // Every available platform is always rendered as a card; its badge reflects
  // whether a bridge is already configured. Click a configured card to open
  // its detail view; click an unconfigured card to enter the configure form.
  // Platforms are the fixed axis (not bridges), so the grid no longer branches
  // on bridges.length — a freshly-installed server shows all platforms up
  // front instead of an empty-state middleman.
  if (view === 'list') {
    const available = IM_PLATFORMS.filter(p => p.available)
    return (
      <div className="grid grid-cols-1 gap-3 md:grid-cols-[repeat(auto-fill,minmax(max(25%_-_1rem,260px),1fr))] md:gap-4">
        {available.map(def => {
          const PlatformIcon = def.icon
          const bridge = bridges.find(b => b.platform === def.id)
          const st = bridge ? statusBadge(bridge.status) : null
          return (
            <Card
              key={def.id}
              className="cursor-pointer rounded-2xl border border-border bg-card transition-[background-color,transform,box-shadow] active:scale-[0.99] active:bg-muted md:rounded-xl md:hover:shadow-md"
              onClick={() => (bridge ? openDetail(bridge) : handlePlatformSelect(def))}
            >
              <CardContent className="px-4 py-3 md:p-4">
                <div className="flex items-start gap-3">
                  <div className={cn('flex h-10 w-10 shrink-0 items-center justify-center rounded-lg', def.iconBg)}>
                    <PlatformIcon className="h-5 w-5" />
                  </div>
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center justify-between gap-2">
                      <CardTitle className="min-w-0 truncate text-base">{t(def.nameKey)}</CardTitle>
                      {bridge && st ? (
                        <Badge className={cn('shrink-0 border text-xs', st.className)}>{st.label}</Badge>
                      ) : (
                        <Badge className="shrink-0 border border-border bg-muted-30 text-xs text-muted-foreground">
                          {t('settings:im.notConfigured')}
                        </Badge>
                      )}
                    </div>
                    <CardDescription className="mt-1 line-clamp-1 text-xs">
                      {t(def.descriptionKey)}
                    </CardDescription>
                  </div>
                </div>
                {bridge && (
                  <div className="mt-3 hidden items-center justify-end gap-1 md:flex">
                    <IconButton
                      size="sm"
                      aria-label={t('settings:im.manage')}
                      onClick={(e: React.MouseEvent) => {
                        e.stopPropagation()
                        openDetail(bridge)
                      }}
                    >
                      <Settings className="h-4 w-4" />
                    </IconButton>
                    <IconButton
                      size="sm"
                      aria-label={t('common:delete', { defaultValue: 'Delete' })}
                      className="hover:bg-error-light hover:text-error"
                      onClick={(e: React.MouseEvent) => {
                        e.stopPropagation()
                        handleDelete(bridge)
                      }}
                    >
                      <Trash2 className="h-4 w-4" />
                    </IconButton>
                  </div>
                )}
              </CardContent>
            </Card>
          )
        })}
      </div>
    )
  }

  // ========== DETAIL VIEW ==========
  if (view === 'detail' && selectedBridge) {
    const st = statusBadge(selectedBridge.status)
    const deepLink = lastInvite?.deep_link ?? null
    const guideUrl = docsUrl(getPlatformDef(selectedBridge.platform)?.docs)
    return (
      <>
        <ListToolbar
          onBack={() => {
            setSelectedBridge(null)
            setView('list')
          }}
          backLabel={t('settings:im.back', { defaultValue: 'Back' })}
          icon={<Send className="h-5 w-5" />}
          iconBg="bg-info-light text-info"
          title={platformDisplayName(selectedBridge.platform, t)}
          description={t('settings:im.detailDesc')}
          badges={<Badge className={cn('text-xs border', st.className)}>{st.label}</Badge>}
        />

        {/* Invites section */}
        <section className="mb-6">
          <div className="flex items-center justify-between gap-3 mb-3">
            <div className="min-w-0">
              <h3 className="text-base font-semibold">{t('settings:im.invites')}</h3>
              <p className="text-sm text-muted-foreground mt-0.5">{t('settings:im.invitesDesc')}</p>
              {/* What to DO with an invite: the /start pairing steps live in the same wiki guide */}
              {guideUrl && (
                <a
                  href={guideUrl}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="flex items-center gap-1.5 text-xs text-info hover:underline mt-1"
                >
                  <ExternalLink className="h-3.5 w-3.5 shrink-0" />
                  {t('settings:im.howToPair')}
                </a>
              )}
            </div>
            <Button onClick={handleGenerateInvite} disabled={generating}>
              {generating ? <QrCode className="mr-2 h-4 w-4 animate-pulse" /> : <Plus className="mr-2 h-4 w-4" />}
              {t('settings:im.generateInvite')}
            </Button>
          </div>

          {/* Prominent QR for the just-generated invite */}
          {deepLink && (
            <Card className="mb-3 border-primary-light">
              <CardContent className="py-4">
                <div className="flex flex-col sm:flex-row items-center gap-4">
                  <div
                    className="flex items-center justify-center rounded-lg p-3 shrink-0"
                    // BY-DESIGN: QR codes stay white-background / black-code in
                    // both themes. Scan reliability (contrast for phone cameras)
                    // beats dark-mode aesthetics here — switching bgColor to a
                    // theme token would render dark-mode QRs with poor contrast.
                    style={{ backgroundColor: '#ffffff' }}
                  >
                    <QRCodeSVG value={deepLink} size={160} bgColor="#ffffff" fgColor="#000000" level="M" />
                  </div>
                  <div className="min-w-0 flex-1 w-full">
                    <p className="text-sm font-medium mb-1">{t('settings:im.scanToConnect')}</p>
                    <div className="flex items-center gap-2">
                      <code className="flex-1 min-w-0 truncate text-xs font-mono bg-muted-30 px-2 py-1 rounded">
                        {deepLink}
                      </code>
                      <CopyIconButton
                        text={deepLink}
                        label={t('settings:im.copyLink', { defaultValue: 'Copy link' })}
                        copiedToast={t('settings:im.linkCopied')}
                      />
                    </div>
                  </div>
                </div>
              </CardContent>
            </Card>
          )}

          {/* Invite generated but no deep link / QR available.
              The token is still the only way to bind a chat — `/start <token>`
              is handled platform-agnostically by the backend router (before
              the allowlist guard), so always surface the command with a copy
              button; only the hint text differs:
              (a) Feishu: no deep-link concept at all, by design.
              (b) Telegram (or any platform) with the bot not yet identified
                  (token not validated / username unknown). */}
          {lastInvite && !deepLink && (
            <Card className="mb-3 border-dashed">
              <CardContent className="py-4">
                <div className="flex items-start gap-2 text-sm text-muted-foreground">
                  <MessageSquare className="h-4 w-4 mt-0.5 shrink-0" />
                  <div className="min-w-0 flex-1">
                    <p>
                      {selectedBridge.platform === 'feishu'
                        ? t('settings:im.feishuBindHint')
                        : t('settings:im.manualBindHint', {
                            defaultValue:
                              'Deep link is unavailable until the bot is identified. Send the bot the following command to bind this chat:',
                          })}
                    </p>
                    <div className="mt-2 flex items-center gap-2">
                      <code
                        className="flex-1 min-w-0 truncate text-xs font-mono bg-muted-30 px-2 py-1 rounded"
                        title={`/start ${lastInvite.token}`}
                      >
                        /start {lastInvite.token}
                      </code>
                      <CopyIconButton
                        text={`/start ${lastInvite.token}`}
                        label={t('settings:im.copyCommand', { defaultValue: 'Copy command' })}
                        copiedToast={t('settings:im.commandCopied')}
                      />
                    </div>
                  </div>
                </div>
              </CardContent>
            </Card>
          )}

          {detailLoading ? (
            <LoadingState variant="default" size="sm" text={t('common:loading', { defaultValue: 'Loading...' })} />
          ) : invites.length === 0 && !deepLink ? (
            <Card className="border-dashed">
              <CardContent className="py-6">
                <EmptyState
                  title={t('settings:im.noInvites')}
                  description={t('settings:im.noInvitesDesc')}
                />
              </CardContent>
            </Card>
          ) : (
            <div className="space-y-2">
              {invites.map(inv => {
                return (
                  <Card key={inv.token}>
                    <CardContent className="py-3">
                      <div className="flex items-center justify-between gap-3">
                        <div className="min-w-0 flex-1">
                          <div className="flex items-center gap-2 flex-wrap min-w-0">
                            {/* Full token in the DOM (CSS-truncated, title on
                                hover): the generate-time card with its copy
                                button is gone once the user leaves this view,
                                so this list is the only place an old invite's
                                token can still be recovered — keep it complete
                                and copyable. */}
                            <code className="text-xs font-mono truncate min-w-0" title={inv.token}>
                              {inv.token}
                            </code>
                            {inv.used ? (
                              <Badge className="bg-success-light text-success border-success-light text-xs">
                                {t('settings:im.used')}
                              </Badge>
                            ) : (
                              <Badge variant="secondary" className="text-xs">{t('settings:im.unused')}</Badge>
                            )}
                          </div>
                          {inv.used && inv.bound_chat_id && (
                            <span className="text-xs text-muted-foreground">
                              {t('settings:im.boundTo', { chatId: inv.bound_chat_id })}
                            </span>
                          )}
                        </div>
                        <div className="flex items-center gap-1 shrink-0">
                          <CopyIconButton
                            text={inv.token}
                            label={t('settings:im.copyToken', { defaultValue: 'Copy token' })}
                            copiedToast={t('settings:im.tokenCopied')}
                          />
                          <IconButton
                            size="sm"
                            aria-label={t('settings:im.revoke', { defaultValue: 'Revoke' })}
                            className="hover:text-error hover:bg-error-light"
                            onClick={() => handleRevoke(inv.token)}
                          >
                            <Trash2 className="h-4 w-4" />
                          </IconButton>
                        </div>
                      </div>
                    </CardContent>
                  </Card>
                )
              })}
            </div>
          )}
        </section>

        {/* Allowlist & active sessions section */}
        <section>
          <div className="mb-3">
            <h3 className="text-base font-semibold">{t('settings:im.allowlist')}</h3>
            <p className="text-sm text-muted-foreground mt-0.5">{t('settings:im.allowlistDesc')}</p>
          </div>

          {detailLoading ? (
            <LoadingState variant="default" size="sm" text={t('common:loading', { defaultValue: 'Loading...' })} />
          ) : (() => {
            const sessionByChat = new Map(sessions.map((s) => [s.chat_id, s]))
            const allowSet = new Set(allowlist)
            const mergedChatIds = Array.from(
              new Set([...sessions.map((s) => s.chat_id), ...allowlist]),
            )

            if (mergedChatIds.length === 0) {
              return (
                <Card className="border-dashed">
                  <CardContent className="py-6">
                    <EmptyState
                      title={t('settings:im.noAllowlist')}
                      description={t('settings:im.noAllowlistDesc')}
                    />
                  </CardContent>
                </Card>
              )
            }

            return (
              <div className="space-y-2">
                {mergedChatIds.map((chatId) => {
                  const session = sessionByChat.get(chatId)
                  const inAllowlist = allowSet.has(chatId)
                  return (
                    <Card key={chatId}>
                      <CardContent className="py-3">
                        <div className="flex items-center justify-between gap-3">
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-2 min-w-0">
                              <code className="text-xs font-mono truncate min-w-0">{chatId}</code>
                              {session && (
                                <Badge variant="secondary" className="text-[11px] shrink-0">
                                  {t('settings:im.activeSession')}
                                </Badge>
                              )}
                            </div>
                            {session && (
                              <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-muted-foreground">
                                {session.bound_agent_id && (
                                  <span className="truncate font-medium text-foreground">
                                    {session.bound_agent_id}
                                  </span>
                                )}
                                {session.bound_agent_id && <span>·</span>}
                                <span className="shrink-0">
                                  {t('settings:im.lastActive', {
                                    time: formatTimestamp(session.last_active, false),
                                  })}
                                </span>
                              </div>
                            )}
                          </div>
                          <div className="flex items-center gap-1 shrink-0">
                            {session && (
                              <IconButton
                                size="sm"
                                disabled={resettingChatId !== null}
                                title={t('settings:im.resetSession')}
                                aria-label={t('settings:im.resetSession')}
                                className="hover:text-foreground hover:bg-muted"
                                onClick={() => handleResetSession(chatId)}
                              >
                                <RotateCcw className={cn('h-4 w-4', resettingChatId === chatId && 'animate-spin')} />
                              </IconButton>
                            )}
                            {inAllowlist && (
                              <IconButton
                                size="sm"
                                title={t('settings:im.remove', { defaultValue: 'Remove' })}
                                aria-label={t('settings:im.remove', { defaultValue: 'Remove' })}
                                className="hover:text-error hover:bg-error-light"
                                onClick={() => handleRemoveAllowed(chatId)}
                              >
                                <X className="h-4 w-4" />
                              </IconButton>
                            )}
                          </div>
                        </div>
                      </CardContent>
                    </Card>
                  )
                })}
              </div>
            )
          })()}
        </section>
      </>
    )
  }

  return null
}

// ========== Platform config form (add-flow step 2 body) ==========

interface PlatformConfigFormProps {
  fields: ImPlatformField[]
  onSubmit: (values: Record<string, string>) => Promise<void>
  submitting: boolean
  submitLabel: string
}

/**
 * Renders a config form purely from `ImPlatformField[]` definitions. No
 * platform-specific knowledge here — each field is looked up by its i18n
 * keys, so wiring a new platform is a data-only change in `platforms.ts`.
 */
function PlatformConfigForm({ fields, onSubmit, submitting, submitLabel }: PlatformConfigFormProps) {
  const { t } = useTranslation(['settings', 'common'])
  const [values, setValues] = useState<Record<string, string>>(() =>
    Object.fromEntries(fields.map(f => [f.name, ''])),
  )

  const setValue = (name: string, v: string) => setValues(prev => ({ ...prev, [name]: v }))
  const requiredMissing = fields.some(f => f.required && !values[f.name]?.trim())

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault()
    if (requiredMissing || submitting) return
    await onSubmit(values)
  }

  return (
    <form onSubmit={handleSubmit} className="space-y-4">
      {fields.map(field => (
        <FormField
          key={field.name}
          label={t(field.labelKey)}
          required={field.required}
          helpText={field.helpKey ? t(field.helpKey) : undefined}
        >
          <Input
            type={field.type}
            autoComplete="off"
            placeholder={field.placeholderKey ? t(field.placeholderKey) : undefined}
            value={values[field.name] ?? ''}
            onChange={e => setValue(field.name, e.target.value)}
          />
        </FormField>
      ))}
      <div className="flex justify-end pt-2">
        <Button type="submit" disabled={requiredMissing || submitting}>
          {submitLabel}
        </Button>
      </div>
    </form>
  )
}

export default ImBridgesTab
