/**
 * LED Indicator Component
 *
 * State indicator with LED-like visual feedback.
 * Simplified design with unified state mapping rules.
 */

import { useMemo, memo } from 'react'
import { useTranslation } from 'react-i18next'
import { cn } from '@/lib/utils'
import { DataMapper } from '@/lib/dataMapping'
import { useDataSource } from '@/hooks/useDataSource'
import { latestValueSourceTransform } from '@/hooks/useDataSource/helpers'
import { Skeleton } from '@/components/ui/skeleton'
import { dashboardComponentSize, dashboardCardBase } from '@/design-system/tokens/size'
import {
  indicatorFontWeight,
  indicatorColors,
  type IndicatorState,
} from '@/design-system/tokens/indicator'
import type { DataSource } from '@/types/dashboard'
import { ErrorState } from '../shared'

export type LEDState = 'on' | 'off' | 'error' | 'warning' | 'unknown'

/**
 * Unified state mapping rule
 * One rule can match by threshold, string values, or regex pattern
 * When matched, it determines the state, optional label, and optional color
 */
export interface StateRule {
  // Match condition (exactly one should be set for meaningful matching)
  threshold?: { operator: '>' | '<' | '>=' | '<=' | '==' | '!='; value: number }
  values?: string      // Comma-separated values, e.g., "online,active,true"
  pattern?: string     // Regex pattern, e.g., "^on|active$"

  // Result when matched
  state: LEDState
  label?: string       // Custom label for this specific match (overrides stateLabels)
  color?: string       // Custom color for this specific match
}

export interface LEDIndicatorProps {
  dataSource?: DataSource

  // Unified state mapping rules
  rules?: StateRule[]

  // Fallback when no rules match
  defaultState?: LEDState

  // Display options
  title?: string       // Primary label (static, e.g., "Living Room Light")
  size?: 'sm' | 'md' | 'lg'
  variant?: 'default' | 'pill' | 'badge-card'
  showCard?: boolean
  showGlow?: boolean
  showAnimation?: boolean

  className?: string
}

// Default state configuration
function getStateConfig(t: (key: string) => string) {
  return {
    on: {
      indicatorState: 'success' as IndicatorState,
      label: t('ledIndicator.on'),
      color: indicatorColors.success,
    },
    off: {
      indicatorState: 'neutral' as IndicatorState,
      label: t('ledIndicator.off'),
      color: indicatorColors.neutral,
    },
    error: {
      indicatorState: 'error' as IndicatorState,
      label: t('ledIndicator.error'),
      color: indicatorColors.error,
    },
    warning: {
      indicatorState: 'warning' as IndicatorState,
      label: t('ledIndicator.warning'),
      color: indicatorColors.warning,
    },
    unknown: {
      indicatorState: 'neutral' as IndicatorState,
      label: t('ledIndicator.unknown'),
      color: indicatorColors.neutral,
    },
  }
}

interface ExtractedMatchValue {
  numeric: number | null
  candidates: string[]
}

function extractValue(data: unknown): ExtractedMatchValue | null {
  if (data === null || data === undefined) return null

  if (typeof data === 'number') {
    return { numeric: data, candidates: [String(data).toLowerCase()] }
  }

  if (typeof data === 'boolean') {
    return {
      numeric: data ? 1 : 0,
      candidates: data ? ['true', '1', 'on'] : ['false', '0', 'off'],
    }
  }

  if (typeof data === 'string') {
    const trimmed = data.trim().toLowerCase()
    const num = parseFloat(trimmed)
    const isNumeric = !isNaN(num) && /^-?\d+(\.\d+)?$/.test(trimmed)
    const candidates = [trimmed]
    if (trimmed === 'true') candidates.push('1')
    if (trimmed === 'false') candidates.push('0')
    return { numeric: isNumeric ? num : null, candidates }
  }

  if (Array.isArray(data)) {
    return data.length > 0 ? extractValue(data[data.length - 1]) : null
  }

  if (typeof data === 'object') {
    const obj = data as Record<string, unknown>
    const valueField = obj.value ?? obj.v ?? obj.val ?? obj.result ?? obj.data ?? obj.state
    if (valueField !== undefined) {
      return extractValue(valueField)
    }
  }

  const str = String(data).trim().toLowerCase()
  return { numeric: null, candidates: [str] }
}

