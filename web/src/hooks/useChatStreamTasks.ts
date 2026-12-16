import { useCallback, useEffect, useState } from "react"
import { useTranslation } from "react-i18next"
import { useToast } from "@/hooks/use-toast"
import {
  filterActivePendingConfirms,
  removePendingConfirm,
  upsertPendingConfirm,
  type AuthorizeNewOperationConfirm,
} from "@/lib/chat/authorizeNewOperation"
import type { PendingBulkDeleteConfirm } from "@/components/chat/BulkDeleteConfirmCard"
import { ws } from "@/lib/websocket"
import type { BackgroundTaskInfo, ServerMessage } from "@/types"

export function isSentinelSessionId(sid: string | null | undefined): boolean {
  return !sid || sid.startsWith("__") || sid.startsWith("\u0000")
}

export function useChatStreamTasks(sessionIdRef: React.MutableRefObject<string | null | undefined>) {
  const { t } = useTranslation("chat")
  const { toast } = useToast()
  const [pendingAuthorizeConfirms, setPendingAuthorizeConfirms] = useState<
    AuthorizeNewOperationConfirm[]
  >([])
  const [pendingBulkDeleteConfirm, setPendingBulkDeleteConfirm] =
    useState<PendingBulkDeleteConfirm | null>(null)
  const [activeBackgroundTasks, setActiveBackgroundTasks] = useState<BackgroundTaskInfo[]>([])
  const [deferredBackgroundTaskIds, setDeferredBackgroundTaskIds] = useState<string[]>([])
  const [bgAutoWakeSuppressed, setBgAutoWakeSuppressed] = useState(false)

  useEffect(() => {
    if (activeBackgroundTasks.length === 0) {
      setBgAutoWakeSuppressed(false)
    }
  }, [activeBackgroundTasks.length])

  const dismissAuthorizeConfirm = useCallback((requestId: string) => {
    setPendingAuthorizeConfirms((prev) => removePendingConfirm(prev, requestId))
  }, [])

  const dismissBulkDeleteConfirm = useCallback(() => {
    setPendingBulkDeleteConfirm(null)
  }, [])

  const clearBulkDeleteConfirm = useCallback(() => {
    setPendingBulkDeleteConfirm(null)
  }, [])

  const clearDeferredBackgroundTasks = useCallback(() => {
    setDeferredBackgroundTaskIds([])
  }, [])

  const resetAllTaskState = useCallback(() => {
    setPendingAuthorizeConfirms([])
    setPendingBulkDeleteConfirm(null)
    setActiveBackgroundTasks([])
    setDeferredBackgroundTaskIds([])
    setBgAutoWakeSuppressed(false)
  }, [])

  const stopBackgroundTask = useCallback(
    (taskId: string) => {
      const sid = sessionIdRef.current
      const validSid = sid && !isSentinelSessionId(sid) ? sid : undefined
      if (ws.stopTask(taskId, validSid) === false) {
        toast({
          title: t("chat:backgroundTask.stopDisconnected", "连接已断开，无法停止后台任务"),
          variant: "destructive",
        })
      }
    },
    [sessionIdRef, toast, t],
  )

  const syncBackgroundTasks = useCallback(
    (tasks?: BackgroundTaskInfo[], autoWakeSuppressed?: boolean) => {
      if (Array.isArray(tasks)) {
        const running = tasks.filter((t) => t.status === "running")
        setActiveBackgroundTasks(running)
        if (running.length === 0) {
          setBgAutoWakeSuppressed(false)
        } else if (typeof autoWakeSuppressed === "boolean") {
          setBgAutoWakeSuppressed(autoWakeSuppressed)
        }
      } else if (typeof autoWakeSuppressed === "boolean") {
        setBgAutoWakeSuppressed(autoWakeSuppressed)
      }
    },
    [],
  )

  const handleTaskControlEvent = useCallback((data: ServerMessage): boolean => {
    switch (data.type) {
      case "AuthorizeConfirmRequest": {
        const incoming: AuthorizeNewOperationConfirm = {
          requestId: data.requestId,
          priorOperationId: data.priorOperationId,
          writeFingerprint: data.writeFingerprint,
          toolName: data.toolName,
          target: data.target ?? null,
          validUntilMs: data.validUntilMs,
        }
        setPendingAuthorizeConfirms((prev) => upsertPendingConfirm(prev, incoming))
        return true
      }

      case "AuthorizeConfirmRemoved":
        setPendingAuthorizeConfirms((prev) => removePendingConfirm(prev, data.requestId))
        return true

      case "BulkDeleteConfirmRequest":
        setPendingBulkDeleteConfirm({
          actionId: data.actionId,
          domain: data.domain,
          targets: Array.isArray(data.targets) ? data.targets : [],
          message: data.message || "",
        })
        return true

      case "BulkDeleteConfirmCleared":
        setPendingBulkDeleteConfirm((prev) =>
          prev && prev.actionId === data.actionId ? null : prev,
        )
        return true

      case "bg_tasks_snapshot": {
        const running = Array.isArray(data.tasks)
          ? data.tasks.filter((t) => t.status === "running")
          : []
        setActiveBackgroundTasks(running)
        if (running.length === 0) setBgAutoWakeSuppressed(false)
        return true
      }

      case "bg_task_update":
        if (data.task) {
          const incoming = data.task
          setActiveBackgroundTasks((prev) =>
            incoming.status !== "running"
              ? prev.filter((t) => t.id !== incoming.id)
              : (() => {
                  const idx = prev.findIndex((t) => t.id === incoming.id)
                  if (idx === -1) return [...prev, incoming]
                  const copy = [...prev]
                  copy[idx] = incoming
                  return copy
                })(),
          )
        }
        return true

      case "auto_continue_deferred":
        if (Array.isArray(data.taskIds) && data.taskIds.length > 0) {
          setDeferredBackgroundTaskIds((prev) => {
            const next = [...prev]
            for (const id of data.taskIds) {
              if (id && !next.includes(id)) next.push(id)
            }
            return next
          })
        }
        return true

      default:
        return false
    }
  }, [])

  return {
    pendingAuthorizeConfirms: filterActivePendingConfirms(pendingAuthorizeConfirms),
    pendingBulkDeleteConfirm,
    activeBackgroundTasks,
    deferredBackgroundTaskIds,
    bgAutoWakeSuppressed,
    setBgAutoWakeSuppressed,
    dismissAuthorizeConfirm,
    dismissBulkDeleteConfirm,
    clearBulkDeleteConfirm,
    clearDeferredBackgroundTasks,
    resetAllTaskState,
    stopBackgroundTask,
    syncBackgroundTasks,
    handleTaskControlEvent,
  }
}
