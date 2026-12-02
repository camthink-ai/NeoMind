/**
 * Pure-offline region-aware default map positioning helper.
 *
 * Uses local IANA timezone (`Intl.DateTimeFormat().resolvedOptions().timeZone`)
 * and browser/system locale (`navigator.language`) with zero network calls and
 * zero browser geolocation permission prompts.
 */

export interface MapCenter {
  lat: number
  lng: number
}

export interface DefaultMapRegion {
  center: MapCenter
  label: string
  zoom: number
}

const DEFAULT_ZOOM = 10

const TIMEZONE_REGIONS: Record<string, { lat: number; lng: number; label: string }> = {
  // East Asia
  'Asia/Shanghai': { lat: 31.2304, lng: 121.4737, label: 'Shanghai' },
  'Asia/Chongqing': { lat: 29.563, lng: 106.5516, label: 'Chongqing' },
  'Asia/Harbin': { lat: 45.8038, lng: 126.5349, label: 'Harbin' },
  'Asia/Urumqi': { lat: 43.8256, lng: 87.6168, label: 'Urumqi' },
  'Asia/Hong_Kong': { lat: 22.3193, lng: 114.1694, label: 'Hong Kong' },
  'Asia/Macau': { lat: 22.1987, lng: 113.5439, label: 'Macau' },
  'Asia/Taipei': { lat: 25.033, lng: 121.5654, label: 'Taipei' },
  'Asia/Tokyo': { lat: 35.6762, lng: 139.6503, label: 'Tokyo' },
  'Asia/Seoul': { lat: 37.5665, lng: 126.978, label: 'Seoul' },

  // Southeast, South & West Asia
  'Asia/Singapore': { lat: 1.3521, lng: 103.8198, label: 'Singapore' },
  'Asia/Kuala_Lumpur': { lat: 3.139, lng: 101.6869, label: 'Kuala Lumpur' },
  'Asia/Bangkok': { lat: 13.7563, lng: 100.5018, label: 'Bangkok' },
  'Asia/Ho_Chi_Minh': { lat: 10.8231, lng: 106.6297, label: 'Ho Chi Minh City' },
  'Asia/Saigon': { lat: 10.8231, lng: 106.6297, label: 'Ho Chi Minh City' },
  'Asia/Jakarta': { lat: -6.2088, lng: 106.8456, label: 'Jakarta' },
  'Asia/Manila': { lat: 14.5995, lng: 120.9842, label: 'Manila' },
  'Asia/Kolkata': { lat: 19.076, lng: 72.8777, label: 'Mumbai' },
  'Asia/Calcutta': { lat: 22.5726, lng: 88.3639, label: 'Kolkata' },
  'Asia/Dubai': { lat: 25.2048, lng: 55.2708, label: 'Dubai' },
  'Asia/Riyadh': { lat: 24.7136, lng: 46.6753, label: 'Riyadh' },

  // Europe & UTC
  'Europe/London': { lat: 51.5074, lng: -0.1278, label: 'London' },
  'Europe/Dublin': { lat: 53.3498, lng: -6.2603, label: 'Dublin' },
  'Europe/Paris': { lat: 48.8566, lng: 2.3522, label: 'Paris' },
  'Europe/Berlin': { lat: 52.52, lng: 13.405, label: 'Berlin' },
  'Europe/Amsterdam': { lat: 52.3676, lng: 4.9041, label: 'Amsterdam' },
  'Europe/Madrid': { lat: 40.4168, lng: -3.7038, label: 'Madrid' },
  'Europe/Rome': { lat: 41.9028, lng: 12.4964, label: 'Rome' },
  'Europe/Zurich': { lat: 47.3769, lng: 8.5417, label: 'Zurich' },
  'Europe/Vienna': { lat: 48.2082, lng: 16.3738, label: 'Vienna' },
  'Europe/Stockholm': { lat: 59.3293, lng: 18.0686, label: 'Stockholm' },
  'Europe/Warsaw': { lat: 52.2297, lng: 21.0122, label: 'Warsaw' },
  'Europe/Lisbon': { lat: 38.7223, lng: -9.1393, label: 'Lisbon' },
  'Europe/Moscow': { lat: 55.7558, lng: 37.6173, label: 'Moscow' },
  'Europe/Istanbul': { lat: 41.0082, lng: 28.9784, label: 'Istanbul' },
  UTC: { lat: 51.5074, lng: -0.1278, label: 'London' },
  'Etc/UTC': { lat: 51.5074, lng: -0.1278, label: 'London' },
  GMT: { lat: 51.5074, lng: -0.1278, label: 'London' },

  // Americas
  'America/New_York': { lat: 40.7128, lng: -74.006, label: 'New York' },
  'America/Detroit': { lat: 42.3314, lng: -83.0458, label: 'Detroit' },
  'America/Toronto': { lat: 43.6532, lng: -79.3832, label: 'Toronto' },
  'America/Chicago': { lat: 41.8781, lng: -87.6298, label: 'Chicago' },
  'America/Denver': { lat: 39.7392, lng: -104.9903, label: 'Denver' },
  'America/Phoenix': { lat: 33.4484, lng: -112.074, label: 'Phoenix' },
  'America/Los_Angeles': { lat: 37.7749, lng: -122.4194, label: 'San Francisco' },
  'America/Vancouver': { lat: 49.2827, lng: -123.1207, label: 'Vancouver' },
  'America/Mexico_City': { lat: 19.4326, lng: -99.1332, label: 'Mexico City' },
  'America/Sao_Paulo': { lat: -23.5505, lng: -46.6333, label: 'São Paulo' },
  'America/Argentina/Buenos_Aires': { lat: -34.6037, lng: -58.3816, label: 'Buenos Aires' },
  'America/Buenos_Aires': { lat: -34.6037, lng: -58.3816, label: 'Buenos Aires' },
  'America/Santiago': { lat: -33.4489, lng: -70.6693, label: 'Santiago' },
  'America/Bogota': { lat: 4.711, lng: -74.0721, label: 'Bogotá' },
  'America/Lima': { lat: -12.0464, lng: -77.0428, label: 'Lima' },

  // Oceania & Africa
  'Australia/Sydney': { lat: -33.8688, lng: 151.2093, label: 'Sydney' },
  'Australia/Melbourne': { lat: -37.8136, lng: 144.9631, label: 'Melbourne' },
  'Australia/Brisbane': { lat: -27.4705, lng: 153.026, label: 'Brisbane' },
  'Australia/Perth': { lat: -31.9505, lng: 115.8605, label: 'Perth' },
  'Pacific/Auckland': { lat: -36.8485, lng: 174.7633, label: 'Auckland' },
  'Africa/Cairo': { lat: 30.0444, lng: 31.2357, label: 'Cairo' },
  'Africa/Johannesburg': { lat: -26.2041, lng: 28.0473, label: 'Johannesburg' },
  'Africa/Lagos': { lat: 6.5244, lng: 3.3792, label: 'Lagos' },
  'Africa/Nairobi': { lat: -1.2921, lng: 36.8219, label: 'Nairobi' },
}

