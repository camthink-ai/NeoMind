import { cva } from "class-variance-authority"

export const buttonVariants = cva(
  // Focus indicator: a thin (1px) neutral ring via `ring-ring`. History: `--ring`
  // used to alias `--brand`, so `ring-ring` flashed an orange halo on keyboard
  // focus / WebKit tap-to-focus ("random orange edges" on ghost buttons). That
  // was patched with `ring-foreground/30`, but Tailwind can't apply the `/opacity`
  // modifier to CSS-var colors (`var(--foreground)`), so that class silently
  // failed to generate and the focus ring vanished entirely. `--ring` has since
  // been redefined to a neutral foreground@35% (`color-mix`), so `ring-ring` is
  // now safe AND actually renders. 1px + no offset = visible for keyboard a11y
  // without reading as a brand accent. Per-variant hover:bg-* + active:scale
  // handle pointer feedback.
  "inline-flex items-center justify-center whitespace-nowrap rounded-lg text-sm font-medium transition-[color,background-color,border-color,box-shadow,transform] duration-fast active:scale-[0.98] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50 disabled:saturate-50 disabled:active:scale-100",
  {
    variants: {
      variant: {
        default: "bg-primary text-primary-foreground hover:bg-primary-hover",
        destructive:
          "bg-destructive text-destructive-foreground hover:bg-destructive-hover",
        outline:
          "border border-input bg-card hover:bg-accent hover:text-accent-foreground",
        secondary:
          "bg-secondary text-secondary-foreground hover:bg-secondary-hover",
        ghost: "hover:bg-accent hover:text-accent-foreground",
        link: "text-primary underline-offset-4 hover:underline",
      },
      size: {
        default: "h-11 px-4 py-2 sm:h-10",
        sm: "h-11 rounded-md px-3 sm:h-9",
        lg: "h-11 rounded-md px-8",
        icon: "h-11 w-11 sm:h-10 sm:w-10",
        // Extra-small: inline mini buttons (28px) — list rows, text-adjacent actions
        xs: "h-7 rounded-md px-2 text-xs",
        // Small icon button (32×32) — inside lists / cards
        "icon-sm": "h-11 w-11 sm:h-8 sm:w-8",
      },
    },
    defaultVariants: {
      variant: "default",
      size: "default",
    },
  }
)
