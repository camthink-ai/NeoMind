/**
 * ThinkingBlock - Displays AI reasoning process
 *
 * Supports two modes:
 * 1. Per-round thinking (roundThinking provided): shows thinking grouped by round
 * 2. Simple thinking (only `thinking` provided): shows as a single block
 *
 * Inline mode (inside TurnTimeline): one-line `思考 · N 字`, default collapsed.
 */

import { useEffect, useState } from "react"
import { useTranslation } from "react-i18next"
import { ChevronDown, Sparkles } from "lucide-react"
import { cn } from "@/lib/utils"
import { useLiveElapsed } from "@/hooks/useLiveElapsed"
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible"

interface ThinkingBlockProps {
  thinking?: string
  /** Per-round thinking for grouped rendering with visual differentiation */
  roundThinking?: Record<number, string>
  isStreaming?: boolean
  defaultExpanded?: boolean
  /** Inline mode: no outer card chrome or internal divider, for embedding
   *  inside a round of the execution timeline. */
  inline?: boolean
  /** Shared turn-level start timestamp (ms) so standalone->timeline transition does not reset elapsed seconds. */
  startedAt?: number
}

export function ThinkingBlock({
  thinking,
  roundThinking,
  isStreaming = false,
  defaultExpanded = false,
  inline = false,
  startedAt,
}: ThinkingBlockProps) {
  const { t } = useTranslation("chat")
  const [isExpanded, setIsExpanded] = useState(defaultExpanded)
  const [streamStartedAt, setStreamStartedAt] = useState<number | undefined>(() =>
    isStreaming ? (startedAt ?? Date.now()) : undefined
  )

  useEffect(() => {
    if (isStreaming) {
      setStreamStartedAt((prev) => startedAt ?? prev ?? Date.now())
    } else {
      setStreamStartedAt(undefined)
    }
  }, [isStreaming, startedAt])

  const liveElapsed = useLiveElapsed(startedAt ?? streamStartedAt, isStreaming)

  // Determine what to render
  const hasRoundThinking = roundThinking && Object.keys(roundThinking).length > 0
  const hasSimpleThinking = !!thinking

  if (!hasRoundThinking && !hasSimpleThinking) return null

  // Calculate total thinking length for summary
  const totalLength = hasRoundThinking
    ? Object.values(roundThinking!).reduce((sum, s) => sum + s.length, 0)
    : (thinking?.length ?? 0)

  const roundCount = hasRoundThinking ? Object.keys(roundThinking!).length : 0

  return (
    <Collapsible
      open={isExpanded}
      onOpenChange={setIsExpanded}
      className={cn(
        inline
          ? "min-w-0"
          : "mb-3 min-w-0"
      )}
    >
      <CollapsibleTrigger asChild>
        <button
          type="button"
          className="flex w-fit max-w-full items-center gap-1.5 min-h-[24px] p-0 text-left text-chat-body sm:text-chat-body-lg text-muted-foreground transition-colors hover:text-foreground focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring focus-visible:-outline-offset-2"
        >
          <Sparkles className="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden="true" />
          {inline ? (
            <span className={cn("min-w-0 truncate", isStreaming && "chat-shimmer-text")}>
              {t("thinking.inlineTitle")}
              {isStreaming ? (
                <>
                  {" · "}
                  <span className="tabular-nums">{liveElapsed || "1s"}</span>
                </>
              ) : (
                <>
                  {" · "}
                  <span className="tabular-nums">
                    {t("chat:thinking.characters", { count: totalLength })}
                  </span>
                </>
              )}
            </span>
          ) : (
            <span className={cn("min-w-0 truncate", isStreaming && "chat-shimmer-text")}>
              <span className="font-medium">{t("thinking.title")}</span>
              {roundCount > 1 && (
                <span>
                  {" · "}
                  {t("chat:thinking.rounds", { count: roundCount })}
                </span>
              )}
              {" · "}
              {isStreaming ? (
                <span className="tabular-nums">{liveElapsed || "1s"}</span>
              ) : (
                <span className="tabular-nums">
                  {t("chat:thinking.characters", { count: totalLength })}
                </span>
              )}
            </span>
          )}

          <ChevronDown
            className={cn(
              "h-4 w-4 shrink-0 text-current transition-transform duration-normal",
              isExpanded && "rotate-180"
            )}
            aria-hidden="true"
          />
        </button>
      </CollapsibleTrigger>

      <CollapsibleContent className="overflow-hidden motion-safe:data-[state=open]:animate-collapsible-down">
        <div className="pt-2">
          {hasRoundThinking ? (
            <PerRoundThinking rounds={roundThinking!} isStreaming={isStreaming} />
          ) : (
            <div className="text-chat-body sm:text-chat-body-lg leading-relaxed text-muted-foreground whitespace-pre-wrap break-words">
              {thinking}
              {isStreaming && (
                <span className="inline-block w-1 h-3.5 bg-current motion-safe:animate-pulse ml-0.5 align-middle" />
              )}
            </div>
          )}
        </div>
      </CollapsibleContent>
    </Collapsible>
  )
}

/** Per-round thinking with visual differentiation */
function PerRoundThinking({
  rounds,
  isStreaming,
}: {
  rounds: Record<number, string>
  isStreaming: boolean
}) {
  const sortedRounds = Object.entries(rounds)
    .map(([k, v]) => [Number(k), v] as [number, string])
    .sort((a, b) => a[0] - b[0])

  if (sortedRounds.length === 0) return null

  // If only one round, render without label
  if (sortedRounds.length === 1) {
    const [, text] = sortedRounds[0]
    return (
      <div className="text-chat-body sm:text-chat-body-lg leading-relaxed text-muted-foreground whitespace-pre-wrap break-words">
        {text}
        {isStreaming && (
          <span className="bg-current motion-safe:animate-pulse align-middle ml-0.5 inline-block w-1 h-3.5" />
        )}
      </div>
    )
  }

  // Multiple rounds — stacked paragraphs, no R1/Rn chrome.
  return (
    <div className="flex flex-col gap-2">
      {sortedRounds.map(([round, text], idx) => (
        <div
          key={round}
          className="text-chat-body sm:text-chat-body-lg leading-relaxed text-muted-foreground whitespace-pre-wrap break-words"
        >
          {text}
          {idx === sortedRounds.length - 1 && isStreaming && (
            <span className="bg-current motion-safe:animate-pulse align-middle ml-0.5 inline-block w-1 h-3.5" />
          )}
        </div>
      ))}
    </div>
  )
}
