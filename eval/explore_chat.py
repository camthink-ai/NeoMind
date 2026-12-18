#!/usr/bin/env python3
"""LLM-as-User adversarial multi-turn explorer CLI (`eval/explore_chat.py`).

Spawns a persistent, dirty NeoMind sandbox (or isolated per persona) and lets an
LLM-simulated user dynamically converse across realistic failure-inducing personas,
then audits every session with behavioral/log invariants (Track A) and an optional
LLM-as-Judge (Track B).

Usage:
    python3 eval/explore_chat.py --list-personas
    python3 eval/explore_chat.py --plumbing-only
    python3 eval/explore_chat.py --personas all --lang zh --max-turns 8
"""
from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import json
import queue
import sys
import threading
from datetime import datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "lib"))

import explorer  # noqa: E402
from server import TestServer  # noqa: E402


class _DryRunServer:
    """Zero-binary offline sandbox stub used only by `--plumbing-only`."""

    def __init__(self) -> None:
        self._logs: list[str] = ["2026-12-17T00:00:00Z INFO plumbing dry-run server ready"]
        self._sid_counter = 0

    def create_chat_session(self) -> str:
        self._sid_counter += 1
        return f"dry-session-{self._sid_counter}"

    def log_lines(self) -> list[str]:
        return list(self._logs)

    def chat(self, session_id: str, message: str, **kwargs) -> dict:
        if kwargs.get("cancel_after_secs") is not None:
            return {
                "response": "",
                "tools_used": [],
                "tool_calls_stream": [],
                "thinking_stream": "",
                "processing_time_ms": 50,
                "generation_complete": False,
                "cancelled": True,
                "cancel_ack_received": True,
                "cancel_auto_wake_suppressed": True,
                "error": None,
            }
        return {
            "response": f"已核对实时状态（session={session_id}，工具返回正常）。",
            "tools_used": ["shell"],
            "tool_calls_stream": [
                {
                    "name": "shell",
                    "arguments": {"command": "neomind device list"},
                    "result": "{\"exit_code\": 0, \"total\": 40}",
                    "success": True,
                }
            ],
            "thinking_stream": "",
            "processing_time_ms": 40,
            "generation_complete": True,
            "error": None,
        }


def run_plumbing_dryrun(
    personas: list[dict],
    max_turns: int,
    out_dir: Path,
    workers: int = 1,
    resume: bool = False,
) -> dict:
    out_dir.mkdir(parents=True, exist_ok=True)
    sim = explorer.SimLLMClient(provider="mock")
    prior_by_key, remaining = _partition_resume(personas, out_dir, resume)
    new_results: list[dict] = []
    io_lock = threading.Lock()

    if workers <= 1 or len(remaining) <= 1:
        srv = _DryRunServer()
        for p in remaining:
            res = explorer.run_persona_session(srv, p, sim, max_turns=min(max_turns, 4), judge_client=sim)
            _record_streamed_result(res, out_dir, io_lock)
            new_results.append(res)
    else:
        q_items: queue.Queue[dict] = queue.Queue()
        for p in remaining:
            q_items.put(p)

        def _dry_worker() -> list[dict]:
            srv = _DryRunServer()
            loc: list[dict] = []
            while True:
                try:
                    p = q_items.get_nowait()
                except queue.Empty:
                    break
                res = explorer.run_persona_session(srv, p, sim, max_turns=min(max_turns, 4), judge_client=sim)
                _record_streamed_result(res, out_dir, io_lock)
                loc.append(res)
            return loc

        with ThreadPoolExecutor(max_workers=workers) as ex:
            futs = [ex.submit(_dry_worker) for _ in range(min(workers, len(remaining)))]
            for fut in as_completed(futs):
                new_results.extend(fut.result())

    merged = list(prior_by_key.values()) + new_results
    return explorer.write_exploration_report(merged, out_dir)


def _session_key(item: dict) -> tuple[str, str]:
    return (str(item.get("persona_id") or item.get("id") or ""), str(item.get("lang") or ""))


def _partition_resume(
    scenarios: list[dict],
    out_dir: Path,
    resume: bool,
) -> tuple[dict[tuple[str, str], dict], list[dict]]:
    jsonl_path = out_dir / "sessions.jsonl"
    if not resume:
        if jsonl_path.is_file():
            jsonl_path.write_text("", encoding="utf-8")
        return {}, list(scenarios)
    wanted = {_session_key(s) for s in scenarios}
    prior: dict[tuple[str, str], dict] = {}
    if jsonl_path.is_file():
        for ln in jsonl_path.read_text(encoding="utf-8", errors="replace").splitlines():
            ln = ln.strip()
            if not ln:
                continue
            try:
                obj = json.loads(ln)
            except Exception:
                continue
            if isinstance(obj, dict) and obj.get("persona_id"):
                if str(obj.get("stop_reason") or "").startswith("error:"):
                    continue
                k = _session_key(obj)
                if k in wanted:
                    prior[k] = obj
        if raw := jsonl_path.read_bytes():
            if not raw.endswith(b"\n"):
                with jsonl_path.open("ab") as fh:
                    fh.write(b"\n")
    remaining = [s for s in scenarios if _session_key(s) not in prior]
    return prior, remaining


