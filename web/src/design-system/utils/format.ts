/**
 * Design System - Format Utilities
 *
 * Helper functions for formatting values in dashboard components.
 */

import type { DisplayProps } from '../base/types'

// ============================================================================
// Number Formatting
// ============================================================================

/**
 * Format a number with specified options
 */
export function formatNumber(
  value: number,
  options: {
    precision?: number
    minDecimalPlaces?: number
    maxDecimalPlaces?: number
    locale?: string
    prefix?: string
    suffix?: string
    unit?: string
  } = {}
): string {
  const {
    precision,
    minDecimalPlaces = 0,
    maxDecimalPlaces = 1,
    locale = undefined,
    prefix = '',
    suffix = '',
    unit = '',
  } = options

  // Determine decimal places
  const minimumFractionDigits = precision ?? minDecimalPlaces
  const maximumFractionDigits = precision ?? maxDecimalPlaces

  const formatted = value.toLocaleString(locale, {
    minimumFractionDigits,
    maximumFractionDigits,
  })

  return `${prefix}${formatted}${suffix}${unit}`
}

/**
 * Format a percentage value
 */
export function formatPercentage(
  value: number,
  options: { precision?: number; locale?: string } = {}
): string {
  return formatNumber(value, { ...options, suffix: '%' })
}

/**
 * Format a file size in bytes
 */
export function formatBytes(bytes: number, decimals = 1): string {
  if (bytes === 0) return '0 B'

  const k = 1024
  const dm = decimals < 0 ? 0 : decimals
  const sizes = ['B', 'KB', 'MB', 'GB', 'TB']

  const i = Math.floor(Math.log(bytes) / Math.log(k))

  return `${parseFloat((bytes / Math.pow(k, i)).toFixed(dm))} ${sizes[i]}`
}

/**
 * Format a duration in seconds to human-readable time
 */
export function formatDuration(seconds: number): string {
  if (seconds < 60) {
    return `${Math.round(seconds)}s`
  }
  if (seconds < 3600) {
    const mins = Math.floor(seconds / 60)
    const secs = Math.round(seconds % 60)
    return secs > 0 ? `${mins}m ${secs}s` : `${mins}m`
  }
  const hours = Math.floor(seconds / 3600)
  const mins = Math.round((seconds % 3600) / 60)
  return mins > 0 ? `${hours}h ${mins}m` : `${hours}h`
}

/**
 * Format a timestamp to relative time (e.g., "2 hours ago")
 */
export function formatRelativeTime(timestamp: number | Date): string {
  const date = timestamp instanceof Date ? timestamp : new Date(timestamp)
  const now = new Date()
  const diffMs = now.getTime() - date.getTime()
  const diffSecs = Math.floor(diffMs / 1000)
  const diffMins = Math.floor(diffSecs / 60)
  const diffHours = Math.floor(diffMins / 60)
  const diffDays = Math.floor(diffHours / 24)

  if (diffSecs < 60) return 'just now'
  if (diffMins < 60) return `${diffMins}m ago`
  if (diffHours < 24) return `${diffHours}h ago`
  if (diffDays < 7) return `${diffDays}d ago`

  return date.toLocaleDateString()
}

// ============================================================================
// Value Extraction & Formatting
// ============================================================================

/**
 * Safely extract a displayable value from unknown data
 */
export function toDisplayValue(
  data: unknown,
  fallback: string | number = '-'
): string | number {
  if (data === null || data === undefined) {
    return fallback
  }

  const type = typeof data

  // String - return as-is
  if (type === 'string') {
    const str = data as string
    // Empty string should use fallback
    if (str.trim() === '') {
      return fallback
    }
    // Check if it's a numeric string
    if (/^-?\d+\.?\d*$/.test(str.trim())) {
      return str
    }
    return str
  }

  // Number - return as-is
  if (type === 'number') {
    return data as number
  }

  // Boolean - convert to On/Off
  if (type === 'boolean') {
    return data ? 'On' : 'Off'
  }

  // Object - try to extract value property
  if (type === 'object' && data !== null) {
    const dataObj = data as Record<string, unknown>
    if ('value' in dataObj) {
      return toDisplayValue(dataObj.value, fallback)
    }
  }

  return fallback
}

