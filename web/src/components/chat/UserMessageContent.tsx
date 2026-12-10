/**
 * User bubble body: renders optional leading `/skill-id` chip (when resolvable
 * to a known skill) plus inline `@` reference chips or markdown prose.
 */

import { BookOpen } from "lucide-react"
import { useTranslation } from "react-i18next"
import type { ChatContentNode } from "@/types"
import type { SkillSummary } from "@/types/skill"
import { contentNodesHaveReferences } from "@/lib/chat/contentProtocol"
import {
  extractLeadingSkillFromContentNodes,
  parseLeadingSlashSkillPrefix,
} from "@/lib/chat/slashSkill"
import { useSlashSkillsCatalog } from "@/lib/chat/slashSkillCatalog"
import { MarkdownMessage } from "./MarkdownMessage"
import {
  mentionAtClass,
  mentionChipClass,
  mentionLabelClass,
} from "./mentionChipStyles"

interface UserMessageContentProps {
  content: string
  contentNodes?: ChatContentNode[]
  skillsById?: ReadonlyMap<string, SkillSummary>
}

export function UserMessageContent({
  content,
  contentNodes,
  skillsById,
}: UserMessageContentProps) {
  const { t } = useTranslation("chat")
  const hasRefs = contentNodesHaveReferences(contentNodes)
  const candidate = hasRefs
    ? contentNodes?.[0]?.kind === "text"
      ? parseLeadingSlashSkillPrefix(contentNodes[0].text)
      : null
    : parseLeadingSlashSkillPrefix(content)

  const catalogById = useSlashSkillsCatalog(Boolean(candidate && !skillsById))
  const effectiveSkills = skillsById ?? catalogById
  const matchedSkill = candidate
    ? (effectiveSkills.get(candidate.skillId) ?? null)
    : null

  const skillChip = matchedSkill ? (
    <span
      data-testid="user-message-skill-chip"
      data-skill-id={matchedSkill.id}
      title={`/${matchedSkill.id}`}
      className="inline-flex max-w-full items-center gap-1 rounded-md border border-current/20 bg-current/10 px-1.5 py-0.5 text-xs font-medium align-baseline"
    >
      <BookOpen className="h-3 w-3 shrink-0 opacity-80" aria-hidden="true" />
      <span className="truncate">/{matchedSkill.name}</span>
    </span>
  ) : null

  if (!hasRefs) {
    if (!content) return null
    if (matchedSkill && candidate) {
      const remainingText = candidate.rest.trim()
      return (
        <div className="space-y-1.5" data-user-skill-message>
          <div>{skillChip}</div>
          {remainingText ? (
            <MarkdownMessage content={remainingText} variant="user" />
          ) : null}
        </div>
      )
    }
    return <MarkdownMessage content={content} variant="user" />
  }

  const displayNodes = matchedSkill
    ? extractLeadingSkillFromContentNodes(contentNodes!, effectiveSkills).nodes
    : contentNodes!

  return (
    <div
      className="whitespace-pre-wrap break-words text-sm leading-relaxed"
      data-user-content-nodes
    >
      {skillChip ? <span className="mr-1.5 inline-flex align-baseline">{skillChip}</span> : null}
      {displayNodes.map((n, i) =>
        n.kind === "text" ? (
          <span key={i}>{n.text}</span>
        ) : (
          <span
            key={i}
            className={mentionChipClass(n.type, "mx-0.5")}
            data-type={n.type}
            data-id={n.id}
            title={`${t(`mention.${n.type}`, n.type)} · ${n.id}`}
          >
            <span className={mentionAtClass()} aria-hidden="true">
              @
            </span>
            <span className={mentionLabelClass()}>
              {n.labelSnapshot || n.id}
            </span>
          </span>
        ),
      )}
    </div>
  )
}
