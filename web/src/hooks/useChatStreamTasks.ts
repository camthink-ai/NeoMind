import { useCallback, useState } from "react"
import {
  filterActivePendingConfirms,
  removePendingConfirm,
  upsertPendingConfirm,
  type AuthorizeNewOperationConfirm,
} from "@/lib/chat/authorizeNewOperation"
import type { PendingBulkDeleteConfirm } from "@/components/chat/BulkDeleteConfirmCard"
import { ws } from "@/lib/websocket"
import type { BackgroundTaskInfo, ServerMessage } from "@/types"

export function useChatStreamTasks(sessionIdRef: React.MutableRefObject<string | null | undefined>) {
  const [pendingAuthorizeConfirms, setPendingAuthorizeConfirms] = useState<
    AuthorizeNewOperationConfirm[]
  >([])
  const [pendingBulkDeleteConfirm, setPendingBulkDeleteConfirm] =
    useState<PendingBulkDeleteConfirm | null>(null)
  const [activeBackgroundTasks, setActiveBackgroundTasks] = useState<BackgroundTaskInfo[]>([])
  const [deferredBackgroundTaskIds, setDeferredBackgroundTaskIds] = useState<string[]>([])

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
  }, [])

  const stopBackgroundTask = useCallback(
    (taskId: string) => {
      const sid = sessionIdRef.current
      const validSid = sid && !sid.startsWith("__") ? sid : undefined
      ws.stopTask(taskId, validSid)
    },
    [sessionIdRef],
  )

  const syncBackgroundTasks = useCallback((tasks?: BackgroundTaskInfo[]) => {
    if (!Array.isArray(tasks)) return
    setActiveBackgroundTasks(tasks.filter((t) => t.status === "running"))
  }, [])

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

      case "bg_tasks_snapshot":
        setActiveBackgroundTasks(
          Array.isArray(data.tasks) ? data.tasks.filter((t) => t.status === "running") : [],
        )
        return true

      case "bg_task_update":
        if (data.task) {
          const incoming = data.task
          setActiveBackgroundTasks((prev) => {
            if (incoming.status !== "running") {
              return prev.filter((t) => t.id !== incoming.id)
            }
            const idx = prev.findIndex((t) => t.id === incoming.id)
            if (idx === -1) return [...prev, incoming]
            const next = [...prev]
            next[idx] = incoming
            return next
          })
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
