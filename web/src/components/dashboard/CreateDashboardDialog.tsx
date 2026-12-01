/**
 * Create Dashboard Dialog (v1.4.3)
 *
 * Dual-mode dialog supporting:
 * - Zero-device built-in templates (`system-health`, `blank`)
 * - Portable JSON import (file upload or pasted JSON with schema preview & warnings)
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
  Sparkles,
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
  const [importNameOverride, setImportNameOverride] = useState<string>('')
  const [submitting, setSubmitting] = useState(false)

  useEffect(() => {
    if (open) {
      setActiveTab(initialTab)
      setSelectedTemplateId('system-health')
      setCustomName('')
      setRawJson('')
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

  const handleFileChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0]
    if (!file) return
    const reader = new FileReader()
    reader.onload = () => {
      if (typeof reader.result === 'string') {
        setRawJson(reader.result)
      }
    }
    reader.readAsText(file)
    e.target.value = ''
  }

  const handleSubmitTemplate = async () => {
    if (submitting) return
    setSubmitting(true)
    try {
      const effectiveName =
        customName.trim() || getTemplateTitle(selectedTemplate.id, selectedTemplate.name)
      const payload = buildDashboardFromTemplate(selectedTemplate.id, effectiveName)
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
      <DialogContent className="sm:max-w-xl">
        <DialogHeader>
          <DialogTitle>{t('visualDashboard.createDialog.title')}</DialogTitle>
          <DialogDescription>
            {t('visualDashboard.createDialog.subtitle')}
          </DialogDescription>
        </DialogHeader>

        {/* Segmented Tab Switcher */}
        <div className="grid grid-cols-2 gap-1 rounded-lg bg-muted p-1">
          <button
            type="button"
            onClick={() => setActiveTab('template')}
            className={cn(
              'flex items-center justify-center gap-1.5 rounded-md px-3 py-1.5 text-sm font-medium transition-colors',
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
              'flex items-center justify-center gap-1.5 rounded-md px-3 py-1.5 text-sm font-medium transition-colors',
              activeTab === 'import'
                ? 'bg-background text-foreground shadow-xs'
                : 'text-muted-foreground hover:text-foreground',
            )}
          >
            <FileJson className="h-3.5 w-3.5" />
            {t('visualDashboard.createDialog.tabImport')}
          </button>
        </div>

        {activeTab === 'template' ? (
          <div className="space-y-4">
            <div className="space-y-1.5">
              <Label htmlFor="create-dashboard-name">
                {t('visualDashboard.createDialog.nameLabel')}
              </Label>
              <Input
                id="create-dashboard-name"
                value={customName}
                onChange={(e) => setCustomName(e.target.value)}
                placeholder={getTemplateTitle(selectedTemplate.id, selectedTemplate.name)}
                autoFocus
              />
            </div>

            <div className="space-y-2">
              <Label>{t('visualDashboard.createDialog.chooseTemplate')}</Label>
              <div className="grid gap-2.5">
                {BUILTIN_DASHBOARD_TEMPLATES.map((tpl) => {
                  const Icon = getTemplateIcon(tpl.id)
                  const isSelected = tpl.id === selectedTemplateId
                  return (
                    <button
                      key={tpl.id}
                      type="button"
                      onClick={() => setSelectedTemplateId(tpl.id)}
                      className={cn(
                        'flex items-start gap-3 rounded-lg border p-3 text-left transition-colors',
                        isSelected
                          ? 'border-primary bg-muted'
                          : 'border-border bg-card hover:bg-muted',
                      )}
                    >
                      <div
                        className={cn(
                          'mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-md border',
                          isSelected
                            ? 'border-primary bg-primary text-primary-foreground'
                            : 'border-border bg-background text-muted-foreground',
                        )}
                      >
                        <Icon className="h-4 w-4" />
                      </div>
                      <div className="min-w-0 flex-1 space-y-1">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="text-sm font-medium text-foreground">
                            {getTemplateTitle(tpl.id, tpl.name)}
                          </span>
                          {tpl.id === 'system-health' && (
                            <Badge variant="secondary" className="text-[11px] bg-success-light text-success border-0">
                              {t('visualDashboard.templates.recommendedBadge')}
                            </Badge>
                          )}
                          {tpl.components.length > 0 && (
                            <Badge variant="outline" className="text-[11px]">
                              {t('visualDashboard.templates.widgetCountBadge').replace(
                                '{{count}}',
                                String(tpl.components.length),
                              )}
                            </Badge>
                          )}
                        </div>
                        <p className="text-xs text-muted-foreground leading-relaxed">
                          {getTemplateDesc(tpl.id, tpl.description)}
                        </p>
                      </div>
                    </button>
                  )
                })}
              </div>
            </div>

            <DialogFooter>
              <Button variant="outline" onClick={() => onOpenChange(false)}>
                {t('common.cancel')}
              </Button>
              <Button onClick={handleSubmitTemplate} disabled={submitting}>
                {t('visualDashboard.createDialog.createButton')}
              </Button>
            </DialogFooter>
          </div>
        ) : (
          <div className="space-y-4">
            <div className="flex items-center justify-between gap-2">
              <Label htmlFor="import-dashboard-json">
                {t('visualDashboard.createDialog.jsonLabel')}
              </Label>
              <div>
                <input
                  ref={fileInputRef}
                  type="file"
                  accept=".json,application/json"
                  className="hidden"
                  onChange={handleFileChange}
                />
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={() => fileInputRef.current?.click()}
                >
                  <Upload className="mr-1.5 h-3.5 w-3.5" />
                  {t('visualDashboard.createDialog.uploadFile')}
                </Button>
              </div>
            </div>

            <Textarea
              id="import-dashboard-json"
              value={rawJson}
              onChange={(e) => setRawJson(e.target.value)}
              placeholder={t('visualDashboard.createDialog.jsonPlaceholder')}
              className="min-h-[140px] font-mono text-xs"
            />

            {parsedImport && !parsedImport.ok && (
              <div className="flex items-start gap-2 rounded-md border border-error bg-muted p-2.5 text-xs text-error">
                <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
                <span>{parsedImport.error}</span>
              </div>
            )}

            {parsedImport && parsedImport.ok && (
              <div className="space-y-2.5">
                <div className="flex items-center gap-2 rounded-md bg-success-light p-2.5 text-xs text-success">
                  <CheckCircle2 className="h-4 w-4 shrink-0" />
                  <span>
                    {t('visualDashboard.createDialog.importValidSummary')
                      .replace('{{name}}', parsedImport.dashboard.name)
                      .replace('{{count}}', String(parsedImport.dashboard.components.length))}
                  </span>
                </div>

                {parsedImport.warnings.length > 0 && (
                  <div className="flex items-start gap-2 rounded-md bg-warning-light p-2.5 text-xs text-warning">
                    <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
                    <div className="space-y-0.5">
                      <p className="font-medium">{t('visualDashboard.createDialog.unknownTypesTitle')}</p>
                      <p>{parsedImport.warnings.join(', ')}</p>
                    </div>
                  </div>
                )}

                <div className="space-y-1.5">
                  <Label htmlFor="import-dashboard-name-override">
                    {t('visualDashboard.createDialog.nameOverrideLabel')}
                  </Label>
                  <Input
                    id="import-dashboard-name-override"
                    value={importNameOverride}
                    onChange={(e) => setImportNameOverride(e.target.value)}
                    placeholder={parsedImport.dashboard.name}
                  />
                </div>
              </div>
            )}

            <DialogFooter>
              <Button variant="outline" onClick={() => onOpenChange(false)}>
                {t('common.cancel')}
              </Button>
              <Button
                onClick={handleSubmitImport}
                disabled={submitting || !parsedImport || !parsedImport.ok}
              >
                {t('visualDashboard.createDialog.importButton')}
              </Button>
            </DialogFooter>
          </div>
        )}
      </DialogContent>
    </Dialog>
  )
}