const TIMEZONE_CASE_INDEX = Object.fromEntries(
  Object.entries(TIMEZONE_REGIONS).map(([tz, info]) => [tz.toLowerCase(), info]),
)

const CONTINENT_PREFIX_FALLBACK: Array<[string, { lat: number; lng: number; label: string }]> = [
  ['america/', { lat: 40.7128, lng: -74.006, label: 'New York' }],
  ['europe/', { lat: 51.5074, lng: -0.1278, label: 'London' }],
  ['asia/', { lat: 1.3521, lng: 103.8198, label: 'Singapore' }],
  ['australia/', { lat: -33.8688, lng: 151.2093, label: 'Sydney' }],
  ['pacific/', { lat: -36.8485, lng: 174.7633, label: 'Auckland' }],
  ['africa/', { lat: -1.2921, lng: 36.8219, label: 'Nairobi' }],
]

function resolveByLanguage(language?: string): { lat: number; lng: number; label: string } | null {
  if (!language) return null
  const lower = language.trim().toLowerCase()
  if (!lower) return null
  if (lower.startsWith('zh-tw') || lower.startsWith('zh-hant')) {
    return TIMEZONE_REGIONS['Asia/Taipei']
  }
  if (lower.startsWith('zh-hk') || lower.startsWith('zh-mo')) {
    return TIMEZONE_REGIONS['Asia/Hong_Kong']
  }
  if (lower.startsWith('zh')) {
    return TIMEZONE_REGIONS['Asia/Shanghai']
  }
  if (lower.startsWith('ja')) return TIMEZONE_REGIONS['Asia/Tokyo']
  if (lower.startsWith('ko')) return TIMEZONE_REGIONS['Asia/Seoul']
  if (lower.startsWith('de')) return TIMEZONE_REGIONS['Europe/Berlin']
  if (lower.startsWith('fr')) return TIMEZONE_REGIONS['Europe/Paris']
  if (lower.startsWith('es')) return TIMEZONE_REGIONS['Europe/Madrid']
  if (lower.startsWith('it')) return TIMEZONE_REGIONS['Europe/Rome']
  if (lower.startsWith('pt-br')) return TIMEZONE_REGIONS['America/Sao_Paulo']
  if (lower.startsWith('en-gb')) return TIMEZONE_REGIONS['Europe/London']
  if (lower.startsWith('en-au')) return TIMEZONE_REGIONS['Australia/Sydney']
  if (lower.startsWith('en-ca')) return TIMEZONE_REGIONS['America/Toronto']
  if (lower.startsWith('en-us')) return TIMEZONE_REGIONS['America/Los_Angeles']
  return null
}

