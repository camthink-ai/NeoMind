import { useEffect, useState } from 'react'
import { api } from '@/lib/api'
import type { SkillSummary } from '@/types/skill'

const CACHE_TTL_MS = 60_000

let cachedSkills: SkillSummary[] = []
let cachedById: Map<string, SkillSummary> = new Map()
let cachedAt = 0
let inFlight: Promise<SkillSummary[]> | null = null
const listeners = new Set<() => void>()

function notifyListeners(): void {
  for (const listener of listeners) {
    listener()
  }
}

export function seedSlashSkillsCatalog(skills: SkillSummary[]): void {
  const nextById = new Map<string, SkillSummary>()
  for (const skill of skills) {
    nextById.set(skill.id, skill)
  }
  cachedSkills = skills
  cachedById = nextById
  cachedAt = Date.now()
  notifyListeners()
}

export function getCachedSlashSkillsById(): ReadonlyMap<string, SkillSummary> {
  return cachedById
}

export function loadSlashSkillsCatalog(force = false): Promise<SkillSummary[]> {
  if (!force && cachedAt > 0 && Date.now() - cachedAt < CACHE_TTL_MS) {
    return Promise.resolve(cachedSkills)
  }
  if (inFlight) {
    return inFlight
  }
  const loader = Promise.resolve()
    .then(() => api.listSkills(1, 100, undefined, { skipErrorToast: true }))
    .then((res) => {
      const skills = res?.skills ?? []
      seedSlashSkillsCatalog(skills)
      return skills
    })
    .catch(() => {
      return cachedSkills
    })
    .finally(() => {
      if (inFlight === loader) {
        inFlight = null
      }
    })
  inFlight = loader
  return loader
}

export function useSlashSkillsCatalog(
  enabled: boolean,
): ReadonlyMap<string, SkillSummary> {
  const [, setVersion] = useState(0)

  useEffect(() => {
    const onChange = () => setVersion((v) => v + 1)
    listeners.add(onChange)
    if (enabled && (cachedAt === 0 || Date.now() - cachedAt >= CACHE_TTL_MS)) {
      void loadSlashSkillsCatalog()
    }
    return () => {
      listeners.delete(onChange)
    }
  }, [enabled])

  return cachedById
}

export function resetSlashSkillsCatalogForTests(): void {
  cachedSkills = []
  cachedById = new Map()
  cachedAt = 0
  inFlight = null
  listeners.clear()
}
