/**
 * Pointer click & selection regression tests for InlineMentionEditor:
 * clicking inside `.ProseMirror` must keep the user's clicked caret/selection
 * instead of yanking the cursor back to the end of the document.
 */
import React, { useState } from 'react'
import { describe, it, expect, vi, beforeEach } from 'vitest'
import { render, waitFor, act, fireEvent } from '@testing-library/react'
import type { Editor } from '@tiptap/react'
import { InlineMentionEditor } from '../InlineMentionEditor'
import type { ChatContentNode } from '@/types'

function ControlledHost({
  editorRef,
  injectRef,
}: {
  editorRef: React.MutableRefObject<Editor | null>
  injectRef: React.MutableRefObject<
    ((nodes: ChatContentNode[], value: string) => void) | null
  >
}) {
  const [value, setValue] = useState('')
  const [nodes, setNodes] = useState<ChatContentNode[]>([])
  injectRef.current = (nextNodes, nextValue) => {
    setNodes(nextNodes)
    setValue(nextValue)
  }
  return (
    <InlineMentionEditor
      value={value}
      contentNodes={nodes}
      editorRef={editorRef}
      onPayloadChange={(p) => {
        setValue(p.message)
        setNodes(p.contentNodes)
      }}
      onSuggestionStart={vi.fn()}
      onSuggestionUpdate={vi.fn()}
      onSuggestionExit={vi.fn()}
    />
  )
}

describe('InlineMentionEditor caret placement on pointer click', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('does not snap mid-text caret or selection to end when clicking inside ProseMirror', async () => {
    const editorRef: React.MutableRefObject<Editor | null> = { current: null }
    const injectRef: React.MutableRefObject<
      ((nodes: ChatContentNode[], value: string) => void) | null
    > = { current: null }

    const { container } = render(
      <ControlledHost editorRef={editorRef} injectRef={injectRef} />,
    )

    await waitFor(() => expect(editorRef.current).toBeTruthy())
    const editor = editorRef.current!

    await act(async () => {
      injectRef.current?.([{ kind: 'text', text: 'hello world' }], 'hello world')
    })
    await waitFor(() =>
      expect(container.querySelector('.ProseMirror')?.textContent).toContain('hello world'),
    )

    const pEl = container.querySelector('.ProseMirror p')!

    // Simulate placing caret in the middle of text followed by browser click event bubbling
    await act(async () => {
      editor.commands.setTextSelection(4)
      fireEvent.click(pEl)
    })

    expect(editor.state.selection.from).toBe(4)
    expect(editor.state.selection.to).toBe(4)

    // Non-empty drag selection finishing on outer wrapper is also preserved
    const wrapperEl = container.firstElementChild as HTMLElement
    await act(async () => {
      editor.commands.setTextSelection({ from: 2, to: 6 })
      fireEvent.click(wrapperEl)
    })

    expect(editor.state.selection.from).toBe(2)
    expect(editor.state.selection.to).toBe(6)

    // Clicking empty outer wrapper with a collapsed caret focuses at the end
    await act(async () => {
      editor.commands.setTextSelection(3)
      fireEvent.click(wrapperEl)
    })

    expect(editor.state.selection.from).toBe('hello world'.length + 1)
    expect(editor.state.selection.empty).toBe(true)
  })
})
