/**
 * Global notification system for showing toast messages outside React components.
 * This allows API calls to automatically display success/error messages.
 */

import { toast as toastFn } from "@/hooks/use-toast"
import i18n from "@/i18n/config"

export type NotifyType = 'success' | 'error' | 'warning' | 'info'

export interface NotifyOptions {
  title?: string
  message: string
  type?: NotifyType
  duration?: number
}

/**
 * Show a notification toast
 */
export function notify(options: NotifyOptions) {
  const { title, message, type = 'info', duration } = options

  const variant = type === 'error' ? 'destructive' : 'default'

  // Get translated title based on type
  const defaultTitle = {
    success: i18n.t('common:success'),
    error: i18n.t('common:failed'),
    warning: i18n.t('common:warning'),
    info: ''
  }[type] || ''

  toastFn({
    title: title || defaultTitle || undefined,
    description: message,
    variant,
    ...(duration !== undefined && { duration: duration > 0 ? duration : undefined })
  })
}

/**
 * Shorthand methods
 */
export const notifySuccess = (message: string, title?: string) =>
  notify({ type: 'success', message, title })

export const notifyError = (message: string, title?: string) =>
  notify({ type: 'error', message, title })

export const notifyWarning = (message: string, title?: string) =>
  notify({ type: 'warning', message, title })

export const notifyInfo = (message: string, title?: string) =>
  notify({ type: 'info', message, title })

/**
 * Extract user-friendly error message from various error formats
 */
export function extractErrorMessage(error: unknown): string {
  if (typeof error === 'string') {
    return error
  }

  if (error instanceof Error) {
    return error.message
  }

  if (error && typeof error === 'object') {
    const errObj = error as {
      response?: { data?: { error?: { message?: string } } }
      error?: string | { message?: string }
      message?: string
    }
    // Format: { response: { data: { error: { message: "..." } } } }
    if (errObj.response?.data?.error?.message) {
      return errObj.response.data.error.message
    }
    // Format: { error: { message: "..." } }
    if (errObj.error && typeof errObj.error === 'object' && errObj.error.message) {
      return errObj.error.message
    }
    // Format: { message: "..." }
    if (errObj.message) {
      return errObj.message
    }
    // Format: { error: "Error message" }
    if (typeof errObj.error === 'string') {
      return errObj.error
    }
  }

  return String(error)
}

/**
 * Show error notification from any error type
 */
export function notifyFromError(error: unknown, fallbackMessage?: string) {
  const message = extractErrorMessage(error)
  notifyError(message || fallbackMessage || 'An error occurred')
}
