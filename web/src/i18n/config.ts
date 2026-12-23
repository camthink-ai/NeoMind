import i18n, { type BackendModule } from 'i18next';
import { initReactI18next } from 'react-i18next';
import LanguageDetector from 'i18next-browser-languagedetector';

// Core namespaces loaded synchronously for first paint (auth, shell, errors).
// Feature namespaces load on demand via Vite dynamic imports.
import en_common from './locales/en/common.json';
import en_auth from './locales/en/auth.json';
import zh_common from './locales/zh/common.json';
import zh_auth from './locales/zh/auth.json';

type LocaleLoader = () => Promise<{ default: Record<string, unknown> }>;

const NAMESPACE_LOADERS: Record<'en' | 'zh', Record<string, LocaleLoader>> = {
  en: {
    common: () => import('./locales/en/common.json'),
    auth: () => import('./locales/en/auth.json'),
    devices: () => import('./locales/en/devices.json'),
    alerts: () => import('./locales/en/alerts.json'),
    automation: () => import('./locales/en/automation.json'),
    plugins: () => import('./locales/en/plugins.json'),
    extensions: () => import('./locales/en/extensions.json'),
    settings: () => import('./locales/en/settings.json'),
    validation: () => import('./locales/en/validation.json'),
    dashboard: () => import('./locales/en/dashboard.json'),
    agents: () => import('./locales/en/agents.json'),
    dashboardComponents: () => import('./locales/en/dashboard-components.json'),
    chat: () => import('./locales/en/chat.json'),
    setup: () => import('./locales/en/setup.json'),
    data: () => import('./locales/en/data.json'),
    instances: () => import('./locales/en/instances.json'),
    ui: () => import('./locales/en/ui.json'),
  },
  zh: {
    common: () => import('./locales/zh/common.json'),
    auth: () => import('./locales/zh/auth.json'),
    devices: () => import('./locales/zh/devices.json'),
    alerts: () => import('./locales/zh/alerts.json'),
    automation: () => import('./locales/zh/automation.json'),
    plugins: () => import('./locales/zh/plugins.json'),
    extensions: () => import('./locales/zh/extensions.json'),
    settings: () => import('./locales/zh/settings.json'),
    validation: () => import('./locales/zh/validation.json'),
    dashboard: () => import('./locales/zh/dashboard.json'),
    agents: () => import('./locales/zh/agents.json'),
    dashboardComponents: () => import('./locales/zh/dashboard-components.json'),
    chat: () => import('./locales/zh/chat.json'),
    setup: () => import('./locales/zh/setup.json'),
    data: () => import('./locales/zh/data.json'),
    instances: () => import('./locales/zh/instances.json'),
    ui: () => import('./locales/zh/ui.json'),
  },
};

const lazyLocaleBackend: BackendModule = {
  type: 'backend',
  init: () => {},
  read(language, namespace, callback) {
    const lang: 'en' | 'zh' = language.startsWith('zh') ? 'zh' : 'en';
    const loader = NAMESPACE_LOADERS[lang][namespace] ?? NAMESPACE_LOADERS.en[namespace];
    if (!loader) {
      callback(new Error(`Unknown i18n namespace: ${language}/${namespace}`), false);
      return;
    }
    loader()
      .then((mod) => callback(null, mod.default))
      .catch((err) => callback(err instanceof Error ? err : new Error(String(err)), false));
  },
};

const resources = {
  en: {
    common: en_common,
    auth: en_auth,
  },
  zh: {
    common: zh_common,
    auth: zh_auth,
  },
};

i18n
  .use(lazyLocaleBackend)
  .use(LanguageDetector)
  .use(initReactI18next)
  .init({
    resources,
    partialBundledLanguages: true,
    load: 'languageOnly',
    fallbackLng: 'en',
    defaultNS: 'common',
    ns: ['common', 'auth'],
    interpolation: {
      escapeValue: false,
    },
    react: {
      useSuspense: false,
    },
    detection: {
      order: ['querystring', 'localStorage', 'navigator'],
      lookupQuerystring: 'lang',
      caches: ['localStorage'],
    },
  });

// Keep <html lang> in sync with the active language — index.html ships a
// static zh-CN and it was never updated, so screen readers and translation
// tools saw Chinese on an English UI (and vice versa after any switch).
const applyHtmlLang = (lng: string | undefined) => {
  if (typeof document === 'undefined') return;
  document.documentElement.lang = lng?.startsWith('zh') ? 'zh-CN' : lng || 'en';
};
applyHtmlLang(i18n.language);
i18n.on('languageChanged', (lng) => {
  applyHtmlLang(lng);
  if (typeof window !== 'undefined') {
    window.dispatchEvent(new Event('languagechange'));
  }
});

export default i18n;
