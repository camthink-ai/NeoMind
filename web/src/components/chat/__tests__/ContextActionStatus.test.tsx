import { describe, it, expect } from 'vitest'
import { render } from '@testing-library/react'
import { ContextActionStatus } from '../ContextActionStatus'

describe('ContextActionStatus', () => {
  it('renders nothing when action is null or undefined', () => {
    const { container, rerender } = render(<ContextActionStatus action={null} />)
    expect(container.firstChild).toBeNull()

    rerender(<ContextActionStatus action={undefined} />)
    expect(container.firstChild).toBeNull()
  })

  it('renders running compacting status above the composer', () => {
    render(<ContextActionStatus action={{ phase: 'running' }} />)
    const status = document.querySelector('[data-context-action="running"]')
    expect(status).toBeTruthy()
    expect(status!.textContent).toMatch(/Compacting|压缩|context\.compacting/i)
  })

  it('renders done (with and without summarizedCount) and failed statuses', () => {
    const { rerender } = render(
      <ContextActionStatus action={{ phase: 'done', summarizedCount: 8 }} />,
    )
    const doneWithCount = document.querySelector('[data-context-action="done"]')
    expect(doneWithCount).toBeTruthy()
    expect(doneWithCount!.textContent).toMatch(/8|compactDone/i)

    rerender(<ContextActionStatus action={{ phase: 'done', summarizedCount: 0 }} />)
    const doneNothing = document.querySelector('[data-context-action="done"]')
    expect(doneNothing).toBeTruthy()
    expect(doneNothing!.textContent).toMatch(/Nothing|暂无|compactNothing/i)

    rerender(<ContextActionStatus action={{ phase: 'failed' }} />)
    const failed = document.querySelector('[data-context-action="failed"]')
    expect(failed).toBeTruthy()
    expect(failed!.textContent).toMatch(/failed|失败|compactFailed/i)
  })
})
