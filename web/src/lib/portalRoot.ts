// Get portal root element for dialogs/popovers
export function getPortalRoot(): HTMLElement {
  const dialogRoot = document.getElementById('dialog-root')
  if (dialogRoot) {
    return dialogRoot
  }
  return document.body
}

// Clean up portal content (utility function)
export function cleanupPortalContent(): void {
  // Portal content is automatically cleaned up by React
}
