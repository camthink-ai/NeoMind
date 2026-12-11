import { useStore } from "@/store"
import { notifyOnboardingChanged, useOnboarding } from "@/hooks/useOnboarding"
import { OnboardingDialog } from "@/components/onboarding/OnboardingDialog"

function GlobalOnboardingDialogContent() {
  const closeOnboarding = useStore((s) => s.closeOnboarding)
  const { status, dismiss } = useOnboarding()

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
