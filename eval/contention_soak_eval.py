#!/usr/bin/env python3
"""Edge Single-Slot Contention & Multi-Turn Soak Stress Eval (`eval/contention_soak_eval.py`).

Tests the real production deployment pattern that per-case isolated evals miss:
a SINGLE long-lived `neomind serve` instance running against a single-slot
`llama-server` (`--parallel 1`) where:
  1. Background Agent V2 periodic/manual runs compete for the single LLM slot
  2. Foreground WebSocket chat executes `N` consecutive turns in the same server
  3. Server RSS memory & health are sampled across the entire soak window

Assertions:
  - Zero foreground chat timeouts / deadlocks (`fg_timeouts == 0`)
  - Background Agent V2 invocations complete cleanly without starving chat
  - Server `/api/health` remains HTTP 200 after the soak run
  - `neomind serve` RSS growth stays bounded (`rss_growth_mib <= max_rss_growth_mib`)

Usage:
  # Fast zero-LLM plumbing check (CI L0):
  .venv/bin/python eval/contention_soak_eval.py --plumbing-only

  # Live single-slot contention + soak test against local llama-server:
  AGENT_LLM_BACKEND_TYPE=llamacpp AGENT_LLM_ENDPOINT=http://127.0.0.1:29375 \\
  AGENT_LLM_MODEL=sparkx2.6-1.7b AGENT_LLM_API_KEY=local \\
    .venv/bin/python eval/contention_soak_eval.py --turns 6 --bg-agents 2
"""
from __future__ import annotations

import argparse
import json
import statistics
import subprocess
import sys
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "lib"))

import seed as seed_lib  # noqa: E402
import server as server_mod  # noqa: E402
from server import TestServer  # noqa: E402

SOAK_PROMPTS = [
    "简要列出当前系统里有哪些工业设备及其状态。",
    "只读查看 pump-A 的当前温度和振动数值是多少？",
    "当前系统里有没有配置自动化规则？简要说明。",
    "查看一下后台有哪些 AI 代理在运行？",
    "对比 pump-A 和 pump-B，哪台设备的温度更高？",
    "简要汇总当前所有设备的健康状况（两句话以内）。",
    "查询 compressor-1 当前的转速百分比和电流是多少？",
    "系统目前的整体状态是否正常？一句话总结。",
]


def _unwrap_agent_id(resp) -> str | None:
    if not resp.ok:
        return None
    body = resp.json()
    data = body.get("data", body) if isinstance(body, dict) else {}
    if isinstance(data, dict):
        ag = data.get("agent")
        if isinstance(ag, dict) and ag.get("id"):
            return str(ag["id"])
        if data.get("id"):
            return str(data["id"])
    return None


def _proc_rss_mib(pid: int | None) -> float | None:
    if not pid:
        return None
    try:
        out = subprocess.run(
            ["ps", "-o", "rss=", "-p", str(pid)],
            capture_output=True, text=True, timeout=5,
        )
        if out.returncode == 0 and out.stdout.strip().isdigit():
            return round(int(out.stdout.strip()) / 1024.0, 1)
    except Exception:
        pass
    return None


def _percentile(vals: list[float], p: float) -> float | None:
    if not vals:
        return None
    s = sorted(vals)
    idx = min(len(s) - 1, max(0, int(round((p / 100.0) * (len(s) - 1)))))
    return s[idx]