function extractDisplayScalarLabel(data: unknown): string | undefined {
  if (data === null || data === undefined) return undefined
  if (typeof data === 'string' || typeof data === 'number' || typeof data === 'boolean') {
    const text = String(data).trim()
    return text && text !== '-' ? text : undefined
  }
  if (Array.isArray(data)) {
    return data.length > 0 ? extractDisplayScalarLabel(data[data.length - 1]) : undefined
  }
  if (typeof data === 'object') {
    const obj = data as Record<string, unknown>
    const inner = obj.value ?? obj.v ?? obj.val ?? obj.result ?? obj.data ?? obj.state
    return inner !== undefined ? extractDisplayScalarLabel(inner) : undefined
  }
  return undefined
}

// Match a single rule against the data
function matchRule(rule: StateRule, data: unknown): boolean {
  const extracted = extractValue(data)
  if (!extracted) return false

  // Threshold matching (for numeric / boolean-numeric values)
  if (rule.threshold) {
    if (extracted.numeric === null) return false
    return DataMapper.evaluateThreshold(extracted.numeric, rule.threshold.operator, rule.threshold.value)
  }

  // String values matching (preserving boolean true/false alongside 1/0)
  if (rule.values) {
    const targets = rule.values.toLowerCase().split(',').map(v => v.trim()).filter(Boolean)
    return extracted.candidates.some(c => targets.includes(c))
  }

  // Regex pattern matching
  if (rule.pattern) {
    try {
      const regex = new RegExp(rule.pattern, 'i')
      return extracted.candidates.some(c => {
        const safeStr = c.length > 500 ? c.slice(0, 500) : c
        return regex.test(safeStr)
      })
    } catch {
      return false
    }
  }

  // Rule with no condition matches everything (fallback rule)
  return true
}

// Find first matching rule and return its state/label/color
function findMatch(
  rules: StateRule[],
  data: unknown,
  defaultState: LEDState
): { state: LEDState; label?: string; color?: string } {
  if (!rules || rules.length === 0) {
    return { state: defaultState }
  }

  for (const rule of rules) {
    if (matchRule(rule, data)) {
      return {
        state: rule.state,
        label: rule.label,
        color: rule.color,
      }
    }
  }

  return { state: defaultState }
}

// Convert color (OKLCH or hex) to a background color with alpha.
// OKLCH format: "oklch(L C H)" or "oklch(L C H / alpha)" — inject alpha.
// Hex format: "#rrggbb" — convert to rgba.
function colorWithAlpha(color: string, alpha: number): string {
  if (color.startsWith('oklch(')) {
    // Strip any existing alpha, then inject the desired one
    const inner = color.slice(6, color.endsWith(')') ? -1 : undefined).split('/')[0].trim()
    return `oklch(${inner} / ${alpha})`
  }
  if (color.startsWith('#')) {
    const hex = color.replace('#', '')
    const r = parseInt(hex.substring(0, 2), 16)
    const g = parseInt(hex.substring(2, 4), 16)
    const b = parseInt(hex.substring(4, 6), 16)
    return `rgba(${r}, ${g}, ${b}, ${alpha})`
  }
  // Fallback for hsl/rgb/etc — try wrapping with alpha via color-mix
  return `color-mix(in srgb, ${color} ${Math.round(alpha * 100)}%, transparent)`
}

