/**
 * Download an image URL or data/blob URL safely without navigating the current
 * webview away on cross-origin HTTP URLs (critical in Tauri WKWebView where
 * `<a download>` on a cross-origin URL navigates the app frame directly).
 */
export async function downloadImage(src: string, filename: string): Promise<void> {
  if (!src) return
  const safeName = filename || "image"

  const triggerDownloadHref = (href: string) => {
    const a = document.createElement("a")
    a.href = href
    a.download = safeName
    a.rel = "noopener noreferrer"
    document.body.appendChild(a)
    a.click()
    a.remove()
  }

  if (src.startsWith("data:") || src.startsWith("blob:")) {
    triggerDownloadHref(src)
    return
  }

  try {
    const res = await fetch(src)
    if (!res.ok) {
      throw new Error(`HTTP ${res.status}`)
    }
    const blob = await res.blob()
    if (typeof URL.createObjectURL !== "function") {
      throw new Error("createObjectURL unavailable")
    }
    const objectUrl = URL.createObjectURL(blob)
    try {
      triggerDownloadHref(objectUrl)
    } finally {
      window.setTimeout(() => URL.revokeObjectURL(objectUrl), 1000)
    }
  } catch {
    window.open(src, "_blank", "noopener,noreferrer")
  }
}
