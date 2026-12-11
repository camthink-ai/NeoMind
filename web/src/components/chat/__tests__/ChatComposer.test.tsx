/// Interaction tests for ChatComposer — controlled input, send gating, and
/// the streaming cancel button.
import { describe, it, expect, vi, beforeEach } from 'vitest'
import { render, screen, fireEvent, waitFor, within } from '@testing-library/react'
import { ChatComposer } from '../ChatComposer'
import { Confirmer } from '@/components/ui/confirmer'
import { MAX_ORIGINAL_IMAGE_MB, MAX_ATTACHED_IMAGES } from '@/lib/image'
import type { LlmBackendInstance } from '@/types'

const { toastMock } = vi.hoisted(() => ({
  toastMock: vi.fn(),
}))

vi.mock('@/hooks/use-toast', () => ({
  useToast: () => ({ toast: toastMock }),
  toast: toastMock,
}))

vi.mock('@/lib/image', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/lib/image')>()
  return {
    ...actual,
    compressImage: vi.fn().mockResolvedValue('data:image/jpeg;base64,MOCK'),
  }
})

function setup(overrides: Partial<React.ComponentProps<typeof ChatComposer>> = {}) {
  const onSend = vi.fn()
  const onCancel = vi.fn()
  const onChange = vi.fn()
  render(
    <ChatComposer
      value=""
      onChange={onChange}
      onSend={onSend}
      onCancel={onCancel}
      {...overrides}
    />,
  )
  return { onSend, onCancel, onChange }
}