export const LEDIndicator = memo(function LEDIndicator({
  dataSource,
  rules = [],
  defaultState = 'unknown',
  title,
  size = 'md',
  variant = 'default',
  showCard = true,
  showGlow = true,
  showAnimation = true,
  className,
}: LEDIndicatorProps) {
  const { t } = useTranslation('dashboardComponents')
  const stateConfig = useMemo(() => getStateConfig(t), [t])

  // LED only needs the latest single value — convert telemetry to device type
  // for instant store reads instead of slow API telemetry fetches.
  // Always use this transform: it preserves unified fields via spread,
  // and the proven case='device' path reads synchronously from store.
  const { data, loading, error } = useDataSource<unknown>(dataSource, {
    sourceTransform: latestValueSourceTransform,
  })

  // Prevent loading flash: only show skeleton when loading AND no data exists yet
  // Treat empty arrays and '-' fallback sentinel as "no data"
  const hasData = data !== null && data !== undefined && data !== '-' && !(Array.isArray(data) && data.length === 0)
  const showLoading = loading && !hasData

  // Determine state, label, and color from matching rule
  const hasDataSource = dataSource !== undefined
  const { state: ledState, label: ruleLabel, color: ruleColor } = useMemo(() => {
    if (error) return { state: 'error' as LEDState }
    // When data is empty but we have a dataSource, stay in unknown state
    // (the pipeline may still be retrying/polling)
    if (hasDataSource && !hasData) return { state: 'unknown' as LEDState }

    // When we have real data + data source, use rules to determine state.
    // defaultState is ONLY for static display (no data source configured).
    if (hasDataSource && hasData) {
      return findMatch(rules, data, 'unknown')
    }

    // No data source — purely decorative, use defaultState
    return { state: defaultState }
  }, [data, rules, defaultState, error, hasDataSource, hasData])

  const rawValueLabel = useMemo(
    () => (hasData ? extractDisplayScalarLabel(data) : undefined),
    [hasData, data],
  )
  const resolvedRuleLabel = ruleLabel === '{{value}}' ? (rawValueLabel || undefined) : ruleLabel

  const stateCfg = stateConfig[ledState] || stateConfig.unknown
  const isActive = ledState === 'on' || ledState === 'error' || ledState === 'warning'

  // Label priority: rule.label (or {{value}} passthrough) > default state label
  const displayLabel = resolvedRuleLabel || stateCfg.label

  // Color priority: rule.color > default state color
  const displayColor = ruleColor || stateCfg.color.base

  // Animation class
  const animationClassName = showAnimation && isActive ? 'animate-pulse' : ''

  const containerBgColor = useMemo(() =>
    isActive ? colorWithAlpha(displayColor, 0.15) : undefined,
    [isActive, displayColor]
  )

  // Glow effect — use colorWithAlpha for valid CSS regardless of OKLCH/hex
  const glowStyle = showGlow && isActive
    ? `0 0 8px ${colorWithAlpha(displayColor, 0.38)}, 0 0 16px ${colorWithAlpha(displayColor, 0.25)}, 0 0 24px ${colorWithAlpha(displayColor, 0.13)}`
    : 'none'

  // Error state
  if (error && dataSource) {
    return <ErrorState size={size} className={className} />
  }

  // Loading state
  if (showLoading) {
    return (
      <div className={cn(dashboardCardBase, 'h-full flex flex-row items-center', dashboardComponentSize[size].contentGap, dashboardComponentSize[size].padding, className)}>
        <Skeleton className={cn(dashboardComponentSize[size].iconContainer, 'rounded-full')} />
        <Skeleton className={cn('h-4 w-20 rounded')} />
      </div>
    )
  }

  const content = (
    <>
      {/* LED Section */}
      <div className={cn(
        'flex items-center justify-center shrink-0 rounded-full',
        dashboardComponentSize[size].iconContainer,
        !containerBgColor && (isActive ? stateCfg.color.bg : 'bg-muted-30'),
        animationClassName
      )}
      style={{
        backgroundColor: containerBgColor,
        boxShadow: glowStyle !== 'none' ? glowStyle : undefined,
      }}>
        {/* LED dot */}
        <div
          className={cn(
            'rounded-full transition-all duration-slow',
            size === 'sm' ? 'h-2.5 w-2.5' : size === 'lg' ? 'h-5 w-5' : 'h-4 w-4',
            isActive && 'ring-2 ring-white/20',
          )}
          style={{
            backgroundColor: displayColor,
            boxShadow: isActive ? `inset 0 1px 2px rgba(255,255,255,0.3), inset 0 -1px 2px rgba(0,0,0,0.2)` : undefined,
          }}
        />
      </div>

      {/* Label section */}
      <div className="flex flex-col min-w-0 flex-1">
        {/* Primary label - title */}
        {title && (
          <span className={cn(indicatorFontWeight.title, 'text-foreground truncate', dashboardComponentSize[size].titleText)}>
            {title}
          </span>
        )}
        {/* Secondary label - state */}
        <span
          className={cn(
            indicatorFontWeight.label,
            'truncate',
            title ? 'text-muted-foreground' : 'text-foreground',
            dashboardComponentSize[size].labelText,
          )}
          title={displayLabel}
        >
          {displayLabel}
        </span>
      </div>
    </>
  )

  const ariaLabel = title ? `${title}: ${displayLabel}` : displayLabel

  if (variant === 'pill') {
    return (
      <div
        role="status"
        aria-label={ariaLabel}
        className={cn(
          showCard ? cn(dashboardCardBase, 'items-center justify-center') : 'flex items-center justify-center w-full h-full',
          dashboardComponentSize[size].padding,
          className,
        )}
      >
        <div
          className="inline-flex items-center gap-2 rounded-full border px-3 py-1 text-xs font-medium max-w-full overflow-hidden"
          style={{
            backgroundColor: colorWithAlpha(displayColor, 0.14),
            borderColor: colorWithAlpha(displayColor, 0.35),
          }}
        >
          <span
            className={cn('h-2 w-2 rounded-full shrink-0', animationClassName)}
            style={{ backgroundColor: displayColor, boxShadow: glowStyle !== 'none' ? glowStyle : undefined }}
          />
          {title && <span className="text-foreground truncate min-w-0">{title}</span>}
          <span className="truncate min-w-0" style={{ color: displayColor }} title={displayLabel}>
            {displayLabel}
          </span>
        </div>
      </div>
    )
  }

  if (variant === 'badge-card') {
    return (
      <div
        role="status"
        aria-label={ariaLabel}
        className={cn(
          dashboardCardBase,
          'flex-row items-center gap-2',
          title ? 'justify-between' : 'justify-center',
          dashboardComponentSize[size].padding,
          className,
        )}
      >
        {title && (
          <span className={cn(indicatorFontWeight.title, 'text-foreground truncate min-w-0', dashboardComponentSize[size].titleText)}>
            {title}
          </span>
        )}
        <span
          className={cn(
            'inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-xs font-medium shrink-0 max-w-full overflow-hidden',
            title && 'max-w-[65%]',
          )}
          style={{
            backgroundColor: colorWithAlpha(displayColor, 0.14),
            borderColor: colorWithAlpha(displayColor, 0.35),
            color: displayColor,
          }}
          title={displayLabel}
        >
          <span className={cn('h-2 w-2 rounded-full shrink-0', animationClassName)} style={{ backgroundColor: displayColor }} />
          <span className="truncate">{displayLabel}</span>
        </span>
      </div>
    )
  }

  if (showCard) {
    return (
      <div role="status" aria-label={ariaLabel} className={cn(dashboardCardBase, 'flex-row items-center', dashboardComponentSize[size].contentGap, dashboardComponentSize[size].padding, className)}>
        {content}
      </div>
    )
  }

  return <div role="status" aria-label={ariaLabel} className={cn('flex items-center', dashboardComponentSize[size].contentGap, 'w-full', dashboardComponentSize[size].padding, className)}>{content}</div>
})
