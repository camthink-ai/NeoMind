import { useEffect, useRef, useState } from "react"
import { useTranslation } from "react-i18next"
import { FlaskConical, Loader2, ShieldAlert } from "lucide-react"
import { UnifiedFormDialog } from "@/components/dialog/UnifiedFormDialog"
import { EmptyStateCompact } from "@/components/shared/EmptyState"
import { LoadingState } from "@/components/shared/LoadingState"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { useErrorHandler } from "@/hooks/useErrorHandler"
import { api } from "@/lib/api"
import type { MatchResult, MatchTestResponse } from "@/types/skill"

export interface SkillMatchTesterDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  onOpenSkill?: (skillId: string) => void
}

export function SkillMatchTesterDialog({
  open,
  onOpenChange,
  onOpenSkill,
}: SkillMatchTesterDialogProps) {
  const { t } = useTranslation(["agents", "common"])
  const { handleError } = useErrorHandler()
  const [query, setQuery] = useState("")
  const [running, setRunning] = useState(false)
  const [result, setResult] = useState<MatchTestResponse | null>(null)
  const requestSeqRef = useRef(0)

  useEffect(() => {
    if (!open) {
      requestSeqRef.current += 1
      setQuery("")
      setResult(null)
      setRunning(false)
    }
  }, [open])

  const handleRun = async (event?: React.FormEvent) => {
    event?.preventDefault()
    const trimmed = query.trim()
    if (!trimmed) return

    const requestId = ++requestSeqRef.current
    setRunning(true)
    try {
      const response = await api.matchSkills(trimmed)
      if (requestId !== requestSeqRef.current) return
      setResult(response)
    } catch (error) {
      if (requestId !== requestSeqRef.current) return
      handleError(error, { operation: "Test skill matching" })
    } finally {
      if (requestId === requestSeqRef.current) {
        setRunning(false)
      }
    }
  }

  const renderOriginBadge = (origin: string) => (
    <Badge variant="outline" className="text-[11px]">
      {origin === "user"
        ? t("agents:skills.originCustom")
        : origin === "extension"
          ? t("agents:skills.originExtension", "Extension")
          : t("agents:skills.originBuiltin")}
    </Badge>
  )

  const renderMatchCard = (item: MatchResult) => (
    <div
      key={item.skill_id}
      className="space-y-2 rounded-lg border bg-card p-3 text-sm"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2 min-w-0">
          {onOpenSkill ? (
            <button
              type="button"
              onClick={() => onOpenSkill(item.skill_id)}
              className="font-medium text-primary hover:underline text-left truncate"
            >
              {item.skill_name}
            </button>
          ) : (
            <span className="font-medium truncate">{item.skill_name}</span>
          )}
          <span className="font-mono text-xs text-muted-foreground">{item.skill_id}</span>
          {renderOriginBadge(item.origin)}
          <Badge
            variant={item.included_in_budget ? "secondary" : "outline"}
            className="text-[11px]"
          >
            {item.included_in_budget ? t("agents:skills.matchInBudget") : t("agents:skills.matchOverBudget")}
          </Badge>
          {item.reranked_by_sysone && (
            <Badge variant="outline" className="text-[11px]">
              {t("agents:skills.matchSysoneReranked")}
            </Badge>
          )}
        </div>

        <div className="flex items-center gap-2 font-mono text-xs text-muted-foreground">
          <span>{t("agents:skills.matchScore", { score: item.score.toFixed(2) })}</span>
          {!(item.reranked_by_sysone && item.bm25_score === 0) && (
            <>
              <span>·</span>
              <span>{t("agents:skills.matchBm25", { score: item.bm25_score.toFixed(2) })}</span>
            </>
          )}
        </div>
      </div>

      {(item.matched_keywords.length > 0 || item.matched_phrases.length > 0) && (
        <div className="flex flex-wrap items-center gap-1.5 text-xs">
          {item.matched_keywords.length > 0 && (
            <span className="text-muted-foreground mr-0.5">{t("agents:skills.matchKeywords")}:</span>
          )}
          {item.matched_keywords.map((kw) => (
            <Badge key={`kw-${kw}`} variant="secondary" className="font-mono text-[11px]">
              {kw}
            </Badge>
          ))}
          {item.matched_phrases.length > 0 && (
            <span className="text-muted-foreground ml-1 mr-0.5">
              {t("agents:skills.matchPhrases")}:
            </span>
          )}
          {item.matched_phrases.map((phrase) => (
            <Badge key={`ph-${phrase}`} variant="outline" className="font-mono text-[11px]">
              {phrase}
            </Badge>
          ))}
        </div>
      )}

      {item.body_preview && (
        <p className="line-clamp-2 text-xs text-muted-foreground">{item.body_preview}</p>
      )}
    </div>
  )

  return (
    <UnifiedFormDialog
      open={open}
      onOpenChange={onOpenChange}
      title={t("agents:skills.matchTester")}
      icon={<FlaskConical className="h-4 w-4" />}
      width="xl"
      showCancelButton={true}
      cancelLabel={t("common:close")}
    >
      <div className="space-y-4">
        <p className="text-sm text-muted-foreground">
          {t("agents:skills.matchTesterDesc")}
        </p>

        <form onSubmit={handleRun} className="flex items-center gap-2">
          <Input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t("agents:skills.matchQueryPlaceholder")}
            aria-label={t("agents:skills.matchQueryPlaceholder")}
            className="h-9 flex-1"
          />
          <Button
            type="submit"
            size="sm"
            className="h-9 shrink-0"
            disabled={running || !query.trim()}
          >
            {running && <Loader2 className="mr-1.5 h-4 w-4 animate-spin" />}
            {running ? t("agents:skills.matchRunning") : t("agents:skills.matchRun")}
          </Button>
        </form>

        {!result ? (
          <div className="flex min-h-[160px] items-center justify-center rounded-xl border border-dashed border-border bg-muted-20 px-4">
            {running ? (
              <LoadingState size="sm" text={t("agents:skills.matchRunning")} />
            ) : (
              <EmptyStateCompact
                title={t("agents:skills.matchIdleTitle")}
                description={t("agents:skills.matchIdleDesc")}
              />
            )}
          </div>
        ) : (
          <div className="space-y-4">
            <div className="space-y-2">
              <h4 className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
                {t("agents:skills.matchMatchesTitle", { count: result.matches.length })}
              </h4>
              {result.matches.length === 0 ? (
                <div className="flex min-h-[120px] items-center justify-center rounded-xl border border-dashed border-border bg-muted-20 px-4">
                  <EmptyStateCompact
                    title={t("agents:skills.matchEmpty")}
                    description={t("agents:skills.matchEmptyHint")}
                  />
                </div>
              ) : (
                <div className="space-y-2">{result.matches.map(renderMatchCard)}</div>
              )}
            </div>

            {result.excluded_by_anti_trigger.length > 0 && (
              <div className="space-y-2" data-testid="skill-match-excluded">
                <h4 className="flex items-center gap-1.5 text-xs font-medium uppercase tracking-wide text-destructive">
                  <ShieldAlert className="h-3.5 w-3.5" />
                  {t("agents:skills.matchExcludedTitle", {
                    count: result.excluded_by_anti_trigger.length,
                  })}
                </h4>
                <div className="space-y-2">
                  {result.excluded_by_anti_trigger.map((item) => (
                    <div
                      key={`excluded-${item.skill_id}`}
                      className="space-y-1.5 rounded-lg border border-destructive/30 bg-destructive/5 p-3 text-sm"
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex items-center gap-2">
                          <span className="font-medium">{item.skill_name}</span>
                          <span className="font-mono text-xs text-muted-foreground">
                            {item.skill_id}
                          </span>
                          {renderOriginBadge(item.origin)}
                        </div>
                        <span className="font-mono text-xs text-muted-foreground">
                          {t("agents:skills.matchBm25", { score: item.bm25_score.toFixed(2) })}
                        </span>
                      </div>
                      {item.anti_triggered_keywords.length > 0 && (
                        <div className="flex flex-wrap items-center gap-1.5 text-xs">
                          <span className="text-destructive">
                            {t("agents:skills.matchAntiTriggered")}:
                          </span>
                          {item.anti_triggered_keywords.map((kw) => (
                            <Badge
                              key={`anti-${kw}`}
                              variant="destructive"
                              className="font-mono text-[11px]"
                            >
                              {kw}
                            </Badge>
                          ))}
                        </div>
                      )}
                    </div>
                  ))}
                </div>
              </div>
            )}
          </div>
        )}
      </div>
    </UnifiedFormDialog>
  )
}
