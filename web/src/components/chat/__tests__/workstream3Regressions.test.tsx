import { describe, it, expect, vi, afterEach } from "vitest"
import { render, screen, fireEvent, cleanup, waitFor } from "@testing-library/react"
import { getLatestOutputLine } from "../backgroundTaskUtils"
import { downloadImage } from "@/lib/downloadImage"
import { ZoomableImage } from "@/components/shared/ZoomableImage"

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, opts?: Record<string, unknown>) =>
      (typeof opts?.defaultValue === "string" ? opts.defaultValue : key),
  }),
}))

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
})

describe("workstream3 regressions", () => {
  it("getLatestOutputLine extracts the final segment after carriage-return progress overwrites", () => {
    expect(getLatestOutputLine("step 1\n10%\r50%\r100% done")).toBe("100% done")
    expect(getLatestOutputLine("loading...\rready\n\r\n")).toBe("ready")
  })

  it("downloadImage fetches cross-origin HTTP URLs into a blob URL instead of navigating", async () => {
    const blob = new Blob(["png"], { type: "image/png" })
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(blob, { status: 200 }),
    )
    const origCreate = URL.createObjectURL
    const origRevoke = URL.revokeObjectURL
    const createObjSpy = vi.fn(() => "blob:http://localhost/1")
    const revokeObjSpy = vi.fn()
    Object.defineProperty(URL, "createObjectURL", { configurable: true, writable: true, value: createObjSpy })
    Object.defineProperty(URL, "revokeObjectURL", { configurable: true, writable: true, value: revokeObjSpy })
    const clickSpy = vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {})

    try {
      await downloadImage("http://127.0.0.1:9375/api/images/cat.png", "cat.png")
      expect(fetchSpy).toHaveBeenCalledWith("http://127.0.0.1:9375/api/images/cat.png")
      expect(createObjSpy).toHaveBeenCalled()
      expect(clickSpy).toHaveBeenCalled()
    } finally {
      if (origCreate) {
        Object.defineProperty(URL, "createObjectURL", { configurable: true, writable: true, value: origCreate })
      } else {
        delete (URL as unknown as Record<string, unknown>).createObjectURL
      }
      if (origRevoke) {
        Object.defineProperty(URL, "revokeObjectURL", { configurable: true, writable: true, value: origRevoke })
      } else {
        delete (URL as unknown as Record<string, unknown>).revokeObjectURL
      }
    }
  })

  it("ZoomableImage shows broken-image fallback on error and resets when src changes", async () => {
    const { rerender } = render(
      <ZoomableImage src="/api/images/missing.png" alt="Missing photo" />,
    )
    const img = screen.getByAltText("Missing photo")
    fireEvent.error(img)

    expect(screen.getByRole("img", { name: "Missing photo" })).toBeInTheDocument()
    expect(screen.queryByRole("button")).toBeNull()

    rerender(<ZoomableImage src="/api/images/recovered.png" alt="Recovered photo" />)
    await waitFor(() => {
      expect(screen.getByAltText("Recovered photo")).toHaveAttribute(
        "src",
        "/api/images/recovered.png",
      )
    })
  })
})