describe('ChatComposer', () => {
  it('renders a controlled textarea wired to onChange', () => {
    const { onChange } = setup({ value: 'hello' })
    const ta = screen.getByRole('textbox') as HTMLTextAreaElement
    expect(ta.value).toBe('hello')
    fireEvent.change(ta, { target: { value: 'x' } })
    expect(onChange).toHaveBeenCalledWith('x')
  })

  it('shows the send button when idle and fires onSend', () => {
    const { onSend } = setup({ value: 'go' })
    // The send button is the last enabled icon button; find by ArrowUp svg parent
    const btn = screen.getAllByRole('button').find((b) => b.querySelector('svg'))!
    expect(btn).toBeTruthy()
    btn.click()
    // value non-empty -> canSend true -> fired
    expect(onSend).toHaveBeenCalledTimes(1)
  })

  it('switches to the cancel control while streaming and fires onCancel', () => {
    const { onSend, onCancel } = setup({ value: 'go', isStreaming: true })
    const btn = screen.getAllByRole('button').find((b) => b.querySelector('svg'))!
    btn.click()
    expect(onCancel).toHaveBeenCalledTimes(1)
    expect(onSend).not.toHaveBeenCalled()
  })

  it('keeps the attachment preview and input box under one root', () => {
    // Hosts apply `space-y-*` to direct children. If these two were siblings
    // at the host level, the gap between them would depend on the host.
    const { container } = render(
      <ChatComposer
        value=""
        onChange={vi.fn()}
        onSend={vi.fn()}
        attachments={[{ data: 'data:image/png;base64,AA==', mimeType: 'image/jpeg' }]}
      />,
    )
    const root = container.firstElementChild as HTMLElement
    const preview = screen.getByAltText('Attached 1')
    const box = screen.getByRole('textbox').closest('div.rounded-lg')
    expect(root.contains(preview)).toBe(true)
    expect(root.contains(box)).toBe(true)
    expect(preview.closest('.mb-1')?.nextElementSibling).toBe(box)
  })

  it('keeps mobile two-line stacked layout consistent across collapsed and focused states', async () => {
    const previousWidth = window.innerWidth
    Object.defineProperty(window, 'innerWidth', { configurable: true, value: 390 })
    const { unmount } = render(
      <ChatComposer value="" onChange={vi.fn()} onSend={vi.fn()} />,
    )
    const textarea = screen.getByRole('textbox') as HTMLTextAreaElement
    const box = textarea.parentElement as HTMLElement
    const toolbar = box.lastElementChild as HTMLElement
    expect(box.classList.contains('flex-col')).toBe(true)
    expect(toolbar.classList.contains('contents')).toBe(false)
    expect(toolbar.classList.contains('w-full')).toBe(true)
    expect(textarea.style.minHeight).toBe('60px')
    expect(textarea.style.maxHeight).toBe('60px')

    fireEvent.focus(textarea)
    expect(box.classList.contains('flex-col')).toBe(true)
    expect(textarea.style.maxHeight).toBe('100px')

    fireEvent.blur(textarea, { relatedTarget: null })
    await waitFor(() => expect(textarea.style.maxHeight).toBe('60px'))
    expect(box.classList.contains('flex-col')).toBe(true)
    unmount()
    Object.defineProperty(window, 'innerWidth', { configurable: true, value: previousWidth })
  })

  it('keeps expanded mobile action buttons clickable across a null-relatedTarget blur', async () => {
    // Mobile browsers often blur the input with relatedTarget=null when the
    // finger lands on a toolbar button. Keeping the stacked toolbar keeps
    // buttons stationary while deferred collapse finishes after click.
    const previousWidth = window.innerWidth
    Object.defineProperty(window, 'innerWidth', { configurable: true, value: 390 })
    const onSend = vi.fn()
    const { unmount } = render(
      <ChatComposer value="go" onChange={vi.fn()} onSend={onSend} />,
    )
    const textarea = screen.getByRole('textbox') as HTMLTextAreaElement
    const box = textarea.parentElement as HTMLElement
    fireEvent.focus(textarea)
    expect(box.classList.contains('flex-col')).toBe(true)
    expect(textarea.style.maxHeight).toBe('100px')

    const sendBtn = screen.getAllByRole('button').find((b) =>
      b.querySelector('svg.lucide-arrow-up, svg'),
    )!
    fireEvent.blur(textarea, { relatedTarget: null })
    // Still expanded for the click that follows in the same gesture.
    expect(textarea.style.maxHeight).toBe('100px')
    fireEvent.click(sendBtn)
    expect(onSend).toHaveBeenCalledTimes(1)
    await waitFor(() => expect(textarea.style.maxHeight).toBe('60px'))
    expect(box.classList.contains('flex-col')).toBe(true)
    unmount()
    Object.defineProperty(window, 'innerWidth', { configurable: true, value: previousWidth })
  })

  it('focuses the mobile textarea from the surrounding composer surface', () => {
    const previousWidth = window.innerWidth
    Object.defineProperty(window, 'innerWidth', { configurable: true, value: 390 })
    const { unmount } = render(
      <ChatComposer value="" onChange={vi.fn()} onSend={vi.fn()} />,
    )
    const textarea = screen.getByRole('textbox')
    const box = textarea.parentElement as HTMLElement

    fireEvent.click(box)

    expect(document.activeElement).toBe(textarea)
    expect(textarea.classList.contains('caret-foreground')).toBe(true)
    expect(box).toHaveAttribute('data-chat-composer-surface')
    unmount()
    Object.defineProperty(window, 'innerWidth', { configurable: true, value: previousWidth })
  })
})

