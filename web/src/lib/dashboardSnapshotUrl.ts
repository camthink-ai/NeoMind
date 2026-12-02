/**
 * Dashboard Snapshot URL Helper
 *
 * Shared preference storage, query-string formatting, and share-token
 * selection for live headless Dashboard Snapshot URLs.
 */

export type ResolutionPreset =
  | '1920x1080'
  | '2560x1440'
  | '1440x900'
  | '1280x800'
  | '800x480'
  | '400x300'
  | 'auto'
export type SnapshotFitMode = 'clip' | 'fit' | 'full'
export type SnapshotFormat = 'png' | 'jpg' | 'ek410-frame'
export type SnapshotMaxKb = 'none' | '700' | '300'
export type SnapshotTheme = 'light' | 'dark'
export type SnapshotRotate = '0' | '90' | '180' | '270'

export interface SnapshotPrefs {
  resolutionPreset: ResolutionPreset
  snapshotFit: SnapshotFitMode
  snapshotFormat: SnapshotFormat
  snapshotMaxKb: SnapshotMaxKb
  snapshotTheme: SnapshotTheme
  snapshotRotate: SnapshotRotate
}

export interface ShareTokenSummary {
  token: string
  permissions: { allow_interactive: boolean }
  expires_at: number | null
  snapshot_url?: string
}

export const DEFAULT_SNAPSHOT_PREFS: SnapshotPrefs = {
  resolutionPreset: '1920x1080',
  snapshotFit: 'clip',
  snapshotFormat: 'png',
  snapshotMaxKb: 'none',
  snapshotTheme: 'light',
  snapshotRotate: '0',
}

const VALID_RESOLUTIONS = new Set<ResolutionPreset>([
  '1920x1080',
  '2560x1440',
  '1440x900',
  '1280x800',
  '800x480',
  '400x300',
  'auto',
])
const VALID_FITS = new Set<SnapshotFitMode>(['clip', 'fit', 'full'])
const VALID_FORMATS = new Set<SnapshotFormat>(['png', 'jpg', 'ek410-frame'])
const VALID_MAX_KB = new Set<SnapshotMaxKb>(['none', '700', '300'])
const VALID_THEMES = new Set<SnapshotTheme>(['light', 'dark'])
const VALID_ROTATES = new Set<SnapshotRotate>(['0', '90', '180', '270'])

export function snapshotPrefsStorageKey(dashboardId: string | null): string {
  return `neomind_dashboard_snapshot_prefs_v3_${dashboardId || 'default'}`
}

export function loadSnapshotPrefs(dashboardId: string | null): SnapshotPrefs {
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
      snapshotFormat:
        (parsed.snapshotFormat as string) === 'ek410' ||
        (parsed.snapshotFormat as string) === 'ek410-raw'
          ? 'ek410-frame'
          : parsed.snapshotFormat && VALID_FORMATS.has(parsed.snapshotFormat)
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

export function saveSnapshotPrefs(dashboardId: string | null, prefs: SnapshotPrefs): void {
  if (typeof window === 'undefined') return
  try {
    window.localStorage.setItem(snapshotPrefsStorageKey(dashboardId), JSON.stringify(prefs))
  } catch {
    // ignore storage quota errors
  }
}

export function normalizeSnapshotLang(lang?: string | null): 'en' | 'zh' | undefined {
  if (!lang) return undefined
  const lower = lang.trim().toLowerCase()
  if (lower.startsWith('zh')) return 'zh'
  if (lower.startsWith('en')) return 'en'
  return undefined
}

export function buildSnapshotQueryString(prefs: SnapshotPrefs, lang?: string | null): string {
  const params = new URLSearchParams()
  const normalizedLang = normalizeSnapshotLang(lang)
  if (prefs.snapshotFormat === 'ek410-frame') {
    params.set('fit', prefs.snapshotFit === 'full' ? 'fit' : prefs.snapshotFit)
    params.set('format', 'ek410-frame')
    if (prefs.snapshotTheme !== 'light') {
      params.set('theme', prefs.snapshotTheme)
    }
    if (prefs.snapshotRotate !== '0') {
      params.set('rotate', prefs.snapshotRotate)
    }
    if (normalizedLang) {
      params.set('lang', normalizedLang)
    }
    return params.toString()
  }
  if (prefs.resolutionPreset !== 'auto') {
    const [w, h] = prefs.resolutionPreset.split('x')
    params.set('w', w)
    params.set('h', h)
  } else {
    params.set('w', '1920')
  }
  params.set('fit', prefs.snapshotFit)
  params.set('format', prefs.snapshotFormat)
  if (prefs.snapshotMaxKb !== 'none') {
    params.set('max_kb', prefs.snapshotMaxKb)
  }
  if (prefs.snapshotTheme !== 'light') {
    params.set('theme', prefs.snapshotTheme)
  }
  if (prefs.snapshotRotate !== '0') {
    params.set('rotate', prefs.snapshotRotate)
  }
  if (normalizedLang) {
    params.set('lang', normalizedLang)
  }
  return params.toString()
}

export function buildFullSnapshotUrl(
  origin: string,
  share: Pick<ShareTokenSummary, 'token' | 'snapshot_url'>,
  prefs: SnapshotPrefs,
  lang?: string | null,
): string {
  const cleanOrigin = origin.replace(/\/+$/, '')
  const basePath = share.snapshot_url || `/api/share/${share.token}/snapshot`
  return `${cleanOrigin}${basePath}?${buildSnapshotQueryString(prefs, lang)}`
}

/**
 * The unexpired READ-ONLY link a snapshot image URL may be built from.
 *
 * Never falls back to an interactive link: an interactive token can actuate devices
 * and invoke agents through the share proxy, so it must not travel inside an image URL
 * that gets pasted into chats, status pages and third-party services. Returns `null`
 * when only interactive (or only expired) links exist.
 */
export function pickReadOnlyShareToken<T extends ShareTokenSummary>(
  tokens: T[],
  nowMs: number = Date.now(),
): T | null {
  const active = tokens.filter(
    (t) => !t.permissions.allow_interactive && (!t.expires_at || t.expires_at * 1000 > nowMs),
  )
  return active[0] ?? null
}
