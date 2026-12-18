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
})
