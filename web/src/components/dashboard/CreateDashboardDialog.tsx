/**
 * Create Dashboard Dialog (v1.4.3 FullScreenDialog)
 *
 * Unified full-screen creation workspace aligned with ComponentConfigDialog and
 * ChannelEditorDialog:
 * - Left sidebar: mode switcher (From Template / Import JSON)
 * - Right canvas: scalable multi-column template gallery (`h-32` wireframes)
 *   with automatic category filtering for future templates, or spacious JSON import.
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
  FullScreenDialog,
  FullScreenDialogHeader,
  FullScreenDialogContent,
  FullScreenDialogSidebar,
  FullScreenDialogMain,
  FullScreenDialogFooter,
} from '@/components/automation/dialog'
import {
  BUILTIN_DASHBOARD_TEMPLATES,
  buildDashboardFromTemplate,
} from '@/lib/dashboardTemplates'
import { parseImportedDashboardJson } from '@/lib/dashboardExportImport'
import { useIsMobile } from '@/hooks/useMobile'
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
    const tone = selected ? 'bg-primary-light border-primary' : 'bg-card border-border'
    return (
      <div
        aria-hidden="true"
        className="h-32 w-full rounded-lg border border-border bg-muted-30 p-2 flex flex-col gap-1 overflow-hidden"
      >
        {/* Top split clock banner */}
        <div className={cn('h-2.5 w-full rounded-sm border flex items-center justify-between px-1.5', tone)}>
          <span className="h-1 w-10 rounded-full bg-muted-foreground opacity-40" />
          <span className="h-1 w-6 rounded-full bg-muted-foreground opacity-25" />
        </div>
        {/* Row 1: 6 compact tiles — LED + LLM + Host IP + Uptime + NeoMind RAM + Disk */}
        <div className="grid grid-cols-12 gap-1 h-2.5">
          <div className={cn('col-span-2 rounded-sm border', tone)} />
          <div className={cn('col-span-2 rounded-sm border', tone)} />
          <div className={cn('col-span-2 rounded-sm border', tone)} />
          <div className={cn('col-span-2 rounded-sm border', tone)} />
          <div className={cn('col-span-2 rounded-sm border', tone)} />
          <div className={cn('col-span-2 rounded-sm border px-0.5 flex items-center', tone)}>
            <span className="h-1 w-3/4 rounded-full bg-primary opacity-60" />
          </div>
        </div>
        {/* Row 2: 2 gauges + Area trend (4) + Donut pie (4) */}
        <div className="grid grid-cols-12 gap-1 flex-1 min-h-0">
          <div className={cn('col-span-2 rounded-sm border flex items-center justify-center', tone)}>
            <div className="h-3.5 w-3.5 rounded-full border-2 border-primary border-b-transparent" />
          </div>
          <div className={cn('col-span-2 rounded-sm border flex items-center justify-center', tone)}>
            <div className="h-3.5 w-3.5 rounded-full border-2 border-success border-b-transparent" />
          </div>
          <div className={cn('col-span-4 rounded-sm border flex items-end gap-0.5 px-1 pb-0.5', tone)}>
            <span className="h-2 flex-1 rounded-t-[1px] bg-primary opacity-35" />
            <span className="h-3 flex-1 rounded-t-[1px] bg-primary opacity-50" />
            <span className="h-2.5 flex-1 rounded-t-[1px] bg-primary opacity-30" />
            <span className="h-4 flex-1 rounded-t-[1px] bg-primary opacity-55" />
          </div>
          <div className={cn('col-span-4 rounded-sm border flex items-center justify-center', tone)}>
            <div className="h-4 w-4 rounded-full border-[3px] border-primary border-r-muted" />
          </div>
        </div>
        {/* Row 3: Single 6-tile Platform KPI Group (6) + Host, Network & Services Callout (6) */}
        <div className="grid grid-cols-12 gap-1 h-4">
          <div className={cn('col-span-6 rounded-sm border p-0.5 grid grid-cols-3 gap-0.5', tone)}>
            <span className="rounded-[2px] bg-muted-50" />
            <span className="rounded-[2px] bg-muted-50" />
            <span className="rounded-[2px] bg-muted-50" />
            <span className="rounded-[2px] bg-muted-50" />
            <span className="rounded-[2px] bg-muted-50" />
            <span className="rounded-[2px] bg-muted-50" />
          </div>
          <div className="col-span-6 rounded-sm border bg-primary-light border-primary" />
        </div>
        {/* Row 4: 4-channel connectivity strip — LAN / Wi-Fi / Bluetooth / Cellular */}
        <div className="grid grid-cols-12 gap-1 h-2">
          <div className={cn('col-span-3 rounded-sm border', tone)} />
          <div className={cn('col-span-3 rounded-sm border', tone)} />
          <div className={cn('col-span-3 rounded-sm border', tone)} />
          <div className={cn('col-span-3 rounded-sm border', tone)} />
        </div>
        {/* Row 5: Network I/O (6) + MQTT/Database & NeoMind CPU Sparkline (6) */}
        <div className="grid grid-cols-12 gap-1 h-2.5">
          <div className={cn('col-span-6 rounded-sm border flex items-end gap-0.5 px-1 pb-0.5', tone)}>
            <span className="h-1 flex-1 rounded-t-[1px] bg-success opacity-45" />
            <span className="h-2 flex-1 rounded-t-[1px] bg-success opacity-60" />
            <span className="h-1.5 flex-1 rounded-t-[1px] bg-success opacity-45" />
          </div>
          <div className={cn('col-span-6 rounded-sm border flex items-end gap-0.5 px-1 pb-0.5', tone)}>
            <span className="h-1.5 flex-1 rounded-t-[1px] bg-primary opacity-45" />
            <span className="h-2 flex-1 rounded-t-[1px] bg-primary opacity-60" />
            <span className="h-1.5 flex-1 rounded-t-[1px] bg-primary opacity-50" />
          </div>
        </div>
      </div>
    )
  }

  return (
    <div
      aria-hidden="true"
      className={cn(
        'h-32 w-full rounded-lg border border-dashed p-4 flex items-center justify-center',
        selected ? 'border-primary/40 bg-primary/5' : 'border-border bg-muted/30',
      )}
    >
      <div className="flex flex-col items-center gap-2 text-muted-foreground">
        <div className="h-8 w-8 rounded-full border border-dashed border-border flex items-center justify-center bg-card/80">
          <Plus className="h-4 w-4" />
        </div>
        <div className="grid grid-cols-4 gap-1 opacity-50">
          <span className="h-1.5 w-6 rounded-full bg-muted-foreground/30" />
          <span className="h-1.5 w-6 rounded-full bg-muted-foreground/30" />
          <span className="h-1.5 w-6 rounded-full bg-muted-foreground/30" />
          <span className="h-1.5 w-6 rounded-full bg-muted-foreground/30" />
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
  const isMobile = useIsMobile()
  const fileInputRef = useRef<HTMLInputElement>(null)

  const [activeTab, setActiveTab] = useState<'template' | 'import'>(initialTab)
  const [selectedTemplateId, setSelectedTemplateId] = useState<string>('system-health')
  const [selectedCategory, setSelectedCategory] = useState<string>('all')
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
      setSelectedCategory('all')
      setCustomName('')
      setRawJson('')
      setUploadedFileName('')
      setIsDragging(false)
      setImportNameOverride('')
      setSubmitting(false)
    }
  }, [open, initialTab])

  const templateCategories = useMemo(() => {
    const unique = new Set<string>()
    for (const tpl of BUILTIN_DASHBOARD_TEMPLATES) {
      if (tpl.category) unique.add(tpl.category)
    }
    return Array.from(unique)
  }, [])

  const filteredTemplates = useMemo(() => {
    if (selectedCategory === 'all') return BUILTIN_DASHBOARD_TEMPLATES
    return BUILTIN_DASHBOARD_TEMPLATES.filter((tpl) => tpl.category === selectedCategory)
  }, [selectedCategory])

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

  if (!open) return null

  const modeItems = [
    {
      id: 'template' as const,
      icon: Sparkles,
      label: t('visualDashboard.createDialog.tabTemplate'),
      count: BUILTIN_DASHBOARD_TEMPLATES.length,
    },
    {
      id: 'import' as const,
      icon: FileJson,
      label: t('visualDashboard.createDialog.tabImport'),
    },
  ]

  return (
    <FullScreenDialog open={open} onOpenChange={onOpenChange}>
      <FullScreenDialogHeader
        title={t('visualDashboard.createDialog.title')}
        onClose={() => onOpenChange(false)}
      />

      <form
        onSubmit={(e) => {
          e.preventDefault()
          if (activeTab === 'template') {
            void handleSubmitTemplate()
          } else {
            void handleSubmitImport()
          }
        }}
        className="flex min-h-0 flex-1 flex-col"
      >
        <FullScreenDialogContent>
          {/* Left mode sidebar — hidden on mobile */}
          <FullScreenDialogSidebar className="w-[220px] md:w-[240px]">
            <div className="p-3 space-y-1">
              {modeItems.map((item) => {
                const Icon = item.icon
                const isActive = activeTab === item.id
                return (
                  <button
                    key={item.id}
                    type="button"
                    onClick={() => setActiveTab(item.id)}
                    className={cn(
                      'w-full flex items-center justify-between gap-2.5 px-3 py-2.5 rounded-lg text-sm transition-colors text-left',
                      isActive
                        ? 'bg-primary-light text-primary font-medium'
                        : 'text-muted-foreground hover:bg-muted-50 hover:text-foreground',
                    )}
                  >
                    <span className="flex items-center gap-2.5 min-w-0">
                      <Icon className="h-4 w-4 shrink-0" />
                      <span className="truncate">{item.label}</span>
                    </span>
                    {typeof item.count === 'number' && (
                      <span className="rounded-full bg-background/80 border border-border px-1.5 py-0.5 text-[11px] font-medium tabular-nums text-muted-foreground">
                        {item.count}
                      </span>
                    )}
                  </button>
                )
              })}
            </div>
          </FullScreenDialogSidebar>

          <div className="flex-1 flex flex-col min-w-0">
            {/* Mobile compact mode switcher */}
            {isMobile && (
              <div className="shrink-0 px-4 pt-3 pb-2 border-b border-border bg-background">
                <div className="grid grid-cols-2 gap-1 rounded-lg bg-muted p-1">
                  {modeItems.map((item) => {
                    const Icon = item.icon
                    const isActive = activeTab === item.id
                    return (
                      <button
                        key={item.id}
                        type="button"
                        onClick={() => setActiveTab(item.id)}
                        className={cn(
                          'flex items-center justify-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium transition-all',
                          isActive
                            ? 'bg-background text-foreground shadow-xs'
                            : 'text-muted-foreground hover:text-foreground',
                        )}
                      >
                        <Icon className="h-3.5 w-3.5" />
                        <span>{item.label}</span>
                      </button>
                    )
                  })}
                </div>
              </div>
            )}

            <FullScreenDialogMain className="p-5 md:p-8 bg-background">
              {activeTab === 'template' ? (
                <div className="max-w-5xl mx-auto space-y-6">
                  <p className="text-sm text-muted-foreground">
                    {t('visualDashboard.createDialog.subtitle')}
                  </p>

                  <div className="max-w-md space-y-1.5">
                    <Label htmlFor="create-dashboard-name" className="text-sm font-medium">
                      {t('visualDashboard.createDialog.nameLabel')}
                    </Label>
                    <Input
                      id="create-dashboard-name"
                      value={customName}
                      onChange={(e) => setCustomName(e.target.value)}
                      placeholder={getTemplateTitle(selectedTemplate.id, selectedTemplate.name)}
                      autoFocus
                      className="h-10"
                    />
                  </div>

                  <div className="space-y-3">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <Label className="text-sm font-medium">
                        {t('visualDashboard.createDialog.chooseTemplate')}
                      </Label>
                      {templateCategories.length > 1 && (
                        <div className="flex flex-wrap items-center gap-1.5">
                          <button
                            type="button"
                            onClick={() => setSelectedCategory('all')}
                            className={cn(
                              'rounded-full border px-2.5 py-0.5 text-xs font-medium transition-colors',
                              selectedCategory === 'all'
                                ? 'border-foreground bg-foreground text-background'
                                : 'border-border bg-card text-muted-foreground hover:text-foreground',
                            )}
                          >
                            {t('visualDashboard.severityAll')}
                          </button>
                          {templateCategories.map((cat) => (
                            <button
                              key={cat}
                              type="button"
                              onClick={() => setSelectedCategory(cat)}
                              className={cn(
                                'rounded-full border px-2.5 py-0.5 text-xs font-medium capitalize transition-colors',
                                selectedCategory === cat
                                  ? 'border-foreground bg-foreground text-background'
                                  : 'border-border bg-card text-muted-foreground hover:text-foreground',
                              )}
                            >
                              {cat}
                            </button>
                          ))}
                        </div>
                      )}
                    </div>

                    <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-4">
                      {filteredTemplates.map((tpl) => {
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
                              'group relative flex flex-col gap-3 rounded-xl border p-3.5 text-left transition-all',
                              'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-1',
                              isSelected
                                ? 'border-primary bg-card ring-2 ring-primary/20 shadow-sm'
                                : 'border-border bg-card/70 hover:bg-card hover:border-foreground/25',
                            )}
                          >
                            <span
                              className={cn(
                                'absolute top-3 right-3 flex h-5 w-5 items-center justify-center rounded-full border transition-all',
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
                                    'h-4 w-4 shrink-0',
                                    isSelected ? 'text-primary' : 'text-muted-foreground',
                                  )}
                                />
                                <span className="text-sm font-semibold text-foreground truncate">
                                  {getTemplateTitle(tpl.id, tpl.name)}
                                </span>
                              </div>
                              <p className="text-xs text-muted-foreground leading-snug line-clamp-2 min-h-[2.4em]">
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
              ) : (
                <div className="max-w-4xl mx-auto space-y-5">
                  <p className="text-sm text-muted-foreground">
                    {t('visualDashboard.createDialog.subtitle')}
                  </p>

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
                      'rounded-xl border border-dashed px-5 py-6 cursor-pointer transition-all flex items-center justify-between gap-4',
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
                    <div className="flex items-center gap-3.5 min-w-0">
                      <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-lg bg-card border border-border text-primary">
                        <Upload className="h-4 w-4" />
                      </div>
                      <div className="min-w-0">
                        <div className="text-sm font-medium text-foreground truncate">
                          {uploadedFileName || t('visualDashboard.createDialog.dropzoneTitle')}
                        </div>
                        <div className="text-xs text-muted-foreground truncate mt-0.5">
                          {t('visualDashboard.createDialog.dropzoneHint')}
                        </div>
                      </div>
                    </div>
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      className="shrink-0 h-8 text-xs"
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
                      <Label htmlFor="import-dashboard-json" className="text-sm font-medium">
                        {t('visualDashboard.createDialog.orPasteJson')}
                      </Label>
                      {rawJson && (
                        <button
                          type="button"
                          onClick={() => {
                            setRawJson('')
                            setUploadedFileName('')
                          }}
                          className="inline-flex items-center gap-1 text-xs text-muted-foreground hover:text-foreground transition-colors"
                        >
                          <X className="h-3.5 w-3.5" />
                          {t('visualDashboard.createDialog.clearJson')}
                        </button>
                      )}
                    </div>
                    <Textarea
                      id="import-dashboard-json"
                      value={rawJson}
                      onChange={(e) => setRawJson(e.target.value)}
                      placeholder={t('visualDashboard.createDialog.jsonPlaceholder')}
                      className="min-h-[200px] max-h-[340px] font-mono text-xs resize-y"
                    />
                  </div>

                  {parsedImport && !parsedImport.ok && (
                    <div className="flex items-start gap-2 rounded-lg border border-error/40 bg-error-light p-3 text-xs text-error">
                      <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
                      <span className="break-words">{parsedImport.error}</span>
                    </div>
                  )}

                  {parsedImport && parsedImport.ok && (
                    <div className="space-y-3 rounded-xl border border-border bg-muted/25 p-4">
                      <div className="flex items-center gap-2 text-sm font-medium text-success">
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
                              className="text-[11px] font-mono px-2 py-0.5 bg-card"
                            >
                              {count}× {type}
                            </Badge>
                          ))}
                        </div>
                      )}

                      {parsedImport.warnings.length > 0 && (
                        <div className="flex items-start gap-2 rounded-md bg-warning-light p-2.5 text-xs text-warning">
                          <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                          <div className="space-y-0.5">
                            <p className="font-medium">{t('visualDashboard.createDialog.unknownTypesTitle')}</p>
                            <p className="font-mono text-[11px]">{parsedImport.warnings.join(', ')}</p>
                          </div>
                        </div>
                      )}

                      <div className="space-y-1.5 pt-0.5 max-w-md">
                        <Label htmlFor="import-dashboard-name-override" className="text-xs font-medium">
                          {t('visualDashboard.createDialog.nameOverrideLabel')}
                        </Label>
                        <Input
                          id="import-dashboard-name-override"
                          value={importNameOverride}
                          onChange={(e) => setImportNameOverride(e.target.value)}
                          placeholder={parsedImport.dashboard.name}
                          className="h-9 text-sm bg-card"
                        />
                      </div>
                    </div>
                  )}
                </div>
              )}
            </FullScreenDialogMain>
          </div>
        </FullScreenDialogContent>

        <FullScreenDialogFooter>
          <span className="mr-auto text-xs text-muted-foreground hidden sm:inline truncate">
            {activeTab === 'template'
              ? t('visualDashboard.createDialog.doubleClickHint')
              : parsedImport?.ok
                ? t('visualDashboard.createDialog.readyHint')
                : ''}
          </span>
          <Button type="button" variant="outline" onClick={() => onOpenChange(false)}>
            {t('common.cancel')}
          </Button>
          {activeTab === 'template' ? (
            <Button type="submit" disabled={submitting} className="min-w-[120px]">
              {submitting ? (
                <>
                  <Loader2 className="mr-1.5 h-4 w-4 animate-spin" />
                  {t('visualDashboard.createDialog.creating')}
                </>
              ) : (
                t('visualDashboard.createDialog.createButton')
              )}
            </Button>
          ) : (
            <Button
              type="submit"
              disabled={submitting || !parsedImport || !parsedImport.ok}
              className="min-w-[120px]"
            >
              {submitting ? (
                <>
                  <Loader2 className="mr-1.5 h-4 w-4 animate-spin" />
                  {t('visualDashboard.createDialog.creating')}
                </>
              ) : (
                t('visualDashboard.createDialog.importButton')
              )}
            </Button>
          )}
        </FullScreenDialogFooter>
      </form>
    </FullScreenDialog>
  )
}