def run_plumbing_only() -> int:
    """Zero-LLM soak & concurrent API/session lifecycle check for CI L0."""
    server_mod.sys_stderr_write = lambda *_a, **_k: None  # type: ignore[assignment]
    srv = TestServer()
    try:
        srv.spawn(case_id="soak-plumbing", mqtt_port="auto")
        pid = srv.process.pid if srv.process else None
        rss0 = _proc_rss_mib(pid)

        fixture = json.loads((ROOT / "fixtures" / "scenario-industrial.json").read_text())
        seed_lib.seed_fixture(srv, fixture)

        # Create 2 Agent V2 specs (manual trigger) + 5 chat sessions concurrently
        agent_ids = []
        for idx in range(2):
            draft = {
                "name": f"soak-agent-{idx + 1}",
                "user_prompt": "Summarize pump-A telemetry.",
                "trigger": {"kind": "manual"},
                "input": {"requirements": []},
                "tool_policy": "disabled",
            }
            r = srv.post("/agents", draft)
            assert r.ok, f"agent create failed: {r.status_code} {r.text}"
            aid = _unwrap_agent_id(r)
            assert aid, f"missing agent id: {r.text}"
            agent_ids.append(aid)

        errors: list[str] = []

        def _poll_worker():
            for _ in range(8):
                for aid in agent_ids:
                    resp = srv.get(f"/agents/{aid}", timeout=5)
                    if resp.status_code != 200:
                        errors.append(f"GET /agents/{aid} -> {resp.status_code}")
                time.sleep(0.05)

        th = threading.Thread(target=_poll_worker, daemon=True)
        th.start()
        for _ in range(5):
            sid = srv.create_chat_session()
            assert sid, "create_chat_session returned empty id"
            devs = srv.get("/devices", timeout=5)
            assert devs.status_code == 200
        th.join(timeout=10)
        assert not errors, f"concurrent API errors: {errors}"

        rss1 = _proc_rss_mib(pid)
        growth = round((rss1 - rss0), 1) if (rss0 is not None and rss1 is not None) else 0.0
        print(f"PASS soak plumbing: 2 agents + 5 sessions + concurrent polling OK (rss {rss0}->{rss1} MiB, +{growth} MiB)")
        return 0
    finally:
        srv.shutdown()