/**
 * Format a value using display options
 */
export function formatValue(
  value: unknown,
  options: DisplayProps & { fallback?: string | number } = {}
): string {
  const { fallback = '-', ...displayOptions } = options

  const displayValue = toDisplayValue(value, fallback)

  // If it's a number, apply formatting
  if (typeof displayValue === 'number') {
    return formatNumber(displayValue, displayOptions)
  }

  // If it's a numeric string, parse and format
  if (typeof displayValue === 'string' && /^-?\d+\.?\d*$/.test(displayValue)) {
    return formatNumber(parseFloat(displayValue), displayOptions)
  }

  return String(displayValue)
}

// ============================================================================
// Color Utilities
// ============================================================================

/**
 * Determine color based on value and thresholds
 */
export interface ColorThreshold {
  value: number
  operator: '>' | '<' | '=' | '>=' | '<='
  color: string
}

export function getColorForValue(
  value: number,
  thresholds: ColorThreshold[],
  defaultColor = 'currentColor'
): string {
  for (const threshold of thresholds) {
    const matches = compare(value, threshold.value, threshold.operator)
    if (matches) {
      return threshold.color
    }
  }
  return defaultColor
}

function compare(a: number, b: number, operator: string): boolean {
  switch (operator) {
    case '>':
      return a > b
    case '<':
      return a < b
    case '=':
      return a === b
    case '>=':
      return a >= b
    case '<=':
      return a <= b
    default:
      return false
  }
}

/**
 * Get status color class based on status name
 */
export function getStatusColorClass(
  status: string
): string {
  const statusLower = status.toLowerCase()

  const statusColors: Record<string, string> = {
    online: 'text-success',
    active: 'text-success',
    enabled: 'text-success',
    success: 'text-success',
    completed: 'text-success',

    offline: 'text-muted-foreground',
    inactive: 'text-muted-foreground',
    disabled: 'text-muted-foreground',
    unknown: 'text-muted-foreground',
    idle: 'text-muted-foreground',

    error: 'text-error',
    failed: 'text-error',
    danger: 'text-error',

    warning: 'text-warning',
    pending: 'text-warning',
    paused: 'text-warning',

    info: 'text-info',
    running: 'text-info',
    loading: 'text-info',
    busy: 'text-info',
  }

  return statusColors[statusLower] || 'text-muted-foreground'
}

/**
 * Get status background color class
 */
export function getStatusBgClass(status: string): string {
  const statusLower = status.toLowerCase()

  const bgColors: Record<string, string> = {
    online: 'bg-success-light',
    active: 'bg-success-light',
    success: 'bg-success-light',

    offline: 'bg-muted',
    idle: 'bg-muted',

    error: 'bg-error-light',
    failed: 'bg-error-light',

    warning: 'bg-warning-light',
    pending: 'bg-warning-light',

    info: 'bg-info-light',
    running: 'bg-info-light',
    loading: 'bg-info-light',
  }

  return bgColors[statusLower] || 'bg-muted'
}

// ============================================================================
// Array Utilities
// ============================================================================

/**
 * Safely extract number array from unknown data
 * Handles: number[], string[], and { value: number, timestamp?: number }[]
 *
 * For telemetry points with timestamps, sorts by timestamp ascending (oldest first)
 * to ensure proper time series display in charts.
 */
