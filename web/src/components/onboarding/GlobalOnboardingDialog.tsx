import { useEffect } from "react"
import { useStore } from "@/store"
import { notifyOnboardingChanged, useOnboarding } from "@/hooks/useOnboarding"
import { OnboardingDialog } from "@/components/onboarding/OnboardingDialog"

function GlobalOnboardingDialogContent() {
  const closeOnboarding = useStore((s) => s.closeOnboarding)
  const { status, loading, dismiss } = useOnboarding()

  // If the status fetch failed (offline remote instance, network blip),
  // OnboardingDialog renders nothing. Reset the open flag so the dialog isn't
  // stuck "open but invisible" and the next "Open Guide" click works again.
  useEffect(() => {
    if (!loading && !status) closeOnboarding()
  }, [loading, status, closeOnboarding])

  return (
    <OnboardingDialog
      open
      onOpenChange={(nextOpen) => {
        if (!nextOpen) {
          closeOnboarding()
          notifyOnboardingChanged()
        }
      }}
      status={status}
      onDismiss={dismiss}
    />
  )
}

/**
 * GlobalOnboardingDialog — single root-mounted getting-started dialog driven by
 * store state (`onboardingDialogOpen`), openable from Settings or incomplete-step
 * banners without duplicating OnboardingDialog state or background polling.
 */
export function GlobalOnboardingDialog() {
  const open = useStore((s) => s.onboardingDialogOpen)
  if (!open) return null
  return <GlobalOnboardingDialogContent />
}
