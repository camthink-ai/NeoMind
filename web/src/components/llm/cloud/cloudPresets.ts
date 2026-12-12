export type Protocol = 'openai' | 'anthropic'

export interface CloudPreset {
  id: string
  label: string
  defaultProtocol: Protocol
  defaultName: string
  endpoints: Partial<Record<Protocol, string>>
  models: Partial<Record<Protocol, string>>
}

export interface ModelCapabilityPreview {
  model: string
  matched_registry: boolean
  max_context: number
  supports_multimodal: boolean
  supports_thinking: boolean
  supports_tools: boolean
}

export const DEFAULTS: Record<Protocol, { endpoint: string; model: string }> = {
  openai: { endpoint: 'https://api.openai.com/v1', model: 'gpt-4.1-mini' },
  anthropic: { endpoint: 'https://api.anthropic.com/v1', model: 'claude-sonnet-4-5' },
}

export const CLOUD_PRESETS: CloudPreset[] = [
  {
    id: 'openai',
    label: 'OpenAI',
    defaultProtocol: 'openai',
    defaultName: 'OpenAI',
    endpoints: { openai: 'https://api.openai.com/v1' },
    models: { openai: 'gpt-4.1-mini' },
  },
  {
    id: 'anthropic',
    label: 'Anthropic',
    defaultProtocol: 'anthropic',
    defaultName: 'Anthropic',
    endpoints: { anthropic: 'https://api.anthropic.com/v1' },
    models: { anthropic: 'claude-sonnet-4-5' },
  },
  {
    id: 'deepseek',
    label: 'DeepSeek',
    defaultProtocol: 'openai',
    defaultName: 'DeepSeek',
    endpoints: {
      openai: 'https://api.deepseek.com/v1',
      anthropic: 'https://api.deepseek.com/anthropic',
    },
    models: { openai: 'deepseek-chat', anthropic: 'deepseek-chat' },
  },
  {
    id: 'qwen',
    label: 'Qwen',
    defaultProtocol: 'openai',
    defaultName: 'Qwen',
    endpoints: {
      openai: 'https://dashscope.aliyuncs.com/compatible-mode/v1',
      anthropic: 'https://dashscope.aliyuncs.com/apps/anthropic',
    },
    models: { openai: 'qwen3.5-plus', anthropic: 'qwen3.5-plus' },
  },
  {
    id: 'glm',
    label: 'GLM',
    defaultProtocol: 'openai',
    defaultName: 'GLM',
    endpoints: {
      openai: 'https://open.bigmodel.cn/api/paas/v4',
      anthropic: 'https://open.bigmodel.cn/api/anthropic',
    },
    models: { openai: 'glm-5', anthropic: 'glm-5' },
  },
  {
    id: 'kimi',
    label: 'Kimi',
    defaultProtocol: 'openai',
    defaultName: 'Kimi',
    endpoints: {
      openai: 'https://api.moonshot.cn/v1',
      anthropic: 'https://api.moonshot.cn/anthropic',
    },
    models: { openai: 'kimi-k2.5', anthropic: 'kimi-k2.5' },
  },
  {
    id: 'minimax',
    label: 'MiniMax',
    defaultProtocol: 'openai',
    defaultName: 'MiniMax',
    endpoints: {
      openai: 'https://api.minimax.io/v1',
      anthropic: 'https://api.minimax.io/anthropic',
    },
    models: { openai: 'MiniMax-M2.5', anthropic: 'MiniMax-M2.5' },
  },
  {
    id: 'gemini',
    label: 'Gemini',
    defaultProtocol: 'openai',
    defaultName: 'Gemini',
    endpoints: {
      openai: 'https://generativelanguage.googleapis.com/v1beta/openai',
    },
    models: { openai: 'gemini-2.5-flash' },
  },
]

/**
 * Map a stored backend_type onto a protocol path. Legacy vendor types
 * (qwen/deepseek/glm/…) are all OpenAI-compatible endpoints.
 */
export function protocolOf(backendType: string): Protocol {
  return backendType === 'anthropic' ? 'anthropic' : 'openai'
}

export function formatCtxValue(raw: string): string | null {
  const n = Math.floor(Number(raw.trim()))
  if (!raw.trim() || !Number.isFinite(n) || n <= 0) return null
  if (n === 32768) return '32K'
  if (n === 131072) return '128K'
  if (n === 200000) return '200K'
  if (n % 1000 === 0 && n >= 10000) return `${n / 1000}K`
  if (n % 1024 === 0 && n >= 16384) return `${n / 1024}K`
  return String(n)
}

export function formatCompactContext(tokens: number): string {
  if (tokens >= 1_000_000) {
    const m = tokens / 1_000_000
    if (tokens === 1_048_576 || tokens === 1_047_576 || Math.abs(m - Math.round(m)) < 0.05) {
      return `${Math.round(m)}M`
    }
    return `${m.toFixed(1)}M`
  }
  if (tokens >= 1000) return `${Math.round(tokens / 1000)}K`
  return String(tokens)
}
