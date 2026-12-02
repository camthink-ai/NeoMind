import { describe, it, expect, vi } from 'vitest'
import { render, screen, fireEvent } from '@testing-library/react'
import { MediaLightbox } from '../MediaLightbox'
import { ZoomableImage } from '../ZoomableImage'

describe('MediaLightbox & ZoomableImage', () => {
  it('renders via global portal outside container, handles zoom controls, keyboard shortcuts, download callback, and capture-phase Escape', () => {
    const onClose = vi.fn()
    const onDownload = vi.fn()
    const outerEscapeSpy = vi.fn()
    const onOuterKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') outerEscapeSpy(e)
    }
    window.addEventListener('keydown', onOuterKey)

    try {
      const { container } = render(
        <div style={{ transform: 'translate3d(0,0,0)' }}>
          <MediaLightbox
            open={true}
            onClose={onClose}
            src="https://example.com/cam.jpg"
            title="Front Gate Camera"
            subtitle="2026-12-02 10:30"
            onDownload={onDownload}
          />
        </div>
      )

      // Escapes transformed container via getPortalRoot()
      expect(container.querySelector('[data-media-lightbox="true"]')).toBeNull()
      const dialog = document.querySelector('[data-media-lightbox="true"]') as HTMLElement | null
      expect(dialog).not.toBeNull()
      expect(dialog?.getAttribute('role')).toBe('dialog')
      expect(dialog?.getAttribute('data-state')).toBe('open')
      expect(screen.getByText('Front Gate Camera')).toBeInTheDocument()
      expect(screen.getByText('2026-12-02 10:30')).toBeInTheDocument()

      // Zoom controls + keyboard +/-/0 + image click toggle
      expect(document.querySelector('[data-lightbox-zoom]')?.textContent).toBe('100%')
      fireEvent.click(screen.getByLabelText('Zoom in'))
      expect(document.querySelector('[data-lightbox-zoom]')?.textContent).toBe('150%')
      fireEvent.keyDown(window, { key: '+' })
      expect(document.querySelector('[data-lightbox-zoom]')?.textContent).toBe('200%')
      fireEvent.click(screen.getByLabelText('Zoom out'))
      expect(document.querySelector('[data-lightbox-zoom]')?.textContent).toBe('150%')
      fireEvent.click(document.querySelector('[data-lightbox-zoom]')!)
      expect(document.querySelector('[data-lightbox-zoom]')?.textContent).toBe('100%')

      const img = dialog!.querySelector('img')!
      fireEvent.click(img)
      expect(document.querySelector('[data-lightbox-zoom]')?.textContent).toBe('200%')
      fireEvent.keyDown(window, { key: '0' })
      expect(document.querySelector('[data-lightbox-zoom]')?.textContent).toBe('100%')

      // Download action invokes custom callback when provided
      fireEvent.click(screen.getByLabelText('download'))
      expect(onDownload).toHaveBeenCalledTimes(1)

      // Capture-phase Escape closes lightbox without propagating Escape to underlying dialogs/windows
      fireEvent.keyDown(document.body, { key: 'Escape' })
      expect(onClose).toHaveBeenCalledTimes(1)
      expect(outerEscapeSpy).not.toHaveBeenCalled()
    } finally {
      window.removeEventListener('keydown', onOuterKey)
    }
  })

  it('uses MediaLightbox portal preview when clicking ZoomableImage thumbnails', () => {
    render(<ZoomableImage src="https://example.com/photo.png" alt="Sample Snapshot" />)
    expect(document.querySelector('[data-media-lightbox="true"]')).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: 'Sample Snapshot' }))
    const lightbox = document.querySelector('[data-media-lightbox="true"]')
    expect(lightbox).not.toBeNull()
    expect(lightbox?.textContent).toContain('Sample Snapshot')

    const downloadLink = lightbox?.querySelector('a[download]') as HTMLAnchorElement | null
    expect(downloadLink).not.toBeNull()
    expect(downloadLink?.getAttribute('href')).toBe('https://example.com/photo.png')

    fireEvent.click(screen.getByLabelText('close'))
    expect(document.querySelector('[data-media-lightbox="true"]')).toBeNull()
  })
})
