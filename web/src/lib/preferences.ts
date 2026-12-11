/**
 * Global client preferences helper (browser localStorage + cross-component sync).
 */
import { useEffect, useState } from "react"
import { logError } from "@/lib/errors"

export type Language = "zh" | "en"
export type TimeFormat = "12h" | "24h"

export interface Preferences {
  language: Language
  timeFormat: TimeFormat
  timeZone?: "local" | "utc"
}

export const PREFERENCES_KEY = "neomind_preferences"
export const PREFERENCES_CHANGED_EVENT = "neomind:preferences-changed"

export const defaultPreferences: Preferences = {
  language: "zh",
  timeFormat: "24h",
}

export function loadPreferences(): Preferences {
  try {
    const saved = localStorage.getItem(PREFERENCES_KEY)
    if (saved) {
      const parsed = JSON.parse(saved)
      delete parsed.theme
      return { ...defaultPreferences, ...parsed }
    }
  } catch (e) {
    logError(e, { operation: "Load preferences" })
  }
  return defaultPreferences
}

export function savePreferences(pref: Preferences) {
  try {
    localStorage.setItem(PREFERENCES_KEY, JSON.stringify(pref))
    if (typeof window !== "undefined") {
      window.dispatchEvent(new Event(PREFERENCES_CHANGED_EVENT))
    }
  } catch (e) {
    logError(e, { operation: "Save preferences" })
  }
}

export function usePreferences() {
  const [preferences, setPreferences] = useState<Preferences>(loadPreferences)

  useEffect(() => {
    const onChanged = () => setPreferences(loadPreferences())
    window.addEventListener(PREFERENCES_CHANGED_EVENT, onChanged)
    window.addEventListener("storage", onChanged)
    return () => {
      window.removeEventListener(PREFERENCES_CHANGED_EVENT, onChanged)
      window.removeEventListener("storage", onChanged)
    }
  }, [])

  const updatePreferences = (updates: Partial<Preferences>) => {
    const newPrefs = { ...loadPreferences(), ...updates }
    setPreferences(newPrefs)
    savePreferences(newPrefs)
  }

  return { preferences, updatePreferences }
}
