import * as React from "react"
import { Slot } from "@radix-ui/react-slot"
import { type VariantProps } from "class-variance-authority"

import { cn } from "@/lib/utils"
import { buttonVariants } from "./button.variants"

export interface ButtonProps
  extends React.ButtonHTMLAttributes<HTMLButtonElement>,
    VariantProps<typeof buttonVariants> {
  asChild?: boolean
}

const Button = React.forwardRef<HTMLButtonElement, ButtonProps>(
  ({ className, variant, size, asChild = false, style, ...props }, ref) => {
    const Comp = asChild ? Slot : "button"
    return (
      <Comp
        className={cn(buttonVariants({ variant, size, className }))}
        ref={ref}
        style={{ touchAction: 'manipulation', ...style }}
        {...props}
      />
    )
  }
)
Button.displayName = "Button"

export { Button }

// ─────────────────────────────────────────────────────────────────────────────
// IconButton — convenience wrapper for icon-only buttons.
//
// Use this instead of bare <button class="p-1 rounded-md hover:bg-muted">.
// Defaults: ghost variant, muted-foreground text, hover -> foreground + muted bg.
// Sizes: "sm" (h-8 w-8, 32px) for inline/list, "md" (h-10 w-10, 40px) for
// standalone primary icon actions.
// ─────────────────────────────────────────────────────────────────────────────

export interface IconButtonProps
  extends Omit<ButtonProps, "size"> {
  size?: "sm" | "md"
}

const IconButton = React.forwardRef<HTMLButtonElement, IconButtonProps>(
  ({ className, size = "sm", variant = "ghost", ...props }, ref) => (
    <Button
      ref={ref}
      variant={variant}
      size={size === "sm" ? "icon-sm" : "icon"}
      className={cn(
        "shrink-0 rounded-full text-muted-foreground hover:text-foreground hover:bg-muted active:scale-100",
        className,
      )}
      {...props}
    />
  ),
)
IconButton.displayName = "IconButton"

export { IconButton }
