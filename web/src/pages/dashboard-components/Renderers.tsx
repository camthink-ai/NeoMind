/**
 * Dashboard Renderers
 *
 * ComponentWrapper — edit-mode overlay wrapper.
 */

import { useState, useCallback, memo } from 'react'
import { useTranslation } from 'react-i18next'
import { cn } from '@/lib/utils'
import { useTouchHover } from '@/hooks/useMobile'
import {
  Settings2,
  Copy,
  Trash2,
} from 'lucide-react'
import { Button } from '@/components/ui/button'
import type { DashboardComponent } from '@/types/dashboard'
import { confirm } from '@/components/ui/use-confirm'

interface ComponentWrapperProps {
  component: DashboardComponent
  children: React.ReactNode
  editMode: boolean
  onOpenConfig: (componentId: string) => void
  onRemove: (componentId: string) => void
  onDuplicate: (componentId: string) => void
  onSelect?: (component: DashboardComponent | null) => void
  selectedComponentId?: string | null
  isMobile?: boolean
}

const ComponentWrapper = memo(function ComponentWrapper({
  component,
  children,
  editMode,
  onOpenConfig,
  onRemove,
  onDuplicate,
  onSelect,
  selectedComponentId,
  isMobile = false,
}: ComponentWrapperProps) {
  const [isHovered, setIsHovered] = useState(false)
  const { t } = useTranslation('dashboardComponents')
  const { isHovered: isTouchHovered, hoverProps } = useTouchHover({ enabled: editMode && !isMobile })

  const _handleMouseEnter = useCallback(() => setIsHovered(true), [])
  const _handleMouseLeave = useCallback(() => setIsHovered(false), [])
  const handleConfigClick = useCallback(() => onOpenConfig(component.id), [component.id, onOpenConfig])
  const handleDuplicateClick = useCallback(() => onDuplicate(component.id), [component.id, onDuplicate])

  const handleEditButtonClick = useCallback(() => {
    if (isMobile && editMode && onSelect) onSelect(component)
  }, [isMobile, editMode, onSelect, component])
  const handleEditButtonMouseEvent = useCallback((e: React.MouseEvent) => { e.stopPropagation(); handleEditButtonClick() }, [handleEditButtonClick])
  const handleEditButtonTouchEvent = useCallback((e: React.TouchEvent) => { e.preventDefault(); e.stopPropagation(); handleEditButtonClick() }, [handleEditButtonClick])

  const shouldShowActions = editMode && (isHovered || isTouchHovered) && !isMobile
  const isSelected = selectedComponentId === component.id

  return (
    <div className={cn('relative h-full group/card')} {...(!isMobile ? hoverProps : {})}>
      <div className="h-full w-full flex flex-col">{children}</div>
      {shouldShowActions && (
        <div className="absolute top-2 right-2 z-10 flex gap-1">
          <Button variant="secondary" size="icon" className="bg-bg-90 backdrop-blur" onClick={handleConfigClick}>
            <Settings2 className="h-4 w-4" />
          </Button>
          <Button variant="secondary" size="icon" className="bg-bg-90 backdrop-blur" onClick={handleDuplicateClick}>
            <Copy className="h-4 w-4" />
          </Button>
          <Button variant="secondary" size="icon" className="bg-bg-90 backdrop-blur hover:bg-destructive hover:text-destructive-foreground transition-colors"
            onClick={() => { confirm({ title: t('componentWrapper.remove'), description: t('componentWrapper.removeConfirm'), confirmText: t('componentWrapper.remove'), variant: 'destructive' }).then(ok => { if (ok) onRemove(component.id) }) }}>
            <Trash2 className="h-4 w-4" />
          </Button>
        </div>
      )}
      {isMobile && editMode && (
        <div className={cn('absolute inset-0 z-10 flex items-center justify-center rounded-lg', isSelected ? 'bg-transparent' : 'bg-muted-30')}>
          {onSelect && (
            <button className={cn('absolute inset-0', isSelected ? 'pointer-events-none' : 'cursor-pointer')}
              onClick={handleEditButtonMouseEvent} onTouchEnd={handleEditButtonTouchEvent} aria-label={t('componentWrapper.select')} />
          )}
        </div>
      )}
    </div>
  )
})

export { ComponentWrapper }
