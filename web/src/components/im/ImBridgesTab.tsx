import { useCallback, useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { TFunction } from 'i18next'
import {
  ArrowLeft,
  ChevronRight,
  Plus,
  Trash2,
  Copy,
  QrCode,
  Check,
  X,
  MessageSquare,
  ExternalLink,
  RotateCcw,
  RefreshCw,
  Send,
} from 'lucide-react'
import { QRCodeSVG } from 'qrcode.react'
import { Button, IconButton } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { FormField } from '@/components/ui/field'
import { EmptyState, LoadingState } from '@/components/shared'
import { confirm } from '@/hooks/use-confirm'
import { useErrorHandler } from '@/hooks/useErrorHandler'
import { notifySuccess, notifyError } from '@/lib/notify'
import { api, type ImBridge, type ImInvite, type ImInviteCreated, type ImSession } from '@/lib/api'
import { useStore } from '@/store'
import { cn } from '@/lib/utils'
import { formatTimestamp } from '@/lib/utils/format'
import { IM_PLATFORMS, getPlatformDef, type ImPlatformDef, type ImPlatformField } from './platforms'
import { copyToClipboard } from '@/lib/clipboard'
import { settingsSectionTitle } from '@/pages/settings/SettingsRow'

type View = 'list' | 'detail' | 'configure'

interface BridgeCounts {
  chats: number
  activeSessions: number
}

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

/** Normalize a backend bridge status into a localized label + connection state. */
function getBridgeStatusInfo(status: string, t: TFunction): { connected: boolean; label: string } {
  const s = (status || '').toLowerCase()
  if (s === 'connected' || s === 'active' || s === 'online' || s === 'running' || s === 'ok') {
    return { connected: true, label: t('settings:im.connected') }
  }
  if (s === 'configured') {
    return { connected: false, label: t('settings:im.configured') }
  }
  return { connected: false, label: status || t('settings:im.configured') }
}

export function ImBridgesTab() {
  const { t, i18n } = useTranslation(['settings', 'common'])
  const { handleError } = useErrorHandler()
  const handleErrorRef = useRef(handleError)
  handleErrorRef.current = handleError
  const isAdmin = useStore((s) => s.user?.role === 'admin')

  // Resolve a per-locale docs map to one URL (zh* → zh, anything else → en,
  // falling back to en). Same convention as the notification-channel editor.
  const docsUrl = (docs?: { en: string; zh: string }) =>
    docs ? ((i18n.language.toLowerCase().startsWith('zh') ? docs.zh : docs.en) || docs.en) : null

  const [view, setView] = useState<View>('list')
  const [loading, setLoading] = useState(true)
  const [bridges, setBridges] = useState<ImBridge[]>([])
  const [bridgeCounts, setBridgeCounts] = useState<Record<string, BridgeCounts>>({})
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

  const syncCounts = (id: string, nextAllowlist: string[], nextSessions: ImSession[]) => {
    const chats = new Set([...nextSessions.map(s => s.chat_id), ...nextAllowlist]).size
    setBridgeCounts(prev => ({
      ...prev,
      [id]: { chats, activeSessions: nextSessions.length },
    }))
  }

  const loadBridges = useCallback(async () => {
    if (!isAdmin) {
      setLoading(false)
      return
    }
    setLoading(true)
    try {
      const res = await api.listImBridges()
      const bridgeList = res.bridges || []
      setBridges(bridgeList)
      if (bridgeList.length > 0) {
        const entries = await Promise.all(
          bridgeList.map(async (b) => {
            const [allowRes, sessRes] = await Promise.all([
              api.listImAllowlist(b.id).catch(() => ({ allowlist: [] as string[] })),
              api.listImSessions(b.id).catch(() => ({ sessions: [] as ImSession[] })),
            ])
            const allow = allowRes.allowlist || []
            const sess = sessRes.sessions || []
            const chats = new Set([...sess.map(s => s.chat_id), ...allow]).size
            return [b.id, { chats, activeSessions: sess.length }] as const
          }),
        )
        setBridgeCounts(Object.fromEntries(entries))
      } else {
        setBridgeCounts({})
      }
    } catch (error) {
      handleErrorRef.current(error, { operation: 'Load IM bridges', showToast: false })
      setBridges([])
      setBridgeCounts({})
    } finally {
      setLoading(false)
    }
  }, [isAdmin])

  useEffect(() => {
    if (!isAdmin) {
      setLoading(false)
      return
    }
    loadBridges()
  }, [isAdmin, loadBridges])

  const loadDetail = async (id: string) => {
    setDetailLoading(true)
    try {
      const [invRes, allowRes, sessRes] = await Promise.all([
        api.listImInvites(id).catch(() => ({ invites: [] as ImInvite[] })),
        api.listImAllowlist(id).catch(() => ({ allowlist: [] as string[] })),
        api.listImSessions(id).catch(() => ({ sessions: [] as ImSession[] })),
      ])
      const nextAllowlist = allowRes.allowlist || []
      const nextSessions = sessRes.sessions || []
      setInvites(invRes.invites || [])
      setAllowlist(nextAllowlist)
      setSessions(nextSessions)
      syncCounts(id, nextAllowlist, nextSessions)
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
      setBridgeCounts(prev => {
        const next = { ...prev }
        delete next[bridge.id]
        return next
      })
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
      const nextAllowlist = allowlist.filter(c => c !== chatId)
      const nextSessions = sessions.filter(s => s.chat_id !== chatId)
      setAllowlist(nextAllowlist)
      setSessions(nextSessions)
      syncCounts(selectedBridge.id, nextAllowlist, nextSessions)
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
      const nextSessions = sessions.filter(s => s.chat_id !== chatId)
      setSessions(nextSessions)
      syncCounts(selectedBridge.id, allowlist, nextSessions)
    } catch (error) {
      handleError(error, { operation: 'Reset IM session' })
    } finally {
      setResettingChatId(null)
    }
  }

  if (!isAdmin) {
    return (
      <div className="rounded-xl border border-dashed border-border bg-muted-20 py-10 px-4">
        <EmptyState
          title={t('settings:im.adminOnlyTitle', { defaultValue: 'Administrator Access Required' })}
          description={t('settings:im.adminOnlyDesc', {
            defaultValue: 'Only administrators can view and configure IM bridges.',
          })}
        />
      </div>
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
      <div className="space-y-5 pb-8">
        <button
          type="button"
          onClick={() => setView('list')}
          className="inline-flex items-center gap-1.5 text-xs font-medium text-muted-foreground transition-colors hover:text-foreground"
        >
          <ArrowLeft className="h-3.5 w-3.5" />
          <span>{t('settings:im.back', { defaultValue: 'Back' })}</span>
        </button>

        <div className="flex items-center gap-3">
          <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-lg border border-border bg-muted text-muted-foreground">
            <PlatformIcon className="h-4 w-4" />
          </div>
          <div className="min-w-0">
            <h3 className="text-base font-semibold text-foreground">
              {t('settings:im.configurePlatform', { platform: t(selectedPlatform.nameKey) })}
            </h3>
            <p className="mt-0.5 text-xs text-muted-foreground">
              {t(selectedPlatform.descriptionKey)}
            </p>
          </div>
        </div>

        <div className="rounded-xl border border-border bg-card p-5">
          {/* How to obtain the credential values this form asks for */}
          {guideUrl && (
            <a
              href={guideUrl}
              target="_blank"
              rel="noopener noreferrer"
              className="mb-4 inline-flex items-center gap-1.5 text-xs text-muted-foreground underline underline-offset-4 transition-colors hover:text-foreground"
            >
              <ExternalLink className="h-3.5 w-3.5 shrink-0" />
              <span>{t('settings:im.howToGet')}</span>
            </a>
          )}
          <PlatformConfigForm
            fields={selectedPlatform.fields}
            onSubmit={handleCreate}
            submitting={creating}
            submitLabel={t('settings:im.create', { defaultValue: 'Create' })}
          />
        </div>
      </div>
    )
  }

  // ========== LIST VIEW ==========
  // Every available platform is rendered in a balanced 2-column monochrome grid.
  if (view === 'list') {
    const available = IM_PLATFORMS.filter(p => p.available)
    return (
      <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-2 pb-8">
        {available.map(def => {
          const PlatformIcon = def.icon
          const bridge = bridges.find(b => b.platform === def.id)
          const st = bridge ? getBridgeStatusInfo(bridge.status, t) : null
          const counts = bridge ? bridgeCounts[bridge.id] : undefined

          const activate = () => (bridge ? openDetail(bridge) : handlePlatformSelect(def))

          return (
            <div
              key={def.id}
              role="button"
              tabIndex={0}
              onClick={activate}
              onKeyDown={(e) => {
                if (e.target !== e.currentTarget && (e.target as HTMLElement).closest('button')) return
                if (e.key === 'Enter' || e.key === ' ') {
                  e.preventDefault()
                  activate()
                }
              }}
              className="flex flex-col justify-between rounded-xl border border-border bg-card transition-colors hover:bg-muted-30 cursor-pointer"
            >
              <div className="p-4">
                <div className="flex items-start gap-3">
                  <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-lg border border-border bg-muted text-muted-foreground">
                    <PlatformIcon className="h-4 w-4" />
                  </div>
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center justify-between gap-2">
                      <span className="truncate text-sm font-medium text-foreground">
                        {t(def.nameKey)}
                      </span>
                      {bridge && st ? (
                        <span className="inline-flex shrink-0 items-center gap-1.5 text-xs text-muted-foreground">
                          <span
                            className={cn(
                              'h-1.5 w-1.5 rounded-full',
                              st.connected ? 'bg-success' : 'bg-muted-foreground',
                            )}
                          />
                          <span>{st.label}</span>
                        </span>
                      ) : (
                        <span className="shrink-0 text-xs text-muted-foreground">
                          {t('settings:im.notConfigured')}
                        </span>
                      )}
                    </div>
                    <p className="mt-1 line-clamp-2 text-xs leading-relaxed text-muted-foreground">
                      {t(def.descriptionKey)}
                    </p>
                  </div>
                </div>
              </div>

              <div className="flex h-11 items-center justify-between gap-2 border-t border-border px-4">
                {bridge ? (
                  <>
                    <span className="truncate text-xs text-muted-foreground">
                      {counts && counts.chats > 0
                        ? t('settings:im.chatsSummary', {
                            chats: counts.chats,
                            active: counts.activeSessions,
                          })
                        : t('settings:im.noChatsYet')}
                    </span>
                    <div className="flex shrink-0 items-center gap-1">
                      <button
                        type="button"
                        className="inline-flex h-7 items-center gap-0.5 rounded-md px-2 text-xs font-medium text-foreground transition-colors hover:bg-muted"
                        onClick={(e) => {
                          e.stopPropagation()
                          openDetail(bridge)
                        }}
                      >
                        <span>{t('settings:im.manage')}</span>
                        <ChevronRight className="h-3.5 w-3.5 text-muted-foreground" />
                      </button>
                      <IconButton
                        size="sm"
                        aria-label={t('common:delete', { defaultValue: 'Delete' })}
                        className="h-7 w-7 sm:h-7 sm:w-7 hover:bg-error-light hover:text-error"
                        onClick={(e) => {
                          e.stopPropagation()
                          handleDelete(bridge)
                        }}
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </IconButton>
                    </div>
                  </>
                ) : (
                  <>
                    <span className="text-xs text-muted-foreground">
                      {t('settings:im.readyToConnect')}
                    </span>
                    <span className="inline-flex items-center gap-1 text-xs font-medium text-foreground">
                      <span>{t('settings:im.configureAction')}</span>
                      <ChevronRight className="h-3.5 w-3.5 text-muted-foreground" />
                    </span>
                  </>
                )}
              </div>
            </div>
          )
        })}
      </div>
    )
  }

  // ========== DETAIL VIEW ==========
  if (view === 'detail' && selectedBridge) {
    const platformDef = getPlatformDef(selectedBridge.platform)
    const PlatformIcon = platformDef?.icon ?? Send
    const st = getBridgeStatusInfo(selectedBridge.status, t)
    const deepLink = lastInvite?.deep_link ?? null
    const guideUrl = docsUrl(platformDef?.docs)

    const sessionByChat = new Map(sessions.map((s) => [s.chat_id, s]))
    const allowSet = new Set(allowlist)
    const mergedChatIds = Array.from(
      new Set([...sessions.map((s) => s.chat_id), ...allowlist]),
    )

    return (
      <div className="space-y-6 pb-8">
        {/* Compact navigation & identity header */}
        <div className="space-y-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <button
              type="button"
              onClick={() => {
                setSelectedBridge(null)
                setView('list')
              }}
              className="inline-flex items-center gap-1.5 text-xs font-medium text-muted-foreground transition-colors hover:text-foreground"
            >
              <ArrowLeft className="h-3.5 w-3.5" />
              <span>{t('settings:im.back', { defaultValue: 'Back' })}</span>
            </button>

            <div className="flex items-center gap-2">
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={detailLoading}
                onClick={() => loadDetail(selectedBridge.id)}
              >
                <RefreshCw className={cn('mr-1.5 h-3.5 w-3.5', detailLoading && 'animate-spin')} />
                <span>{t('settings:im.refresh')}</span>
              </Button>
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="text-error hover:bg-error-light hover:text-error"
                onClick={() => handleDelete(selectedBridge)}
              >
                <Trash2 className="mr-1.5 h-3.5 w-3.5" />
                <span>{t('settings:im.deleteBridge')}</span>
              </Button>
            </div>
          </div>

          <div className="flex items-center gap-3">
            <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-lg border border-border bg-muted text-muted-foreground">
              <PlatformIcon className="h-4 w-4" />
            </div>
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-2.5">
                <h3 className="text-base font-semibold text-foreground">
                  {platformDisplayName(selectedBridge.platform, t)}
                </h3>
                <span className="inline-flex items-center gap-1.5 rounded-md border border-border bg-muted px-2 py-0.5 text-[11px] text-muted-foreground">
                  <span
                    className={cn(
                      'h-1.5 w-1.5 rounded-full',
                      st.connected ? 'bg-success' : 'bg-muted-foreground',
                    )}
                  />
                  <span>{st.label}</span>
                </span>
              </div>
              <p className="mt-0.5 text-xs text-muted-foreground">
                {t('settings:im.detailDesc')}
              </p>
            </div>
          </div>
        </div>

        {/* Section 1 (Primary): Connected Chats & Sessions */}
        <section>
          <h3 className={settingsSectionTitle}>{t('settings:im.allowlist')}</h3>
          <p className="mb-3 -mt-1.5 text-xs text-muted-foreground">
            {t('settings:im.allowlistDesc')}
          </p>

          <div className="rounded-xl border border-border bg-card divide-y divide-border">
            {detailLoading ? (
              <div className="p-6">
                <LoadingState variant="default" size="sm" text={t('common:loading', { defaultValue: 'Loading...' })} />
              </div>
            ) : mergedChatIds.length === 0 ? (
              <div className="py-8 px-4">
                <EmptyState
                  title={t('settings:im.noAllowlist')}
                  description={t('settings:im.noAllowlistDesc')}
                />
              </div>
            ) : (
              mergedChatIds.map((chatId) => {
                const session = sessionByChat.get(chatId)
                const inAllowlist = allowSet.has(chatId)
                return (
                  <div
                    key={chatId}
                    className="flex items-center justify-between gap-3 px-4 py-3.5 sm:px-5"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-2 min-w-0">
                        <code className="truncate font-mono text-xs font-medium text-foreground">
                          {chatId}
                        </code>
                        {session && (
                          <span className="inline-flex shrink-0 items-center gap-1 rounded border border-border bg-muted px-1.5 py-0.5 text-[11px] leading-none text-foreground">
                            <span className="h-1.5 w-1.5 rounded-full bg-success" />
                            <span>{t('settings:im.activeSession')}</span>
                          </span>
                        )}
                      </div>
                      {session ? (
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
                      ) : (
                        <p className="mt-1 text-xs text-muted-foreground">
                          {t('settings:im.noActiveSessionYet')}
                        </p>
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
                )
              })
            )}
          </div>
        </section>

        {/* Section 2 (Secondary): Pairing Invites */}
        <section>
          <div className="mb-3 flex flex-wrap items-end justify-between gap-3">
            <div className="min-w-0">
              <h3 className={settingsSectionTitle}>{t('settings:im.invites')}</h3>
              <p className="-mt-1.5 text-xs text-muted-foreground">{t('settings:im.invitesDesc')}</p>
              {/* What to DO with an invite: the /start pairing steps live in the same wiki guide */}
              {guideUrl && (
                <a
                  href={guideUrl}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="mt-1 inline-flex items-center gap-1 text-xs text-muted-foreground underline underline-offset-4 transition-colors hover:text-foreground"
                >
                  <ExternalLink className="h-3 w-3 shrink-0" />
                  <span>{t('settings:im.howToPair')}</span>
                </a>
              )}
            </div>
            <Button size="sm" onClick={handleGenerateInvite} disabled={generating}>
              {generating ? <QrCode className="mr-1.5 h-3.5 w-3.5 animate-pulse" /> : <Plus className="mr-1.5 h-3.5 w-3.5" />}
              <span>{t('settings:im.generateInvite')}</span>
            </Button>
          </div>

          {/* Prominent QR for the just-generated invite */}
          {deepLink && (
            <div className="mb-3 rounded-xl border border-border bg-card p-4">
              <div className="flex flex-col sm:flex-row items-center gap-4">
                <div
                  className="flex items-center justify-center rounded-lg border border-border p-3 shrink-0"
                  // BY-DESIGN: QR codes stay white-background / black-code in
                  // both themes for reliable camera contrast.
                  style={{ backgroundColor: '#ffffff' }}
                >
                  <QRCodeSVG value={deepLink} size={144} bgColor="#ffffff" fgColor="#000000" level="M" />
                </div>
                <div className="min-w-0 flex-1 w-full">
                  <p className="text-sm font-medium text-foreground mb-1.5">
                    {t('settings:im.scanToConnect')}
                  </p>
                  <div className="flex items-center gap-2">
                    <code className="flex-1 min-w-0 truncate rounded-md border border-border bg-muted px-2.5 py-1.5 font-mono text-xs text-foreground">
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
            </div>
          )}

          {/* Invite generated but no deep link / QR available */}
          {lastInvite && !deepLink && (
            <div className="mb-3 rounded-xl border border-dashed border-border bg-card p-4">
              <div className="flex items-start gap-2.5 text-xs text-muted-foreground">
                <MessageSquare className="h-4 w-4 mt-0.5 shrink-0" />
                <div className="min-w-0 flex-1">
                  <p className="leading-relaxed">
                    {selectedBridge.platform === 'feishu'
                      ? t('settings:im.feishuBindHint')
                      : t('settings:im.manualBindHint', {
                          defaultValue:
                            'Deep link is unavailable until the bot is identified. Send the bot the following command to bind this chat:',
                        })}
                  </p>
                  <div className="mt-2 flex items-center gap-2">
                    <code
                      className="flex-1 min-w-0 truncate rounded-md border border-border bg-muted px-2.5 py-1.5 font-mono text-xs text-foreground"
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
            </div>
          )}

          {(detailLoading || invites.length > 0 || !deepLink) && (
            <div className="rounded-xl border border-border bg-card divide-y divide-border">
              {detailLoading ? (
                <div className="p-6">
                  <LoadingState variant="default" size="sm" text={t('common:loading', { defaultValue: 'Loading...' })} />
                </div>
              ) : invites.length === 0 ? (
                <div className="py-8 px-4">
                  <EmptyState
                    title={t('settings:im.noInvites')}
                    description={t('settings:im.noInvitesDesc')}
                  />
                </div>
              ) : (
                invites.map(inv => (
                  <div
                    key={inv.token}
                    className="flex items-center justify-between gap-3 px-4 py-3.5 sm:px-5"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-2 flex-wrap min-w-0">
                        {/* Full token in the DOM (CSS-truncated, title on hover) so an older invite remains recoverable. */}
                        <code className="truncate font-mono text-xs text-foreground min-w-0" title={inv.token}>
                          {inv.token}
                        </code>
                        {inv.used ? (
                          <span className="inline-flex shrink-0 items-center gap-1 rounded border border-border bg-muted px-1.5 py-0.5 text-[11px] leading-none text-foreground">
                            <span className="h-1.5 w-1.5 rounded-full bg-success" />
                            <span>{t('settings:im.used')}</span>
                          </span>
                        ) : (
                          <span className="inline-flex shrink-0 items-center rounded border border-border bg-background px-1.5 py-0.5 text-[11px] leading-none text-muted-foreground">
                            {t('settings:im.unused')}
                          </span>
                        )}
                      </div>
                      {inv.used && inv.bound_chat_id && (
                        <p className="mt-1 text-xs text-muted-foreground">
                          {t('settings:im.boundTo', { chatId: inv.bound_chat_id })}
                        </p>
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
                ))
              )}
            </div>
          )}
        </section>
      </div>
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
