import { useEffect, useState } from "react"
import CodeMirror from "@uiw/react-codemirror"
import { useTranslation } from "react-i18next"
import {
  AlertCircle,
  AlertTriangle,
  BookOpen,
  CheckCircle2,
  Download,
  Loader2,
  Pencil,
  Plus,
  Save,
  X,
} from "lucide-react"
import { LoadingState } from "@/components/shared"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  FullScreenDialog,
  FullScreenDialogContent,
  FullScreenDialogFooter,
  FullScreenDialogHeader,
} from "@/components/automation/dialog"
import { api } from "@/lib/api"
import { fontMonoStack } from "@/design-system/tokens/typography"
import type { SkillDetail, ValidateSkillResponse } from "@/types/skill"
import { categoryConfig } from "./skillImportExport"

export interface SkillEditorDialogProps {
  open: boolean
  mode: "view" | "create" | "edit"
  skill: SkillDetail | null
  content: string
  loading: boolean
  saving: boolean
  isDark: boolean
  onContentChange: (value: string) => void
  onClose: () => void
  onSwitchToEdit: () => void
  onSave: () => void
  onDownload: () => void
}

export function SkillEditorDialog({
  open,
  mode,
  skill,
  content,
  loading,
  saving,
  isDark,
  onContentChange,
  onClose,
  onSwitchToEdit,
  onSave,
  onDownload,
}: SkillEditorDialogProps) {
  const { t } = useTranslation("agents")
  const [validating, setValidating] = useState(false)
  const [validation, setValidation] = useState<ValidateSkillResponse | null>(null)

  useEffect(() => {
    if (!open || mode === "view" || loading) {
      setValidating(false)
      setValidation(null)
      return
    }

    let cancelled = false
    setValidating(true)
    const timer = window.setTimeout(async () => {
      try {
        const res = await api.validateSkill(content)
        if (!cancelled) {
          setValidation(res)
        }
      } catch {
        if (!cancelled) {
          setValidation(null)
        }
      } finally {
        if (!cancelled) {
          setValidating(false)
        }
      }
    }, 300)

    return () => {
      cancelled = true
      window.clearTimeout(timer)
    }
  }, [open, mode, loading, content])

  const dialogTitle = mode === "create" ? t("agents:skills.createNewSkill") : skill?.name || ""
  const lineCount = content.split("\n").filter((line) => line.trim()).length
  const saveBlocked = saving || loading || (validation !== null && !validation.valid)
  const visibleIssues = validation
    ? validation.issues.filter(
        (issue) => !(validation.parse_error && issue.code === "PARSE_ERROR"),
      )
    : []
  const hasDiagnostics =
    mode !== "view" &&
    validation !== null &&
    (Boolean(validation.parse_error) || visibleIssues.length > 0)

  return (
    <FullScreenDialog
      open={open}
      onOpenChange={(nextOpen) => {
        if (!nextOpen) onClose()
      }}
    >
      <FullScreenDialogHeader
        icon={
          mode === "create" ? (
            <Plus className="h-5 w-5" />
          ) : (
            <BookOpen className="h-5 w-5" />
          )
        }
        iconBg={
          skill
            ? categoryConfig[skill.category]?.color || "bg-muted"
            : "bg-success-light"
        }
        iconColor={mode === "create" ? "text-success" : undefined}
        title={dialogTitle}
        onClose={onClose}
      />

      <FullScreenDialogContent>
        {loading ? (
          <LoadingState size="lg" className="h-full" />
        ) : (
          <div className="flex h-full w-full flex-col overflow-hidden">
            <div className="min-h-0 flex-1 overflow-hidden">
              <CodeMirror
                value={content}
                height="100%"
                onChange={mode !== "view" ? (val) => onContentChange(val) : undefined}
                editable={mode !== "view"}
                theme={isDark ? "dark" : "light"}
                style={{
                  fontSize: "14px",
                  fontFamily: fontMonoStack,
                  height: "100%",
                  width: "100%",
                }}
              />
            </div>

            {hasDiagnostics && validation && (
              <div
                data-testid="skill-validation-panel"
                className="max-h-36 shrink-0 space-y-1.5 overflow-y-auto border-t bg-muted/40 px-4 py-2.5 text-xs"
              >
                {validation.parse_error && (
                  <div className="flex items-start gap-2 rounded-md border border-destructive/30 bg-destructive/10 px-2.5 py-1.5 text-destructive">
                    <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                    <div>
                      <span className="font-mono font-semibold mr-1.5">
                        {t("agents:skills.validationParseError")}:
                      </span>
                      <span>{validation.parse_error}</span>
                    </div>
                  </div>
                )}

                {visibleIssues.map((issue, idx) => {
                  const isError = issue.severity === "error"
                  return (
                    <div
                      key={`${issue.code}-${idx}`}
                      className={
                        isError
                          ? "flex items-start gap-2 rounded-md border border-destructive/30 bg-destructive/10 px-2.5 py-1.5 text-destructive"
                          : "flex items-start gap-2 rounded-md border border-warning/30 bg-warning/10 px-2.5 py-1.5 text-foreground"
                      }
                    >
                      {isError ? (
                        <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                      ) : (
                        <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-warning" />
                      )}
                      <div className="min-w-0">
                        <span className="mr-1.5 font-mono font-semibold">[{issue.code}]</span>
                        <span>{issue.message}</span>
                      </div>
                    </div>
                  )
                })}
              </div>
            )}
          </div>
        )}
      </FullScreenDialogContent>

      <FullScreenDialogFooter>
        <div className="flex w-full flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-xs text-muted-foreground">
              {t("agents:skills.lines", { count: lineCount })}
            </span>

            {mode !== "view" && validating && (
              <Badge variant="outline" className="gap-1 text-xs">
                <Loader2 className="h-3 w-3 animate-spin" />
                {t("agents:skills.validationChecking")}
              </Badge>
            )}

            {mode !== "view" && !validating && validation && validation.valid && validation.issues.length === 0 && (
              <Badge variant="outline" className="gap-1 border-success/40 bg-success-light text-success text-xs">
                <CheckCircle2 className="h-3 w-3" />
                {t("agents:skills.validationValid")}
              </Badge>
            )}

            {mode !== "view" && !validating && validation && validation.valid && validation.issues.length > 0 && (
              <Badge variant="outline" className="gap-1 border-warning/40 bg-warning/10 text-xs">
                <AlertTriangle className="h-3 w-3 text-warning" />
                {t("agents:skills.validationValidWithWarnings", { count: validation.issues.length })}
              </Badge>
            )}

            {mode !== "view" && !validating && validation && !validation.valid && (
              <Badge variant="destructive" className="gap-1 text-xs">
                <AlertCircle className="h-3 w-3" />
                {t("agents:skills.validationInvalid", {
                  count: validation.issues.filter((i) => i.severity === "error").length || 1,
                })}
              </Badge>
            )}
          </div>

          <div className="flex items-center gap-2">
            <Button variant="outline" onClick={onDownload} disabled={loading || !content.trim()}>
              <Download className="mr-1 h-4 w-4" />
              {t("agents:skills.exportSingle")}
            </Button>

            {mode === "view" && skill?.origin !== "builtin" && (
              <Button onClick={onSwitchToEdit}>
                <Pencil className="mr-1 h-4 w-4" />
                {t("agents:skills.btnEdit")}
              </Button>
            )}

            {mode !== "view" && (
              <>
                <Button variant="outline" onClick={onClose} disabled={saving}>
                  <X className="mr-1 h-4 w-4" />
                  {t("agents:skills.btnCancel")}
                </Button>
                <Button onClick={onSave} disabled={saveBlocked}>
                  {saving ? (
                    <Loader2 className="mr-1 h-4 w-4 animate-spin" />
                  ) : (
                    <Save className="mr-1 h-4 w-4" />
                  )}
                  {saving
                    ? t("agents:skills.btnSaving")
                    : mode === "create"
                      ? t("agents:skills.btnCreate")
                      : t("agents:skills.btnSave")}
                </Button>
              </>
            )}
          </div>
        </div>
      </FullScreenDialogFooter>
    </FullScreenDialog>
  )
}