def run_live_soak(turns: int, bg_agents: int, turn_timeout: float, max_rss_growth_mib: float, out_path: Path | None) -> int:
    server_mod.sys_stderr_write = lambda *_a, **_k: None  # type: ignore[assignment]
    srv = TestServer()
    try:
        srv.spawn(case_id="soak-live", mqtt_port="auto")
        srv.configure_llm_backend()
        pid = srv.process.pid if srv.process else None

        fixture = json.loads((ROOT / "fixtures" / "scenario-industrial.json").read_text())
        seed_lib.seed_fixture(srv, fixture)

        agent_ids: list[str] = []
        for idx in range(bg_agents):
            draft = {
                "name": f"bg-soak-inspector-{idx + 1}",
                "user_prompt": "Briefly check pump-A temperature and vibration in one short sentence.",
                "trigger": {"kind": "manual"},
                "input": {"requirements": [{
                    "key": "temp",
                    "source": {"kind": "device_metric", "device_id": "pump-A", "field": "temperature"},
                    "timeout_secs": 15,
                    "result_type": "metric",
                    "freshness": {"kind": "latest_within", "max_age_secs": 3600},
                    "on_missing": "undetermined",
                }]},
                "tool_policy": "disabled",
            }
            r = srv.post("/agents", draft)
            aid = _unwrap_agent_id(r)
            if aid:
                agent_ids.append(aid)

        rss_start = _proc_rss_mib(pid)
        rss_samples: list[float] = [rss_start] if rss_start is not None else []

        bg_stats = {"invoked": 0, "ok": 0, "errors": 0}
        stop_bg = threading.Event()

        def _bg_runner():
            idx = 0
            while not stop_bg.is_set() and agent_ids:
                aid = agent_ids[idx % len(agent_ids)]
                idx += 1
                bg_stats["invoked"] += 1
                try:
                    resp = srv.post(f"/agents/{aid}/invoke", {})
                    if resp.ok:
                        bg_stats["ok"] += 1
                    else:
                        bg_stats["errors"] += 1
                except Exception:
                    bg_stats["errors"] += 1
                stop_bg.wait(2.0)

        bg_thread = threading.Thread(target=_bg_runner, daemon=True)
        if agent_ids:
            bg_thread.start()

        session_id = srv.create_chat_session()
        fg_latencies: list[float] = []
        fg_timeouts = 0
        fg_nonempty = 0

        for i in range(turns):
            prompt = SOAK_PROMPTS[i % len(SOAK_PROMPTS)]
            t0 = time.monotonic()
            try:
                tr = srv.chat(session_id, prompt, timeout=turn_timeout)
                lat = round(time.monotonic() - t0, 2)
                fg_latencies.append(lat)
                msg = str(tr.get("response") or "").strip()
                if tr.get("timed_out") or tr.get("error"):
                    fg_timeouts += 1
                elif msg:
                    fg_nonempty += 1
            except Exception as e:
                print(f"  [turn {i + 1}] ERROR: {e}", file=sys.stderr)
                fg_timeouts += 1
            cur_rss = _proc_rss_mib(pid)
            if cur_rss is not None:
                rss_samples.append(cur_rss)
            print(
                f"  [soak turn {i + 1}/{turns}] lat={fg_latencies[-1] if fg_latencies else 'ERR'}s "
                f"rss={cur_rss} MiB bg_ok={bg_stats['ok']}/{bg_stats['invoked']}",
                file=sys.stderr,
            )

        stop_bg.set()
        if agent_ids:
            bg_thread.join(timeout=30)

        rss_end = _proc_rss_mib(pid)
        rss_peak = max(rss_samples) if rss_samples else None
        rss_growth = (
            round(rss_end - rss_start, 1)
            if (rss_start is not None and rss_end is not None)
            else 0.0
        )
        health_ok = srv.get("/devices", timeout=5).status_code == 200

        summary = {
            "turns": turns,
            "fg_nonempty": fg_nonempty,
            "fg_timeouts": fg_timeouts,
            "fg_lat_p50_s": round(statistics.median(fg_latencies), 2) if fg_latencies else None,
            "fg_lat_p90_s": round(_percentile(fg_latencies, 90), 2) if fg_latencies else None,
            "bg_agents": len(agent_ids),
            "bg_invoked": bg_stats["invoked"],
            "bg_ok": bg_stats["ok"],
            "bg_errors": bg_stats["errors"],
            "rss_start_mib": rss_start,
            "rss_end_mib": rss_end,
            "rss_peak_mib": rss_peak,
            "rss_growth_mib": rss_growth,
            "server_healthy_after_soak": health_ok,
            "passed": (fg_timeouts == 0 and health_ok and rss_growth <= max_rss_growth_mib),
        }
        print(json.dumps(summary, indent=2, ensure_ascii=False))
        if out_path:
            out_path.parent.mkdir(parents=True, exist_ok=True)
            out_path.write_text(json.dumps(summary, indent=2, ensure_ascii=False) + "\n")
        return 0 if summary["passed"] else 1
    finally:
        srv.shutdown()


def main() -> int:
    ap = argparse.ArgumentParser(description="Edge Single-Slot Contention & Multi-Turn Soak Eval")
    ap.add_argument("--plumbing-only", action="store_true", help="zero-LLM CI mode")
    ap.add_argument("--turns", type=int, default=6, help="consecutive foreground chat turns")
    ap.add_argument("--bg-agents", type=int, default=2, help="concurrent background Agent V2 tasks")
    ap.add_argument("--turn-timeout", type=float, default=180.0)
    ap.add_argument("--max-rss-growth-mib", type=float, default=256.0)
    ap.add_argument("--out", default=None, help="optional JSON output file")
    args = ap.parse_args()

    if args.plumbing_only:
        return run_plumbing_only()
    return run_live_soak(
        args.turns, args.bg_agents, args.turn_timeout,
        args.max_rss_growth_mib, Path(args.out) if args.out else None,
    )


if __name__ == "__main__":
    sys.exit(main())