export function toNumberArray(data: unknown, fallback: number[] = []): number[] {
  if (Array.isArray(data)) {
    // Check if data has timestamp fields (telemetry points)
    const hasTimestamps = data.length > 0 &&
      typeof data[0] === 'object' &&
      data[0] !== null &&
      'timestamp' in data[0]

    // For telemetry data, sort by timestamp ascending first
    let sortedData = data
    if (hasTimestamps && data.length > 1) {
      const toComparableTs = (ts: number): number => (ts >= 1e8 && ts < 1e11 ? ts * 1000 : ts)
      sortedData = [...data].sort((a, b) => {
        const at = Number((a as Record<string, unknown>).timestamp ?? 0)
        const bt = Number((b as Record<string, unknown>).timestamp ?? 0)
        return toComparableTs(at) - toComparableTs(bt)  // ascending: oldest first
      })
    }

    const result: number[] = []
    for (const item of sortedData) {
      if (typeof item === 'number' && !isNaN(item)) {
        result.push(item)
      } else if (typeof item === 'string' && !isNaN(parseFloat(item))) {
        result.push(parseFloat(item))
      } else if (typeof item === 'object' && item !== null && 'value' in item) {
        // Handle telemetry points: { value: number, timestamp: number }
        const val = (item as Record<string, unknown>).value
        if (typeof val === 'number' && !isNaN(val)) {
          result.push(val)
        } else if (typeof val === 'string' && !isNaN(parseFloat(val))) {
          result.push(parseFloat(val))
        }
      }
    }
    return result.length > 0 ? result : fallback
  }
  return fallback
}

/**
 * Extract the latest value from telemetry data
 * Handles: { value: number, timestamp: number }[] -> returns the last value
 * Used by ValueCard, LEDIndicator, and other single-value components
 */
export function toLatestValue(data: unknown, fallback: number | string | null = null): number | string | null {
  // If already a primitive value, return as-is
  if (typeof data === 'number') return data
  if (typeof data === 'string') return data
  if (data === null || data === undefined) return fallback

  // If array, extract the last value
  if (Array.isArray(data) && data.length > 0) {
    const lastItem = data[data.length - 1]

    // If last item is a number, return it
    if (typeof lastItem === 'number') return lastItem

    // If last item is a string, return it
    if (typeof lastItem === 'string') return lastItem

    // If last item is an object with value property, extract it
    if (typeof lastItem === 'object' && lastItem !== null && 'value' in lastItem) {
      const val = (lastItem as Record<string, unknown>).value
      if (typeof val === 'number') return val
      if (typeof val === 'string') return val
    }
  }

  // If single object with value property
  if (typeof data === 'object' && data !== null && !Array.isArray(data) && 'value' in data) {
    const val = (data as Record<string, unknown>).value
    if (typeof val === 'number') return val
    if (typeof val === 'string') return val
  }

  return fallback
}

/**
 * Get last N values from an array
 */
export function getLastN<T>(arr: T[], n: number): T[] {
  if (arr.length <= n) return arr
  return arr.slice(-n)
}

/**
 * Calculate statistics from number array
 */
export function getArrayStats(arr: number[]) {
  if (arr.length === 0) {
    return { min: 0, max: 0, avg: 0, sum: 0, count: 0 }
  }

  const sum = arr.reduce((a, b) => a + b, 0)
  const min = arr.reduce((a, b) => Math.min(a, b), Infinity)
  const max = arr.reduce((a, b) => Math.max(a, b), -Infinity)
  const avg = sum / arr.length

  return { min, max, avg, sum, count: arr.length }
}

// ============================================================================
// Validation Utilities
// ============================================================================

/**
 * Check if a value is considered empty
 */
export function isEmpty(value: unknown): boolean {
  if (value === null || value === undefined) return true
  if (typeof value === 'string') return value.trim() === ''
  if (Array.isArray(value)) return value.length === 0
  if (typeof value === 'object') return Object.keys(value as object).length === 0
  return false
}

/**
 * Check if a value is a valid number
 */
export function isValidNumber(value: unknown): value is number {
  return typeof value === 'number' && !isNaN(value) && isFinite(value)
}

/**
 * Clamp a number between min and max
 */
export function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, value))
}

/**
 * Normalize a value to a 0-1 range
 */
export function normalize(value: number, min: number, max: number): number {
  return (value - min) / (max - min || 1)
}
