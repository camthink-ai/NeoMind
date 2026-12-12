import { useState, useEffect, useRef, useCallback } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Database } from 'lucide-react'
import { api } from '@/lib/api'
import { fetchCache } from '@/lib/utils/async'
import { useErrorHandler } from '@/hooks/useErrorHandler'
import { DeviceTransformsDialog } from './DeviceTransformsDialog'

interface TransformsBadgeProps {
  deviceId?: string
  deviceTypeId?: string
  /** Pre-computed count from parent (useTransformCounts). When provided, skips self-fetch. */
  count?: number
  /** Parent refresh callback — called after dialog edits so the parent re-fetches counts. */
  onRefresh?: () => void
}

export function TransformsBadge({ deviceId, deviceTypeId, count: countProp, onRefresh }: TransformsBadgeProps) {
  const { handleError } = useErrorHandler()
  const handleErrorRef = useRef(handleError)
  handleErrorRef.current = handleError
  const [localCount, setLocalCount] = useState(0)
  const [dialogOpen, setDialogOpen] = useState(false)
  const [loading, setLoading] = useState(false)
  const mountedRef = useRef(true)

  // Only self-fetch when parent doesn't provide a count (standalone usage)
  const hasCountProp = countProp !== undefined

  const fetchTransformCount = useCallback(async () => {
    if (hasCountProp) return

    // Use shared cache key — all TransformsBadge instances share one endpoint
    const cacheKey = 'transforms-list'
    if (!fetchCache.shouldFetch(cacheKey)) return

    fetchCache.markFetching(cacheKey)
    setLoading(true)
    try {
      const result = await api.listTransforms()
      if (!mountedRef.current) return

      let filtered = result.transforms || []

      if (deviceId) {
        filtered = filtered.filter((tr) =>
          typeof tr.scope === 'object' && 'device' in tr.scope && tr.scope.device === deviceId
        )
      } else if (deviceTypeId) {
        filtered = filtered.filter((tr) =>
          typeof tr.scope === 'object' && 'device_type' in tr.scope && tr.scope.device_type === deviceTypeId
        )
      }

      setLocalCount(filtered.length)
      fetchCache.markFetched(cacheKey)
    } catch (error) {
      fetchCache.invalidate('transforms-list')
      handleErrorRef.current(error, { operation: 'Fetch transform count', showToast: false })
    } finally {
      if (mountedRef.current) setLoading(false)
    }
  }, [deviceId, deviceTypeId, hasCountProp])

  useEffect(() => {
    mountedRef.current = true
    fetchTransformCount()
    return () => { mountedRef.current = false }
  }, [fetchTransformCount])

  const handleRefresh = () => {
    onRefresh?.()
    if (!hasCountProp) {
      fetchCache.invalidate('transforms-list')
      fetchTransformCount()
    }
  }

  const count = hasCountProp ? countProp! : localCount

  if (loading) {
    return <Badge variant="outline" className="text-xs">...</Badge>
  }

  // Zero transforms: plain dimmed count — an action-styled pill for "0" is
  // visual noise in the table.
  if (count === 0) {
    return (
      <span className="inline-flex items-center h-7 px-2 text-xs leading-none text-muted-foreground opacity-60 tabular-nums">
        <Database className="h-3.5 w-3.5 mr-1 opacity-50" />0
      </span>
    )
  }

  return (
    <>
      <Button
        variant="ghost"
        size="sm"
        className="h-7 px-2 sm:h-7"
        onClick={(e) => { e.stopPropagation(); setDialogOpen(true) }}
      >
        <Database className="h-4 w-4 mr-1 text-accent-purple" />
        {/* Plain count — the ghost button already carries the affordance;
            an outlined chip inside it doubles the chrome. */}
        <span className="text-xs tabular-nums">{count}</span>
      </Button>

      {/* Only mount the dialog when open to avoid N×3 API calls on page load */}
      {dialogOpen && (
        <DeviceTransformsDialog
          open={dialogOpen}
          onOpenChange={(open) => {
            setDialogOpen(open)
            if (!open) handleRefresh()
          }}
          deviceId={deviceId}
          deviceTypeId={deviceTypeId}
          onTransformCreated={handleRefresh}
        />
      )}
    </>
  )
}
