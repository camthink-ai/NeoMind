/**
 * Create Dashboard Dialog (v1.4.3)
 *
 * Refined dual-mode modal supporting:
 * - Visual template cards with miniature layout previews (`system-health`, `blank`)
 * - Drag-and-drop JSON upload + live validation breakdown preview
 */

import { useState, useEffect, useMemo, useRef } from 'react'
import { useTranslation } from 'react-i18next'
import {
  Activity,
  Square,
  Upload,
  FileJson,
  AlertTriangle,
  CheckCircle2,
  Check,
  Sparkles,
  Loader2,
  Plus,
  X,
} from 'lucide-react'
import { cn } from '@/lib/utils'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Textarea } from '@/components/ui/textarea'
import { Badge } from '@/components/ui/badge'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import {
  BUILTIN_DASHBOARD_TEMPLATES,
  buildDashboardFromTemplate,
} from '@/lib/dashboardTemplates'
import { parseImportedDashboardJson } from '@/lib/dashboardExportImport'
import type { Dashboard } from '@/types/dashboard'

export interface CreateDashboardDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  initialTab?: 'template' | 'import'
  onCreateDashboard: (
    payload: Omit<Dashboard, 'id' | 'createdAt' | 'updatedAt'>,
  ) => Promise<void>
}

function TemplateThumbnail({ id, selected }: { id: string; selected: boolean }) {
  if (id === 'system-health') {
    const tone = selected ? 'bg-primary/20 border-primary/30' : 'bg-card border-border/80'
    return (
      <div
        aria-hidden="true"
        className="h-24 w-full rounded-lg border border-border/80 bg-muted/40 p-2 flex flex-col gap-1.5 overflow-hidden"
      >
        {/* Top live banner */}
        <div className={cn('h-2.5 w-full rounded-sm border flex items-center justify-between px-1.5', tone)}>
          <div className="flex items-center gap-1">
            <span className="h-1 w-1 rounded-full bg-success" />
            <span className="h-1 w-8 rounded-full bg-foreground/25" />
          </div>
          <span className="h-1 w-5 rounded-full bg-foreground/15" />
        </div>
        {/* Row 1: 3 gauges + 6-tile KPI grid */}
        <div className="grid grid-cols-12 gap-1 flex-1 min-h-0">
          <div className={cn('col-span-2 rounded-sm border flex items-center justify-center', tone)}>
            <div className="h-3.5 w-3.5 rounded-full border-2 border-primary/50 border-b-transparent" />
          </div>
          <div className={cn('col-span-2 rounded-sm border flex items-center justify-center', tone)}>
            <div className="h-3.5 w-3.5 rounded-full border-2 border-success/60 border-b-transparent" />
          </div>
          <div className={cn('col-span-2 rounded-sm border flex items-center justify-center', tone)}>
            <div className="h-3.5 w-3.5 rounded-full border-2 border-warning/60 border-b-transparent" />
          </div>
          <div className={cn('col-span-6 rounded-sm border p-1 grid grid-cols-3 gap-0.5', tone)}>
            <span className="rounded-[2px] bg-muted/80" />
            <span className="rounded-[2px] bg-muted/80" />
            <span className="rounded-[2px] bg-muted/80" />
            <span className="rounded-[2px] bg-muted/80" />
            <span className="rounded-[2px] bg-muted/80" />
            <span className="rounded-[2px] bg-muted/80" />
          </div>
        </div>
        {/* Row 2: 2 trend charts */}
        <div className="grid grid-cols-12 gap-1 h-4">
          <div className={cn('col-span-6 rounded-sm border flex items-end gap-0.5 px-1 pb-0.5', tone)}>
            <span className="h-1.5 flex-1 rounded-t-[1px] bg-primary/35" />
            <span className="h-2.5 flex-1 rounded-t-[1px] bg-primary/45" />
            <span className="h-2 flex-1 rounded-t-[1px] bg-primary/30" />
            <span className="h-3 flex-1 rounded-t-[1px] bg-primary/50" />
          </div>
          <div className={cn('col-span-6 rounded-sm border flex items-end gap-0.5 px-1 pb-0.5', tone)}>
            <span className="h-2 flex-1 rounded-t-[1px] bg-success/35" />
            <span className="h-1.5 flex-1 rounded-t-[1px] bg-success/45" />
            <span className="h-2.5 flex-1 rounded-t-[1px] bg-success/40" />
            <span className="h-2 flex-1 rounded-t-[1px] bg-success/30" />
          </div>
        </div>
        {/* Row 3: telemetry matrix + process trend */}
        <div className="grid grid-cols-12 gap-1 h-4">
          <div className={cn('col-span-7 rounded-sm border p-1 flex flex-col justify-between', tone)}>
            <span className="h-0.5 w-full rounded-full bg-foreground/15" />
            <span className="h-0.5 w-4/5 rounded-full bg-foreground/15" />
          </div>
          <div className={cn('col-span-5 rounded-sm border flex items-end gap-0.5 px-1 pb-0.5', tone)}>
            <span className="h-2 flex-1 rounded-t-[1px] bg-primary/30" />
            <span className="h-2.5 flex-1 rounded-t-[1px] bg-primary/40" />
            <span className="h-2 flex-1 rounded-t-[1px] bg-primary/35" />
          </div>
        </div>
      </div>
    )
  }

  return (
    <div
      aria-hidden="true"
      className={cn(
        'h-24 w-full rounded-lg border border-dashed p-3 flex items-center justify-center',
        selected ? 'border-primary/40 bg-primary/5' : 'border-border bg-muted/30',
      )}
    >
      <div className="flex flex-col items-center gap-1.5 text-muted-foreground">
        <div className="h-7 w-7 rounded-full border border-dashed border-border flex items-center justify-center bg-card/80">
          <Plus className="h-3.5 w-3.5" />
        </div>
        <div className="grid grid-cols-4 gap-1 opacity-50">
          <span className="h-1.5 w-5 rounded-full bg-muted-foreground/30" />
          <span className="h-1.5 w-5 rounded-full bg-muted-foreground/30" />
          <span className="h-1.5 w-5 rounded-full bg-muted-foreground/30" />
          <span className="h-1.5 w-5 rounded-full bg-muted-foreground/30" />
        </div>
      </div>
    </div>
  )
}

