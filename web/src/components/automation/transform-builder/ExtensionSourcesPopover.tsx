import { Plus, Puzzle } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { Checkbox } from '@/components/ui/checkbox'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import type { ExtensionDataType } from '@/types'
import type {
  ExtensionDataSourceGroup,
  SelectedExtensionSource,
  TransformTranslateFn,
} from './types'

interface ExtensionSourcesPopoverProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  extensions: ExtensionDataSourceGroup[]
  extensionSources: SelectedExtensionSource[]
  onToggleSource: (
    extId: string,
    extName: string,
    field: string,
    display: string,
    dataType: ExtensionDataType,
    unit: string | undefined,
  ) => void
  t: TransformTranslateFn
}

export function ExtensionSourcesPopover({
  open,
  onOpenChange,
  extensions,
  extensionSources,
  onToggleSource,
  t,
}: ExtensionSourcesPopoverProps) {
  const isSourceSelected = (extId: string, field: string) =>
    extensionSources.some((s) => s.extension_id === extId && s.field === field)

  return (
    <div className="shrink-0 px-2 pb-2">
      <Popover open={open} onOpenChange={onOpenChange}>
        <PopoverTrigger asChild>
          <Button type="button" variant="ghost" size="sm" className="text-muted-foreground">
            <Plus className="mr-1.5 h-4 w-4" />
            {t('automation:transformBuilder.selectSources')}
          </Button>
        </PopoverTrigger>
        <PopoverContent className="w-72 max-h-80 overflow-auto p-3" align="end">
          {extensions.length === 0 ? (
            <div className="py-4 text-center text-sm text-muted-foreground">
              {t('automation:transformBuilder.noExtensionSources')}
            </div>
          ) : (
            <div className="space-y-3">
              {extensions.map((ext) => (
                <div key={ext.extension_id} className="space-y-1.5">
                  <div className="flex items-center gap-2 text-xs font-medium">
                    <Puzzle className="h-4 w-4 text-muted-foreground" />
                    {ext.extension_name}
                  </div>
                  {ext.commands.map((cmd) => (
                    <div key={cmd.command} className="ml-4 space-y-1">
                      {cmd.fields.map((field) => (
                        <div key={field.field} className="flex min-w-0 items-center gap-2 py-0.5">
                          <Checkbox
                            id={`field-${ext.extension_id}-${cmd.command}-${field.field}`}
                            checked={isSourceSelected(ext.extension_id, field.field)}
                            className="h-4 w-4 shrink-0"
                            onCheckedChange={() =>
                              onToggleSource(
                                ext.extension_id,
                                ext.extension_name,
                                field.field,
                                field.display_name,
                                field.data_type,
                                field.unit,
                              )
                            }
                          />
                          <label
                            htmlFor={`field-${ext.extension_id}-${cmd.command}-${field.field}`}
                            className="min-w-0 flex-1 cursor-pointer truncate text-xs text-muted-foreground"
                            title={field.display_name}
                          >
                            {field.field}
                            {field.unit && (
                              <span className="ml-1 text-muted-foreground">({field.unit})</span>
                            )}
                          </label>
                        </div>
                      ))}
                    </div>
                  ))}
                </div>
              ))}
            </div>
          )}
        </PopoverContent>
      </Popover>
    </div>
  )
}
