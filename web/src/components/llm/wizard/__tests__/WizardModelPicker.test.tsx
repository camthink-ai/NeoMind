import { createRef } from 'react'
import { describe, it, expect, vi } from 'vitest'
import { fireEvent, render, screen } from '@testing-library/react'
import { WizardModelPicker } from '../WizardModelPicker'
import { selectPreferredMainModel } from '../useBuiltinWizardState'
import type { BuiltinModelDef } from '@/types'

function makeModels({
  mainInstalled = false,
  vlm1Installed = false,
  vlm2Installed = false,
}: {
  mainInstalled?: boolean
  vlm1Installed?: boolean
  vlm2Installed?: boolean
} = {}): BuiltinModelDef[] {
  return [
    {
      id: 'lfm3-1.7b',
      name: 'LFM3-1.7B',
      file_name: 'lfm3.gguf',
      size_bytes: 1_200_000_000,
      quant: 'Q4_K_M',
      default_ctx: 32768,
      min_ram_mb: 2048,
      memory_ok: true,
      recommended: true,
      vision: false,
      notes: 'Text main model',
      installed: mainInstalled,
      eligible: true,
    },
    {
      id: 'qwen3.5-4b',
      name: 'Qwen3.5-4B',
      file_name: 'qwen35.gguf',
      size_bytes: 3_000_000_000,
      quant: 'Q4_K_M',
      default_ctx: 32768,
      min_ram_mb: 4096,
      memory_ok: true,
      recommended: false,
      vision: true,
      notes: 'Vision main model',
      installed: false,
      eligible: true,
    },
    {
      id: 'minicpm-v-4.7-1b',
      name: 'MiniCPM-V-4.7-1B',
      file_name: 'minicpm-v.gguf',
      size_bytes: 1_600_000_000,
      quant: 'Q4_K_M',
      default_ctx: 8192,
      min_ram_mb: 2048,
      memory_ok: true,
      recommended: false,
      vision: true,
      role: 'vlm',
      notes: 'VLM 1',
      installed: vlm1Installed,
      eligible: true,
    },
    {
      id: 'lfm3-vl-2b',
      name: 'LFM3-VL-2B',
      file_name: 'lfm3-vl.gguf',
      size_bytes: 1_800_000_000,
      quant: 'Q4_K_M',
      default_ctx: 8192,
      min_ram_mb: 2048,
      memory_ok: true,
      recommended: false,
      vision: true,
      role: 'vlm',
      notes: 'VLM 2',
      installed: vlm2Installed,
      eligible: true,
    },
  ]
}

function baseProps(models: BuiltinModelDef[], selectedModelId: string, alsoInstallCompanionId: string | null = null) {
  return {
    models,
    modelsLoaded: true,
    catalogFallback: false,
    status: null,
    selectedModelId,
    alsoInstallCompanionId,
    importBusy: false,
    importFileRef: createRef<HTMLInputElement>(),
    onSelectModel: vi.fn(),
    onAlsoInstallCompanionChange: vi.fn(),
    onReloadModels: vi.fn(),
    onSwitchModel: vi.fn(),
    onStartDownload: vi.fn(),
    onStartCompanionInstall: vi.fn(),
    onDeleteCompanion: vi.fn(),
    onOpenImportLocal: vi.fn(),
    onUploadFile: vi.fn(),
  }
}

