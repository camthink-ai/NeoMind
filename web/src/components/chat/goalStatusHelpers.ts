import type { StreamEndReason, SystemGoalStatus } from "@/types"

/** Default End payload on ordinary turns — not operator-facing chrome. */
export function isDefaultGoalStatusNoise(
  status: SystemGoalStatus,
  endReason?: StreamEndReason,
): boolean {
  const noiseStatus = status.status === "not_applicable"
  const noiseReason = !endReason || endReason === "normal"
  return noiseStatus && noiseReason
}

/**
 * Hide the default "no constrained goal" / "ended normally" footer for users.
 * Meaningful goal outcomes and abnormal end reasons stay visible. Optional
 * `showDebugChrome` restores the default payload for harness debug.
 */
export function shouldShowGoalStatusCallout(
  status: SystemGoalStatus,
  endReason?: StreamEndReason,
  showDebugChrome = false,
): boolean {
  if (!isDefaultGoalStatusNoise(status, endReason)) return true
  return showDebugChrome
}

/** Opt-in only: `localStorage.neomind.debug.goalStatus = "1"`. */
export function isGoalStatusDebugChromeEnabled(): boolean {
  if (typeof window === "undefined") return false
  try {
    return window.localStorage.getItem("neomind.debug.goalStatus") === "1"
  } catch {
    return false
  }
}
