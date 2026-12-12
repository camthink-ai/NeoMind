import { useState, useEffect } from "react"
import { useTranslation } from "react-i18next"
import { useNavigate } from "react-router-dom"
import { useStore } from "@/store"
import { Languages, Lock, User, Shield, ArrowLeft, Server, Globe, ChevronRight, Check, KeyRound, Eye, EyeOff, Loader2 } from "lucide-react"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import { Input } from "@/components/ui/input"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { BrandLogoHorizontal } from "@/components/shared/BrandName"
import { ThemeToggle } from "@/components/layout/ThemeToggle"
import { LoadingState } from "@/components/shared/LoadingState"
import { forceViewportReset } from "@/hooks/useVisualViewport"
import { textNano, textAuthTitle } from '@/design-system/tokens/typography'
import { tokenManager, getApiBase, getApiKey, setApiBase, clearApiKey } from "@/lib/api"
import { handleWindowDragMouseDown } from "@/lib/windowDrag"
import { INSTANCE_CACHE_KEY, CURRENT_INSTANCE_KEY, PENDING_SWITCH_KEY } from "@/lib/instance-constants"
import { getFullApiKey } from "@/store/slices/instanceSlice"

const languages = [
  { code: 'en', name: 'English' },
  { code: 'zh', name: '简体中文' },
]

// Remembered username for the login form. The password itself is never
// stored: "remember me" keeps the session token instead (see tokenManager).
const REMEMBERED_USERNAME_KEY = 'neomind_remembered_username'

interface CachedInstance {
  id: string
  name: string
  url: string
  api_key?: string
  encrypted_key?: string
  is_local: boolean
  last_status: string
}

function getCachedInstances(): CachedInstance[] {
  try {
    const raw = localStorage.getItem(INSTANCE_CACHE_KEY)
    return raw ? JSON.parse(raw) : []
  } catch {
    return []
  }
}

// Error translation helper.
// Backend messages vary between prose ("Invalid username or password") and
// camelCase codes ("invalidCredentials"), so matching normalizes separators.
// Keys MUST carry the `auth:` prefix — defaultNS is `common` and these keys
// only exist in the auth namespace (bare keys render as raw error codes).
function translateError(error: string, t: (key: string, params?: Record<string, unknown>) => string): string {
  const lowerError = error.toLowerCase()
  const normalized = lowerError.replace(/[\s_-]/g, "")
  if (normalized.includes("invalidusernameorpassword") || normalized.includes("invalidcredentials")) {
    return t("auth:invalidCredentials")
  }
  if (lowerError.includes("user not found")) {
    return t("auth:userNotFound")
  }
  if (lowerError.includes("user disabled") || lowerError.includes("account is disabled")) {
    return t("auth:accountDisabled")
  }
  if (lowerError.includes("password must be at least")) {
    return t("minPasswordLength", { ns: 'validation' })
  }
  if (lowerError.includes("username must be at least")) {
    return t("minUsernameLength", { ns: 'validation' })
  }
  if (lowerError.includes("user already exists")) {
    return t("auth:userAlreadyExists")
  }
  if (lowerError.includes("unauthorized")) {
    return t("auth:authFailed")
  }
  return error || t("auth:loginFailed")
}