function getRuntimeTimeZone(): string | undefined {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || undefined
  } catch {
    return undefined
  }
}

function getRuntimeLanguage(): string | undefined {
  if (typeof navigator === 'undefined') return undefined
  return navigator.language || undefined
}

/**
 * Resolve the customer's local/regional default map coordinates strictly offline
 * via IANA timezone and browser locale.
 */
export function resolveDefaultMapRegion(timeZone?: string, language?: string): DefaultMapRegion {
  const tz = (timeZone ?? getRuntimeTimeZone())?.trim()
  if (tz) {
    const exact = TIMEZONE_REGIONS[tz] ?? TIMEZONE_CASE_INDEX[tz.toLowerCase()]
    if (exact) {
      return { center: { lat: exact.lat, lng: exact.lng }, label: exact.label, zoom: DEFAULT_ZOOM }
    }
  }

  const lang = language ?? getRuntimeLanguage()
  const byLocale = resolveByLanguage(lang)
  if (byLocale) {
    return { center: { lat: byLocale.lat, lng: byLocale.lng }, label: byLocale.label, zoom: DEFAULT_ZOOM }
  }

  if (tz) {
    const lowerTz = tz.toLowerCase()
    for (const [prefix, region] of CONTINENT_PREFIX_FALLBACK) {
      if (lowerTz.startsWith(prefix)) {
        return { center: { lat: region.lat, lng: region.lng }, label: region.label, zoom: DEFAULT_ZOOM }
      }
    }
  }

  const fallback = TIMEZONE_REGIONS['Asia/Shanghai']
  return { center: { lat: fallback.lat, lng: fallback.lng }, label: fallback.label, zoom: DEFAULT_ZOOM }
}

/** Return just `{ lat, lng }` for the customer's offline-resolved default region. */
export function getDefaultMapCenter(timeZone?: string, language?: string): MapCenter {
  return resolveDefaultMapRegion(timeZone, language).center
}
