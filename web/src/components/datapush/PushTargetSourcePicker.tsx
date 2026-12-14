import { useTranslation } from 'react-i18next'
import {
  Server,
  Puzzle,
  Workflow,
  Activity,
  Sparkles,
  Search,
  X,
  Loader2,
  ChevronRight,
  ChevronDown,
} from 'lucide-react'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Checkbox } from '@/components/ui/checkbox'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/utils'
import { textMini, textNano } from '@/design-system/tokens/typography'
import type { UnifiedDataSourceInfo } from '@/types'

const SOURCE_TYPE_ICONS: Record<string, typeof Server> = {
  device: Server,
  extension: Puzzle,
  transform: Workflow,
  system: Activity,
  ai: Sparkles,
}

const SOURCE_TYPE_KEYS: Record<string, string> = {
  device: 'common:dataPush.sourceTypeDevice',
  extension: 'common:dataPush.sourceTypeExtension',
  transform: 'common:dataPush.sourceTypeTransform',
  system: 'common:dataPush.sourceTypeSystem',
  ai: 'common:dataPush.sourceTypeAi',
}

export interface PushTargetSourcePickerProps {
  isMobile: boolean
  sourcesLoading: boolean
  groupedSources: Map<string, UnifiedDataSourceInfo[]>
  selectedSources: Set<string>
  selectedSourcesList: UnifiedDataSourceInfo[]
  sourceSearch: string
  setSourceSearch: (v: string) => void
  expandedGroups: Set<string>
  toggleGroupExpand: (key: string) => void
  toggleGroup: (sourceKey: string) => void
  toggleSource: (id: string) => void
  clearAll: () => void
  showAdvanced: boolean
  setShowAdvanced: (v: boolean) => void
  manualPatterns: string
  setManualPatterns: (v: string) => void
}