export function LoginPage() {
  const { t, i18n } = useTranslation(['common', 'auth', 'instances'])
  const { login, checkAuthStatus } = useStore()
  const navigate = useNavigate()
  const [username, setUsername] = useState("")
  const [password, setPassword] = useState("")
  const [showPassword, setShowPassword] = useState(false)
  const [rememberMe, setRememberMe] = useState(false)
  const [isLoading, setIsLoading] = useState(false)
  const [error, setError] = useState("")
  const [_isFirstSetup, setIsFirstSetup] = useState<boolean | null>(null)
  const [checkingAuth, setCheckingAuth] = useState(true)
  const [showInstancePicker, setShowInstancePicker] = useState(false)

  const cachedInstances = getCachedInstances()
  const [instanceStatuses, setInstanceStatuses] = useState<Record<string, string>>({})

  // Live health-check each backend when the picker opens, so the list shows
  // online/offline status (like InstanceManagerDialog on the home page).
  useEffect(() => {
    if (!showInstancePicker) return
    const instances = getCachedInstances()
    setInstanceStatuses(Object.fromEntries(instances.map(i => [i.id, 'checking'])))
    instances.forEach(async (inst) => {
      const base = inst.is_local ? 'http://localhost:9375' : inst.url.replace(/\/+$/, '')
      try {
        const res = await fetch(`${base}/api/setup/status`, { signal: AbortSignal.timeout(4000) })
        setInstanceStatuses(prev => ({ ...prev, [inst.id]: res.ok ? 'online' : 'offline' }))
      } catch {
        setInstanceStatuses(prev => ({ ...prev, [inst.id]: 'offline' }))
      }
    })
  }, [showInstancePicker])
  const apiBase = getApiBase()
  const _isRemote = !!(apiBase && apiBase !== '/api' && !apiBase.includes('localhost') && !apiBase.includes('127.0.0.1'))

  // Handle instance switch — the full key comes from the per-browser key
  // store (saved when the user entered it); the backend never returns it.
  const handleInstanceSwitch = async (instance: CachedInstance) => {
    const fullKey = instance.is_local ? '' : (getFullApiKey(instance.id) || '')
    useStore.setState({
      switchingState: 'switching',
      switchingError: null,
      currentInstanceId: instance.id,
    })
    // Pre-validate the target backend BEFORE touching localStorage or reloading.
    // If it's down/non-existent, error + revert INSTANTLY (no reload, no 30s
    // StartupLoading wait) — the user stays on the current instance and sees
    // the error/revert overlay. Only reload if the backend is actually
    // reachable. A dead backend (e.g. connection refused) fails in <100ms.
    try {
      const base = instance.is_local ? 'http://localhost:9375' : instance.url.replace(/\/+$/, '')
      const res = await fetch(`${base}/api/setup/status`, { signal: AbortSignal.timeout(3000) })
      if (!res.ok) {
        useStore.setState({ switchingState: 'error', switchingError: 'unreachable' })
        return
      }
    } catch {
      useStore.setState({ switchingState: 'error', switchingError: 'unreachable' })
      return
    }
    // Only close the picker + reload once the backend is confirmed reachable.
    // If pre-validation failed above, the picker stays open UNDER the error
    // overlay, so "Return" brings the user back to the picker (not the login form).
    setShowInstancePicker(false)
    localStorage.setItem(CURRENT_INSTANCE_KEY, instance.id)
    localStorage.setItem(PENDING_SWITCH_KEY, JSON.stringify({
      targetId: instance.id,
      previousId: 'local-default',
      apiUrl: instance.is_local ? '' : `${instance.url}/api`,
      apiKey: instance.is_local ? '' : fullKey,
    }))
    window.location.reload()
  }

  const _handleBackToLocal = () => {
    localStorage.setItem(CURRENT_INSTANCE_KEY, 'local-default')
    setApiBase('')
    clearApiKey()
    window.location.reload()
  }

  // Check if already authenticated on mount
  useEffect(() => {
    const checkExistingAuth = async () => {
      const token = tokenManager.getToken()
      const apiKey = getApiKey()
      if (token) {
        try {
          await checkAuthStatus()
          navigate('/', { replace: true })
          return
        } catch {
          tokenManager.clearToken()
        }
      } else if (apiKey) {
        checkAuthStatus()
        navigate('/', { replace: true })
        return
      }
      setCheckingAuth(false)
    }
    checkExistingAuth()
  }, [checkAuthStatus, navigate])

  // Load the remembered username on mount
  useEffect(() => {
    if (checkingAuth) return

    const checkSetupStatus = async () => {
      const apiBase = getApiBase()
      try {
        const response = await fetch(`${apiBase}/setup/status`, {
          signal: AbortSignal.timeout(5000),
        })
        if (response.ok) {
          const data = await response.json() as { setup_required: boolean }
          setIsFirstSetup(data.setup_required)
          if (data.setup_required) {
            navigate('/setup', { replace: true })
          }
        } else {
          setIsFirstSetup(false)
        }
      } catch {
        setIsFirstSetup(false)
      }
    }
    checkSetupStatus()

    try {
      const rememberedUsername = localStorage.getItem(REMEMBERED_USERNAME_KEY)
      if (rememberedUsername) {
        setUsername(rememberedUsername)
        setRememberMe(true)
      }
    } catch { /* ignore */ }

    const localToken = localStorage.getItem('neomind_token')
    if (localToken) {
      ;(async () => {
        try {
          await checkAuthStatus()
          navigate('/', { replace: true })
        } catch {
          tokenManager.clearToken()
        }
      })()
    }
  }, [checkingAuth, navigate, checkAuthStatus])

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault()
    setError("")
    setIsLoading(true)

    try {
      await login(username, password, rememberMe)
      try {
        if (rememberMe) localStorage.setItem(REMEMBERED_USERNAME_KEY, username)
        else localStorage.removeItem(REMEMBERED_USERNAME_KEY)
      } catch { /* ignore */ }
      forceViewportReset()
      navigate('/', { replace: true })
    } catch (err) {
      setError(translateError(err instanceof Error ? err.message : String(t('auth:loginFailed')), t))
      forceViewportReset()
    } finally {
      setIsLoading(false)
    }
  }

  const handleBackdropClick = () => {
    forceViewportReset()
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur()
  }

  // Show loading while checking authentication
  if (checkingAuth) {
    return (
      <div className="flex flex-col bg-background relative overflow-hidden viewport-full items-center justify-center">
        <LoadingState size="lg" />
      </div>
    )
  }

  // Full-screen instance picker
  if (showInstancePicker) {
    return (
      <div className="flex flex-col bg-background viewport-full">
        {/* Header paints bg-background into the notch (same token as
            MobilePageHeader / ThemeColorSync). Single top pad — no safe-top
            class on top of this inline padding. */}
        <header
          className="flex items-center gap-3 border-b border-border bg-background px-4 py-3.5 sm:px-6"
          style={{
            paddingTop: "calc(0.875rem + env(safe-area-inset-top, 0px) + var(--titlebar-inset, 0px))",
          }}
        >
          <Button variant="ghost" size="sm" onClick={() => setShowInstancePicker(false)}>
            <ArrowLeft className="h-4 w-4 mr-1" />
            {t('common:back')}
          </Button>
          <h2 className="text-lg font-semibold">{t('instances:selectBackend')}</h2>
        </header>

        {/* Instance List */}
        <div className="flex-1 overflow-auto px-4 py-4">
          <div className="max-w-lg mx-auto space-y-3">
            {cachedInstances.map((inst) => {
              const isCurrent = inst.id === localStorage.getItem(CURRENT_INSTANCE_KEY)
              // Only a locally-stored FULL key means key auth; the masked
              // api_key can't authenticate — badging it as key auth sends
              // the user into a switch that lands on the login page.
              const hasApiKey = !!getFullApiKey(inst.id)
              return (
                <button
                  key={inst.id}
                  onClick={() => handleInstanceSwitch(inst)}
                  className={`w-full flex items-center gap-3.5 p-4 rounded-xl border bg-card transition-colors text-left ${
                    isCurrent ? 'border-foreground bg-muted-20' : 'border-border hover:border-border-hover hover:bg-muted-20'
                  }`}
                >
                  <div className="relative flex-shrink-0 w-10 h-10 rounded-lg border border-border bg-muted-30 text-foreground flex items-center justify-center">
                    {inst.is_local ? <Globe className="h-4 w-4" strokeWidth={1.75} /> : <Server className="h-4 w-4" strokeWidth={1.75} />}
                    {instanceStatuses[inst.id] && (
                      <span className={`absolute -bottom-0.5 -right-0.5 w-2.5 h-2.5 rounded-full ring-2 ring-card ${
                        instanceStatuses[inst.id] === 'online' ? 'bg-success'
                        : instanceStatuses[inst.id] === 'offline' ? 'bg-destructive'
                        : 'bg-muted-foreground'
                      }`} />
                    )}
                  </div>
                  <div className="flex-1 min-w-0">
                    <div className="font-medium text-sm truncate flex items-center gap-2 text-foreground">
                      <span>{inst.is_local ? t('instances:localBackend') : inst.name}</span>
                      {isCurrent && (
                        <span className={`inline-flex items-center gap-0.5 ${textNano} font-medium px-1.5 py-0.5 rounded-full border border-border bg-card text-foreground`}>
                          <Check className="h-3 w-3" />
                          {t('instances:current')}
                        </span>
                      )}
                    </div>
                    <div className="text-xs text-muted-foreground truncate flex items-center gap-2 mt-1">
                      <span className="font-mono">{inst.is_local ? 'localhost:9375' : inst.url.replace(/^https?:\/\//, '')}</span>
                      <span className={`inline-flex items-center gap-1 ${textNano} px-1.5 py-0.5 rounded-md border border-glass-border bg-muted-20`}>
                        <KeyRound className="h-2.5 w-2.5" />
                        {inst.is_local ? t('instances:authUserLogin') : hasApiKey ? t('instances:authApiKey') : t('instances:authUserLogin')}
                      </span>
                    </div>
                  </div>
                  <ChevronRight className="h-4 w-4 text-muted-foreground flex-shrink-0" />
                </button>
              )
            })}
            {cachedInstances.length === 0 && (
              <p className="text-center text-muted-foreground py-12">{t('instances:noInstances')}</p>
            )}
          </div>
        </div>
      </div>
    )
  }

  const currentInstanceId = localStorage.getItem(CURRENT_INSTANCE_KEY)
  const currentInstance = cachedInstances.find(i => i.id === currentInstanceId)
  const backendLabel = currentInstance && !currentInstance.is_local
    ? currentInstance.name
    : t('instances:localBackend')
  const backendHost = currentInstance && !currentInstance.is_local
    ? currentInstance.url.replace(/^https?:\/\//, '').replace(/\/+$/, '')
    : 'localhost:9375'

  return (
    <div className="flex flex-col bg-background relative overflow-hidden viewport-full">
      {/* Canvas dot grid — echoes the dashboard / device canvas, fades out at the edges */}
      <div
        aria-hidden="true"
        className="pointer-events-none absolute inset-0"
        style={{
          backgroundImage: 'radial-gradient(circle, var(--border) 1px, transparent 1.2px)',
          backgroundSize: '22px 22px',
          maskImage: 'radial-gradient(ellipse 60% 55% at 50% 45%, black 20%, transparent 80%)',
          WebkitMaskImage: 'radial-gradient(ellipse 60% 55% at 50% 45%, black 20%, transparent 80%)',
        }}
      />

      {/* Top Header — doubles as the Tauri window drag region */}
      <header className="absolute top-0 left-0 right-0 z-50 safe-top">
        <div
          className="flex items-center justify-between px-4 sm:px-6 h-14 sm:h-16"
          onMouseDown={handleWindowDragMouseDown}
        >
          <div className="flex items-center gap-2 sm:gap-3">
            <BrandLogoHorizontal className="h-6 sm:h-7" />
          </div>
          <div className="flex items-center gap-1.5">
            <ThemeToggle side="bottom" />

            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button variant="ghost" size="sm" className="gap-1.5 px-2.5 text-muted-foreground hover:text-foreground">
                  <Languages className="h-4 w-4" />
                  <span className="hidden sm:inline">{languages.find(l => l.code === i18n.language)?.name || 'Language'}</span>
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="min-w-[130px]">
                {languages.map((lang) => (
                  <DropdownMenuItem
                    key={lang.code}
                    onClick={() => i18n.changeLanguage(lang.code)}
                    className="gap-2 cursor-pointer"
                  >
                    <span className="text-sm">{lang.name}</span>
                    {i18n.language === lang.code && <Check className="ml-auto h-3.5 w-3.5 text-foreground" />}
                  </DropdownMenuItem>
                ))}
              </DropdownMenuContent>
            </DropdownMenu>
          </div>
        </div>
      </header>

      {/* Main Content — frameless centered column (Linear / Vercel style) */}
      <main
        className="relative z-10 flex-1 px-5 sm:px-6 safe-bottom flex items-center justify-center min-h-0 overflow-y-auto"
        onClick={(e) => {
          if ((e.target as HTMLElement).closest('form, button, a')) return
          handleBackdropClick()
        }}
      >
        <div className="w-full max-w-[360px] animate-fade-in-up">
          <div className="mb-8 flex items-start justify-between gap-3">
            <div className="min-w-0 text-left">
              <h2 className={`${textAuthTitle} text-foreground`}>
                {t('auth:signInTitle', 'Sign in to NeoMind')}
              </h2>
              <p className="mt-2 text-sm text-muted-foreground">
                {t('auth:signInSubtitle', 'Enter your credentials to continue')}
              </p>
            </div>

            {/* Backend node chip — compact name-only pill beside the heading (URL on hover) */}
            <button
              type="button"
              title={backendHost}
              onClick={() => cachedInstances.length > 0 && setShowInstancePicker(true)}
              disabled={cachedInstances.length === 0}
              className="mt-1 inline-flex shrink-0 max-w-[132px] items-center gap-1.5 rounded-full border border-border bg-card px-2.5 py-1 text-xs font-medium text-foreground transition-colors enabled:hover:border-border-hover disabled:cursor-default"
            >
              <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-success" />
              <span className="truncate">{backendLabel}</span>
              {cachedInstances.length > 0 && (
                <ChevronRight className="h-3 w-3 shrink-0 text-muted-foreground" />
              )}
            </button>
          </div>

          <form onSubmit={handleSubmit} className="flex flex-col gap-3.5">
            <div className="relative">
              <User className="absolute left-3.5 top-1/2 -translate-y-1/2 h-4 w-4 text-muted-foreground pointer-events-none" />
              <Input
                id="username"
                type="text"
                value={username}
                onChange={(e) => setUsername(e.target.value)}
                placeholder={t('auth:username')}
                autoComplete="username"
                required
                className="pl-10 h-11 rounded-xl bg-card border-border focus:border-foreground transition-colors text-base sm:text-sm scroll-mb-32"
              />
            </div>

            <div className="relative">
              <Lock className="absolute left-3.5 top-1/2 -translate-y-1/2 h-4 w-4 text-muted-foreground pointer-events-none" />
              <Input
                id="password"
                type={showPassword ? "text" : "password"}
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                placeholder={t('auth:password')}
                autoComplete="current-password"
                required
                className="pl-10 pr-10 h-11 rounded-xl bg-card border-border focus:border-foreground transition-colors text-base sm:text-sm scroll-mb-32"
              />
              <button
                type="button"
                onClick={() => setShowPassword((s) => !s)}
                className="absolute right-2.5 top-1/2 -translate-y-1/2 h-7 w-7 flex items-center justify-center rounded-lg text-muted-foreground hover:text-foreground hover:bg-muted transition-colors"
                aria-label={showPassword ? t('auth:hidePassword') : t('auth:showPassword')}
                title={showPassword ? t('auth:hidePassword') : t('auth:showPassword')}
                tabIndex={-1}
              >
                {showPassword ? <EyeOff className="h-4 w-4" /> : <Eye className="h-4 w-4" />}
              </button>
            </div>

            <label className="flex items-center gap-2 cursor-pointer group pt-1">
              <Checkbox
                id="remember"
                checked={rememberMe}
                onCheckedChange={(checked) => setRememberMe(!!checked)}
              />
              <span className="text-xs sm:text-sm text-muted-foreground group-hover:text-foreground transition-colors leading-none">
                {t('auth:rememberMe')}
              </span>
            </label>

            {error && (
              <div className="flex items-start gap-2 text-xs text-error bg-error-light border border-error rounded-xl p-3">
                <Shield className="h-4 w-4 mt-0.5 flex-shrink-0" />
                <span className="leading-relaxed">{error}</span>
              </div>
            )}

            <Button
              type="submit"
              disabled={isLoading || !username || !password}
              className="mt-2 h-11 rounded-xl w-full gap-2 font-medium"
              size="default"
            >
              {isLoading && <Loader2 className="h-4 w-4 animate-spin" />}
              <span>{isLoading ? t('auth:loggingIn') : t('auth:login')}</span>
            </Button>
          </form>
        </div>

        <footer className="hidden sm:block absolute left-0 right-0 z-10 text-center bottom-6">
          <p className="text-xs text-muted-foreground">
            © CamThink {new Date().getFullYear()}
          </p>
        </footer>
      </main>
    </div>
  )
}
