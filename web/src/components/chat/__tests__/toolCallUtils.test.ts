/** Tests for isToolError — mirrors the backend's `effective_success` for the
 * shell branch so the UI can't render a failed command as successful.
 * Review cases (2026-11-10) plus REAL replay fixtures from the 2026-11-08
 * eval batch (rule-create 400 with suggestion; device-list success). */
import { describe, expect, it } from "vitest"
import {
  extractToolDelivery,
  getToolCategory,
  getToolDisplayName,
  getToolFailureReason,
  isToolError,
  parseShellResult,
} from "../toolCallUtils"
import type { ToolCall } from "@/types"

const tc = (over: Partial<ToolCall>): ToolCall => ({
  id: "t", name: "shell", arguments: {}, ...over,
})

describe("isToolError — shell envelope (effective_success mirror)", () => {
  it("outer success=true + exit_code=2 is a FAILURE (the original bug)", () => {
    expect(isToolError(tc({ success: true, result: { exit_code: 2, stdout: "", stderr: "error: unexpected argument '--x' found" } }))).toBe(true)
  })

  it("timed_out=true is a failure", () => {
    expect(isToolError(tc({ success: true, result: { exit_code: 124, timed_out: true, stdout: "" } }))).toBe(true)
  })

  it("exit_code=0 with clean output is a success", () => {
    expect(isToolError(tc({ success: true, result: { exit_code: 0, stdout: "ok", stderr: "" } }))).toBe(false)
  })

  it("background handoff, running wait/status, and stopped tasks are NOT errors even if outer success=false", () => {
    expect(
      isToolError(
        tc({
          success: false,
          result: { background: true, status: "running", task_id: "t1", exit_code: null, timed_out: false },
        }),
      ),
    ).toBe(false)
    expect(
      isToolError(
        tc({
          success: false,
          result: { status: "running", task_id: "t1", exit_code: null, timed_out: false },
        }),
      ),
    ).toBe(false)
    expect(
      isToolError(
        tc({
          success: false,
          result: { status: "stopped", task_id: "t1", exit_code: null, timed_out: false },
        }),
      ),
    ).toBe(false)
  })

  it("pipeline masking: exit 0 + 'command not found' only (or banners only) is a failure (backend parity)", () => {
    expect(isToolError(tc({ success: true, result: { exit_code: 0, stdout: "…: command not found", stderr: "" } }))).toBe(true)
    expect(
      isToolError(
        tc({
          success: true,
          result: {
            exit_code: 0,
            stdout: "== DNS 查询 google.com ==\nzsh:2: command not found: getent\n---END---",
            stderr: "",
          },
        }),
      ),
    ).toBe(true)
    expect(
      getToolFailureReason(
        tc({
          success: true,
          result: { exit_code: 0, stdout: "zsh:1: command not found: web_fetch", stderr: "" },
        }),
      ),
    ).toBe("zsh:1: command not found: web_fetch")
  })

  it("compound diagnostic exit 0 with partial command not found + substantive output is a success", () => {
    expect(
      isToolError(
        tc({
          success: true,
          result: {
            exit_code: 0,
            stdout:
              "== ping google.com ==\nPING google.com: 56 data bytes\n== DNS 查询 google.com ==\nzsh:2: command not found: getent\n== curl test ==\nHTTP/2 200 \r\n",
            stderr: "",
          },
        }),
      ),
    ).toBe(false)
    expect(
      isToolError(
        tc({
          success: true,
          result: { exit_code: 0, stdout: "grep found: 'command not found' in guide.md", stderr: "" },
        }),
      ),
    ).toBe(false)
  })

  it("signal-killed shell (exit_code: null, timed_out: false) is a failure", () => {
    expect(
      isToolError(
        tc({
          success: true,
          result: { exit_code: null, timed_out: false, stdout: "", stderr: "" },
        }),
      ),
    ).toBe(true)
  })

  it("POSIX /bin/sh (dash) missing-binary line is detected when masked and ignored in compound checks", () => {
    expect(
      isToolError(
        tc({
          success: true,
          result: { exit_code: 0, stdout: "", stderr: "/bin/sh: 1: getent: not found" },
        }),
      ),
    ).toBe(true)
    expect(
      isToolError(
        tc({
          success: true,
          result: {
            exit_code: 0,
            stdout: "/bin/sh: 1: getent: not found\nPING 127.0.0.1: 56 data bytes\n1 packets transmitted, 1 packets received",
            stderr: "",
          },
        }),
      ),
    ).toBe(false)
    expect(
      isToolError(
        tc({
          success: true,
          result: { exit_code: 0, stdout: "Error: item: not found", stderr: "" },
        }),
      ),
    ).toBe(false)
  })

  it("operation-gate and outer success=false envelopes stay failures after reload", () => {
    expect(
      isToolError(
        tc({
          name: "run_now",
          result: { _operation_in_progress: true, operation_id: "op-1", summary: "running" },
        }),
      ),
    ).toBe(true)
    expect(
      isToolError(
        tc({
          name: "shell",
          result: { _operation_resume: true, success: false, summary: "failed" },
        }),
      ),
    ).toBe(true)
    expect(
      isToolError(
        tc({
          name: "shell",
          result: {
            _operation_resume: true,
            success: true,
            data: { exit_code: 1, stderr: "boom" },
          },
        }),
      ),
    ).toBe(true)
    expect(
      isToolError(
        tc({
          name: "shell",
          result: {
            _operation_resume: true,
            success: true,
            data: { exit_code: 0, stdout: "zsh:1: command not found: ip", stderr: "" },
          },
        }),
      ),
    ).toBe(true)
    expect(
      isToolError(
        tc({
          name: "shell",
          result: {
            _operation_resume: true,
            success: true,
            data: { exit_code: 0, stdout: "ok", stderr: "" },
          },
        }),
      ),
    ).toBe(false)
    expect(
      isToolError(tc({ name: "web_search", result: { success: false, error: null } })),
    ).toBe(true)
  })

  it("JSON-STRING result shape is parsed (persisted/eval records)", () => {
    expect(isToolError(tc({ result: '{"exit_code":2,"stdout":"","stderr":"error: unexpected argument"}' }))).toBe(true)
    expect(isToolError(tc({ result: '{"exit_code":0,"stdout":"[]","stderr":""}' }))).toBe(false)
  })

  it("no `success` flag (reloaded history) still detects failures via the envelope", () => {
    expect(isToolError(tc({ result: { exit_code: 1, stderr: "API error (400)" } }))).toBe(true)
  })

  it("REGRESSION (2026-11-10 review): shell result with an error envelope and NO exit code is a failure", () => {
    expect(isToolError(tc({ result: { error: "Tool execution failed" } }))).toBe(true)
  })

  it("REGRESSION: same case in JSON-string shape", () => {
    expect(isToolError(tc({ result: '{"error":"Tool execution failed"}' }))).toBe(true)
  })

  it("clean shell envelope with no error envelope remains a success (fall-through must not over-flag)", () => {
    expect(isToolError(tc({ result: { exit_code: 0, stdout: "ok", stderr: "" } }))).toBe(false)
  })
})

