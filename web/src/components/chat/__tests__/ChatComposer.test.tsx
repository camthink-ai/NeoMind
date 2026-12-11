/// Interaction tests for ChatComposer — controlled input, send gating, and
/// the streaming cancel button.
import { describe, it, expect, vi, beforeEach } from 'vitest'
import { render, screen, fireEvent, waitFor, within } from '@testing-library/react'
import { ChatComposer } from '../ChatComposer'
import { Confirmer } from '@/components/ui/confirmer'
import { MAX_ORIGINAL_IMAGE_MB, MAX_ATTACHED_IMAGES } from '@/lib/image'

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
