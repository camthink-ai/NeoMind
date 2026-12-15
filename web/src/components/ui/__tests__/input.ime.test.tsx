/// Tests for controlled Input and Textarea value synchronization and IME composition buffering.
import { describe, it, expect, vi } from 'vitest'
import { render, screen, fireEvent } from '@testing-library/react'
import { Input } from '../input'
import { Textarea } from '../textarea'

describe('Input & Textarea controlled sync and IME buffering', () => {
  it('syncs external value prop updates on Input immediately without passive-effect lag', () => {
    const { rerender } = render(<Input placeholder="name" value="" onChange={() => {}} />)
    const input = screen.getByPlaceholderText('name') as HTMLInputElement
    expect(input.value).toBe('')

    rerender(<Input placeholder="name" value="qwen3.5:9b" onChange={() => {}} />)
    expect(input.value).toBe('qwen3.5:9b')
  })

  it('syncs external value prop updates on Textarea immediately without passive-effect lag', () => {
    const { rerender } = render(<Textarea placeholder="notes" value="" onChange={() => {}} />)
    const textarea = screen.getByPlaceholderText('notes') as HTMLTextAreaElement
    expect(textarea.value).toBe('')

    rerender(<Textarea placeholder="notes" value="line 1" onChange={() => {}} />)
    expect(textarea.value).toBe('line 1')
  })

  it('buffers Input IME composition locally and emits only on compositionEnd', () => {
    const onChange = vi.fn()
    render(<Input placeholder="ime-input" value="hi " onChange={onChange} />)
    const input = screen.getByPlaceholderText('ime-input') as HTMLInputElement

    fireEvent.compositionStart(input)
    fireEvent.change(input, { target: { value: 'hi ni' } })
    expect(onChange).not.toHaveBeenCalled()
    expect(input.value).toBe('hi ni')

    fireEvent.change(input, { target: { value: 'hi 你' } })
    fireEvent.compositionEnd(input, { target: { value: 'hi 你' } })
    expect(onChange).toHaveBeenCalledTimes(1)
    expect(onChange.mock.calls[0][0].target.value).toBe('hi 你')
  })

  it('buffers Textarea IME composition locally and emits only on compositionEnd', () => {
    const onChange = vi.fn()
    render(<Textarea placeholder="ime-textarea" value="a" onChange={onChange} />)
    const textarea = screen.getByPlaceholderText('ime-textarea') as HTMLTextAreaElement

    fireEvent.compositionStart(textarea)
    fireEvent.change(textarea, { target: { value: 'ab' } })
    expect(onChange).not.toHaveBeenCalled()
    expect(textarea.value).toBe('ab')

    fireEvent.change(textarea, { target: { value: 'a啊' } })
    fireEvent.compositionEnd(textarea, { target: { value: 'a啊' } })
    expect(onChange).toHaveBeenCalledTimes(1)
    expect(onChange.mock.calls[0][0].target.value).toBe('a啊')
  })

  it('skips IME composition buffering on password fields and prevents compositionStart', () => {
    const onChange = vi.fn()
    const onCompStart = vi.fn()
    render(
      <Input
        type="password"
        placeholder="secret"
        value="abc"
        onChange={onChange}
        onCompositionStart={onCompStart}
      />,
    )
    const input = screen.getByPlaceholderText('secret') as HTMLInputElement

    const canceled = !fireEvent.compositionStart(input)
    expect(canceled).toBe(true)
    expect(onCompStart).toHaveBeenCalledTimes(1)
  })
})