/// Context usage card actions — the manual compact/clear affordances added
/// with the context-compression control. The card lives inside a Radix
/// tooltip; open it via focus and drive the two buttons.
describe('ChatComposer context actions', () => {
  const usage = { used: 4000, max: 8000 }

  function setupCard(overrides: Partial<React.ComponentProps<typeof ChatComposer>> = {}) {
    const onCompact = vi.fn()
    const onClearContext = vi.fn()
    render(
      <>
        <ChatComposer
          value=""
          onChange={vi.fn()}
          onSend={vi.fn()}
          contextUsage={usage}
          onCompact={onCompact}
          onClearContext={onClearContext}
          {...overrides}
        />
        {/* The card actions go through the global Confirmer before firing —
            mount it so the confirmation dialog is reachable in these tests. */}
        <Confirmer />
      </>,
    )
    return { onCompact, onClearContext }
  }

  // Locale-agnostic: the t() defaultValues are English, an initialized i18n
  // instance would return the real translations — match either.
  // Match the aria-label by its stable shape — an i18n-backed run yields the
  // translated title, an uninitialized t() yields the key itself.
  const findUsageTrigger = () =>
    screen
      .getAllByRole('button')
      .find((b) => /context\.title|上下文占用/i.test(b.getAttribute('aria-label') || ''))!

  // Radix renders a hidden measurement clone of the tooltip content next
  // to the real one — collect every match and let callers use them as a set.
  async function compactButtons() {
    await screen.findAllByText(/compact|立即压缩/i, {}, { timeout: 2000 })
    return screen
      .getAllByText(/compact|立即压缩/i)
      .map((el) => el.closest('button'))
      .filter((b): b is HTMLButtonElement => !!b)
  }

  async function openCard() {
    const trigger = findUsageTrigger()
    expect(trigger).toBeTruthy()
    fireEvent.focus(trigger)
    const buttons = await compactButtons()
    expect(buttons.length).toBeGreaterThan(0)
    return buttons
  }

  /// The confirmation dialog's footer: [cancel, confirm]. Radix AlertDialog
  /// content carries role="alertdialog", which distinguishes it from the
  /// card buttons underneath.
  async function dialogButtons(): Promise<HTMLButtonElement[]> {
    const dlg = await screen.findByRole('alertdialog')
    return within(dlg)
      .getAllByRole('button')
      .map((b) => b as HTMLButtonElement)
  }

  it('fires onCompact only after the confirmation dialog is accepted', async () => {
    const { onCompact } = setupCard()
    const buttons = await openCard()
    buttons[0].click()
    // Dialog is up, action not fired yet.
    const [cancel, confirm] = await dialogButtons()
    expect(confirm).toBeTruthy()
    expect(onCompact).not.toHaveBeenCalled()
    confirm.click()
    await waitFor(() => expect(onCompact).toHaveBeenCalledTimes(1))
    expect(cancel).toBeTruthy()
  })

  it('does not fire onCompact when the confirmation dialog is dismissed', async () => {
    const { onCompact } = setupCard()
    const buttons = await openCard()
    buttons[0].click()
    const [cancel] = await dialogButtons()
    cancel.click()
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull())
    expect(onCompact).not.toHaveBeenCalled()
  })

  it('fires onClearContext only after the confirmation dialog is accepted', async () => {
    const { onClearContext } = setupCard()
    await openCard() // waits for the card to be open
    const clear = await screen.findAllByText(/clear|清空对话/i)
    clear[0].closest('button')!.click()
    const [, confirm] = await dialogButtons()
    confirm.click()
    await waitFor(() => expect(onClearContext).toHaveBeenCalledTimes(1))
  })

  it('disables the compact button while compacting', async () => {
    const { onCompact } = setupCard({ compacting: true })
    const buttons = await openCard()
    // Every rendered copy (real + measurement clone) reflects the state.
    for (const b of buttons) {
      expect(b).toBeDisabled()
    }
    buttons[0].click()
    expect(onCompact).not.toHaveBeenCalled()
  })

  it('hides the actions row when no handlers are provided', async () => {
    render(
      <ChatComposer
        value=""
        onChange={vi.fn()}
        onSend={vi.fn()}
        contextUsage={usage}
      />,
    )
    const trigger = findUsageTrigger()
    fireEvent.focus(trigger)
    // Give Radix a beat; the row must never appear.
    await new Promise((r) => setTimeout(r, 250))
    expect(screen.queryByText(/compact|立即压缩/i)).toBeNull()
    expect(screen.queryByText(/clear|清空对话/i)).toBeNull()
  })

  it('hides the lone empty placeholder next to the ring while pending', () => {
    render(
      <ChatComposer
        value=""
        onChange={vi.fn()}
        onSend={vi.fn()}
        contextUsage={{ used: 0, max: 8192, pending: true, estimated: true }}
      />,
    )
    const trigger = findUsageTrigger()
    expect(trigger).toBeTruthy()
    // Ring stays for hover/a11y; no "-", "—", or "…" label beside it.
    expect(trigger.textContent?.replace(/\s+/g, '')).toBe('')
  })

  it('locks input, send button, and clear/compact actions while compacting', async () => {
    const onSend = vi.fn()
    const onCompact = vi.fn()
    const onClearContext = vi.fn()
    render(
      <ChatComposer
        value="draft message"
        onChange={vi.fn()}
        onSend={onSend}
        compacting={true}
        onCompact={onCompact}
        onClearContext={onClearContext}
        contextUsage={usage}
      />,
    )
    const textbox = screen.getByRole('textbox') as HTMLTextAreaElement
    expect(textbox).toBeDisabled()
    expect(textbox.placeholder).toMatch(/compact|压缩/i)

    // Send button is disabled while compacting and cannot trigger onSend.
    const allButtons = screen.getAllByRole('button')
    const sendBtn = allButtons[allButtons.length - 1]
    expect(sendBtn).toBeDisabled()
    sendBtn.click()
    expect(onSend).not.toHaveBeenCalled()

    // Compact & Clear inside usage card are both disabled while compacting.
    const compactButtons = await openCard()
    for (const b of compactButtons) {
      expect(b).toBeDisabled()
    }
    const clearButtons = await screen.findAllByText(/clear|清空对话/i)
    for (const el of clearButtons) {
      expect(el.closest('button')).toBeDisabled()
    }
  })

  it('keeps mobile collapsed composer at two lines with clamped placeholder until expanded', () => {
    const origWidth = window.innerWidth
    Object.defineProperty(window, 'innerWidth', {
      configurable: true,
      writable: true,
      value: 390,
    })
    try {
      const { container, unmount: unmountMention } = render(
        <ChatComposer
          value=""
          onChange={vi.fn()}
          onSend={vi.fn()}
          onReferencesChange={vi.fn()}
          placeholder="输入消息，@ 引用资源，/ 调用技能..."
        />,
      )
      const host = container.querySelector('[data-inline-mention-host]') as HTMLElement
      expect(host).toBeTruthy()
      expect(host.className).toContain('overflow-hidden')
      expect(host.className).toContain('[&_.is-editor-empty:first-child]:min-h-10')
      expect(host.className).toContain('[&_.is-editor-empty:first-child::before]:line-clamp-2')
      expect(host.className).not.toContain('overflow-y-auto')
      expect(host.style.minHeight).toBe('60px')
      expect(host.style.maxHeight).toBe('60px')
      unmountMention()

      // Fallback textarea also keeps 2 lines while collapsed without horizontal single-line truncation.
      const { unmount } = render(
        <ChatComposer
          value=""
          onChange={vi.fn()}
          onSend={vi.fn()}
          placeholder="输入消息，@ 引用资源，/ 调用技能..."
        />,
      )
      const textarea = screen.getByRole('textbox') as HTMLTextAreaElement
      expect(textarea.rows).toBe(2)
      expect(textarea.className).not.toContain('whitespace-nowrap')
      expect(textarea.style.minHeight).toBe('60px')
      expect(textarea.style.maxHeight).toBe('60px')
      expect(textarea.style.overflowY).toBe('hidden')

      fireEvent.focus(textarea)
      expect(textarea.style.overflowY).toBe('auto')
      expect(textarea.style.maxHeight).toBe('100px')
      unmount()
    } finally {
      Object.defineProperty(window, 'innerWidth', {
        configurable: true,
        writable: true,
        value: origWidth,
      })
    }
  })

  it('keeps desktop composer at single line height without mobile two-line clamp', () => {
    const origWidth = window.innerWidth
    Object.defineProperty(window, 'innerWidth', {
      configurable: true,
      writable: true,
      value: 1280,
    })
    try {
      const { container, unmount: unmountMention } = render(
        <ChatComposer
          value=""
          onChange={vi.fn()}
          onSend={vi.fn()}
          onReferencesChange={vi.fn()}
          placeholder="Ask anything..."
        />,
      )
      const host = container.querySelector('[data-inline-mention-host]') as HTMLElement
      expect(host).toBeTruthy()
      expect(host.className).not.toContain('line-clamp-2')
      expect(host.className).not.toContain('[&_.is-editor-empty:first-child]:min-h-10')
      expect(host.style.minHeight).toBe('44px')
      expect(host.style.maxHeight).toBe('100px')
      unmountMention()

      const { unmount } = render(
        <ChatComposer
          value=""
          onChange={vi.fn()}
          onSend={vi.fn()}
          placeholder="Ask anything..."
        />,
      )
      const textarea = screen.getByRole('textbox') as HTMLTextAreaElement
      expect(textarea.rows).toBe(1)
      expect(textarea.style.minHeight).toBe('44px')
      expect(textarea.style.maxHeight).toBe('100px')
      unmount()
    } finally {
      Object.defineProperty(window, 'innerWidth', {
        configurable: true,
        writable: true,
        value: origWidth,
      })
    }
  })
})

