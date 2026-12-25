import { describe, expect, it } from 'vitest'
import type { ExtensionPage } from '@/hooks/useExtensionPages'
import type { SkillSummary } from '@/types/skill'
import { pickPageAssistant } from '../pageAssistant'
import { matchSkills } from '../panel/panelTypes'

const visionPage: ExtensionPage = {
  extension_id: 'vision-hub',
  type: 'VisionConsolePage',
  title: '视觉中心',
  title_i18n: { zh: '视觉中心', en: 'Vision Hub' },
  description: '边缘视觉中心：开放词汇检测、参考图比对、OCR、VLM 与决策判定',
  description_i18n: {
    zh: '边缘视觉中心：开放词汇检测、参考图比对、OCR、VLM 与决策判定',
    en: 'Edge Vision Hub: open-vocab detect, compare, OCR, VLM, and System One decisions',
  },
  route: '/vision/console',
  nav_section: 'main',
  nav_label: '视觉控制台',
  nav_label_i18n: { zh: '视觉控制台', en: 'Vision Hub' },
  icon: 'focus',
  bundle_url: '/api/extensions/vision-hub/assets/frontend/vision-hub-frontend.umd.cjs',
  export_name: 'VisionConsole',
  global_name: 'VisionHubFrontend',
}

const wifiPage: ExtensionPage = {
  extension_id: 'wifi-onboarding',
  type: 'WifiPage',
  title: 'Wi-Fi Onboarding',
  description: 'Pair devices via Wi-Fi',
  route: '/devices/wifi-onboarding',
  nav_section: 'devices',
  nav_label: 'Wi-Fi Setup',
  icon: 'wifi',
  bundle_url: '/api/extensions/wifi-onboarding/assets/frontend/bundle.umd.cjs',
  export_name: 'WifiPage',
  global_name: 'WifiFrontend',
}

const overlayPage: ExtensionPage = {
  extension_id: 'voice-assistant',
  type: 'VoiceOverlay',
  title: 'Voice Overlay',
  description: 'Global voice overlay',
  route: '/voice',
  nav_section: 'overlay',
  nav_label: 'Voice',
  icon: 'mic',
  bundle_url: '/api/extensions/voice-assistant/assets/frontend/bundle.umd.cjs',
  export_name: 'VoiceOverlay',
  global_name: 'VoiceFrontend',
}

const settingsPage: ExtensionPage = {
  extension_id: 'custom-settings',
  type: 'SettingsPage',
  title: 'Custom Settings',
  description: 'Settings extension',
  route: '/settings/custom',
  nav_section: 'settings',
  nav_label: 'Custom',
  icon: 'settings',
  bundle_url: '/api/extensions/custom-settings/assets/frontend/bundle.umd.cjs',
  export_name: 'SettingsPage',
  global_name: 'SettingsFrontend',
}

const addDevicePage: ExtensionPage = {
  extension_id: 'ble-onboarding',
  type: 'BlePage',
  title: 'BLE Setup',
  description: 'Add device via BLE',
  route: '/devices/ble',
  nav_section: 'add-device',
  nav_label: 'BLE',
  icon: 'bluetooth',
  bundle_url: '/api/extensions/ble-onboarding/assets/frontend/bundle.umd.cjs',
  export_name: 'BlePage',
  global_name: 'BleFrontend',
}

describe('pickPageAssistant with extension pages', () => {
  it('resolves /vision/console in zh and en with extension key, label, and empty tool allowlist', () => {
    const zh = pickPageAssistant('/vision/console', 'zh-CN', [visionPage])
    expect(zh).not.toBeNull()
    expect(zh?.key).toBe('ext:vision-hub')
    expect(zh?.extensionId).toBe('vision-hub')
    expect(zh?.contextLabel).toBe('视觉中心')
    expect(zh?.tools).toEqual([])
    expect(zh?.systemPromptSuffix).toContain('vision-hub')
    expect(zh?.systemPromptSuffix).toContain('视觉中心')
    expect(zh?.greeting).toContain('视觉中心')

    const en = pickPageAssistant('/vision/console/', 'en-US', [visionPage])
    expect(en?.key).toBe('ext:vision-hub')
    expect(en?.contextLabel).toBe('Vision Hub')
    expect(en?.systemPromptSuffix).toContain('Vision Hub')
    expect(en?.greeting).toContain('Vision Hub')
  })

  it('prefers nested extension routes over built-in route prefixes', () => {
    const nested = pickPageAssistant('/devices/wifi-onboarding', 'en', [wifiPage])
    expect(nested?.key).toBe('ext:wifi-onboarding')
    expect(nested?.extensionId).toBe('wifi-onboarding')

    const builtin = pickPageAssistant('/devices', 'en', [wifiPage])
    expect(builtin?.key).toBe('devices')
    expect(builtin?.contextLabel).toBe('Devices')
  })

  it('excludes overlay, settings, and add-device extension pages', () => {
    expect(pickPageAssistant('/voice', 'en', [overlayPage])).toBeNull()
    expect(pickPageAssistant('/settings/custom', 'en', [settingsPage])).toBeNull()
    const dev = pickPageAssistant('/devices/ble', 'en', [addDevicePage])
    expect(dev?.key).toBe('devices')
  })
})

describe('matchSkills extension ID prioritization', () => {
  const skills: SkillSummary[] = [
    {
      id: 'kw-match-1',
      name: 'Generic Vision Tips',
      category: 'guide',
      origin: 'user',
      priority: 10,
      token_budget: 200,
      keywords: ['vision-hub', 'ocr'],
      body_length: 100,
    },
    {
      id: 'ext-skill-id',
      name: 'Edge Inference',
      category: 'extension',
      origin: 'extension',
      source_extension_id: 'vision-hub',
      priority: 70,
      token_budget: 1000,
      keywords: ['inference'],
      body_length: 500,
    },
  ]

  it('pins skills matching source_extension_id before keyword matches', () => {
    const matched = matchSkills(skills, ['vision-hub', 'ocr'], 'vision-hub')
    expect(matched[0]).toBe('ext-skill-id')
    expect(matched).toContain('kw-match-1')
  })
})
