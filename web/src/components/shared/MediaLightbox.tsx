/**
 * MediaLightbox - Unified portal-based fullscreen viewer for images and videos.
 *
 * Escapes CSS-transform ancestor containers via `getPortalRoot()`, provides
 * consistent dark frosted chrome, zoom controls (+/-/reset/double-step click),
 * download action, and capture-phase Escape handling so nested dialogs underneath
 * stay open when dismissing the lightbox.
 */

import { useState, useEffect, type ReactNode } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import { ZoomIn, ZoomOut, Download, X, Image as ImageIcon, ImageOff, Video } from 'lucide-react'
import { cn } from '@/lib/utils'
import { getPortalRoot } from '@/lib/portalRoot'
import { downloadImage } from '@/lib/downloadImage'

export interface MediaLightboxProps {
  open: boolean
  onClose: () => void
  src?: string | null
  alt?: string
  kind?: 'image' | 'video'
  title?: string
  subtitle?: string
  icon?: ReactNode
  downloadable?: boolean
  downloadName?: string
  onDownload?: () => void
  rootProps?: Record<string, string | undefined>
}

export function MediaLightbox({
  open,
  onClose,
  src,
  alt,
  kind = 'image',
  title,
  subtitle,
  icon,
  downloadable = true,
  downloadName,
  onDownload,
  rootProps,
}: MediaLightboxProps) {
  const { t } = useTranslation('common')
  const [zoom, setZoom] = useState(1)
  const [imageError, setImageError] = useState(false)

  useEffect(() => {
    setZoom(1)
    setImageError(false)
  }, [open, src])

  useEffect(() => {
    if (!open || !src) return
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        if (typeof e.stopImmediatePropagation === 'function') {
          e.stopImmediatePropagation()
        }
        onClose()
        return
      }

      if (kind !== 'image') return
      if (e.key === '+' || e.key === '=') {
        e.preventDefault()
        setZoom((z) => Math.min(3, Math.round((z + 0.5) * 10) / 10))
      } else if (e.key === '-') {
        e.preventDefault()
        setZoom((z) => Math.max(1, Math.round((z - 0.5) * 10) / 10))
      } else if (e.key === '0') {
        e.preventDefault()
        setZoom(1)
      }
    }

    window.addEventListener('keydown', onKeyDown, true)
    return () => window.removeEventListener('keydown', onKeyDown, true)
  }, [open, src, kind, onClose])

  if (!open || !src) return null

  const resolvedIcon =
    icon ??
    (kind === 'video' ? (
      <Video className="h-4 w-4 text-primary shrink-0" />
    ) : (
      <ImageIcon className="h-4 w-4 text-primary shrink-0" />
    ))

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-label={title || alt || t('close')}
      data-state="open"
      data-media-lightbox="true"
      {...rootProps}
      className="fixed inset-0 z-[120] bg-black/85 backdrop-blur-sm flex flex-col"
      onClick={onClose}
    >
      {/* Top chrome bar */}
      <div
        className="flex items-center justify-between gap-3 px-4 py-3 shrink-0 text-white border-b border-white/10"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 min-w-0">
          {resolvedIcon}
          {title && <span className="text-sm font-medium truncate">{title}</span>}
          {subtitle && (
            <span className="text-xs text-white/70 truncate shrink-0 max-w-[40vw]">{subtitle}</span>
          )}
        </div>

        <div className="flex items-center gap-1.5 shrink-0">
          {kind === 'image' && (
            <>
              <button
                type="button"
                aria-label="Zoom out"
                disabled={zoom <= 1}
                onClick={() => setZoom((z) => Math.max(1, Math.round((z - 0.5) * 10) / 10))}
                className="h-8 w-8 rounded-lg bg-white/10 hover:bg-white/20 disabled:opacity-40 disabled:cursor-not-allowed inline-flex items-center justify-center transition-colors"
              >
                <ZoomOut className="h-4 w-4" />
              </button>
              <button
                type="button"
                data-lightbox-zoom
                onClick={() => setZoom(1)}
                className="h-8 px-2.5 rounded-lg bg-white/10 hover:bg-white/20 text-xs font-medium tabular-nums inline-flex items-center justify-center transition-colors"
              >
                {Math.round(zoom * 100)}%
              </button>
              <button
                type="button"
                aria-label="Zoom in"
                disabled={zoom >= 3}
                onClick={() => setZoom((z) => Math.min(3, Math.round((z + 0.5) * 10) / 10))}
                className="h-8 w-8 rounded-lg bg-white/10 hover:bg-white/20 disabled:opacity-40 disabled:cursor-not-allowed inline-flex items-center justify-center transition-colors"
              >
                <ZoomIn className="h-4 w-4" />
              </button>
              {downloadable !== false &&
                (onDownload ? (
                  <button
                    type="button"
                    onClick={onDownload}
                    aria-label={t('download')}
                    className="h-8 w-8 rounded-lg bg-white/10 hover:bg-white/20 inline-flex items-center justify-center transition-colors"
                  >
                    <Download className="h-4 w-4" />
                  </button>
                ) : (
                  <button
                    type="button"
                    onClick={() => void downloadImage(src, downloadName || 'image')}
                    aria-label={t('download')}
                    className="h-8 w-8 rounded-lg bg-white/10 hover:bg-white/20 inline-flex items-center justify-center transition-colors"
                  >
                    <Download className="h-4 w-4" />
                  </button>
                ))}
            </>
          )}
          <button
            type="button"
            onClick={onClose}
            className="h-8 w-8 rounded-lg bg-white/10 hover:bg-white/20 text-white inline-flex items-center justify-center transition-colors"
            aria-label={t('close')}
          >
            <X className="h-4 w-4" />
          </button>
        </div>
      </div>

      {/* Scrollable centered media stage */}
      <div className="flex-1 min-h-0 overflow-auto flex p-4" onClick={onClose}>
        <div className="m-auto" onClick={(e) => e.stopPropagation()}>
          {kind === 'video' ? (
            <video
              src={src}
              controls
              autoPlay
              className="max-w-[92vw] max-h-[82vh] rounded-lg object-contain shadow-2xl"
            />
          ) : imageError ? (
            <div className="flex flex-col items-center justify-center gap-2 rounded-lg border border-white/15 bg-black/40 px-8 py-10 text-sm text-white/80">
              <ImageOff className="h-8 w-8 opacity-75" aria-hidden="true" />
              <span>{alt || title || t('imageUnavailable')}</span>
            </div>
          ) : (
            <img
              src={src}
              alt={alt ?? title ?? ''}
              onClick={() => setZoom((z) => (z > 1 ? 1 : 2))}
              onError={() => setImageError(true)}
              className={cn(
                'rounded-lg shadow-2xl select-none transition-all duration-150',
                zoom > 1
                  ? 'cursor-zoom-out max-w-none'
                  : 'max-w-[92vw] max-h-[82vh] object-contain cursor-zoom-in',
              )}
              style={
                zoom > 1 ? { width: `${Math.round(zoom * 72)}vw`, height: 'auto' } : undefined
              }
            />
          )}
        </div>
      </div>
    </div>,
    getPortalRoot(),
  )
}
