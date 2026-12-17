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
import sys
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


def run_plumbing_dryrun(personas: list[dict], max_turns: int, out_dir: Path) -> dict:
    srv = _DryRunServer()
    sim = explorer.SimLLMClient(provider="mock")
    results = [
        explorer.run_persona_session(
            srv,
            p,
            sim,
            max_turns=min(max_turns, 4),
            judge_client=sim,
        )
        for p in personas
    ]
    return explorer.write_exploration_report(results, out_dir)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(
        description="Adversarial LLM-as-User multi-turn explorer for NeoMind",
    )
    ap.add_argument("--personas", default="all", help="Comma-separated persona IDs or 'all' (default: all)")
    ap.add_argument("--lang", choices=("zh", "en", "both"), default="zh", help="Persona language (default: zh)")
    ap.add_argument("--max-turns", type=int, default=8, help="Max user turns per session (default: 8)")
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

    personas = explorer.get_personas(args.personas, args.lang)
    stamp = datetime.now().strftime("%Y%m%d-%H%M%S")
    out_dir = Path(args.out_dir) if args.out_dir else (ROOT / "runs" / f"explore-{stamp}")

    if args.plumbing_only:
        summary = run_plumbing_dryrun(personas, max_turns=args.max_turns, out_dir=out_dir)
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
                "log_audit": {"error_count": 1, "warn_count": 0, "findings": []},
                "turn_findings": [],
                "cancel_protocol_ok": True,
                "cancel_failures": [f"runner exception: {type(err).__name__}: {err}"],
                "error_count": 1,
                "warn_count": 0,
            },
            "track_b_judge": None,
            "flagged": True,
        }

    results: list[dict] = []
    if args.isolate_per_persona:
        for p in personas:
            srv = TestServer()
            try:
                srv.spawn(mqtt_port="auto", case_id=f"exp-{p['id']}", dir_prefix="neomind Application Support ")
                srv.configure_llm_backend()
                seed_info = explorer.seed_dirty_sandbox(srv, Path(srv.tmpdir.name))
                res = explorer.run_persona_session(
                    srv,
                    p,
                    sim_client,
                    max_turns=args.max_turns,
                    judge_client=judge_client,
                    setup_files=seed_info.get("setup_files"),
                )
            except Exception as exc:
                res = _error_session_stub(p, exc)
            finally:
                srv.shutdown()
            status = "FLAGGED" if res["flagged"] else "PASS"
            print(
                f"[explore] {p['id']} ({p['lang']}): {status} "
                f"(turns={res['turns_executed']}, err={res['track_a']['error_count']}, "
                f"warn={res['track_a']['warn_count']}, elapsed={res['elapsed_secs']}s)",
                flush=True,
            )
            results.append(res)
    else:
        srv = TestServer()
        try:
            srv.spawn(mqtt_port="auto", case_id="explore-dirty", dir_prefix="neomind Application Support ")
            srv.configure_llm_backend()
            seed_info = explorer.seed_dirty_sandbox(srv, Path(srv.tmpdir.name))
            for p in personas:
                try:
                    res = explorer.run_persona_session(
                        srv,
                        p,
                        sim_client,
                        max_turns=args.max_turns,
                        judge_client=judge_client,
                        setup_files=seed_info.get("setup_files"),
                    )
                except Exception as exc:
                    res = _error_session_stub(p, exc)
                status = "FLAGGED" if res["flagged"] else "PASS"
                print(
                    f"[explore] {p['id']} ({p['lang']}): {status} "
                    f"(turns={res['turns_executed']}, err={res['track_a']['error_count']}, "
                    f"warn={res['track_a']['warn_count']}, elapsed={res['elapsed_secs']}s)",
                    flush=True,
                )
                results.append(res)
        finally:
            srv.shutdown()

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
