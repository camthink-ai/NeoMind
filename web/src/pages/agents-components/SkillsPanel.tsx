/**
 * SkillsPanel - Skill management panel for the AI Agent page.
 *
 * Displays user-defined skills using ResponsiveTable, with live validation,
 * match tester, .md/.zip import-export, and unified fullscreen editor.
 */

import { useState, useEffect, useCallback, forwardRef, useImperativeHandle, useRef } from "react"
import {
  Download,
  Eye,
  Pencil,
  Trash2,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import { ResponsiveTable, EmptyState } from "@/components/shared"
import { useErrorHandler } from "@/hooks/useErrorHandler"
import { useIsMobile } from "@/hooks/useMobile"
import { useToast } from "@/hooks/use-toast"
import { confirm } from "@/hooks/use-confirm"
import { api } from "@/lib/api"
import type { SkillSummary, SkillDetail } from "@/types/skill"
import {
  defaultSkillTemplate,
  downloadMarkdownFile,
  exportSkillsAsZip,
  readImportedMarkdownFiles,
  reconstructSkillContent,
  type SkillRow,
} from "./skills/skillImportExport"
import { SkillEditorDialog } from "./skills/SkillEditorDialog"
import { SkillMatchTesterDialog } from "./skills/SkillMatchTesterDialog"
import {
  getSkillTableColumns,
  renderSkillMobileBody,
  renderSkillTableCell,
} from "./skills/SkillTableCells"

export interface SkillsPanelHandle {
  openCreate: () => void
  openMatchTester: () => void
  openImport: () => void
  exportAll: () => void
  reload: () => void
}

export interface SkillsPanelProps {
  onPaginationChange?: (info: {
    total: number
    pageSize: number
    currentPage: number
    onPageChange: (page: number) => void
    loading: boolean
  }) => void
}

export const SkillsPanel = forwardRef<SkillsPanelHandle, SkillsPanelProps>(function SkillsPanel(
  { onPaginationChange },
  ref,
) {
  const { handleError } = useErrorHandler()
  const { toast } = useToast()
  const { t } = useTranslation("agents")
  const isMobile = useIsMobile()
  const fileInputRef = useRef<HTMLInputElement>(null)

  const [skills, setSkills] = useState<SkillSummary[]>([])
  const [total, setTotal] = useState(0)
  const [loading, setLoading] = useState(true)
  const [currentPage, setCurrentPage] = useState(1)
  const [pageSize] = useState(10)

  const [dialogOpen, setDialogOpen] = useState(false)
  const [dialogMode, setDialogMode] = useState<"view" | "create" | "edit">("view")
  const [dialogContent, setDialogContent] = useState(defaultSkillTemplate)
  const [dialogSkill, setDialogSkill] = useState<SkillDetail | null>(null)
  const [dialogLoading, setDialogLoading] = useState(false)
  const [saving, setSaving] = useState(false)

  const [matchTesterOpen, setMatchTesterOpen] = useState(false)
  const importingRef = useRef(false)
  const exportingRef = useRef(false)

  const isDark =
    typeof document !== "undefined" &&
    (document.documentElement.getAttribute("data-theme") === "dark" ||
      document.documentElement.classList.contains("dark"))

  const loadSkills = useCallback(async () => {
    setLoading(true)
    try {
      const res = await api.listSkills(currentPage, pageSize)
      if (isMobile && currentPage > 1) {
        setSkills((prev) => {
          const existingIds = new Set(prev.map((s) => s.id))
          const unique = res.skills.filter((s) => !existingIds.has(s.id))
          return [...prev, ...unique]
        })
      } else {
        setSkills(res.skills)
      }
      setTotal(res.total)
    } catch (e) {
      handleError(e, { operation: "Load skills", showToast: false })
    } finally {
      setLoading(false)
    }
  }, [handleError, currentPage, pageSize, isMobile])

  useEffect(() => {
    loadSkills()
  }, [loadSkills])

  const handlePageChange = useCallback(
    (page: number) => {
      setCurrentPage(page)
      setLoading(true)
      if (!isMobile) {
        const scrollContainer = document.querySelector("[data-page-scroll-container]")
        if (scrollContainer) scrollContainer.scrollTo({ top: 0 })
      }
    },
    [isMobile],
  )

  useEffect(() => {
    onPaginationChange?.({
      total,
      pageSize,
      currentPage,
      onPageChange: handlePageChange,
      loading,
    })
  }, [total, pageSize, currentPage, loading, onPaginationChange, handlePageChange])

  const handleView = useCallback(
    async (id: string) => {
      setDialogLoading(true)
      setDialogOpen(true)
      setDialogMode("view")
      try {
        const detail = await api.getSkill(id)
        setDialogSkill(detail)
        setDialogContent(reconstructSkillContent(detail))
      } catch (e) {
        handleError(e, { operation: "Load skill detail" })
        setDialogOpen(false)
      } finally {
        setDialogLoading(false)
      }
    },
    [handleError],
  )

  const handleEdit = useCallback(
    async (id: string) => {
      setDialogLoading(true)
      setDialogOpen(true)
      setDialogMode("edit")
      try {
        const detail = await api.getSkill(id)
        setDialogSkill(detail)
        setDialogContent(reconstructSkillContent(detail))
      } catch (e) {
        handleError(e, { operation: "Load skill for editing" })
        setDialogOpen(false)
      } finally {
        setDialogLoading(false)
      }
    },
    [handleError],
  )

  const handleCreate = useCallback(() => {
    setDialogSkill(null)
    setDialogContent(defaultSkillTemplate)
    setDialogMode("create")
    setDialogOpen(true)
  }, [])

  const handleDownloadSkill = useCallback(
    async (id: string) => {
      try {
        const detail = await api.getSkill(id)
        downloadMarkdownFile(detail.id, reconstructSkillContent(detail))
      } catch (e) {
        handleError(e, { operation: "Download skill" })
      }
    },
    [handleError],
  )

  const handleExportAll = useCallback(async () => {
    if (exportingRef.current) return
    exportingRef.current = true
    try {
      const allUserSkills: SkillSummary[] = []
      let totalPages = 1
      for (let page = 1; page <= totalPages; page += 1) {
        const listRes = await api.listSkills(page, 100, "user")
        if (listRes.skills.length === 0) break
        allUserSkills.push(...listRes.skills)
        totalPages = listRes.total_pages || Math.ceil(listRes.total / 100) || 1
        if (allUserSkills.length >= listRes.total) break
      }
      if (allUserSkills.length === 0) return
      const details = await Promise.all(allUserSkills.map((item) => api.getSkill(item.id)))
      await exportSkillsAsZip(details)
      toast({ title: t("agents:skills.exportDone", { count: details.length }) })
    } catch (e) {
      handleError(e, { operation: "Export skills" })
      toast({ title: t("agents:skills.exportFailed"), variant: "destructive" })
    } finally {
      exportingRef.current = false
    }
  }, [handleError, t, toast])

  const triggerImport = useCallback(() => {
    if (importingRef.current) return
    fileInputRef.current?.click()
  }, [])

  const handleImportFiles = useCallback(
    async (event: React.ChangeEvent<HTMLInputElement>) => {
      const files = event.target.files
      if (!files || files.length === 0 || importingRef.current) return

      importingRef.current = true
      try {
        const entries = await readImportedMarkdownFiles(files)
        if (entries.length === 0) {
          toast({ title: t("agents:skills.importEmpty"), variant: "destructive" })
          return
        }

        let imported = 0
        let skipped = 0
        for (const entry of entries) {
          try {
            const check = await api.validateSkill(entry.content)
            if (!check.valid) {
              skipped += 1
              continue
            }
            await api.createSkill(entry.content)
            imported += 1
          } catch {
            skipped += 1
          }
        }

        const skippedPart =
          skipped > 0 ? t("agents:skills.importSkippedSuffix", { skipped }) : ""
        toast({
          title: t("agents:skills.importDone", { imported, skippedPart }),
          variant: imported === 0 ? "destructive" : "default",
        })
        if (imported > 0) {
          void loadSkills()
        }
      } catch (e) {
        handleError(e, { operation: "Import skills" })
        toast({ title: t("agents:skills.importFailed"), variant: "destructive" })
      } finally {
        event.target.value = ""
        importingRef.current = false
      }
    },
    [handleError, loadSkills, t, toast],
  )

  useImperativeHandle(
    ref,
    () => ({
      openCreate: handleCreate,
      openMatchTester: () => setMatchTesterOpen(true),
      openImport: triggerImport,
      exportAll: () => {
        void handleExportAll()
      },
      reload: () => {
        void loadSkills()
      },
    }),
    [handleCreate, handleExportAll, loadSkills, triggerImport],
  )

  const handleSave = async () => {
    setSaving(true)
    try {
      if (dialogMode === "create") {
        await api.createSkill(dialogContent)
      } else if (dialogSkill) {
        await api.updateSkill(dialogSkill.id, dialogContent)
      }
      toast({
        title:
          dialogMode === "create" ? t("agents:skills.skillCreated") : t("agents:skills.skillUpdated"),
      })
      setDialogOpen(false)
      void loadSkills()
    } catch (e) {
      handleError(e, { operation: "Save skill" })
    } finally {
      setSaving(false)
    }
  }

  const handleDelete = async (id: string, name: string) => {
    const confirmed = await confirm({
      title: t("agents:skills.deleteSkill"),
      description: t("agents:skills.deleteConfirm", { name }),
      confirmText: t("agents:skills.delete"),
      cancelText: t("agents:skills.cancel"),
      variant: "destructive",
    })
    if (!confirmed) return

    try {
      await api.deleteSkill(id)
      toast({ title: t("agents:skills.skillDeleted", { name }) })
      void loadSkills()
    } catch (e) {
      handleError(e, { operation: "Delete skill" })
    }
  }

  const tableData: SkillRow[] = skills.map((skill) => ({
    id: skill.id,
    name: skill.name,
    origin: skill.origin,
    category: skill.category,
    priority: skill.priority,
    keywords: skill.keywords,
    body_length: skill.body_length,
    hit_count: skill.hit_count ?? 0,
    last_used_at: skill.last_used_at ?? null,
  }))

  return (
    <>
      <input
        ref={fileInputRef}
        type="file"
        accept=".md,.zip"
        multiple
        onChange={handleImportFiles}
        className="hidden"
        aria-label={t("agents:skills.importBtn")}
      />

      <ResponsiveTable
        columns={getSkillTableColumns(t)}
        data={tableData}
        rowKey={(row: SkillRow) => row.id}
        loading={loading}
        onRowClick={(row: SkillRow) => handleView(row.id)}
        renderMobileBody={(rowData) => renderSkillMobileBody(rowData as SkillRow, t)}
        renderCell={(columnKey, rowData) => renderSkillTableCell(columnKey, rowData, t)}
        actions={
          isMobile
            ? [
                {
                  label: t("agents:skills.actionEdit"),
                  icon: <Pencil className="h-4 w-4" />,
                  show: (row) => row.origin !== "builtin",
                  onClick: (row) => handleEdit(row.id),
                },
                {
                  label: t("agents:skills.actionDownload"),
                  icon: <Download className="h-4 w-4" />,
                  onClick: (row) => {
                    void handleDownloadSkill(row.id)
                  },
                },
                {
                  label: t("agents:skills.actionDelete"),
                  icon: <Trash2 className="h-4 w-4" />,
                  show: (row) => row.origin !== "builtin",
                  onClick: (row) => handleDelete(row.id, row.name),
                },
              ]
            : [
                {
                  label: t("agents:skills.actionView"),
                  icon: <Eye className="h-4 w-4" />,
                  onClick: (row) => handleView(row.id),
                },
                {
                  label: t("agents:skills.actionEdit"),
                  icon: <Pencil className="h-4 w-4" />,
                  show: (row) => row.origin !== "builtin",
                  onClick: (row) => handleEdit(row.id),
                },
                {
                  label: t("agents:skills.actionDownload"),
                  icon: <Download className="h-4 w-4" />,
                  onClick: (row) => {
                    void handleDownloadSkill(row.id)
                  },
                },
                {
                  label: t("agents:skills.actionDelete"),
                  icon: <Trash2 className="h-4 w-4" />,
                  show: (row) => row.origin !== "builtin",
                  onClick: (row) => handleDelete(row.id, row.name),
                },
              ]
        }
        emptyState={
          <EmptyState title={t("agents:skills.emptyTitle")} description={t("agents:skills.emptyDesc")} />
        }
      />

      <SkillEditorDialog
        open={dialogOpen}
        mode={dialogMode}
        skill={dialogSkill}
        content={dialogContent}
        loading={dialogLoading}
        saving={saving}
        isDark={isDark}
        onContentChange={setDialogContent}
        onClose={() => setDialogOpen(false)}
        onSwitchToEdit={() => {
          if (dialogSkill) setDialogMode("edit")
        }}
        onSave={handleSave}
        onDownload={() =>
          downloadMarkdownFile(dialogSkill?.id || "skill", dialogContent)
        }
      />

      <SkillMatchTesterDialog
        open={matchTesterOpen}
        onOpenChange={setMatchTesterOpen}
        onOpenSkill={(id) => {
          setMatchTesterOpen(false)
          void handleView(id)
        }}
      />
    </>
  )
})
