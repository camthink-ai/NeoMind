/**
 * Dashboard Screenshot Utilities
 *
 * Client-side DOM-to-PNG capture (lazy-loaded `modern-screenshot`),
 * filename sanitization, browser download, and clipboard image copy.
 */

export interface CaptureDashboardOptions {
  pixelRatio?: number
  maxWidth?: number
}

function isTransparentColor(color: string | null | undefined): boolean {
  if (!color) return true
  const normalized = color.trim().toLowerCase()
  return (
    normalized === 'transparent' ||
    normalized === 'rgba(0, 0, 0, 0)' ||
    normalized === 'rgba(0,0,0,0)'
  )
}

function resolveCaptureBackground(element: HTMLElement): string {
  if (typeof window !== 'undefined' && typeof document !== 'undefined') {
    for (const candidate of [element, document.body, document.documentElement]) {
      if (!candidate) continue
      const bg = window.getComputedStyle(candidate).backgroundColor
      if (!isTransparentColor(bg)) {
        return bg
      }
    }
    if (document.documentElement.classList.contains('dark')) {
      return '#09090b'
    }
  }
  return '#ffffff'
}

function shouldIncludeNode(node: Node): boolean {
  if (!(node instanceof Element)) return true
  if (node.getAttribute('data-screenshot-ignore') === 'true') {
    return false
  }
  if (node.classList?.contains('react-resizable-handle')) {
    return false
  }
  return true
}

function scaleDownDataUrl(dataUrl: string, maxWidth: number): Promise<string> {
  return new Promise((resolve) => {
    const img = new Image()
    img.onload = () => {
      if (img.width <= maxWidth || img.width === 0 || img.height === 0) {
        resolve(dataUrl)
        return
      }
      const targetHeight = Math.max(1, Math.round((img.height * maxWidth) / img.width))
      const canvas = document.createElement('canvas')
      canvas.width = maxWidth
      canvas.height = targetHeight
      const ctx = canvas.getContext('2d')
      if (!ctx) {
        resolve(dataUrl)
        return
      }
      ctx.drawImage(img, 0, 0, maxWidth, targetHeight)
      resolve(canvas.toDataURL('image/png'))
    }
    img.onerror = () => resolve(dataUrl)
    img.src = dataUrl
  })
}

export async function captureDashboardElement(
  element: HTMLElement,
  options?: CaptureDashboardOptions,
): Promise<string> {
  const { domToPng } = await import('modern-screenshot')
  const scale = options?.pixelRatio ?? Math.min(window.devicePixelRatio || 2, 2)
  const backgroundColor = resolveCaptureBackground(element)

  const pngDataUrl = await domToPng(element, {
    scale,
    backgroundColor,
    filter: shouldIncludeNode,
  })

  if (options?.maxWidth && options.maxWidth > 0) {
    return scaleDownDataUrl(pngDataUrl, options.maxWidth)
  }
  return pngDataUrl
}

function formatTimestampCompact(date: Date): string {
  const pad = (n: number) => String(n).padStart(2, '0')
  const yyyy = date.getFullYear()
  const mm = pad(date.getMonth() + 1)
  const dd = pad(date.getDate())
  const hh = pad(date.getHours())
  const mi = pad(date.getMinutes())
  const ss = pad(date.getSeconds())
  return `${yyyy}${mm}${dd}-${hh}${mi}${ss}`
}

export function buildScreenshotFilename(dashboardName?: string, now: Date = new Date()): string {
  const cleaned = (dashboardName ?? '')
    .trim()
    .replace(/[^\p{L}\p{N}_-]+/gu, '-')
    .replace(/^-+|-+$/g, '')
  const slug = cleaned || 'snapshot'
  return `neomind-dashboard-${slug}-${formatTimestampCompact(now)}.png`
}

export function downloadDataUrl(dataUrl: string, filename: string): void {
  const link = document.createElement('a')
  link.href = dataUrl
  link.download = filename
  link.style.display = 'none'
  document.body.appendChild(link)
  try {
    link.click()
  } finally {
    document.body.removeChild(link)
  }
}

function dataUrlToPngBlob(dataUrl: string): Blob {
  const commaIdx = dataUrl.indexOf(',')
  const base64 = commaIdx >= 0 ? dataUrl.slice(commaIdx + 1) : dataUrl
  const binary = atob(base64)
  const bytes = new Uint8Array(binary.length)
  for (let i = 0; i < binary.length; i++) {
    bytes[i] = binary.charCodeAt(i)
  }
  return new Blob([bytes], { type: 'image/png' })
}

export async function copyDataUrlToClipboard(dataUrl: string): Promise<boolean> {
  if (
    typeof navigator === 'undefined' ||
    !navigator.clipboard ||
    typeof navigator.clipboard.write !== 'function' ||
    typeof ClipboardItem === 'undefined'
  ) {
    return false
  }
  try {
    const blob = dataUrlToPngBlob(dataUrl)
    await navigator.clipboard.write([new ClipboardItem({ 'image/png': blob })])
    return true
  } catch {
    return false
  }
}
