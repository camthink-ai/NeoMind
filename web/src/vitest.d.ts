/// <reference types="vitest/globals" />

declare global {
  namespace Vi {
    interface FetchMock {
      mockClear(): void
    }
  }

  function fetch(input: RequestInfo | URL, init?: RequestInit): Promise<Response>
}
