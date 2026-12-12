import { useCallback, useMemo, useState } from 'react'
import { useIsMobile } from '@/hooks/useMobile'

export const DEFAULT_PAGE_SIZE = 10

export interface UsePaginatedStateOptions {
  pageSize?: number
  initialPage?: number
}

export function usePaginatedState<T>(
  items: T[],
  options: UsePaginatedStateOptions = {},
) {
  const { pageSize = DEFAULT_PAGE_SIZE, initialPage = 1 } = options
  const [page, setPage] = useState(initialPage)
  const isMobile = useIsMobile()

  const paginatedItems = useMemo(() => {
    if (isMobile) {
      return items
    }
    const start = (page - 1) * pageSize
    return items.slice(start, start + pageSize)
  }, [items, page, pageSize, isMobile])

  const totalPages = Math.ceil(items.length / pageSize)
  const hasMore = page < totalPages

  const nextPage = useCallback(() => {
    setPage((p) => p + 1)
  }, [])

  const resetPage = useCallback(() => {
    setPage(1)
  }, [])

  return {
    page,
    setPage,
    nextPage,
    resetPage,
    paginatedItems,
    totalPages,
    hasMore,
    isMobile,
    visibleItems: isMobile ? items : paginatedItems,
  }
}