def _record_streamed_result(res: dict, out_dir: Path, lock: threading.Lock) -> None:
    traces_dir = out_dir / "traces"
    traces_dir.mkdir(parents=True, exist_ok=True)
    stem = f"{res['persona_id']}_{res['lang']}"
    explorer.mock_external_sink._atomic_write_text(
        traces_dir / f"{stem}.json",
        json.dumps(res, ensure_ascii=False, indent=2) + "\n",
    )
    line = json.dumps(res, ensure_ascii=False) + "\n"
    with lock:
        with (out_dir / "sessions.jsonl").open("a", encoding="utf-8") as fh:
            fh.write(line)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(
        description="Adversarial LLM-as-User multi-turn explorer for NeoMind",
    )
    ap.add_argument("--personas", default="all", help="Comma-separated persona IDs or 'all' (default: all)")
    ap.add_argument("--count", type=int, default=0, help="If > 0, generate N diverse combinatorial scenarios (e.g. 300 or 500)")
    ap.add_argument("--seed", type=int, default=42, help="RNG seed for --count scenario matrix (default: 42)")
    ap.add_argument("--lang", choices=("zh", "en", "both"), default="zh", help="Persona language (default: zh)")
    ap.add_argument("--max-turns", type=int, default=8, help="Max user turns per session (default: 8)")
    ap.add_argument("--workers", type=int, default=1, help="Parallel worker sandboxes for scale exploration (default: 1)")
    ap.add_argument(
        "--sessions-per-sandbox",
        type=int,
        default=None,
        help="Sessions per shared dirty sandbox before rotating (default: 0 shared in named-persona mode, 5 in --count mode; 0 disables rotation)",
    )
    ap.add_argument(
        "--resume",
        action="store_true",
        help="Resume from existing <out-dir>/sessions.jsonl and skip already completed scenario IDs",
    )
    ap.add_argument(
        "--no-refresh-online",
        action="store_true",
        help="Do not refresh the 10 active seeded devices before each scenario",
    )
    ap.add_argument(
        "--isolate-per-persona",
        action="store_true",
        help="Respawn a fresh sandbox per persona instead of sharing one persistent dirty sandbox",
    )
    ap.add_argument("--sim-provider", help="Simulator/judge provider: openai|anthropic|gemini|mock")
    ap.add_argument("--sim-endpoint", help="Simulator/judge HTTP endpoint")
    ap.add_argument("--sim-model", help="Simulator/judge model name")
    ap.add_argument("--sim-api-key", help="Simulator/judge API key")
    ap.add_argument("--no-judge", action="store_true", help="Disable Track B LLM-as-Judge (Track A only)")
    ap.add_argument("--out-dir", help="Output directory (default: eval/runs/explore-<timestamp>)")
    ap.add_argument("--fail-on-bug", action="store_true", help="Exit with code 1 if any session is flagged")
    ap.add_argument("--list-personas", action="store_true", help="List available exploratory personas and exit")
    ap.add_argument(
        "--plumbing-only",
        action="store_true",
        help="Run zero-API offline pipeline check against a stubbed server & mock simulator",
    )
    args = ap.parse_args(argv)

    if args.list_personas:
        for idx, p in enumerate(explorer.PERSONAS, 1):
            extra = []
            if p.interrupt_on_turn is not None:
                extra.append(f"cancel@{p.cancel_after_secs}s")
            if p.turn_attachments:
                extra.append(f"images={sum(len(v) for v in p.turn_attachments.values())}")
            tag = f" [{' '.join(extra)}]" if extra else ""
            print(f"{idx}. {p.id:<28} {p.title}{tag}")
        return 0

    if args.count > 0:
        scenarios = explorer.generate_scenario_matrix(count=args.count, lang=args.lang, seed=args.seed)
    else:
        scenarios = explorer.get_personas(args.personas, args.lang)
    stamp = datetime.now().strftime("%Y%m%d-%H%M%S")
    out_dir = Path(args.out_dir) if args.out_dir else (ROOT / "runs" / f"explore-{stamp}")
    out_dir.mkdir(parents=True, exist_ok=True)

    if args.plumbing_only:
        summary = run_plumbing_dryrun(
            scenarios,
            max_turns=args.max_turns,
            out_dir=out_dir,
            workers=max(1, args.workers),
            resume=args.resume,
        )
        print(
            f"[plumbing] explored={summary['total_sessions']} flagged={summary['flagged_sessions']} "
            f"report={summary['bug_report_path']}"
        )
        return 1 if (args.fail_on_bug and summary["flagged_sessions"] > 0) else 0

    sim_client = explorer.SimLLMClient.from_env(
        provider=args.sim_provider,
        endpoint=args.sim_endpoint,
        model=args.sim_model,
        api_key=args.sim_api_key,
    )
    if sim_client.provider == "mock" and (args.sim_provider or "").strip().lower() != "mock":
        print(
            "ERROR: Simulator resolved to 'mock' in live mode. Pass --sim-provider/--sim-endpoint/--sim-model "
            "(or explicit --sim-provider mock for offline dry testing).",
            file=sys.stderr,
        )
        return 2
    judge_client = None if args.no_judge else sim_client

    def _error_session_stub(p: dict, err: Exception) -> dict:
        return {
            "persona_id": p["id"],
            "lang": p["lang"],
            "title": p["title"],
            "goal": p["goal"],
            "session_id": "",
            "turns_executed": 0,
            "stop_reason": f"error: {type(err).__name__}: {err}",
            "elapsed_secs": 0.0,
            "turn_records": [],
            "log_lines": [],
            "track_a": {
                "log_audit": {
                    "error_count": 1,
                    "warn_count": 0,
                    "findings": [
                        {
                            "kind": "runner_exception",
                            "severity": "error",
                            "line": 0,
                            "detail": f"runner exception: {type(err).__name__}: {err}",
                            "sample": "",
                        }
                    ],
                },
                "turn_findings": [],
                "cancel_protocol_ok": True,
                "cancel_failures": [],
                "error_count": 1,
                "warn_count": 0,
            },
            "track_b_judge": None,
            "flagged": True,
        }

    prior_by_key, remaining = _partition_resume(scenarios, out_dir, args.resume)
    if args.resume:
        print(
            f"[resume] skipped={len(prior_by_key)}, remaining={len(remaining)} (total={len(scenarios)})",
            flush=True,
        )

    io_lock = threading.Lock()
    new_results: list[dict] = []
    rotate_every = (
        1
        if args.isolate_per_persona
        else (
            (5 if args.count > 0 else 0)
            if args.sessions_per_sandbox is None
            else max(0, args.sessions_per_sandbox)
        )
    )

    def _run_worker_queue(worker_idx: int, task_q: "queue.Queue[dict]") -> list[dict]:
        loc_results: list[dict] = []
        srv: TestServer | None = None
        ctx: explorer.DynamicSandboxContext | None = None
        used_in_box = 0

        def _teardown() -> None:
            nonlocal srv, ctx
            cur_ctx, cur_srv = ctx, srv
            ctx, srv = None, None
            if cur_ctx is not None:
                try:
                    cur_ctx.close()
                except Exception:
                    pass
            if cur_srv is not None:
                try:
                    cur_srv.shutdown()
                except Exception:
                    pass

        try:
            while True:
                try:
                    p = task_q.get_nowait()
                except queue.Empty:
                    break
                try:
                    if srv is None or (rotate_every > 0 and used_in_box >= rotate_every):
                        _teardown()
                        srv = TestServer()
                        srv.spawn(mqtt_port="auto", case_id=f"exp-w{worker_idx}-{p['id']}", dir_prefix="neomind Application Support ")
                        srv.configure_llm_backend()
                        ctx = explorer.DynamicSandboxContext(srv, Path(srv.tmpdir.name), seed_sandbox=True)
                        used_in_box = 0
                    else:
                        if ctx is not None:
                            ctx.reset_sink_rules()
                            ctx.reset_workspace_files()
                            if not args.no_refresh_online:
                                try:
                                    ctx.apply_external_event({"kind": "refresh_online"})
                                except Exception:
                                    pass
                    res = explorer.run_persona_session(
                        srv,
                        p,
                        sim_client,
                        max_turns=args.max_turns,
                        judge_client=judge_client,
                        setup_files=(ctx.seed_info.get("setup_files") if ctx else None),
                        sandbox_ctx=ctx,
                    )
                except Exception as exc:
                    res = _error_session_stub(p, exc)
                    _teardown()
                else:
                    used_in_box += 1

                _record_streamed_result(res, out_dir, io_lock)
                status = "FLAGGED" if res["flagged"] else "PASS"
                print(
                    f"[explore w{worker_idx}] {p['id']} ({p['lang']}): {status} "
                    f"(turns={res['turns_executed']}, err={res['track_a']['error_count']}, "
                    f"warn={res['track_a']['warn_count']}, elapsed={res['elapsed_secs']}s)",
                    flush=True,
                )
                loc_results.append(res)
        finally:
            _teardown()
        return loc_results

    if remaining:
        q_items: "queue.Queue[dict]" = queue.Queue()
        for p in remaining:
            q_items.put(p)
        n_workers = max(1, min(args.workers, len(remaining)))
        if n_workers == 1:
            new_results.extend(_run_worker_queue(0, q_items))
        else:
            with ThreadPoolExecutor(max_workers=n_workers) as ex:
                futs = [ex.submit(_run_worker_queue, wi, q_items) for wi in range(n_workers)]
                for fut in as_completed(futs):
                    new_results.extend(fut.result())

    results = list(prior_by_key.values()) + new_results
    summary = explorer.write_exploration_report(results, out_dir)
    print(
        f"Exploration complete: sessions={summary['total_sessions']} "
        f"flagged={summary['flagged_sessions']} report={summary['bug_report_path']}"
    )
    if args.fail_on_bug and summary["flagged_sessions"] > 0:
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
