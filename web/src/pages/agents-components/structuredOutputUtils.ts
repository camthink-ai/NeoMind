/**
 * Compute approximate visual character width treating non-ASCII characters
 * (e.g. CJK) as width 2 so long-value stacking triggers accurately.
 */
export function visualCharWidth(text: string): number {
  let width = 0
  for (const ch of text) {
    width += ch.charCodeAt(0) > 0x7f ? 2 : 1
  }
  return width
}