describe("isToolError — domain tools", () => {
  it("outer success=false is a failure (unchanged)", () => {
    expect(isToolError(tc({ name: "memory", success: false }))).toBe(true)
  })

  it("non-empty error envelope is a failure", () => {
    expect(isToolError(tc({ name: "memory", result: { error: "not found" } }))).toBe(true)
  })

  it("business data merely CONTAINING an error field is NOT a failure", () => {
    expect(isToolError(tc({ name: "memory", result: { error: null, data: { items: 3 } } }))).toBe(false)
    expect(isToolError(tc({ name: "memory", result: { data: { error_count: 5 } } }))).toBe(false)
  })
})

describe("isToolError — real replay fixtures from the 2026-11-08 batch", () => {
  it("rule-create 400 with suggestion renders as failed", () => {
    const real = {
      command: "neomind rule create --name recovery-metric --trigger-device sensor-001 --metric humidity",
      description: "Create rule",
      exit_code: 1,
      stdout: "",
      stderr: "API error (400 Bad Request): Rule references unavailable resources:\n- Metric 'humidity' not supported by device 'sensor-001' (condition)",
      suggestion: "Rule JSON format: ...",
      timed_out: false,
    }
    expect(isToolError(tc({ success: true, result: real }))).toBe(true)
  })

  it("successful device telemetry query renders as success", () => {
    const real = { exit_code: 0, stdout: '[{"id":"sensor-001","temperature":22.5}]', stderr: "", timed_out: false }
    expect(isToolError(tc({ success: true, result: real }))).toBe(false)
  })
})

