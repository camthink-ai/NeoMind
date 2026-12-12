import type { ReactNode } from 'react'
import { Cloud, Server } from 'lucide-react'
import type { PluginInstance, UnifiedPluginType } from '@/components/plugins/UniversalPluginConfigDialog'
import type { BackendTypeDefinition, LlmBackendInstance, PluginConfigSchema } from '@/types'
import { NEUTRAL_PROVIDER_ICON_BG } from './types'

const EXCLUDED_LLM_CONFIG_FIELDS = ['id', 'name', 'backend_type']

type SchemaPropertyDef = PluginConfigSchema['properties'][string] & { x_secret?: boolean }

interface RawBackendConfigSchema {
  properties?: Record<string, SchemaPropertyDef>
  required?: string[]
  ui_hints?: PluginConfigSchema['ui_hints']
}

const LLM_PROVIDER_CONFIG: Record<string, { icon: ReactNode; iconBg: string }> = {
  ollama: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  openai: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  anthropic: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  google: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  xai: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  qwen: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  deepseek: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  glm: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  minimax: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  llamacpp: {
    icon: <Server className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
  cloudai: {
    icon: <Cloud className="h-4 w-4" strokeWidth={1.75} />,
    iconBg: NEUTRAL_PROVIDER_ICON_BG,
  },
}

/**
 * Get LLM provider info with internationalized name.
 */
export function getLlmProviderInfo(providerType: string, t: (key: string) => string) {
  const config = LLM_PROVIDER_CONFIG[providerType] || LLM_PROVIDER_CONFIG.ollama
  return {
    name: t(`common:llm.providers.${providerType}`),
    icon: config.icon,
    iconBg: config.iconBg,
  }
}

/**
 * The Cloud AI card's pseudo-type — one card, two protocol paths; the
 * add/edit dialogs use the concrete protocol type, never this schema.
 */
export function cloudAiCardType(t: (k: string) => string): UnifiedPluginType {
  return {
    id: 'cloudai',
    type: 'llm_backend',
    name: t('plugins:llm.protocol.cloudai.name'),
    description: t('plugins:llm.protocol.cloudai.desc'),
    icon: <Cloud className="h-4 w-4" strokeWidth={1.75} />,
    color: NEUTRAL_PROVIDER_ICON_BG,
    config_schema: { type: 'object', properties: {} },
    can_add_multiple: true,
    builtin: false,
    requires_api_key: true,
    supports_streaming: true,
    default_model: '',
    default_endpoint: undefined,
  }
}

/**
 * Convert BackendTypeDefinition to UnifiedPluginType.
 */
export function toUnifiedPluginType(
  type: BackendTypeDefinition,
  t: (key: string) => string
): UnifiedPluginType {
  const info = getLlmProviderInfo(type.id, t)
  const configSchema = type.config_schema as RawBackendConfigSchema | undefined

  const filteredSchema: PluginConfigSchema = configSchema
    ? {
        type: 'object' as const,
        properties: Object.fromEntries(
          Object.entries(configSchema.properties || {})
            .filter(([key]) => !EXCLUDED_LLM_CONFIG_FIELDS.includes(key))
            .map(([key, prop]) => [
              key,
              {
                ...prop,
                secret: prop.x_secret || prop.secret || false,
              },
            ])
        ) as PluginConfigSchema['properties'],
        required: (configSchema.required || []).filter(
          (field) => !EXCLUDED_LLM_CONFIG_FIELDS.includes(field)
        ),
        ui_hints: configSchema.ui_hints || undefined,
      }
    : {
        type: 'object',
        properties: {},
        required: [],
        ui_hints: undefined,
      }

  return {
    id: type.id,
    type: 'llm_backend',
    name: type.name,
    description: type.description,
    icon: info.icon,
    color: info.iconBg,
    config_schema: filteredSchema,
    can_add_multiple: true,
    builtin: false,
    requires_api_key: type.requires_api_key,
    supports_streaming: type.supports_streaming,
    default_model: type.default_model,
    default_endpoint: type.default_endpoint,
  }
}

/**
 * Convert LlmBackendInstance to PluginInstance.
 */
export function toPluginInstance(
  instance: LlmBackendInstance,
  activeId: string | null
): PluginInstance {
  return {
    id: instance.id,
    name: instance.name,
    plugin_type: instance.backend_type,
    enabled: true,
    running: instance.id === activeId,
    config: {
      endpoint: instance.endpoint,
      model: instance.model,
      temperature: instance.temperature,
      top_p: instance.top_p,
      top_k: instance.top_k,
      max_tokens: instance.max_tokens,
      capabilities: instance.capabilities,
      thinking_enabled: instance.thinking_enabled,
      thinking_effort: instance.thinking_effort,
    },
    status: {
      active: instance.id === activeId,
    },
    capabilities: instance.capabilities,
    api_key_configured: instance.api_key_configured,
  }
}
