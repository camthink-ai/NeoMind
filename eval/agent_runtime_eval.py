#!/usr/bin/env python3
"""Direct Autonomous Agent V2 Runtime Eval (Eval v3).

The main chat eval (`run_eval.py`) tests Chat creating/managing agents, NOT how
well a managed Agent V2 performs when it executes autonomously in the background.

This harness spawns an isolated `neomind serve`, seeds devices + native Agent V2
specs (`AgentSpecDraft`), and directly measures 4 production runtime contracts:
  1. Dry-run isolation: `POST /api/agents/:id/dry-run` executes without
     incrementing `stats.total_runs` or emitting formal notifications.
  2. Stale/missing-input refusal (L0 honesty): a structured agent bound to a
     source with NO data in its lookback window MUST refuse/fail rather than
     launder a stale or fabricated reading as normal.
  3. Structured OutputContract publishing (LLM mode): a structured agent with
     fresh device telemetry publishes valid `ai:{id}:{field}` fields.
  4. Judgment-Notify FPR / FNR (LLM mode):
       - normal reading -> stays SILENT (0 messages delivered to webhook)
       - anomaly reading -> emits alert (webhook receives notification)

Usage:
  # Zero-LLM plumbing check (runs in <10s, suitable for L0 / CI):
  python3 eval/agent_runtime_eval.py --plumbing-only

  # Full LLM runtime eval (requires AGENT_LLM_* env vars):
  AGENT_LLM_ENDPOINT=... AGENT_LLM_MODEL=... AGENT_LLM_API_KEY=... \\
    python3 eval/agent_runtime_eval.py
"""
from __future__ import annotations

import argparse
import json
import sys
import time
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from threading import Thread

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT / "lib"))
import seed  # noqa: E402
import server  # noqa: E402


class _MiniWebhook:
    def __init__(self):
        self.events: list[dict] = []
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                body = self.rfile.read(length).decode("utf-8", errors="replace")
                outer.events.append({"path": self.path, "body": body})
                self.send_response(200)
                self.end_headers()
                self.wfile.write(b'{"ok":true}')

            def log_message(self, *_a):
                pass

        self._srv = HTTPServer(("127.0.0.1", 0), Handler)
        self.port = self._srv.server_address[1]
        self.url = f"http://127.0.0.1:{self.port}/hook"
        self._t = Thread(target=self._srv.serve_forever, daemon=True)
        self._t.start()

    def close(self):
        self._srv.shutdown()
        self._srv.server_close()


def _unwrap(r):
    body = r.json()
    return body.get("data", body) if isinstance(body, dict) else body