describe("getToolDisplayName", () => {
  it("prefers the audit description over the raw command", () => {
    expect(
      getToolDisplayName("shell", {
        command: "neomind device get INK",
        description: "读取 INK 的设备信息",
      }),
    ).toBe("读取 INK 的设备信息")
  })

  it("falls back to a trimmed neomind command", () => {
    expect(
      getToolDisplayName("shell", { command: "neomind device list --json --yes" }),
    ).toBe("device list")
  })

  it("formats file_write / file_edit / file_read paths cleanly with English defaults and localized t", () => {
    expect(getToolDisplayName("file_write", { path: "tmp/scan_lan.py" })).toBe("Write tmp/scan_lan.py")
    expect(getToolDisplayName("file_edit", { file_path: "src/app.ts" })).toBe("Edit src/app.ts")
    expect(getToolDisplayName("file_read", { path: "Cargo.toml" })).toBe("Read Cargo.toml")
    const zhT = (key: string) =>
      ({
        "chat:toolCall.fileAction.write": "写入",
        "chat:toolCall.fileAction.edit": "编辑",
        "chat:toolCall.fileAction.read": "读取",
      })[key] ?? key
    expect(getToolDisplayName("file_write", { path: "tmp/scan_lan.py" }, undefined, zhT)).toBe(
      "写入 tmp/scan_lan.py",
    )
  })
})

describe("getToolCategory and parseShellResult", () => {
  it("distinguishes platform CLI, host shell, file ops, and domain tools", () => {
    expect(getToolCategory("shell", { command: "neomind device list" })).toBe("platform")
    expect(getToolCategory("shell", { command: "ip -br addr" })).toBe("shell")
    expect(getToolCategory("file_write", { path: "tmp/a.py" })).toBe("file")
    expect(getToolCategory("web_search", { query: "abc" })).toBe("tool")
  })

  it("parses JSON-string and object shell results including resume wrapper", () => {
    expect(parseShellResult('{"exit_code":0,"stdout":"ok\\n","stderr":"","timed_out":false}')).toEqual({
      exitCode: 0,
      stdout: "ok\n",
      stderr: "",
      timedOut: false,
      command: undefined,
    })
    expect(
      parseShellResult({
        _operation_resume: true,
        data: { exit_code: null, stdout: "partial", stderr: "Command timed out", timed_out: true },
      }),
    ).toEqual({
      exitCode: null,
      stdout: "partial",
      stderr: "Command timed out",
      timedOut: true,
      command: undefined,
    })
    expect(parseShellResult({ devices: [] })).toBeNull()
  })
})

describe("getToolFailureReason", () => {
  it("returns a short error string from the envelope", () => {
    expect(
      getToolFailureReason(tc({ result: { error: "device offline" } })),
    ).toBe("device offline")
  })

  it("falls back to plain-text string result and strips wrapper prefixes for live Err(e) tool failures", () => {
    expect(
      getToolFailureReason(
        tc({ name: "web_search", success: false, result: "Tool execution failed: timeout" }),
      ),
    ).toBe("timeout")
    expect(
      getToolFailureReason(
        tc({
          name: "shell",
          success: false,
          result: "Tool execution failed: Execution error: LOOP BREAK: this exact call has already FAILED 2x",
        }),
      ),
    ).toBe("LOOP BREAK: this exact call has already FAILED 2x")
  })

  it("reads error from 2>&1 stdout without blaming an earlier optional command-not-found probe", () => {
    expect(
      getToolFailureReason(
        tc({
          result: {
            exit_code: 6,
            stdout: "zsh:1: command not found: getent\ncurl: (6) Could not resolve host: bad.invalid",
            stderr: "",
          },
        }),
      ),
    ).toBe("curl: (6) Could not resolve host: bad.invalid")
    expect(
      getToolFailureReason(
        tc({
          result: {
            exit_code: 2,
            stdout: "ping: cannot resolve bad.invalid: Unknown host",
            stderr: "",
          },
        }),
      ),
    ).toBe("ping: cannot resolve bad.invalid: Unknown host")
    expect(
      getToolFailureReason(
        tc({
          result: {
            exit_code: 1,
            stdout: JSON.stringify({ success: false, error: "Device not found" }),
            stderr: "",
          },
        }),
      ),
    ).toBe("Device not found")
  })
})

