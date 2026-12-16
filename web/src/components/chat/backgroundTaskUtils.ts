/** Extract the last non-empty trimmed line (handling `\r` progress overwrites) in O(last line). */
export function getLatestOutputLine(outputTail?: string): string | null {
  if (!outputTail) return null
  let end = outputTail.length
  while (end > 0) {
    const nl = outputTail.lastIndexOf("\n", end - 1)
    const line = (nl === -1 ? outputTail.slice(0, end) : outputTail.slice(nl + 1, end))
    let crEnd = line.length
    while (crEnd > 0) {
      const cr = line.lastIndexOf("\r", crEnd - 1)
      const seg = (cr === -1 ? line.slice(0, crEnd) : line.slice(cr + 1, crEnd)).trim()
      if (seg) return seg
      if (cr === -1) break
      crEnd = cr
    }
    if (nl === -1) break
    end = nl
  }
  return null
}