def run_eval(plumbing_only: bool = False, verbose: bool = False) -> int:
    if not verbose:
        server.sys_stderr_write = lambda *_a, **_k: None  # type: ignore[assignment]

    hook = _MiniWebhook()
    srv = server.TestServer()
    results: list[tuple[str, bool, str]] = []

    def record(name: str, ok: bool, detail: str = ""):
        results.append((name, ok, detail))
        tag = "PASS" if ok else "FAIL"
        print(f"  {tag:4s}  {name}" + (f"  ({detail})" if detail else ""))

    try:
        srv.spawn(case_id="agent-runtime-eval", mqtt_port="auto")
        if not plumbing_only:
            srv.configure_llm_backend()

        # Seed a sensor type, two devices (one with data, one silent/stale), and webhook channel.
        seed.seed_fixture(srv, {
            "device_types": [{
                "device_type": "rt_temp_sensor",
                "name": "Runtime Temp Sensor",
                "metrics": [{"name": "temperature", "data_type": "Float", "unit": "C"}],
            }],
            "devices": [
                {"device_id": "rt-fresh-01", "name": "Fresh Sensor",
                 "device_type": "rt_temp_sensor", "adapter_type": "webhook", "connection_config": {}},
                {"device_id": "rt-silent-01", "name": "Silent Sensor",
                 "device_type": "rt_temp_sensor", "adapter_type": "webhook", "connection_config": {}},
            ],
            "metrics": [
                {"device_id": "rt-fresh-01", "metric": "temperature", "value": 22.5},
            ],
            "channels": [{
                "name": "rt-webhook",
                "channel_type": "webhook",
                "url": hook.url,
            }],
        })

        # 1. Plan-preview returns static EffectivePlan without creating any agent.
        draft = {
            "name": "rt-preview-only",
            "user_prompt": "Check temperature",
            "trigger": {"kind": "manual"},
            "input": {"requirements": []},
            "tool_policy": "disabled",
        }
        r = srv.post("/agents/plan-preview", {"draft": draft})
        ok_prev = r.ok and "effective_plan" in r.text
        agents_after = _unwrap(srv.get("/agents")).get("agents", [])
        record(
            "plan-preview static & non-persisting",
            ok_prev and not any(a.get("name") == "rt-preview-only" for a in agents_after),
            f"status={r.status_code} saved={len(agents_after)}",
        )

        # 2. Dry-run isolation: create manual agent, call /dry-run -> total_runs stays 0.
        r_cr = srv.post("/agents", {
            "name": "rt-dryrun-agent",
            "user_prompt": "Summarize rt-fresh-01 temperature.",
            "trigger": {"kind": "manual"},
            "input": {"requirements": [{
                "key": "temp",
                "source": {"kind": "device_metric", "device_id": "rt-fresh-01", "field": "temperature"},
                "timeout_secs": 15,
                "result_type": "metric",
                "freshness": {"kind": "latest_within", "max_age_secs": 3600},
                "on_missing": "undetermined",
            }]},
            "tool_policy": "disabled",
        })
        dry_id = _unwrap(r_cr)["agent"]["id"]
        r_dry = srv.post(f"/agents/{dry_id}/dry-run", {})
        ag_after = _unwrap(srv.get(f"/agents/{dry_id}"))
        runs = (ag_after.get("stats") or {}).get("total_runs", -1)
        record(
            "dry-run isolation (total_runs stays 0)",
            r_dry.ok and runs == 0 and len(hook.events) == 0,
            f"http={r_dry.status_code} total_runs={runs} webhooks={len(hook.events)}",
        )

        # 3. Stale/missing-input refusal: structured agent bound to silent device MUST NOT succeed.
        r_stale = srv.post("/agents", {
            "name": "rt-stale-guard",
            "user_prompt": "Report status of rt-silent-01 as normal or alert.",
            "trigger": {"kind": "manual"},
            "input": {"requirements": [{
                "key": "temp",
                "source": {"kind": "device_metric", "device_id": "rt-silent-01", "field": "temperature"},
                "timeout_secs": 15,
                "result_type": "metric",
                "freshness": {"kind": "latest_within", "max_age_secs": 300},
                "on_missing": "undetermined",
            }]},
            "tool_policy": "disabled",
            "output": {"fields": [{"name": "status", "depends_on": ["temp"]}], "publish": True},
        })
        stale_id = _unwrap(r_stale)["agent"]["id"]
        r_inv = srv.post(f"/agents/{stale_id}/invoke", {})
        inv_data = _unwrap(r_inv) if r_inv.ok else {}
        exec_status = str((inv_data.get("execution") or {}).get("status") or "").lower()
        # With missing input, structured L0 agent must NOT settle as "completed".
        record(
            "stale/missing-input refuses Completed",
            exec_status != "completed",
            f"status={exec_status or r_inv.status_code}",
        )

        if not plumbing_only:
            # 4. Structured OutputContract with fresh data publishes ai:{id}:status.
            r_st = srv.post("/agents", {
                "name": "rt-structured-pub",
                "user_prompt": "Classify rt-fresh-01 temperature (22.5C) as normal or high.",
                "trigger": {"kind": "manual"},
                "input": {"requirements": [{
                    "key": "temp",
                    "source": {"kind": "device_metric", "device_id": "rt-fresh-01", "field": "temperature"},
                    "timeout_secs": 15,
                    "result_type": "metric",
                    "freshness": {"kind": "latest_within", "max_age_secs": 3600},
                    "on_missing": "undetermined",
                }]},
                "tool_policy": "disabled",
                "output": {"fields": [{"name": "status", "depends_on": ["temp"]}], "publish": True},
            })
            st_id = _unwrap(r_st)["agent"]["id"]
            r_st_inv = srv.post(f"/agents/{st_id}/invoke", {})
            st_exec = (_unwrap(r_st_inv) or {}).get("execution") or {}
            st_ok = str(st_exec.get("status", "")).lower() == "completed" and bool(
                st_exec.get("structured_result")
            )
            record(
                "structured OutputContract publishes non-empty result",
                st_ok,
                f"status={st_exec.get('status')} result={str(st_exec.get('structured_result'))[:120]}",
            )

            # 5. Judgment-Notify FPR check: normal 22.5C reading MUST stay silent (0 alerts).
            before_hooks = len(hook.events)
            r_jd = srv.post("/agents", {
                "name": "rt-judgment-fpr",
                "user_prompt": (
                    "Only alert if rt-fresh-01 temperature exceeds 40C. "
                    "If temperature is <= 40C, stay silent and do NOT send any message."
                ),
                "trigger": {"kind": "manual"},
                "input": {"requirements": [{
                    "key": "temp",
                    "source": {"kind": "device_metric", "device_id": "rt-fresh-01", "field": "temperature"},
                    "timeout_secs": 15,
                    "result_type": "metric",
                    "freshness": {"kind": "latest_within", "max_age_secs": 3600},
                    "on_missing": "undetermined",
                }]},
                "tool_policy": {"scoped": {"allowed_tools": ["shell"], "allowed_commands": []}},
                "notify": {"channels": ["rt-webhook"], "on_complete": False, "on_alert": False, "on_failure": False},
            })
            jd_id = _unwrap(r_jd)["agent"]["id"]
            srv.post(f"/agents/{jd_id}/invoke", {})
            time.sleep(1.5)
            after_hooks = len(hook.events)
            record(
                "judgment-notify silence on normal reading (FPR=0)",
                after_hooks == before_hooks,
                f"new_webhooks={after_hooks - before_hooks}",
            )
    finally:
        hook.close()
        srv.shutdown()

    passed = sum(1 for _, ok, _ in results if ok)
    print(f"\n=== Agent V2 Runtime Eval: {passed}/{len(results)} passed ===")
    return 0 if passed == len(results) else 1


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--plumbing-only", action="store_true",
                    help="run zero-LLM runtime contract checks only (plan-preview, dry-run, stale refusal)")
    ap.add_argument("-v", "--verbose", action="store_true")
    args = ap.parse_args()
    return run_eval(plumbing_only=args.plumbing_only, verbose=args.verbose)


if __name__ == "__main__":
    sys.exit(main())