describe('ChatComposer image upload', () => {
  beforeEach(() => {
    toastMock.mockClear()
  })

  it('renders an image icon (not Plus) with type="button" and aria-label, plus badge when attached', () => {
    const { container, rerender } = render(
      <ChatComposer
        value=""
        onChange={vi.fn()}
        onSend={vi.fn()}
        attachments={[]}
        onAttachmentsChange={vi.fn()}
        supportsMultimodal={true}
      />,
    )
    const uploadBtn = screen.getByRole('button', { name: 'chat:model.addImage' })
    expect(uploadBtn).toHaveAttribute('type', 'button')
    expect(uploadBtn.querySelector('svg.lucide-image')).toBeTruthy()
    expect(uploadBtn.querySelector('svg.lucide-plus')).toBeNull()
    expect(container.querySelector('input[type="file"]')).toHaveAttribute('accept', 'image/*')

    rerender(
      <ChatComposer
        value=""
        onChange={vi.fn()}
        onSend={vi.fn()}
        attachments={[{ data: 'data:image/jpeg;base64,A', mimeType: 'image/jpeg' }]}
        onAttachmentsChange={vi.fn()}
        supportsMultimodal={true}
      />,
    )
    const updatedBtn = screen.getByRole('button', { name: 'chat:model.addImage' })
    expect(updatedBtn.querySelector('svg.lucide-image')).toBeTruthy()
    expect(updatedBtn.textContent?.trim()).toBe('1')
  })

  it('disables upload when supportsMultimodal is false and puts notSupportImage tooltip on wrapper', () => {
    render(
      <ChatComposer
        value=""
        onChange={vi.fn()}
        onSend={vi.fn()}
        attachments={[]}
        onAttachmentsChange={vi.fn()}
        supportsMultimodal={false}
      />,
    )
    const uploadBtn = screen.getByRole('button', { name: 'chat:model.notSupportImage' })
    expect(uploadBtn).toBeDisabled()
    const wrapper = screen.getByTitle('chat:model.notSupportImage')
    expect(wrapper.tagName).toBe('SPAN')
    expect(wrapper.contains(uploadBtn)).toBe(true)
    expect(screen.queryByTitle('sm:h-10 sm:w-10')).toBeNull()
  })

  it('shows destructive toast instead of silently ignoring non-image files', async () => {
    const onAttachmentsChange = vi.fn()
    const { container } = render(
      <ChatComposer
        value=""
        onChange={vi.fn()}
        onSend={vi.fn()}
        attachments={[]}
        onAttachmentsChange={onAttachmentsChange}
        supportsMultimodal={true}
      />,
    )
    const input = container.querySelector('input[type="file"]') as HTMLInputElement
    const pdfFile = new File(['%PDF-1.4'], 'manual.pdf', { type: 'application/pdf' })
    fireEvent.change(input, { target: { files: [pdfFile] } })

    await waitFor(() => {
      expect(toastMock).toHaveBeenCalledWith(
        expect.objectContaining({
          title: 'chat:image.onlyImagesSupported',
          variant: 'destructive',
        }),
      )
    })
    expect(onAttachmentsChange).not.toHaveBeenCalled()
  })

  it('shows localized destructive toast when an image exceeds MAX_ORIGINAL_IMAGE_MB', async () => {
    const onAttachmentsChange = vi.fn()
    const { container } = render(
      <ChatComposer
        value=""
        onChange={vi.fn()}
        onSend={vi.fn()}
        attachments={[]}
        onAttachmentsChange={onAttachmentsChange}
        supportsMultimodal={true}
      />,
    )
    const input = container.querySelector('input[type="file"]') as HTMLInputElement
    const bigFile = new File(['x'], 'huge.png', { type: 'image/png' })
    Object.defineProperty(bigFile, 'size', { value: MAX_ORIGINAL_IMAGE_MB * 1024 * 1024 + 1 })
    fireEvent.change(input, { target: { files: [bigFile] } })

    await waitFor(() => {
      expect(toastMock).toHaveBeenCalledWith(
        expect.objectContaining({
          title: 'chat:image.tooLarge',
          variant: 'destructive',
        }),
      )
    })
    expect(onAttachmentsChange).not.toHaveBeenCalled()
  })

  it('caps attachments at MAX_ATTACHED_IMAGES and disables upload at limit', async () => {
    const existing = Array.from({ length: MAX_ATTACHED_IMAGES - 1 }, (_, idx) => ({
      data: `data:image/jpeg;base64,${idx}`,
      mimeType: 'image/jpeg' as const,
    }))
    const onAttachmentsChange = vi.fn()
    const { container, rerender } = render(
      <ChatComposer
        value=""
        onChange={vi.fn()}
        onSend={vi.fn()}
        attachments={existing}
        onAttachmentsChange={onAttachmentsChange}
        supportsMultimodal={true}
      />,
    )
    const input = container.querySelector('input[type="file"]') as HTMLInputElement
    const files = [
      new File(['a'], '1.png', { type: 'image/png' }),
      new File(['b'], '2.png', { type: 'image/png' }),
      new File(['c'], '3.png', { type: 'image/png' }),
    ]
    fireEvent.change(input, { target: { files } })

    await waitFor(() => {
      expect(onAttachmentsChange).toHaveBeenCalledTimes(1)
    })
    expect(onAttachmentsChange.mock.calls[0][0]).toHaveLength(MAX_ATTACHED_IMAGES)
    expect(toastMock).toHaveBeenCalledWith(
      expect.objectContaining({
        title: 'chat:image.maxCountReached',
        variant: 'destructive',
      }),
    )

    rerender(
      <ChatComposer
        value=""
        onChange={vi.fn()}
        onSend={vi.fn()}
        attachments={onAttachmentsChange.mock.calls[0][0]}
        onAttachmentsChange={onAttachmentsChange}
        supportsMultimodal={true}
      />,
    )
    const uploadBtn = screen.getByRole('button', { name: 'chat:image.maxCountReached' })
    expect(uploadBtn).toBeDisabled()
    expect(screen.getByTitle('chat:image.maxCountReached')).toContainElement(uploadBtn)
  })
})