describe('WizardModelPicker companion gating', () => {
  it('shows Download together and queues companion when text-only main is selected and no companion is installed', () => {
    const props = baseProps(makeModels(), 'lfm3-1.7b', 'minicpm-v-4.7-1b')
    render(<WizardModelPicker {...props} />)

    expect(screen.getAllByText('plugins:llm.companionInclude')).toHaveLength(2)
    const cta = screen.getByRole('button', { name: /plugins:llm\.builtinWizardStartWithCompanion/ })
    fireEvent.click(cta)
    expect(props.onStartDownload).toHaveBeenCalledWith('lfm3-1.7b', {
      queueCompanionId: 'minicpm-v-4.7-1b',
    })
  })

  it('hides Download together and clears queued companion when another VLM companion is already installed', () => {
    const props = baseProps(makeModels({ vlm1Installed: true }), 'lfm3-1.7b', 'lfm3-vl-2b')
    render(<WizardModelPicker {...props} />)

    expect(screen.queryByText('plugins:llm.companionInclude')).toBeNull()
    expect(screen.getByRole('button', { name: /common:delete/i })).toBeTruthy()
    expect(screen.getByRole('button', { name: /plugins:llm\.companionInstall/ })).toBeTruthy()

    const cta = screen.getByRole('button', { name: /plugins:llm\.builtinWizardStart/ })
    fireEvent.click(cta)
    expect(props.onStartDownload).toHaveBeenCalledWith('lfm3-1.7b', {
      queueCompanionId: null,
    })
  })

  it('hides companion rows and Download together when selected main model already has native vision and no companion is installed', () => {
    const props = baseProps(makeModels(), 'qwen3.5-4b', 'minicpm-v-4.7-1b')
    render(<WizardModelPicker {...props} />)

    expect(screen.getByText('plugins:llm.companionNotNeeded')).toBeTruthy()
    expect(screen.queryByText('plugins:llm.companionInclude')).toBeNull()
    expect(screen.queryByRole('button', { name: /plugins:llm\.companionInstall/ })).toBeNull()
  })

  it('shows only installed companions for cleanup and hides uninstalled VLMs and Download together for qwen3.5-4b', () => {
    const props = baseProps(makeModels({ vlm1Installed: true }), 'qwen3.5-4b', 'lfm3-vl-2b')
    render(<WizardModelPicker {...props} />)

    expect(screen.getByText('plugins:llm.companionNotNeeded')).toBeTruthy()
    expect(screen.getByText('MiniCPM-V-4.7-1B')).toBeTruthy()
    expect(screen.queryByText('LFM3-VL-2B')).toBeNull()
    expect(screen.queryByText('plugins:llm.companionInclude')).toBeNull()
    expect(screen.queryByRole('button', { name: /plugins:llm\.companionInstall/ })).toBeNull()

    const cta = screen.getByRole('button', { name: /plugins:llm\.builtinWizardStart/ })
    fireEvent.click(cta)
    expect(props.onStartDownload).toHaveBeenCalledWith('qwen3.5-4b', {
      queueCompanionId: null,
    })
  })

  it('never auto-selects an installed VLM companion as the preferred main model', () => {
    const models = makeModels({ mainInstalled: false, vlm1Installed: true })
    const preferred = selectPreferredMainModel(models, 'minicpm-v-4.7-1b')
    expect(preferred?.id).toBe('lfm3-1.7b')
    expect(preferred?.role).not.toBe('vlm')
  })

  it('excludes decision companions from main picker, never auto-selects them, and renders Decision Companion section', () => {
    const decisionModel: BuiltinModelDef = {
      id: 'intern-decision-0.8b',
      name: 'Intern-Decision-0.8B',
      file_name: 'intern-decision.rknn',
      size_bytes: 785_000_000,
      quant: 'W4A16',
      format: 'rknn3',
      default_ctx: 4096,
      min_ram_mb: 1024,
      memory_ok: true,
      recommended: true,
      vision: true,
      role: 'decision',
      notes: 'Fast decision model',
      installed: true,
      eligible: true,
    }
    const uninstalledDecision: BuiltinModelDef = {
      ...decisionModel,
      id: 'laya-421m',
      name: 'Laya-421M',
      installed: false,
      recommended: false,
    }
    const models = [...makeModels(), decisionModel, uninstalledDecision]

    const preferred = selectPreferredMainModel(models, 'intern-decision-0.8b')
    expect(preferred?.id).toBe('lfm3-1.7b')
    expect(preferred?.role).not.toBe('decision')

    const props = {
      ...baseProps(models, 'lfm3-1.7b'),
      status: {
        installed: true,
        model_id: 'lfm3-1.7b',
        server_state: 'running' as const,
        decision: {
          model_id: 'intern-decision-0.8b',
          name: 'Intern-Decision-0.8B',
          port: 29395,
          running: true,
          ctx: 4096,
        },
        downloaded_bytes: null,
        total_bytes: null,
      },
    }
    render(<WizardModelPicker {...props} />)

    expect(screen.getByText('plugins:llm.decisionCompanionGroup')).toBeTruthy()
    // Should appear once (only in the Decision Companion section, not in the main model grid).
    expect(screen.getAllByText('Intern-Decision-0.8B')).toHaveLength(1)
    expect(screen.getByText('plugins:llm.companionRunning')).toBeTruthy()

    const deleteButtons = screen.getAllByRole('button', { name: /common:delete/i })
    fireEvent.click(deleteButtons[deleteButtons.length - 1])
    expect(props.onDeleteCompanion).toHaveBeenCalledWith('intern-decision-0.8b')

    const installButtons = screen.getAllByRole('button', { name: /plugins:llm\.companionInstall/ })
    fireEvent.click(installButtons[installButtons.length - 1])
    expect(props.onStartCompanionInstall).toHaveBeenCalledWith('laya-421m')
  })

  it('shows empty-state decision section with local import action when catalog has no decision models', () => {
    const onOpenImportDecisionLocal = vi.fn()
    const props = {
      ...baseProps(makeModels(), 'lfm3-1.7b'),
      onOpenImportDecisionLocal,
    }
    render(<WizardModelPicker {...props} />)

    expect(screen.getByText('plugins:llm.decisionCompanionGroup')).toBeTruthy()
    expect(screen.getByText('plugins:llm.decisionCompanionEmptyHint')).toBeTruthy()

    const importBtn = screen.getByRole('button', { name: 'plugins:llm.decisionCompanionImportLocal' })
    fireEvent.click(importBtn)
    expect(onOpenImportDecisionLocal).toHaveBeenCalledTimes(1)
  })

  it('shows installed decision companion from status even when catalog has no decision entries', () => {
    const props = {
      ...baseProps(makeModels(), 'lfm3-1.7b'),
      status: {
        installed: true,
        model_id: 'lfm3-1.7b',
        server_state: 'running' as const,
        decision: {
          model_id: 'intern-decision-0.8b',
          name: 'Intern-Decision-0.8B',
          port: 29395,
          running: true,
          ctx: 4096,
        },
        downloaded_bytes: null,
        total_bytes: null,
      },
    }
    render(<WizardModelPicker {...props} />)

    expect(screen.getByText('plugins:llm.decisionCompanionGroup')).toBeTruthy()
    expect(screen.getByText('Intern-Decision-0.8B')).toBeTruthy()
    expect(screen.getByText('plugins:llm.companionRunning')).toBeTruthy()

    const deleteButtons = screen.getAllByRole('button', { name: /common:delete/i })
    fireEvent.click(deleteButtons[deleteButtons.length - 1])
    expect(props.onDeleteCompanion).toHaveBeenCalledWith('intern-decision-0.8b')
  })

  it('shows switch button only for inactive installed decision companions and calls onSwitchDecisionCompanion', () => {
    const onSwitchDecisionCompanion = vi.fn()
    const d3Lite: BuiltinModelDef = {
      id: 'vllm-d3-lite',
      name: 'vLLM-d3-Lite (0.8B Decision)',
      file_name: 'vllm-d3-lite-q8_0.gguf',
      size_bytes: 1_082_017_408,
      quant: 'q8_0',
      format: 'gguf',
      default_ctx: 4096,
      min_ram_mb: 2048,
      memory_ok: true,
      recommended: false,
      vision: true,
      role: 'decision',
      notes: 'Fast 0.8B decision',
      installed: true,
      eligible: true,
    }
    const d1TwoB: BuiltinModelDef = {
      ...d3Lite,
      id: 'd1-2b',
      name: 'LiquidAI d1-2B (2B Decision)',
      file_name: 'd1-2b-q8_0.gguf',
      size_bytes: 1_846_242_048,
      default_ctx: 8192,
      min_ram_mb: 4096,
      installed: true,
    }
    const props = {
      ...baseProps([...makeModels(), d3Lite, d1TwoB], 'lfm3-1.7b'),
      onSwitchDecisionCompanion,
      status: {
        installed: true,
        model_id: 'lfm3-1.7b',
        server_state: 'running' as const,
        decision: {
          model_id: 'vllm-d3-lite',
          name: 'vLLM-d3-Lite (0.8B Decision)',
          port: 29395,
          running: true,
          ctx: 4096,
        },
        downloaded_bytes: null,
        total_bytes: null,
      },
    }
    render(<WizardModelPicker {...props} />)

    expect(screen.getByText('plugins:llm.companionRunning')).toBeTruthy()
    const switchButtons = screen.getAllByRole('button', { name: /plugins:llm\.decisionCompanionSwitch/ })
    expect(switchButtons).toHaveLength(1)
    fireEvent.click(switchButtons[0])
    expect(onSwitchDecisionCompanion).toHaveBeenCalledWith('d1-2b')
  })

  it('sorts recommended decision models first and shows recommended badge', () => {
    const olderModel: BuiltinModelDef = {
      id: 'vllm-d3-lite',
      name: 'vLLM-d3-Lite (0.8B Decision)',
      file_name: 'vllm-d3-lite-q8_0.gguf',
      size_bytes: 1_082_017_408,
      quant: 'q8_0',
      format: 'gguf',
      default_ctx: 4096,
      min_ram_mb: 2048,
      memory_ok: true,
      recommended: false,
      vision: true,
      role: 'decision',
      notes: 'Fast 0.8B decision',
      installed: false,
      eligible: true,
    }
    const recommendedD1: BuiltinModelDef = {
      ...olderModel,
      id: 'd1-2b',
      name: 'LiquidAI d1-2B (2B Decision)',
      file_name: 'd1-2B-Q8_0.gguf',
      size_bytes: 1_846_242_048,
      default_ctx: 8192,
      min_ram_mb: 4096,
      recommended: true,
    }
    const props = baseProps([...makeModels(), olderModel, recommendedD1], 'lfm3-1.7b')
    render(<WizardModelPicker {...props} />)

    const d1El = screen.getByText('LiquidAI d1-2B (2B Decision)')
    const d3El = screen.getByText('vLLM-d3-Lite (0.8B Decision)')
    expect(d1El.compareDocumentPosition(d3El) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    expect(screen.getAllByText('common:llmGuide.recommended').length).toBeGreaterThanOrEqual(2)
  })
})
