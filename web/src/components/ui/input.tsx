import * as React from "react"
import { cn } from "@/lib/utils"

export interface InputProps
  extends React.InputHTMLAttributes<HTMLInputElement> {}

const Input = React.forwardRef<HTMLInputElement, InputProps>(
  ({ className, type, value: valueProp, onChange: onChangeProp, onBlur: onBlurProp, onCompositionStart: compStartProp, onCompositionEnd: compEndProp, ...props }, ref) => {
    // IME-safe: buffer value locally during composition so the controlled
    // value doesn't interrupt CJK / pinyin input.  This is especially
    // needed in Tauri (WebKit) where React's built-in composition
    // suppression doesn't always work.
    //
    // For password fields, skip all composition buffering — let the
    // browser handle type="password" natively.  IME intermediate
    // characters bypass ● masking and cause garbled display.
    const isPassword = type === 'password'
    const isControlled = valueProp !== undefined
    const composingRef = React.useRef(false)
    const [composing, setComposing] = React.useState(false)
    const [compositionBuffer, setCompositionBuffer] = React.useState('')

    if (isPassword) {
      return (
        <input
          type="password"
          className={cn(
            "flex h-11 w-full rounded-md border border-input bg-card px-3 py-2 text-base sm:h-10 sm:text-sm file:border-0 file:bg-transparent file:text-sm file:font-medium file:text-foreground placeholder:text-muted-foreground focus-visible:outline-none focus-visible:border-primary disabled:cursor-not-allowed disabled:opacity-50 aria-[invalid=true]:border-error aria-[invalid=true]:focus-visible:border-error",
            className
          )}
          style={{ imeMode: 'disabled', ...props.style }}
          ref={ref}
          value={valueProp}
          onChange={(e) => onChangeProp?.(e)}
          onCompositionStart={(e) => {
            // Prevent IME composition on password fields.
            // In Tauri (WebKit), active IME (e.g. Chinese Pinyin) produces
            // intermediate characters that bypass ● masking → garbled display.
            e.preventDefault()
            compStartProp?.(e)
          }}
          onBlur={onBlurProp}
          {...props}
        />
      )
    }

    return (
      <input
        type={type}
        className={cn(
          "flex h-11 w-full rounded-md border border-input bg-card px-3 py-2 text-base sm:h-10 sm:text-sm file:border-0 file:bg-transparent file:text-sm file:font-medium file:text-foreground placeholder:text-muted-foreground focus-visible:outline-none focus-visible:border-primary disabled:cursor-not-allowed disabled:opacity-50 aria-[invalid=true]:border-error aria-[invalid=true]:focus-visible:border-error",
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
            const v = e.currentTarget.value
            setComposing(false)
            setCompositionBuffer(v)
            const targetSnapshot = {
              value: v,
              name: e.currentTarget.name,
              id: e.currentTarget.id,
              type: e.currentTarget.type,
            }
            onChangeProp?.({
              ...e,
              target: targetSnapshot,
              currentTarget: targetSnapshot,
            } as unknown as React.ChangeEvent<HTMLInputElement>)
          }
          compEndProp?.(e)
        }}
        onBlur={(e) => {
          if (isControlled && composingRef.current) {
            composingRef.current = false
            setComposing(false)
          }
          onBlurProp?.(e)
        }}
        {...props}
      />
    )
  }
)
Input.displayName = "Input"

export { Input }
