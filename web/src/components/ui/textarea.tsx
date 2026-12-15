import * as React from "react"
import { cn } from "@/lib/utils"

export interface TextareaProps
  extends React.TextareaHTMLAttributes<HTMLTextAreaElement> {}

const Textarea = React.forwardRef<HTMLTextAreaElement, TextareaProps>(
  ({ className, value: valueProp, onChange: onChangeProp, onCompositionStart: compStartProp, onCompositionEnd: compEndProp, ...props }, ref) => {
    // IME-safe: buffer value locally during composition so the controlled
    // value doesn't interrupt CJK / pinyin input.
    const isControlled = valueProp !== undefined
    const composingRef = React.useRef(false)
    const [composing, setComposing] = React.useState(false)
    const [compositionBuffer, setCompositionBuffer] = React.useState('')

    return (
      <textarea
        className={cn(
          "flex min-h-[80px] w-full rounded-md border border-input bg-card px-3 py-2 text-base placeholder:text-muted-foreground focus-visible:outline-none focus-visible:border-primary sm:text-sm disabled:cursor-not-allowed disabled:opacity-50 aria-[invalid=true]:border-error aria-[invalid=true]:focus-visible:border-error",
          className
        )}
        ref={ref}
        value={isControlled ? (composing ? compositionBuffer : valueProp) : undefined}
        onChange={(e) => {
          if (isControlled && composingRef.current) {
            setCompositionBuffer(e.target.value)
            return
          }
          onChangeProp?.(e)
        }}
        onCompositionStart={(e) => {
          if (isControlled) {
            composingRef.current = true
            setComposing(true)
            setCompositionBuffer(String(valueProp ?? ''))
          }
          compStartProp?.(e)
        }}
        onCompositionEnd={(e) => {
          if (isControlled) {
            composingRef.current = false
            const v = (e.target as HTMLTextAreaElement).value
            setComposing(false)
            setCompositionBuffer(v)
            onChangeProp?.({ target: { value: v } } as React.ChangeEvent<HTMLTextAreaElement>)
          }
          compEndProp?.(e)
        }}
        {...props}
      />
    )
  }
)
Textarea.displayName = "Textarea"

export { Textarea }