export function PushTargetSourcePicker(props: PushTargetSourcePickerProps) {
  const { t } = useTranslation()
  const {
    isMobile,
    sourcesLoading,
    groupedSources,
    selectedSources,
    selectedSourcesList,
    sourceSearch,
    setSourceSearch,
    expandedGroups,
    toggleGroupExpand,
    toggleGroup,
    toggleSource,
    clearAll,
    showAdvanced,
    setShowAdvanced,
    manualPatterns,
    setManualPatterns,
  } = props

  const fieldCls = isMobile ? 'h-11 text-base' : 'h-9 text-sm'

  return (
    <section className="flex flex-col overflow-hidden rounded-xl border border-border bg-card lg:sticky lg:top-0 lg:max-h-[calc(100vh-11rem)]">
      {/* Header + Search */}
      <div className="shrink-0 space-y-3 border-b border-border p-4 sm:px-5">
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-2">
            <Label className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
              {t('common:dataPush.sourcePicker', 'Data Source Selection')}
            </Label>
            {selectedSourcesList.length > 0 && (
              <Badge variant="secondary" className={cn(textNano, 'h-5 px-1.5 font-mono tabular-nums')}>
                {selectedSourcesList.length}
              </Badge>
            )}
          </div>
          {selectedSources.size > 0 && (
            <Button
              type="button"
              variant="ghost"
              size="xs"
              className="h-6 px-2 text-xs text-muted-foreground hover:text-foreground"
              onClick={clearAll}
            >
              {t('common:dataPush.deselectAllFields')}
            </Button>
          )}
        </div>

        <p className={cn(textMini, 'text-muted-foreground')}>
          {t('common:dataPush.sourcePickerDesc')}
        </p>

        <div className="relative">
          <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            value={sourceSearch}
            onChange={(e) => setSourceSearch(e.target.value)}
            placeholder={t('common:dataPush.sourceSearch')}
            className={cn('pl-9', fieldCls)}
          />
        </div>
      </div>

      {/* Scrollable tree */}
      <div className="min-h-[200px] max-h-[420px] flex-1 overflow-y-auto divide-y divide-border lg:max-h-none">
        {sourcesLoading ? (
          <div className="flex items-center justify-center py-10 text-sm text-muted-foreground">
            <Loader2 className="mr-2 h-4 w-4 animate-spin" />
            {t('common:dataPush.sourceLoading')}
          </div>
        ) : groupedSources.size === 0 ? (
          <div className="flex items-center justify-center py-10 text-sm text-muted-foreground">
            {t('common:dataPush.sourceEmpty')}
          </div>
        ) : (
          Array.from(groupedSources.entries()).map(([sourceType, items]) => {
            const TypeIcon = SOURCE_TYPE_ICONS[sourceType] || Activity
            const typeExpanded = expandedGroups.has(sourceType)
            const selectedInType = items.filter((s) => selectedSources.has(s.id)).length

            const subGroups = new Map<string, UnifiedDataSourceInfo[]>()
            for (const item of items) {
              const key = `${item.source_type}:${item.source_name}`
              const list = subGroups.get(key) || []
              list.push(item)
              subGroups.set(key, list)
            }

            return (
              <div key={sourceType}>
                <button
                  type="button"
                  onClick={() => toggleGroupExpand(sourceType)}
                  className="flex w-full items-center gap-2.5 px-4 py-2.5 text-left transition-colors hover:bg-muted/40"
                >
                  {typeExpanded ? (
                    <ChevronDown className="h-4 w-4 shrink-0 text-muted-foreground" />
                  ) : (
                    <ChevronRight className="h-4 w-4 shrink-0 text-muted-foreground" />
                  )}
                  <div className="flex h-6 w-6 shrink-0 items-center justify-center rounded-md bg-muted text-muted-foreground">
                    <TypeIcon className="h-3.5 w-3.5" />
                  </div>
                  <span className="truncate text-sm font-medium">
                    {t(SOURCE_TYPE_KEYS[sourceType] || sourceType)}
                  </span>
                  <span className={cn(textMini, 'ml-auto shrink-0 font-mono tabular-nums text-muted-foreground')}>
                    {selectedInType > 0
                      ? t('common:dataPush.sourceSelected', {
                          count: `${selectedInType}/${items.length}`,
                        })
                      : items.length}
                  </span>
                </button>

                {typeExpanded && (
                  <div className="border-t border-border bg-muted/15 pl-5">
                    {Array.from(subGroups.entries()).map(([sourceKey, sourceItems]) => {
                      const subExpanded = expandedGroups.has(sourceKey)
                      const selectedCount = sourceItems.filter((s) =>
                        selectedSources.has(s.id),
                      ).length
                      const allSelected = selectedCount === sourceItems.length
                      const someSelected = selectedCount > 0
                      const displayName = sourceItems[0]?.source_display_name || sourceKey

                      return (
                        <div key={sourceKey} className="border-t first:border-t-0 border-border">
                          <div
                            className={cn(
                              'flex items-center transition-colors',
                              someSelected && 'bg-muted/40',
                            )}
                          >
                            <label className="flex min-w-0 flex-1 cursor-pointer items-center gap-2.5 px-3 py-2 hover:bg-muted/40">
                              <Checkbox
                                checked={allSelected}
                                onCheckedChange={() => toggleGroup(sourceKey)}
                              />
                              <span className="truncate text-sm font-medium">{displayName}</span>
                              {someSelected && (
                                <Badge
                                  variant="secondary"
                                  className={cn(textNano, 'h-4 px-1.5 font-mono tabular-nums shrink-0')}
                                >
                                  {selectedCount}
                                </Badge>
                              )}
                            </label>
                            <button
                              type="button"
                              onClick={() => toggleGroupExpand(sourceKey)}
                              className="mr-1.5 inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                              aria-label={subExpanded ? 'Collapse' : 'Expand'}
                            >
                              {subExpanded ? (
                                <ChevronDown className="h-4 w-4" />
                              ) : (
                                <ChevronRight className="h-4 w-4" />
                              )}
                            </button>
                          </div>

                          {subExpanded && (
                            <div className="space-y-0.5 border-t border-border/60 py-1.5 pl-8 pr-3">
                              {sourceItems.map((src) => {
                                const isChecked = selectedSources.has(src.id)
                                return (
                                  <label
                                    key={src.id}
                                    className={cn(
                                      'flex w-full cursor-pointer items-center gap-2 rounded-md px-2 py-1.5 text-left transition-colors hover:bg-muted/50',
                                      isChecked && 'bg-muted/60',
                                    )}
                                  >
                                    <Checkbox
                                      checked={isChecked}
                                      onCheckedChange={() => toggleSource(src.id)}
                                    />
                                    <span className="min-w-0 flex-1 truncate text-xs text-foreground">
                                      {src.field_display_name}
                                    </span>
                                    {src.data_type && (
                                      <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                                        {src.data_type}
                                      </span>
                                    )}
                                    {src.unit && (
                                      <span className={cn(textNano, 'shrink-0 text-muted-foreground')}>
                                        {src.unit}
                                      </span>
                                    )}
                                  </label>
                                )
                              })}
                            </div>
                          )}
                        </div>
                      )
                    })}
                  </div>
                )}
              </div>
            )
          })
        )}
      </div>

      {/* Selected chips */}
      {selectedSourcesList.length > 0 && (
        <div className="shrink-0 max-h-36 overflow-y-auto border-t border-border bg-muted/20 px-4 py-3 sm:px-5">
          <div className="flex flex-wrap gap-1.5">
            {selectedSourcesList.map((src) => {
              const SrcIcon = SOURCE_TYPE_ICONS[src.source_type] || Activity
              return (
                <span
                  key={src.id}
                  className="inline-flex items-center gap-1.5 rounded-md border border-border bg-background px-2.5 py-1.5 text-xs font-medium leading-none"
                >
                  <SrcIcon className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                  <span className="max-w-[120px] truncate">{src.source_display_name}</span>
                  <span className="text-muted-foreground">:</span>
                  <span className="max-w-[90px] truncate">{src.field_display_name}</span>
                  <button
                    type="button"
                    onClick={() => toggleSource(src.id)}
                    className="ml-0.5 inline-flex h-4 w-4 shrink-0 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                    aria-label={t('common:dataPush.removeSource')}
                  >
                    <X className="h-3 w-3" aria-hidden="true" />
                  </button>
                </span>
              )
            })}
          </div>
        </div>
      )}

      {/* Advanced manual patterns */}
      <div className="shrink-0 border-t border-border px-4 py-3 sm:px-5">
        <button
          type="button"
          onClick={() => setShowAdvanced(!showAdvanced)}
          className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground transition-colors hover:text-foreground"
        >
          <ChevronRight
            className={cn('h-3.5 w-3.5 transition-transform', showAdvanced && 'rotate-90')}
          />
          {t('common:dataPush.sourceAdvanced')}
        </button>
        {showAdvanced && (
          <div className="mt-2.5 space-y-1">
            <Input
              value={manualPatterns}
              onChange={(e) => setManualPatterns(e.target.value)}
              placeholder="device:sensor1:, extension:weather:"
              className={fieldCls}
            />
            <p className={cn(textMini, 'text-muted-foreground')}>
              {t('common:dataPush.sourcePatternsHint')}
            </p>
          </div>
        )}
      </div>
    </section>
  )
}
