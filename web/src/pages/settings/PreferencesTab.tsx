/**
 * PreferencesTab — compatibility facade over the split GeneralSettingsTab.
 *
 * Legacy callers that render <PreferencesTab /> or import usePreferences()
 * continue to work while the full Preferences experience lives across
 * GeneralSettingsTab, AiMemorySettingsTab, DevicePolicySettingsTab,
 * WebSearchSettingsSection, and DataOpsSettingsTab.
 */
export { GeneralSettingsTab as PreferencesTab } from "./GeneralSettingsTab"
export { usePreferences } from "@/lib/preferences"