describe("extractToolDelivery", () => {
  it("reads delivery from shell stdout JSON", () => {
    const delivery = extractToolDelivery(
      tc({
        result: {
          exit_code: 0,
          stdout: JSON.stringify({
            sent: true,
            delivery: "adapter_accepted",
            delivery_note: "broker publish",
          }),
        },
      }),
    )
    expect(delivery).toEqual({
      sent: true,
      delivery: "adapter_accepted",
      delivery_note: "broker publish",
    })
  })

  it("returns null when delivery fields are absent", () => {
    expect(
      extractToolDelivery(tc({ result: { exit_code: 0, stdout: "[]" } })),
    ).toBeNull()
  })
})

describe("task tool support & bg_* completion parity", () => {
  it("formats display names for task actions, wait+until, list, and bg_* completion via result.command", () => {
    expect(getToolDisplayName("task", { action: "list" })).toBe("task list")
    expect(getToolDisplayName("task", { action: "status", task_id: "t1" })).toBe("t1 (status)")
    expect(getToolDisplayName("task", { action: "wait", task_id: "t1", until: "READY port=\\d+" })).toBe(
      "t1 (wait: READY port=\\d+)",
    )
    expect(
      getToolDisplayName(
        "task",
        { action: "status", task_id: "t1" },
        { task_id: "t1", command: "python3 timer.py", background_result: true, exit_code: 0 },
      ),
    ).toBe("t1 · python3 timer.py")
    expect(
      getToolDisplayName("shell", {
        task_id: "t1",
        task_action: "result",
        command: "python3 legacy.py",
      }),
    ).toBe("t1 · python3 legacy.py")
  })

  it("classifies task tool under shell category and mirrors backend error semantics", () => {
    expect(getToolCategory("task", { action: "list" })).toBe("shell")
    expect(isToolError(tc({ name: "task", result: { tasks: [], running_count: 0, total: 0 } }))).toBe(false)
    expect(
      isToolError(
        tc({
          name: "task",
          result: { task_id: "t1", status: "running", exit_code: null, timed_out: false },
        }),
      ),
    ).toBe(false)
    expect(
      isToolError(
        tc({
          name: "task",
          result: { task_id: "t1", status: "stopped", exit_code: null, timed_out: false },
        }),
      ),
    ).toBe(false)
    const lost = tc({
      name: "task",
      result: {
        task_id: "t99",
        status: "lost",
        exit_code: null,
        timed_out: false,
        note: "Background task `t99` is no longer available.",
      },
    })
    expect(isToolError(lost)).toBe(true)
    expect(getToolFailureReason(lost)).toBe("Background task `t99` is no longer available.")
    expect(parseShellResult(lost.result)).toMatchObject({
      taskId: "t99",
      status: "lost",
      note: "Background task `t99` is no longer available.",
      exitCode: null,
      timedOut: false,
    })
    expect(
      parseShellResult({
        task_id: "t1",
        status: "running",
        exit_code: null,
        stdout: "READY",
        stderr: "",
        timed_out: false,
        matched_pattern: true,
        until: "READY",
        full_output_path: "/tmp/out.log",
        dropped_bytes: 128,
        ttl_remaining_secs: 240,
      }),
    ).toMatchObject({
      taskId: "t1",
      status: "running",
      matchedPattern: true,
      until: "READY",
      fullOutputPath: "/tmp/out.log",
      droppedBytes: 128,
      ttlRemainingSecs: 240,
    })
  })
})