describe('ChatComposer desktop model selector', () => {
  const makeBackend = (overrides: Partial<LlmBackendInstance> = {}): LlmBackendInstance => ({
    id: 'b1',
    name: 'qwen3.5:9b',
    backend_type: 'ollama',
    model: 'qwen3.5:9b',
    api_key_configured: false,
    is_active: true,
    temperature: 0.7,
    top_p: 0.9,
    top_k: 40,
    max_tokens: 4096,
    thinking_enabled: true,
    healthy: true,
    updated_at: 0,
    capabilities: {
      supports_streaming: true,
      supports_multimodal: true,
      supports_thinking: true,
      supports_tools: true,
      max_context: 32768,
    },
    ...overrides,
  })

  it('renders trigger with model label, chevron, aria-label, and offline dot when unhealthy', () => {
    const origWidth = window.innerWidth
    Object.defineProperty(window, 'innerWidth', { configurable: true, writable: true, value: 1280 })
    try {
      const b1 = makeBackend()
      const b2 = makeBackend({
        id: 'b2',
        name: 'GPT-4o',
        backend_type: 'openai',
        model: 'gpt-4o-2024-11-20',
        healthy: false,
        is_active: false,
      })
      const { rerender } = render(
        <ChatComposer
          value=""
          onChange={vi.fn()}
          onSend={vi.fn()}
          backends={[b1, b2]}
          activeBackendId="b1"
          onActivateBackend={vi.fn()}
        />,
      )
      const trigger = screen.getByRole('button', { name: 'chat:input.selectLLMModel: qwen3.5:9b' })
      expect(trigger).toHaveAttribute('type', 'button')
      expect(trigger.className).toContain('active:scale-100')
      expect(trigger.querySelector('svg.lucide-chevron-down')).toBeTruthy()
      expect(trigger.querySelector('.bg-success')).toBeTruthy()
      expect(trigger.querySelector('.bg-error')).toBeNull()

      rerender(
        <ChatComposer
          value=""
          onChange={vi.fn()}
          onSend={vi.fn()}
          backends={[b1, b2]}
          activeBackendId="b2"
          onActivateBackend={vi.fn()}
        />,
      )
      const unhealthyTrigger = screen.getByRole('button', { name: 'chat:input.selectLLMModel: GPT-4o' })
      expect(unhealthyTrigger.querySelector('.bg-error')).toBeTruthy()
      expect(unhealthyTrigger.querySelector('.bg-success')).toBeNull()
      expect(unhealthyTrigger).toHaveAttribute('title', 'GPT-4o (gpt-4o-2024-11-20)')
    } finally {
      Object.defineProperty(window, 'innerWidth', { configurable: true, writable: true, value: origWidth })
    }
  })

  it('opens a single-line dropdown that disambiguates duplicate names, keeps vision-only tags, and activates on pick', async () => {
    const origWidth = window.innerWidth
    Object.defineProperty(window, 'innerWidth', { configurable: true, writable: true, value: 1280 })
    const onActivateBackend = vi.fn()
    try {
      const b1 = makeBackend()
      const b2 = makeBackend({
        id: 'b2',
        name: 'Cloud OpenAI',
        backend_type: 'openai',
        model: 'gpt-4o',
        healthy: false,
        is_active: false,
        capabilities: {
          supports_streaming: true,
          supports_multimodal: false,
          supports_thinking: false,
          supports_tools: true,
          max_context: 128000,
        },
      })
      const b3 = makeBackend({
        id: 'b3',
        name: 'Shared Model',
        backend_type: 'ollama',
        model: 'shared:local',
        healthy: true,
        is_active: false,
        capabilities: {
          supports_streaming: true,
          supports_multimodal: false,
          supports_thinking: false,
          supports_tools: true,
          max_context: 32768,
        },
      })
      const b4 = makeBackend({
        id: 'b4',
        name: 'Shared Model',
        backend_type: 'openai',
        model: 'shared:cloud',
        healthy: undefined,
        is_active: false,
        capabilities: {
          supports_streaming: true,
          supports_multimodal: true,
          supports_thinking: false,
          supports_tools: true,
          max_context: 128000,
        },
      })
      const onRefreshBackends = vi.fn()

      render(
        <ChatComposer
          value=""
          onChange={vi.fn()}
          onSend={vi.fn()}
          backends={[b1, b2, b3, b4]}
          activeBackendId="b1"
          onActivateBackend={onActivateBackend}
          onRefreshBackends={onRefreshBackends}
        />,
      )

      const trigger = screen.getByRole('button', { name: 'chat:input.selectLLMModel: qwen3.5:9b' })
      fireEvent.keyDown(trigger, { key: 'Enter' })

      const menu = await screen.findByRole('menu')
      expect(onRefreshBackends).toHaveBeenCalledTimes(1)
      expect(within(menu).getByText('chat:input.selectLLMModel')).toBeInTheDocument()

      const items = within(menu).getAllByRole('menuitem')
      expect(items).toHaveLength(4)

      // Items show online/offline/untested dots and avoid slow native title tooltips
      expect(items[0]).not.toHaveAttribute('title')
      expect(items[1]).not.toHaveAttribute('title')
      expect(items[0].querySelector('.bg-success')).toBeTruthy()
      expect(items[1].querySelector('.bg-error')).toBeTruthy()
      expect(items[3].querySelector('.bg-success')).toBeNull()
      expect(items[3].querySelector('.bg-error')).toBeNull()
      expect(items[3].querySelector('.border-muted-foreground')).toBeTruthy()
      expect(within(items[0]).queryByText('ollama')).toBeNull()
      expect(within(items[1]).queryByText(/openai/)).toBeNull()
      expect(within(items[1]).getByText('common:offline')).toBeInTheDocument()

      // Duplicate display names inline provider for disambiguation
      expect(within(items[2]).getByText('ollama')).toBeInTheDocument()
      expect(within(items[3]).getByText('openai')).toBeInTheDocument()

      // Instant 0ms hover/focus detail bar sits directly under the header above items
      const detail = within(menu).getByTestId('model-option-detail')
      expect(Boolean(detail.compareDocumentPosition(items[0]) & Node.DOCUMENT_POSITION_FOLLOWING)).toBe(true)
      expect(within(detail).getByText('ollama · qwen3.5:9b')).toBeInTheDocument()
      expect(within(detail).getByText('common:online')).toBeInTheDocument()

      fireEvent.mouseEnter(items[1])
      expect(within(detail).getByText('openai · gpt-4o')).toBeInTheDocument()
      expect(within(detail).getByText('common:offline')).toBeInTheDocument()

      fireEvent.mouseEnter(items[3])
      expect(within(detail).getByText('openai · shared:cloud')).toBeInTheDocument()
      expect(within(detail).getByText('Untested')).toBeInTheDocument()

      // No capability icons; only Vision text tag for multimodal rows
      expect(menu.querySelectorAll('svg.lucide-eye, svg.lucide-wrench, svg.lucide-brain').length).toBe(0)
      expect(within(menu).getAllByText('Vision')).toHaveLength(2)
      expect(within(menu).queryByText('Tools')).toBeNull()
      expect(within(menu).queryByText('Thinking')).toBeNull()

      fireEvent.click(items[1])
      expect(onActivateBackend).toHaveBeenCalledWith('b2')
    } finally {
      Object.defineProperty(window, 'innerWidth', { configurable: true, writable: true, value: origWidth })
    }
  })

  it('opens mobile model sheet with subtitle metadata and triggers silent refresh', async () => {
    const origWidth = window.innerWidth
    Object.defineProperty(window, 'innerWidth', { configurable: true, writable: true, value: 390 })
    const onRefreshBackends = vi.fn()
    try {
      const b1 = makeBackend()
      const b2 = makeBackend({
        id: 'b2',
        name: 'Cloud OpenAI',
        backend_type: 'openai',
        model: 'gpt-4o',
        healthy: false,
        is_active: false,
      })

      render(
        <ChatComposer
          value=""
          onChange={vi.fn()}
          onSend={vi.fn()}
          backends={[b1, b2]}
          activeBackendId="b1"
          onActivateBackend={vi.fn()}
          onRefreshBackends={onRefreshBackends}
        />,
      )

      const trigger = screen.getByRole('button', { name: 'chat:input.selectLLMModel: qwen3.5:9b' })
      fireEvent.click(trigger)

      expect(onRefreshBackends).toHaveBeenCalledTimes(1)
      const dialog = await screen.findByRole('dialog')
      expect(within(dialog).getByText('ollama')).toBeInTheDocument()
      expect(within(dialog).getByText('openai · gpt-4o')).toBeInTheDocument()
    } finally {
      Object.defineProperty(window, 'innerWidth', { configurable: true, writable: true, value: origWidth })
    }
  })
})