export function CreateDashboardDialog({
  open,
  onOpenChange,
  initialTab = 'template',
  onCreateDashboard,
}: CreateDashboardDialogProps) {
  const { t } = useTranslation('dashboardComponents')
  const fileInputRef = useRef<HTMLInputElement>(null)

  const [activeTab, setActiveTab] = useState<'template' | 'import'>(initialTab)
  const [selectedTemplateId, setSelectedTemplateId] = useState<string>('system-health')
  const [customName, setCustomName] = useState<string>('')
  const [rawJson, setRawJson] = useState<string>('')
  const [uploadedFileName, setUploadedFileName] = useState<string>('')
  const [isDragging, setIsDragging] = useState<boolean>(false)
  const [importNameOverride, setImportNameOverride] = useState<string>('')
  const [submitting, setSubmitting] = useState(false)

  useEffect(() => {
    if (open) {
      setActiveTab(initialTab)
      setSelectedTemplateId('system-health')
      setCustomName('')
      setRawJson('')
      setUploadedFileName('')
      setIsDragging(false)
      setImportNameOverride('')
      setSubmitting(false)
    }
  }, [open, initialTab])

  const selectedTemplate = useMemo(
    () =>
      BUILTIN_DASHBOARD_TEMPLATES.find((tpl) => tpl.id === selectedTemplateId) ??
      BUILTIN_DASHBOARD_TEMPLATES[0],
    [selectedTemplateId],
  )

  const getTemplateTitle = (id: string, fallback: string) => {
    if (id === 'system-health') return t('visualDashboard.templates.systemHealthName')
    if (id === 'blank') return t('visualDashboard.templates.blankName')
    return fallback
  }

  const getTemplateDesc = (id: string, fallback: string) => {
    if (id === 'system-health') return t('visualDashboard.templates.systemHealthDesc')
    if (id === 'blank') return t('visualDashboard.templates.blankDesc')
    return fallback
  }

  const getTemplateIcon = (id: string) => {
    if (id === 'system-health') return Activity
    return Square
  }

  const parsedImport = useMemo(() => {
    if (!rawJson.trim()) return null
    return parseImportedDashboardJson(rawJson)
  }, [rawJson])

  const componentTypeBreakdown = useMemo(() => {
    if (!parsedImport?.ok) return []
    const counts = new Map<string, number>()
    for (const c of parsedImport.dashboard.components) {
      counts.set(c.type, (counts.get(c.type) ?? 0) + 1)
    }
    return Array.from(counts.entries())
      .sort((a, b) => b[1] - a[1])
      .slice(0, 6)
  }, [parsedImport])

  const readJsonFile = (file: File) => {
    setUploadedFileName(file.name)
    const reader = new FileReader()
    reader.onload = () => {
      if (typeof reader.result === 'string') {
        setRawJson(reader.result)
      }
    }
    reader.readAsText(file)
  }

  const handleFileChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0]
    if (!file) return
    readJsonFile(file)
    e.target.value = ''
  }

  const handleDrop = (e: React.DragEvent<HTMLDivElement>) => {
    e.preventDefault()
    e.stopPropagation()
    setIsDragging(false)
    const file = e.dataTransfer.files?.[0]
    if (file) {
      readJsonFile(file)
    }
  }

  const handleSubmitTemplate = async (templateId = selectedTemplate.id) => {
    if (submitting) return
    setSubmitting(true)
    try {
      const tpl =
        BUILTIN_DASHBOARD_TEMPLATES.find((item) => item.id === templateId) ?? selectedTemplate
      const effectiveName = customName.trim() || getTemplateTitle(tpl.id, tpl.name)
      const payload = buildDashboardFromTemplate(tpl.id, effectiveName)
      await onCreateDashboard(payload)
      onOpenChange(false)
    } finally {
      setSubmitting(false)
    }
  }

  const handleSubmitImport = async () => {
    if (submitting || !parsedImport || !parsedImport.ok) return
    setSubmitting(true)
    try {
      const finalName = importNameOverride.trim() || parsedImport.dashboard.name
      await onCreateDashboard({
        ...parsedImport.dashboard,
        name: finalName,
      })
      onOpenChange(false)
    } finally {
      setSubmitting(false)
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-2xl p-0 gap-0 overflow-hidden flex flex-col">
        {/* Clean Framed Header */}
        <div className="px-6 pt-5 pb-4 border-b border-border space-y-3.5 shrink-0">
          <DialogHeader className="p-0">
            <DialogTitle className="text-base font-semibold">
              {t('visualDashboard.createDialog.title')}
            </DialogTitle>
            <DialogDescription className="text-xs">
              {t('visualDashboard.createDialog.subtitle')}
            </DialogDescription>
          </DialogHeader>

          {/* Segmented Mode Switcher */}
          <div className="grid grid-cols-2 gap-1 rounded-lg bg-muted p-1">
            <button
              type="button"
              onClick={() => setActiveTab('template')}
              className={cn(
                'flex items-center justify-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium transition-all',
                activeTab === 'template'
                  ? 'bg-background text-foreground shadow-xs'
                  : 'text-muted-foreground hover:text-foreground',
              )}
            >
              <Sparkles className="h-3.5 w-3.5" />
              {t('visualDashboard.createDialog.tabTemplate')}
            </button>
            <button
              type="button"
              onClick={() => setActiveTab('import')}
              className={cn(
                'flex items-center justify-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium transition-all',
                activeTab === 'import'
                  ? 'bg-background text-foreground shadow-xs'
                  : 'text-muted-foreground hover:text-foreground',
              )}
            >
              <FileJson className="h-3.5 w-3.5" />
              {t('visualDashboard.createDialog.tabImport')}
            </button>
          </div>
        </div>

        {activeTab === 'template' ? (
          <form
            onSubmit={(e) => {
              e.preventDefault()
              void handleSubmitTemplate()
            }}
            className="flex flex-col flex-1 min-h-0"
          >
            <div className="px-6 py-4 space-y-4 overflow-y-auto flex-1 min-h-0">
              <div className="space-y-1.5">
                <Label htmlFor="create-dashboard-name" className="text-xs font-medium">
                  {t('visualDashboard.createDialog.nameLabel')}
                </Label>
                <Input
                  id="create-dashboard-name"
                  value={customName}
                  onChange={(e) => setCustomName(e.target.value)}
                  placeholder={getTemplateTitle(selectedTemplate.id, selectedTemplate.name)}
                  autoFocus
                  className="h-9"
                />
              </div>

              <div className="space-y-2">
                <Label className="text-xs font-medium">
                  {t('visualDashboard.createDialog.chooseTemplate')}
                </Label>
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                  {BUILTIN_DASHBOARD_TEMPLATES.map((tpl) => {
                    const Icon = getTemplateIcon(tpl.id)
                    const isSelected = tpl.id === selectedTemplateId
                    return (
                      <button
                        key={tpl.id}
                        type="button"
                        onClick={() => setSelectedTemplateId(tpl.id)}
                        onDoubleClick={() => {
                          setSelectedTemplateId(tpl.id)
                          void handleSubmitTemplate(tpl.id)
                        }}
                        className={cn(
                          'group relative flex flex-col gap-2.5 rounded-xl border p-3 text-left transition-all',
                          'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-1',
                          isSelected
                            ? 'border-primary bg-card ring-2 ring-primary/20 shadow-xs'
                            : 'border-border bg-card/70 hover:bg-card hover:border-foreground/25',
                        )}
                      >
                        <span
                          className={cn(
                            'absolute top-2.5 right-2.5 flex h-5 w-5 items-center justify-center rounded-full border transition-all',
                            isSelected
                              ? 'border-primary bg-primary text-primary-foreground'
                              : 'border-border bg-background/80 text-transparent group-hover:border-muted-foreground/40',
                          )}
                        >
                          <Check className="h-3 w-3" />
                        </span>

                        <TemplateThumbnail id={tpl.id} selected={isSelected} />

                        <div className="space-y-1">
                          <div className="flex items-center gap-1.5 pr-6">
                            <Icon
                              className={cn(
                                'h-3.5 w-3.5 shrink-0',
                                isSelected ? 'text-primary' : 'text-muted-foreground',
                              )}
                            />
                            <span className="text-sm font-semibold text-foreground truncate">
                              {getTemplateTitle(tpl.id, tpl.name)}
                            </span>
                          </div>
                          <p className="text-xs text-muted-foreground leading-snug line-clamp-2 min-h-[2.25em]">
                            {getTemplateDesc(tpl.id, tpl.description)}
                          </p>
                        </div>

                        <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
                          {tpl.id === 'system-health' && (
                            <Badge variant="secondary" className="text-[10px] px-1.5 py-0 h-5 bg-success-light text-success border-0">
                              {t('visualDashboard.templates.recommendedBadge')}
                            </Badge>
                          )}
                          {tpl.components.length > 0 && (
                            <Badge variant="outline" className="text-[10px] px-1.5 py-0 h-5">
                              {t('visualDashboard.templates.widgetCountBadge').replace(
                                '{{count}}',
                                String(tpl.components.length),
                              )}
                            </Badge>
                          )}
                        </div>
                      </button>
                    )
                  })}
                </div>
              </div>
            </div>

            <DialogFooter className="px-6 py-3.5 border-t border-border bg-muted/30 flex items-center justify-between gap-3 shrink-0 mt-0">
              <span className="text-[11px] text-muted-foreground hidden sm:inline truncate">
                {t('visualDashboard.createDialog.doubleClickHint')}
              </span>
              <div className="flex items-center gap-2 ml-auto">
                <Button type="button" variant="outline" size="sm" onClick={() => onOpenChange(false)}>
                  {t('common.cancel')}
                </Button>
                <Button type="submit" size="sm" disabled={submitting} className="min-w-[110px]">
                  {submitting ? (
                    <>
                      <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />
                      {t('visualDashboard.createDialog.creating')}
                    </>
                  ) : (
                    t('visualDashboard.createDialog.createButton')
                  )}
                </Button>
              </div>
            </DialogFooter>
          </form>
        ) : (
          <form
            onSubmit={(e) => {
              e.preventDefault()
              void handleSubmitImport()
            }}
            className="flex flex-col flex-1 min-h-0"
          >
            <div className="px-6 py-4 space-y-3.5 overflow-y-auto flex-1 min-h-0">
              {/* Drag & Drop File Dropzone */}
              <div
                onDragOver={(e) => {
                  e.preventDefault()
                  e.stopPropagation()
                  setIsDragging(true)
                }}
                onDragLeave={(e) => {
                  e.preventDefault()
                  e.stopPropagation()
                  setIsDragging(false)
                }}
                onDrop={handleDrop}
                onClick={() => fileInputRef.current?.click()}
                role="button"
                tabIndex={0}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' || e.key === ' ') {
                    e.preventDefault()
                    fileInputRef.current?.click()
                  }
                }}
                className={cn(
                  'rounded-xl border border-dashed px-4 py-4 cursor-pointer transition-all flex items-center justify-between gap-3',
                  isDragging
                    ? 'border-primary bg-primary/5 ring-2 ring-primary/20'
                    : 'border-border bg-muted/30 hover:border-foreground/30 hover:bg-muted/50',
                )}
              >
                <input
                  ref={fileInputRef}
                  type="file"
                  accept=".json,application/json"
                  className="hidden"
                  onChange={handleFileChange}
                />
                <div className="flex items-center gap-3 min-w-0">
                  <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-card border border-border text-primary">
                    <Upload className="h-4 w-4" />
                  </div>
                  <div className="min-w-0">
                    <div className="text-xs font-medium text-foreground truncate">
                      {uploadedFileName || t('visualDashboard.createDialog.dropzoneTitle')}
                    </div>
                    <div className="text-[11px] text-muted-foreground truncate mt-0.5">
                      {t('visualDashboard.createDialog.dropzoneHint')}
                    </div>
                  </div>
                </div>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="shrink-0 h-7 text-xs"
                  onClick={(e) => {
                    e.stopPropagation()
                    fileInputRef.current?.click()
                  }}
                >
                  {t('visualDashboard.createDialog.uploadFile')}
                </Button>
              </div>

              {/* Paste JSON input */}
              <div className="space-y-1.5">
                <div className="flex items-center justify-between gap-2">
                  <Label htmlFor="import-dashboard-json" className="text-xs font-medium">
                    {t('visualDashboard.createDialog.orPasteJson')}
                  </Label>
                  {rawJson && (
                    <button
                      type="button"
                      onClick={() => {
                        setRawJson('')
                        setUploadedFileName('')
                      }}
                      className="inline-flex items-center gap-1 text-[11px] text-muted-foreground hover:text-foreground transition-colors"
                    >
                      <X className="h-3 w-3" />
                      {t('visualDashboard.createDialog.clearJson')}
                    </button>
                  )}
                </div>
                <Textarea
                  id="import-dashboard-json"
                  value={rawJson}
                  onChange={(e) => setRawJson(e.target.value)}
                  placeholder={t('visualDashboard.createDialog.jsonPlaceholder')}
                  className="min-h-[108px] max-h-[168px] font-mono text-xs resize-y"
                />
              </div>

              {parsedImport && !parsedImport.ok && (
                <div className="flex items-start gap-2 rounded-lg border border-error/40 bg-error-light p-2.5 text-xs text-error">
                  <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
                  <span className="break-words">{parsedImport.error}</span>
                </div>
              )}

              {parsedImport && parsedImport.ok && (
                <div className="space-y-2.5 rounded-xl border border-border bg-muted/25 p-3">
                  <div className="flex items-center gap-2 text-xs font-medium text-success">
                    <CheckCircle2 className="h-4 w-4 shrink-0" />
                    <span>
                      {t('visualDashboard.createDialog.importValidSummary')
                        .replace('{{name}}', parsedImport.dashboard.name)
                        .replace('{{count}}', String(parsedImport.dashboard.components.length))}
                    </span>
                  </div>

                  {componentTypeBreakdown.length > 0 && (
                    <div className="flex flex-wrap gap-1.5">
                      {componentTypeBreakdown.map(([type, count]) => (
                        <Badge
                          key={type}
                          variant="outline"
                          className="text-[10px] font-mono px-1.5 py-0 h-5 bg-card"
                        >
                          {count}× {type}
                        </Badge>
                      ))}
                    </div>
                  )}

                  {parsedImport.warnings.length > 0 && (
                    <div className="flex items-start gap-2 rounded-md bg-warning-light p-2 text-xs text-warning">
                      <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                      <div className="space-y-0.5">
                        <p className="font-medium">{t('visualDashboard.createDialog.unknownTypesTitle')}</p>
                        <p className="font-mono text-[11px]">{parsedImport.warnings.join(', ')}</p>
                      </div>
                    </div>
                  )}

                  <div className="space-y-1 pt-0.5">
                    <Label htmlFor="import-dashboard-name-override" className="text-xs font-medium">
                      {t('visualDashboard.createDialog.nameOverrideLabel')}
                    </Label>
                    <Input
                      id="import-dashboard-name-override"
                      value={importNameOverride}
                      onChange={(e) => setImportNameOverride(e.target.value)}
                      placeholder={parsedImport.dashboard.name}
                      className="h-8 text-xs bg-card"
                    />
                  </div>
                </div>
              )}
            </div>

            <DialogFooter className="px-6 py-3.5 border-t border-border bg-muted/30 flex items-center justify-between gap-3 shrink-0 mt-0">
              <span className="text-[11px] text-muted-foreground hidden sm:inline truncate">
                {parsedImport?.ok ? t('visualDashboard.createDialog.readyHint') : ''}
              </span>
              <div className="flex items-center gap-2 ml-auto">
                <Button type="button" variant="outline" size="sm" onClick={() => onOpenChange(false)}>
                  {t('common.cancel')}
                </Button>
                <Button
                  type="submit"
                  size="sm"
                  disabled={submitting || !parsedImport || !parsedImport.ok}
                  className="min-w-[110px]"
                >
                  {submitting ? (
                    <>
                      <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />
                      {t('visualDashboard.createDialog.creating')}
                    </>
                  ) : (
                    t('visualDashboard.createDialog.importButton')
                  )}
                </Button>
              </div>
            </DialogFooter>
          </form>
        )}
      </DialogContent>
    </Dialog>
  )
}
