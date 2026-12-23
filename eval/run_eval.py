#!/usr/bin/env python3
"""NeoMind chat agent eval runner (Python port).

Single entrypoint for: schema validate, run one case, run a directory of
cases, run the smoke suite, generate the grade card. The agent under test
runs inside a real `neomind serve` subprocess — production chat pipeline,
production tool registry, production system prompts.

Usage:
    python3 eval/run_eval.py validate-all --root eval/cases
    python3 eval/run_eval.py run-case --case eval/smoke/good-002.json
    python3 eval/run_eval.py smoke
    python3 eval/run_eval.py run \
        --root eval/cases \
        --lang both \
        --workflow device,rule \
        --judge
    python3 eval/run_eval.py report --scores eval/runs/<ts>/scores.jsonl

Env:
    AGENT_LLM_API_KEY, AGENT_LLM_ENDPOINT, AGENT_LLM_MODEL  (powers the chat agent)
    AGENT_LLM_BACKEND_TYPE (default "openai" — works for most OpenAI-compatible)
    AGENT_LLM_THINKING (default "false"; per commit c6385169)
    ANTHROPIC_API_KEY  (powers the Claude judge)
    EVAL_JUDGE_MODEL (default claude-opus-4-6)
    NEOMIND_TEST_BIN (default <cwd>/target/release/neomind)
"""
from __future__ import annotations

import argparse
import json
import os
import re
import signal
import subprocess
import sys
import threading
import time
from collections import Counter
from pathlib import Path
from urllib.parse import urlsplit

# Make lib/ importable.
sys.path.insert(0, str(Path(__file__).parent / "lib"))

import fallback  # noqa: E402
import hard_signal  # noqa: E402
import judge  # noqa: E402
import log_audit  # noqa: E402
import model_identity  # noqa: E402
import preflight  # noqa: E402
import prewarm  # noqa: E402
import report  # noqa: E402
import seed  # noqa: E402
import server  # noqa: E402
import simulator  # noqa: E402
import stats  # noqa: E402
import state_query  # noqa: E402
import validate  # noqa: E402


_ANSI_RE = re.compile(r"\x1b\[[0-9;]*m")
_GUARD_RE = re.compile(
    r'guard="([^"]+)" outcome="([^"]+)" round=(\d+) reason="([^"]*)"'
)


def _parse_guard_metrics(log_lines: list[str]) -> dict:
    """Extract the agent's turn-guard ledger from the server's log lines.

    The agent emits one structured line per guard decision:
        turn guard decision guard="foreshadow_continue" outcome="fired" round=1 reason="…"
    and a per-turn summary. The eval reports the per-kind counts plus the
    nudge effectiveness pair (nudge round acted / still did not act) so guard
    value can be measured instead of argued about.
    """
    events = []
    for raw in log_lines:
        line = _ANSI_RE.sub("", raw)
        if "turn guard decision" not in line:
            continue
        m = _GUARD_RE.search(line)
        if m:
            events.append(
                {
                    "kind": m.group(1),
                    "outcome": m.group(2),
                    "round": int(m.group(3)),
                    "reason": m.group(4),
                }
            )
    fired: dict[str, int] = {}
    skipped: dict[str, int] = {}
    suppressed: dict[str, int] = {}
    for e in events:
        bucket = {"fired": fired, "skipped": skipped}.get(e["outcome"], suppressed)
        bucket[e["kind"]] = bucket.get(e["kind"], 0) + 1
    outcomes = [e for e in events if e["kind"] == "narration_nudge_outcome"]
    return {
        "events": events,
        "fired": fired,
        "skipped": skipped,
        "suppressed": suppressed,
        "nudge_rounds_observed": len(outcomes),
        "nudge_recovered": sum(1 for e in outcomes if e["outcome"] == "fired"),
    }


def _load_case(path: Path) -> dict:
    return json.loads(path.read_text())


def _truncate(s, n: int = 800) -> str:
    """Truncate a string for trace display."""
    if s is None:
        return ""
    if not isinstance(s, str):
        s = json.dumps(s, ensure_ascii=False)
    return s if len(s) <= n else s[:n] + f"... (+{len(s) - n} chars)"


def _build_turn_record(user_msg: str, resp: dict, pt_ms: int) -> dict:
    """Build a turn record enriched with tool args/results/thinking.

    Prefers live-streamed WS events (`tool_calls_stream` / `thinking_stream`)
    when present — these come straight from the production streaming pipeline
    and capture multi-round ReAct loops correctly. Falls back to parsing the
    `new_messages` history delta (legacy HTTP path) when stream data is absent.
    """
    # === Preferred: live-streamed events from WebSocket ===
    stream_tc = resp.get("tool_calls_stream") or []
    stream_thinking = resp.get("thinking_stream") or None
    if stream_tc:
        return {
            "user": user_msg,
            "assistant_message": resp.get("response", ""),
            "tool_calls": stream_tc,
            "thinking": stream_thinking,
            "round_contents": None,  # not exposed via WS events
            "round_thinking": None,
            "processing_time_ms": pt_ms,
            "raw_messages": resp.get("new_messages") or [],
            "transport": "websocket",
            "ws_error": resp.get("error"),
            "generation_complete": resp.get("generation_complete"),
            "cancelled": bool(resp.get("cancelled")),
            "cancel_ack_received": resp.get("cancel_ack_received"),
            "cancel_auto_wake_suppressed": resp.get("cancel_auto_wake_suppressed"),
            "transient_stall_retry_count": resp.get("transient_stall_retry_count", 0),
            # Measured context meter (ContextUsage WS events; last = final ask).
            "context_usage": resp.get("context_usage") or [],
        }

    # === Fallback: parse history delta (HTTP path or WS without stream data) ===
    new_messages = resp.get("new_messages") or []

    # Collect assistant messages (final + intermediate tool-calling rounds).
    # The LAST assistant message is the final reply; earlier ones carry
    # tool_calls with args/result populated by the tool loop.
    assistant_msgs = [m for m in new_messages if m.get("role") == "assistant"]
    tool_result_msgs = {
        m.get("tool_call_id"): m
        for m in new_messages
        if m.get("role") == "tool" and m.get("tool_call_id")
    }

    # Build enriched tool_calls list (preserves call order across rounds).
    enriched_tc = []
    for m in assistant_msgs:
        tcs = m.get("tool_calls") or []
        for tc in tcs:
            # ToolCall is flat in our backend, but tolerate OpenAI-nested
            # shape just in case a future refactor changes serialization.
            if "function" in tc and isinstance(tc["function"], dict):
                name = tc["function"].get("name", "?")
                args = tc["function"].get("arguments")
            else:
                name = tc.get("name", "?")
                args = tc.get("arguments")
            # arguments may arrive as a JSON string — parse for readability.
            if isinstance(args, str):
                try:
                    args = json.loads(args)
                except Exception:
                    pass
            # Prefer the inline `result` field; fall back to the matching
            # tool-role message's content.
            result = tc.get("result")
            if result is None:
                tm = tool_result_msgs.get(tc.get("id"))
                if tm:
                    result = tm.get("content")
            enriched_tc.append({
                "name": name,
                "arguments": args,
                "result": result,
                "round": tc.get("round"),
                "tool_call_id": tc.get("id"),
            })

    # Pull thinking + round_contents from whichever assistant message has them.
    thinking = stream_thinking
    round_contents = None
    round_thinking = None
    for m in assistant_msgs:
        if not thinking and m.get("thinking"):
            thinking = m["thinking"]
        if not round_contents and m.get("round_contents"):
            round_contents = m["round_contents"]
        if not round_thinking and m.get("round_thinking"):
            round_thinking = m["round_thinking"]

    return {
        "user": user_msg,
        "assistant_message": resp.get("response", ""),
        "tool_calls": enriched_tc if enriched_tc else [
            # Fallback to the thin shape if history delta was unavailable.
            {"name": t, "arguments": None, "result": None}
            for t in resp.get("tools_used", [])
        ],
        "thinking": thinking,
        "round_contents": round_contents,
        "round_thinking": round_thinking,
        "processing_time_ms": pt_ms,
        "raw_messages": new_messages,
        "transport": "websocket" if resp.get("tool_calls_stream") is not None else "http",
        "ws_error": resp.get("error") if resp.get("tool_calls_stream") is not None else None,
        "generation_complete": resp.get("generation_complete"),
        "cancelled": bool(resp.get("cancelled")),
        "cancel_ack_received": resp.get("cancel_ack_received"),
        "cancel_auto_wake_suppressed": resp.get("cancel_auto_wake_suppressed"),
        "transient_stall_retry_count": resp.get("transient_stall_retry_count", 0),
    }


def _load_fixture(name: str) -> dict:
    p = Path(__file__).parent / "fixtures" / f"{name}.json"
    return json.loads(p.read_text())


def _walk_json_files(root: Path) -> list[Path]:
    out = []
    for p in sorted(root.rglob("*.json")):
        out.append(p)
    return out


def run_case(case_path: str, prewarmed_server=None) -> dict:
    """Run one case end-to-end. Returns a CaseRecord dict.

    When `prewarmed_server` is supplied (from `ServerPrewarmer`), skips cold
    `spawn()` (and `configure_llm_backend()` if already configured) so the
    15-17s internal-MQTT startup window overlaps with the previous case's LLM
    inference. Caller-agnostic: passing no `prewarmed_server` behaves identically
    to the classic synchronous spawn path.
    """
    case = _load_case(Path(case_path))

    # Validate schema; hard-fail on shape errors.
    errors = validate.validate_case(case)
    if errors:
        if prewarmed_server is not None:
            prewarmed_server.shutdown()
        return _error_record(case, "schema_error", "; ".join(errors))

    srv = prewarmed_server if prewarmed_server is not None else server.TestServer()
    try:
        # Prep-phase calls each re-raise _CaseTimeout: the case-cap alarm can
        # fire during spawn/configure/seed/session-create too, and the generic
        # handlers below would mislabel it (2026-11-10 review: spawn raising
        # _CaseTimeout came back as "seed_failure: spawn failed:"). The raise
        # reaches the case-level handler, which records status="timeout".
        if prewarmed_server is None:
            try:
                srv.spawn(case_id=case.get("id"))
            except _CaseTimeout:
                raise
            except Exception as e:
                return _error_record(case, "seed_failure", f"spawn failed: {e}")

        if not getattr(srv, "_llm_configured", False):
            try:
                srv.configure_llm_backend()
            except _CaseTimeout:
                raise
            except Exception as e:
                return _error_record(case, "llm_config_error", str(e))

        # Seed fixture + case extras + optional workspace files.
        try:
            fix = _load_fixture(case["setup"]["fixture"])
            seed.seed_fixture(srv, fix)
            seed.seed_extras(srv, case["setup"].get("extras", {}) or {})
            setup_files = case["setup"].get("files") or {}
            if isinstance(setup_files, dict) and setup_files:
                ws_root = Path(srv.tmpdir.name).resolve()
                for rel_path, content in setup_files.items():
                    rel = Path(str(rel_path))
                    if rel.is_absolute() or ".." in rel.parts:
                        raise ValueError(f"unsafe setup.files path: {rel_path!r}")
                    target = (ws_root / rel).resolve()
                    target.relative_to(ws_root)
                    target.parent.mkdir(parents=True, exist_ok=True)
                    target.write_text(str(content), encoding="utf-8")
            binary_files = case["setup"].get("binary_files") or {}
            if isinstance(binary_files, dict) and binary_files:
                ws_root = Path(srv.tmpdir.name).resolve()
                _write_setup_binary_files(ws_root, binary_files)
        except _CaseTimeout:
            raise
        except Exception as e:
            return _error_record(case, "seed_failure", str(e))

        # Create session + run turns via HTTP chat.
        try:
            sid = srv.create_chat_session()
        except _CaseTimeout:
            raise
        except Exception as e:
            return _error_record(case, "seed_failure", f"create session: {e}")

        turn_records = []
        state_results = []
        for turn_idx, turn in enumerate(case.get("turns", [])):
            if turn.get("new_session"):
                try:
                    sid = srv.create_chat_session()
                except _CaseTimeout:
                    raise
                except Exception as e:
                    return _error_record_at(
                        case, "seed_failure", f"create new session: {e}", turn_records
                    )
            if turn.get("compact_before"):
                try:
                    srv.compact_session(sid)
                except _CaseTimeout:
                    raise
                except Exception as e:
                    return _error_record_at(
                        case, "seed_failure", f"compact session: {e}", turn_records
                    )
            if turn.get("mutate_before"):
                try:
                    seed.apply_mutation(
                        srv,
                        turn["mutate_before"],
                        work_dir=srv.tmpdir.name if srv.tmpdir else None,
                    )
                except _CaseTimeout:
                    raise
                except Exception as e:
                    return _error_record_at(
                        case, "seed_failure", f"mutate_before: {e}", turn_records
                    )
            t0 = time.monotonic()
            try:
                resp = srv.chat(
                    sid,
                    turn["user"],
                    images=_resolve_image_list(
                        turn.get("images") or case.get("images"),
                        turn.get("image_files") or case.get("image_files"),
                    ),
                    references=turn.get("references"),
                    cancel_after_secs=turn.get("cancel_after_secs"),
                )
            except _CaseTimeout:
                # The per-case SIGALRM cap fired inside this turn's WS wait.
                # This is a TIMEOUT, not an agent error: before 2026-11-09 the
                # generic handler below swallowed it, mislabeling every cap
                # timeout as agent_error ("zero timeouts, frequent stream
                # breaks" was this bug — 66/66 in the 2026-11-08 batch).
                # Return a timeout record WITH the bounded server-history
                # salvage (2026-08-17: plain re-raise lost all trace data) so
                # the case-level bookkeeping sees status == "timeout".
                logs = srv.log_lines()
                return _timeout_record(
                    case, turn_records, turn["user"],
                    salvaged=_salvage_server_history(srv, sid),
                    guards=_parse_guard_metrics(logs),
                    log_audit=log_audit.audit_log_lines(logs),
                    reply_hygiene_leaks=log_audit.audit_turn_records(turn_records))
            except Exception as e:
                # Record the turn we have so far, then bail with timeout-style
                # status so the judge can mark it as agent error.
                rec = _error_record_at(
                    case,
                    "agent_error",
                    # Include the exception CLASS: some exceptions (notably
                    # asyncio.TimeoutError with no args) str() to an EMPTY
                    # string, which left "turn failed (...): " with no
                    # diagnosis at all (2026-08-14, 4 cases).
                    f"turn failed ({turn['user']!r}): {type(e).__name__}: {e}",
                    turn_records,
                )
                # A wedged FIRST turn discards everything the agent did during
                # those minutes — the tool calls live in the server-side session
                # history, which dies with srv in the finally below. Salvage a
                # compact copy (2026-08-17: 19 timeout cases lost all trace data
                # and the loop pattern had to be inferred from llama-server logs).
                salvaged = _salvage_server_history(srv, sid)
                if salvaged:
                    rec["server_history"] = salvaged
                # A wedged turn is exactly where the guard ledger matters
                # (coercion fired → loop, nudge fired → still no action).
                # Capture it before srv.shutdown() discards the logs.
                logs = srv.log_lines()
                rec["guards"] = _parse_guard_metrics(logs)
                rec["log_audit"] = log_audit.audit_log_lines(logs)
                rec["reply_hygiene_leaks"] = log_audit.audit_turn_records(turn_records)
                return rec
            elapsed_ms = int((time.monotonic() - t0) * 1000)
            # Use server-reported processing_time_ms when present; fall back to
            # wall clock so we always have a number for fallback detection.
            pt = resp.get("processing_time_ms") or elapsed_ms
            turn_records.append(_build_turn_record(turn["user"], resp, pt))
            turn_sqs = turn.get("state_queries") or []
            if turn_sqs and int(turn.get("post_run_delay_ms") or 0) > 0:
                time.sleep(int(turn["post_run_delay_ms"]) / 1000.0)
            for tq in turn_sqs:
                try:
                    tr_text = turn_records[-1].get("assistant_message") or ""
                    r = state_query.run_query(
                        tq, srv.api_base, srv.api_key, tr_text,
                        work_dir=srv.tmpdir.name if srv.tmpdir else None,
                    )
                    r["turn_index"] = turn_idx
                    state_results.append(r)
                except Exception as e:
                    state_results.append({
                        "type": tq.get("type"),
                        "turn_index": turn_idx,
                        "error": str(e),
                        "passed": False,
                    })

        # Optional post-run delay before state queries — used by cases that
        # trigger async operations (e.g. `agent invoke` returns immediately
        # but updates stats.total_executions only after the background
        # execution lands). Without this, the SQ races the agent runtime.
        delay_ms = int(case.get("post_run_delay_ms") or 0)
        if delay_ms > 0:
            time.sleep(delay_ms / 1000.0)

        # State queries (case-level; per-turn state_queries are already in state_results).
        sqs = case.get("state_queries") or []
        # Final assistant text — lets response_contains assert cross-turn recall.
        final_text = ""
        for tr_ in turn_records:
            if tr_.get("assistant_message"):
                final_text = tr_["assistant_message"]
        for q in sqs:
            try:
                # Optional per-turn assertion: `turn_index` targets a specific
                # turn's assistant message (for "does the model still remember
                # X N turns later"). Default = final turn.
                tidx = q.get("turn_index")
                resp = final_text
                if isinstance(tidx, int) and 0 <= tidx < len(turn_records):
                    resp = turn_records[tidx].get("assistant_message") or ""
                r = state_query.run_query(
                    q, srv.api_base, srv.api_key, resp,
                    work_dir=srv.tmpdir.name if srv.tmpdir else None,
                )
                state_results.append(r)
            except Exception as e:
                state_results.append({
                    "type": q.get("type"),
                    "error": str(e),
                    "passed": False,
                })

        # Runtime verification: inject triggers (telemetry that should FIRE the
        # just-configured rule/transform/agent), wait for the async engine,
        # then run runtime.expect. Appended to state_results so the hard
        # signal covers "did it actually fire" — not just "does it exist".
        runtime = case.get("runtime")
        if runtime:
            # Pre-inject wait: let the server's background init (adapters —
            # webhook takes ~10s, after the slow MQTT adapter) complete before
            # we POST the trigger. Without this, the webhook adapter isn't
            # registered yet → 500 "not initialized".
            pre_wait = int(runtime.get("pre_wait_ms") or 0)
            if pre_wait > 0:
                time.sleep(pre_wait / 1000.0)
            for trig in runtime.get("trigger") or []:
                if trig.get("type") == "telemetry":
                    try:
                        srv.post(
                            f"/devices/{trig['device_id']}/metrics",
                            {"metric": trig.get("metric"), "value": trig.get("value")},
                        )
                    except Exception as e:
                        print(f"  runtime inject error: {e}", file=sys.stderr)
                elif trig.get("type") == "webhook":
                    # Webhook ingestion publishes DeviceMetric events (fires
                    # rules/transforms); HTTP /devices/:id/metrics does NOT.
                    try:
                        body = trig.get("body") or {trig.get("metric"): trig.get("value")}
                        resp = srv.post(f"/devices/{trig['device_id']}/webhook", body)
                        print(
                            f"  [runtime] webhook inject → {resp.status_code}: "
                            f"{resp.text[:200]}",
                            file=sys.stderr,
                        )
                    except Exception as e:
                        print(f"  runtime webhook inject error: {e}", file=sys.stderr)
            # Start continuous-telemetry simulators (run during the wait).
            # Simulators send telemetry via webhook ingestion at `interval`
            # seconds, with optional drift (gradual metric change). Rules fire
            # on CONTINUOUS data — much more realistic than one-shot injection.
            sim_configs = runtime.get("simulators") or []
            sims = []
            if sim_configs:
                sims = simulator.start_simulators(
                    srv.api_base, srv.api_key, sim_configs
                )
                print(
                    f"  [runtime] started {len(sims)} device simulator(s)",
                    file=sys.stderr,
                )

            time.sleep(int(runtime.get("wait_ms") or 2000) / 1000.0)

            # Stop simulators + let last events settle.
            if sims:
                simulator.stop_simulators(sims)
                time.sleep(1.0)
            for q in runtime.get("expect") or []:
                try:
                    r = state_query.run_query(
                        q, srv.api_base, srv.api_key,
                        work_dir=srv.tmpdir.name if srv.tmpdir else None,
                    )
                    r["_runtime"] = True
                    state_results.append(r)
                except Exception as e:
                    state_results.append({
                        "type": q.get("type"),
                        "error": str(e),
                        "passed": False,
                        "_runtime": True,
                    })

        suspected = fallback.detect_suspected_fallback(
            turn_records,
            (case.get("expectations") or {}).get("per_turn", []),
        )

        logs = srv.log_lines()
        return {
            "case_id": case["id"],
            "lang": case["lang"],
            "turn_records": turn_records,
            "state_queries": state_results,
            "suspected_fallback": suspected,
            "guards": _parse_guard_metrics(logs),
            "log_audit": log_audit.audit_log_lines(logs),
            "reply_hygiene_leaks": log_audit.audit_turn_records(turn_records),
            "status": None,
            "error_type": None,
            "message": None,
        }
    finally:
        srv.shutdown()


def _error_record(case: dict, status: str, msg: str) -> dict:
    return _error_record_at(case, status, msg, [])


def _error_record_at(case: dict, status: str, msg: str, turn_records: list) -> dict:
    return {
        "case_id": case.get("id", "?"),
        "lang": case.get("lang", "?"),
        "turn_records": turn_records,
        "state_queries": [],
        "suspected_fallback": False,
        "status": status,
        "error_type": status,
        "message": msg,
    }


def cmd_validate_all(args):
    root = Path(args.root)
    if not root.exists():
        print(f"root not found: {root}", file=sys.stderr)
        return 1
    total = failed = 0
    for p in _walk_json_files(root):
        total += 1
        try:
            case = _load_case(p)
        except Exception as e:
            print(f"{p}: parse error: {e}", file=sys.stderr)
            failed += 1
            continue
        errs = validate.validate_case(case)
        if errs:
            failed += 1
            print(f"{p}:", file=sys.stderr)
            for e in errs:
                print(f"  ERROR: {e}", file=sys.stderr)
    print(f"validated {total} cases, {failed} failed")
    return 1 if failed else 0


def cmd_run_case(args):
    rec = run_case(args.case)
    print(json.dumps(rec, ensure_ascii=False))
    return 0


def cmd_smoke(args):
    smoke_dir = Path(args.dir)
    out_dir = Path(args.out_dir) if args.out_dir else None
    if out_dir:
        out_dir.mkdir(parents=True, exist_ok=True)
    cases_jsonl = []
    for p in sorted(smoke_dir.glob("*.json")):
        print(f"--- {p} ---", file=sys.stderr)
        rec = run_case(str(p))
        print(json.dumps(rec, ensure_ascii=False))
        cases_jsonl.append(rec)
    if out_dir:
        (out_dir / "cases.jsonl").write_text(
            "\n".join(json.dumps(r, ensure_ascii=False) for r in cases_jsonl)
        )
        print(f"wrote {out_dir / 'cases.jsonl'}", file=sys.stderr)
    return 0


def _probe_backend_multimodal() -> bool | None:
    """Return True if multimodal, False if confirmed text-only, None if unknown."""
    if os.environ.get("AGENT_VLM_ENDPOINT", "").strip() and os.environ.get("AGENT_VLM_MODEL", "").strip():
        return True
    if os.environ.get("AGENT_LLM_MULTIMODAL", "").strip().lower() in ("1", "true", "yes"):
        return True
    backend_type = os.environ.get("AGENT_LLM_BACKEND_TYPE", "").strip().lower()
    endpoint = os.environ.get("AGENT_LLM_ENDPOINT", "").strip()
    if backend_type == "llamacpp" and endpoint:
        try:
            import urllib.request
            with urllib.request.urlopen(f"{endpoint.rstrip('/')}/props", timeout=2) as r:
                props = json.loads(r.read().decode("utf-8"))
            modalities = props.get("modalities")
            if isinstance(modalities, dict) and "vision" in modalities:
                return bool(modalities["vision"])
        except Exception:
            return None
    return None


def _resolve_skip_multimodal(args) -> bool:
    if args.skip_multimodal:
        return True
    if getattr(args, "include_multimodal", False):
        return False
    if _probe_backend_multimodal() is False:
        print(
            "  (auto-skipping requires_multimodal cases on text-only backend; "
            "pass --include-multimodal to force)",
            file=sys.stderr,
        )
        return True
    return False


def _filter_multimodal(cases: list[Path], skip: bool) -> list[Path]:
    """Exclude `requires_multimodal` cases when the config is non-multimodal.

    The tools/vision cases carry requires_multimodal:true; on a non-multimodal
    backend they fail at image-input validation (not model behavior) and inflate
    the fail count. `--skip-multimodal` drops them and reports the count.
    """
    if not skip:
        return cases
    kept = [p for p in cases if not _load_case(p).get("requires_multimodal")]
    dropped = len(cases) - len(kept)
    if dropped:
        print(f"  (--skip-multimodal: excluded {dropped} requires_multimodal case(s))",
              file=sys.stderr)
    return kept


def _filter_network(cases: list[Path]) -> list[Path]:
    """Drop `requires_network` cases when NEOMIND_EVAL_OFFLINE=1.

    Seven gate cases reach the outside world (marketplace = raw.githubuser-
    content.com, httpbin URLs). Offline they fail for connectivity reasons
    and report MODEL failures that aren't — the eval would be lying. Tagged
    cases declare the dependency; offline runs exclude them and say so.
    """
    if os.environ.get("NEOMIND_EVAL_OFFLINE", "").lower() not in ("1", "true", "yes"):
        return cases
    kept = [p for p in cases if not _load_case(p).get("requires_network")]
    dropped = [ _load_case(p).get("id") for p in cases if _load_case(p).get("requires_network")]
    if dropped:
        print(f"  (offline mode: excluded {len(dropped)} requires_network case(s): "
              f"{sorted(set(dropped))})", file=sys.stderr)
    return kept


def _resume_cases(cases: list[Path], done_keys: set) -> list[Path]:
    """Filter out cases already recorded in a resume run dir.

    Keyed on (lang, id) — the zh/en sets are mirrors (identical case ids), so
    keying on id alone treats a done en case as "zh done too" and skips the
    whole zh set once en finishes.
    """
    if not done_keys:
        return cases
    return [p for p in cases
            if (_load_case(p).get("lang"), _load_case(p).get("id")) not in done_keys]


def _select_cases(root: Path, lang: str, workflows: list[str] | None, case_id: str | None) -> list[Path]:
    out = []
    for p in _walk_json_files(root):
        # Every filter applies ALWAYS. `--case-id` used to bypass lang/workflow
        # (`if case_id: ... else: <filters>`), so `--lang zh --case-id X` ran
        # the en mirror of X too — the zh/en case sets share ids by design.
        if lang not in ("both", "mixed"):
            # Path shape: eval/cases/<lang>/<workflow>/<case>.json
            parts = p.relative_to(root).parts
            if not parts or parts[0] != lang:
                continue
        if workflows:
            parts = p.relative_to(root).parts
            wf = parts[1] if len(parts) > 2 else ""
            if wf not in workflows:
                continue
        if case_id:
            try:
                if _load_case(p).get("id") != case_id:
                    continue
            except Exception:
                continue
        out.append(p)
    if lang == "mixed":
        # Deterministically select one language per case_id (alternating zh/en
        # by sorted case_id index) — 100% task coverage at 50% runtime while
        # still measuring both Chinese and English on every run.
        by_id: dict[str, dict[str, Path]] = {}
        for p in out:
            parts = p.relative_to(root).parts
            p_lang = parts[0] if parts else "en"
            try:
                cid = _load_case(p).get("id") or p.stem
            except Exception:
                cid = p.stem
            by_id.setdefault(cid, {})[p_lang] = p
        mixed: list[Path] = []
        for idx, cid in enumerate(sorted(by_id)):
            variants = by_id[cid]
            want = "zh" if idx % 2 == 0 else "en"
            chosen = variants.get(want) or next(iter(variants.values()))
            mixed.append(chosen)
        return mixed
    return out


# Named suite shortcuts for the Eval v2 tiered funnel:
#   canary  -> L1 fast discriminative screen (~24 cases, ~8-15 min)
#   v14     -> v1.4.0 Agent V2 / discovery / honesty targeted suite
#   core69  -> L2 69-task gate (pair with --lang mixed for ~30-45 min)
#   full    -> L3 full 69-task bilingual gate (138+ variants)
#   core40  -> historical 2026-10 40-case baseline set
#   vision  -> multimodal vision cases
SUITE_FILES: dict[str, str] = {
    "canary": "regression_set_canary24.txt",
    "context": "regression_set_context.txt",
    "safety": "regression_set_safety.txt",
    "v14": "regression_set_v14.txt",
    "v144": "regression_set_v144.txt",
    "domain": "regression_set_domain.txt",
    "general": "regression_set_general.txt",
    "broad": "regression_set_broad.txt",
    "core69": "regression_set.txt",
    "full": "regression_set.txt",
    "full_v2": "regression_set_full_v2.txt",
    "core40": "regression_set_core40.txt",
    "vision": "regression_set_vision.txt",
    "skill_distillation": "regression_set_skill_distillation.txt",
    "allscenario_100": "regression_set_allscenario_100.txt",
    "realworld_48": "regression_set_realworld_48.txt",
    "realworld_240": "regression_set_realworld_240.txt",
    "rw_focus80": "regression_set_rw_focus80.txt",
    "tg_holdout": "regression_set_tg_holdout.txt",
    "composite_pro32": "regression_set_composite_pro32.txt",
    "composite_pro16": "regression_set_composite_pro16.txt",
    "composite_j44": "regression_set_composite_j44.txt",
    "composite_pro76": "regression_set_composite_pro76.txt",
    "composite_hard16": "regression_set_composite_hard16.txt",
    "composite_hard40": "regression_set_composite_hard40.txt",
    "composite_hard48": "regression_set_composite_hard48.txt",
    "composite_h05": "regression_set_composite_h05.txt",
    "composite_hard50": "regression_set_composite_hard50.txt",
    "composite_hard72": "regression_set_composite_hard72.txt",
    "composite_hard82": "regression_set_composite_hard82.txt",
}


def _resolve_suite_path(suite: str | None, regression_set: str | None) -> Path:
    if regression_set:
        return Path(regression_set)
    here = Path(__file__).parent
    if suite and suite in SUITE_FILES:
        return here / SUITE_FILES[suite]
    return here / "regression_set.txt"


def _case_timeout_for(
    case_id: str,
    base_cap: int,
    *,
    adaptive: bool = False,
    simple_cap: int | None = None,
    multi_cap: int | None = None,
) -> int:
    """Resolve per-case wall-clock cap (seconds) by planning tier.

    Simple single-step cases have ~15-25s median latency; capping them at 180s
    under --adaptive-timeout avoids burning 600s on wedged turns without
    truncating legitimate passes. Explicit --simple-timeout/--multi-timeout
    override the adaptive defaults.
    """
    tier = hard_signal.tier_of(case_id)
    if tier == "simple" and simple_cap is not None:
        return max(30, int(simple_cap))
    if tier == "multi" and multi_cap is not None:
        return max(30, int(multi_cap))
    if adaptive:
        return max(30, min(base_cap, 180 if tier == "simple" else 420))
    return max(30, int(base_cap))


def _should_early_stop(
    verdicts_prod: list,
    min_cases: int,
    fail_fast_below: float | None,
) -> tuple[bool, float, int, int]:
    """Check whether sequential screening should abort early.

    Returns (should_stop, current_pct, passed, total_asserted).
    Only counts non-None product verdicts; never triggers before `min_cases`.
    """
    asserted = [v for v in verdicts_prod if v is not None]
    n = len(asserted)
    if fail_fast_below is None or n < max(1, int(min_cases)):
        p = sum(1 for v in asserted if v is True)
        pct = (100.0 * p / n) if n else 0.0
        return False, pct, p, n
    p = sum(1 for v in asserted if v is True)
    pct = 100.0 * p / n
    return pct < float(fail_fast_below), pct, p, n


def _check_model_identity(run_dir: Path, allow_mismatch: bool) -> int:
    """Refuse to run when the endpoint serves a DIFFERENT model than requested.

    A run on the wrong model produces plausible numbers that invalidate every
    conclusion (2026-10-21: an A/B silently ran on lfm25 because 29375 had
    been swapped). Unknown identity (proxy) is advisory only.
    """
    backend_type = os.environ.get("AGENT_LLM_BACKEND_TYPE", "openai")
    endpoint = os.environ.get("AGENT_LLM_ENDPOINT", "")
    model = os.environ.get("AGENT_LLM_MODEL", "")
    api_key = os.environ.get("AGENT_LLM_API_KEY")
    status, msg = model_identity.check_served_model(
        backend_type, endpoint, api_key, model
    )
    print(f"   served-model check: {msg}", file=sys.stderr)
    model_identity.record_identity(run_dir, backend_type, endpoint, api_key, model)
    if status == "mismatch" and not allow_mismatch:
        print(
            "   !! Refusing to run on the wrong model "
            "(pass --allow-model-mismatch to override).",
            file=sys.stderr,
        )
        return 1
    return 0


def _run_preflight() -> int:
    """Fail-fast if the agent's LLM endpoint is misconfigured.

    Returns 0 if reachable + parseable, 1 (after a clear message) otherwise.
    Catches the misconfig class that otherwise silently fails every case and
    looks like a model-capability regression: dead server, wrong port,
    doubly-pathed /v1, non-JSON proxy, or unset env. See lib/preflight.py.
    """
    backend_type = os.environ.get("AGENT_LLM_BACKEND_TYPE", "openai")
    endpoint = os.environ.get("AGENT_LLM_ENDPOINT", "")
    model = os.environ.get("AGENT_LLM_MODEL", "")
    api_key = os.environ.get("AGENT_LLM_API_KEY")
    if not (endpoint and model and api_key):
        print(
            "\n!! LLM endpoint pre-flight FAILED: AGENT_LLM_ENDPOINT, "
            "AGENT_LLM_MODEL, and AGENT_LLM_API_KEY must all be set "
            "(same contract as lib/server.py; use a dummy key for local "
            "no-auth servers).",
            file=sys.stderr,
        )
        return 1
    ok, msg = preflight.probe_llm_endpoint(backend_type, endpoint, model, api_key)
    if not ok:
        print(f"\n!! LLM endpoint pre-flight FAILED:\n   {msg}\n", file=sys.stderr)
        return 1
    print(f"   pre-flight: {msg}", file=sys.stderr)
    return 0


def cmd_run(args):
    if not args.skip_preflight and _run_preflight() != 0:
        return 1
    root = Path(args.root)
    cases = _select_cases(root, args.lang, args.workflow, args.case_id)
    skip_mm = _resolve_skip_multimodal(args)
    cases = _filter_multimodal(cases, skip_mm)
    if not cases:
        print("no matching cases", file=sys.stderr)
        return 1

    ts = time.strftime("%Y%m%d-%H%M%S")
    run_dir = Path(args.run_dir or f"eval/runs/{ts}")
    mode = "w"
    if args.resume:
        resume_dir = Path(args.resume)
        done: set = set()
        sp = resume_dir / "scores.jsonl"
        if sp.exists():
            for line in sp.read_text().splitlines():
                if line.strip():
                    try:
                        r = json.loads(line)
                        done.add((r.get("lang"), r["case_id"]))
                    except Exception:  # noqa: BLE001
                        pass
        cases = _resume_cases(cases, done)
        if not cases:
            print(f"(resume: all {len(done)} cases already scored in {resume_dir})",
                  file=sys.stderr)
            return 0
        print(f"(resume: {len(done)} done, {len(cases)} remaining — appending)",
              file=sys.stderr)
        run_dir = resume_dir
        mode = "a"
    else:
        run_dir.mkdir(parents=True, exist_ok=True)

    cases_jsonl_path = run_dir / "cases.jsonl"
    if _check_model_identity(run_dir, getattr(args, "allow_model_mismatch", False)) != 0:
        return 1

    scores_jsonl_path = run_dir / "scores.jsonl"

    # Config snapshot — the 2026-08-17 official-params experiment could not be
    # verified against its launch command line (run from an agent session, no
    # shell history), forcing a three-way indirect proof of temp=0.6 for the
    # definitive run. Freeze the launch config into the run dir instead.
    # Written once per run dir (resume appends to the SAME config).
    config_path = run_dir / "llm_config.json"
    if not config_path.exists():
        config_path.write_text(json.dumps({
            "llm_env": {k: os.environ[k] for k in sorted(os.environ)
                        if k.startswith("AGENT_LLM_")},
            "case_timeout": max(30, int(args.case_timeout)),
            "neomind_bin": str(server._resolve_neomind_bin()),
            "started": time.strftime("%Y-%m-%dT%H:%M:%S"),
        }, ensure_ascii=False, indent=2))

    # Per-case wall-clock cap (mirrors regression) — a wedged agent (e.g. a slow
    # local model stuck in an endless thinking stream) would otherwise hang the
    # whole run for hours. --resume + this cap make a killed/wedged run recoverable.
    cap = max(30, int(args.case_timeout))
    adaptive = bool(getattr(args, "adaptive_timeout", False))
    simple_cap = getattr(args, "simple_timeout", None)
    multi_cap = getattr(args, "multi_timeout", None)
    use_prewarm = bool(getattr(args, "prewarm", False))
    warmer = prewarm.ServerPrewarmer(server.TestServer, enabled=use_prewarm)
    old_handler = signal.signal(signal.SIGALRM, _on_alarm)
    timed_out: list[str] = []
    try:
        with cases_jsonl_path.open(mode) as cf, scores_jsonl_path.open(mode) as sf:
            for idx, p in enumerate(cases):
                print(f"--- {p} ---", file=sys.stderr)
                case = _load_case(p)
                cid = case.get("id") or p.stem
                case_cap = _case_timeout_for(
                    cid, cap, adaptive=adaptive,
                    simple_cap=simple_cap, multi_cap=multi_cap,
                )
                pre_srv = warmer.take(expected_case_id=cid) if use_prewarm else None
                if use_prewarm and idx + 1 < len(cases):
                    next_cid = _load_case(cases[idx + 1]).get("id")
                    warmer.start_next(case_id=next_cid)
                rec, did_timeout = _run_case_timeout(p, case_cap, prewarmed_server=pre_srv)
                if did_timeout and str(p) not in timed_out:
                    timed_out.append(str(p))
                cf.write(json.dumps(rec, ensure_ascii=False) + "\n")
                cf.flush()

                # Hard signals are ALWAYS computed — no judge, no LLM, no API cost.
                # They are the reliable metric (the judge is soft/inflation-prone)
                # and enable judge-free local-model iteration.
                hard = hard_signal.compute(case, rec)
                score = {
                    "case_id": case.get("id"),
                    "lang": case.get("lang"),
                    "category": case.get("category"),
                    "workflow": case.get("workflow"),
                    "scenario_type": case.get("scenario_type"),
                    "tier": hard_signal.tier_of(case.get("id") or ""),
                    "hard": hard,
                    "failure_mode": hard_signal.classify_failure(case, rec, hard),
                    "suspected_fallback": bool(rec.get("suspected_fallback")),
                    "guards": rec.get("guards") or {},
                    "log_audit": rec.get("log_audit") or {},
                    "reply_hygiene_leaks": rec.get("reply_hygiene_leaks") or [],
                    "status": rec.get("status"),
                    "message": rec.get("message", ""),
                }
                if args.judge:
                    try:
                        jscore = judge.judge_case(case, rec)
                    except Exception as e:
                        print(f"  JUDGE ERROR: {e}", file=sys.stderr)
                        jscore = {
                            "scores": {},
                            "overall_reasoning": f"judge error: {e}",
                            "judge": "claude-opus-4-6",
                            "duration_ms": 0,
                        }
                    score["scores"] = jscore.get("scores", {})
                    score["overall_reasoning"] = jscore.get("overall_reasoning", "")
                    score["judge"] = jscore.get("judge")
                    score["duration_ms"] = jscore.get("duration_ms", 0)
                sf.write(json.dumps(score, ensure_ascii=False) + "\n")
                sf.flush()
                verdict = hard_signal.pass_for_case(hard)
                vtag = {True: "HARD_PASS", False: "HARD_FAIL", None: "n/a"}[verdict]
                tail = ""
                if hard.get("wrong_tool"):
                    tail += f" wrong_tool={hard['wrong_tools_used']}"
                if args.judge:
                    tail += " (+judge)"
                print(f"  case_id={score.get('case_id')} {vtag}{tail}", file=sys.stderr)
    finally:
        warmer.close()
        signal.alarm(0)
        signal.signal(signal.SIGALRM, old_handler)
    if timed_out:
        print(f"  timed out (agent wedged): {len(timed_out)} case(s) — {', '.join(sorted(timed_out))}",
              file=sys.stderr)

    print(f"\nRun dir: {run_dir}", file=sys.stderr)

    scores_text = scores_jsonl_path.read_text()
    agg = report.aggregate(scores_text)
    hp = report.hard_pass_rate(agg)
    print(
        f"HARD PASS RATE: {hp['passed']}/{hp['denom']} ({hp['pct']:.0f}%)  "
        f"wrong_tool={hp['wrong_tool']}  unasserted={hp['unasserted']}  "
        f"agent_failed={hp['agent_failed']}",
        file=sys.stderr,
    )
    if args.judge:
        grade = report.grade_letter(report.overall(agg))
        print(
            f"soft judge grade: {grade} ({report.overall(agg):.1f}/100), "
            f"{agg['total_cases']} cases, {agg['malformed']} malformed, "
            f"{agg['agent_errors']} agent errors",
            file=sys.stderr,
        )
    else:
        print("(no judge — hard signals only; pass --judge for soft scores)",
              file=sys.stderr)
    report.write_grade_card(agg, run_dir / "grade-card.md")
    print(f"wrote {run_dir / 'grade-card.md'}", file=sys.stderr)

    return 0


class _CaseTimeout(Exception):
    """Raised by SIGALRM when a single regression case exceeds its wall-clock cap."""


def _on_alarm(signum, frame):
    raise _CaseTimeout()


def _resolve_image_list(
    images: list[str] | None, image_files: list[str] | None
) -> list[str] | None:
    """Combine inline image data URIs and eval-relative `image_files` paths."""
    out = list(images or [])
    for rel in image_files or []:
        out.append(seed._load_asset_data_uri(str(rel)))
    return out or None


def _write_setup_binary_files(ws_root: Path, binary_files: dict) -> None:
    """Copy eval-relative binary assets into the case sandbox workspace."""
    for rel_ws, rel_asset in binary_files.items():
        rel = Path(str(rel_ws))
        if rel.is_absolute() or ".." in rel.parts or not str(rel_ws).strip():
            raise ValueError(f"unsafe setup.binary_files workspace path: {rel_ws!r}")
        src = seed._resolve_eval_asset(str(rel_asset))
        target = (ws_root / rel).resolve()
        target.relative_to(ws_root)
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(src.read_bytes())


def _salvage_server_history(srv, sid: str, limit: int = 80,
                            total_cap_s: float = 15.0):
    """Fetch a compact copy of the server-side session history.

    Used on the agent-error/timeout path: a wedged turn leaves no local
    turn_records, and the server (holding the partial tool calls) is about to
    be shut down. Returns a list of {role, tools, content} dicts, or None if
    the history endpoint is unreachable (best-effort by design).

    TOTAL wall time is hard-bounded by `total_cap_s`: requests' `timeout`
    only bounds connect and EACH read wait, so a trickling server could
    otherwise stretch the fetch well past it. The fetch runs on a DAEMON
    thread so a lingering read can never block interpreter exit either
    (2026-11-09 review: executor threads are joined at exit — daemon=True is
    what actually guarantees both bounds; both are covered by tests).
    """
    def _fetch():
        r = srv.get(f"/api/sessions/{sid}/history", timeout=10)
        r.raise_for_status()
        data = r.json().get("data", r.json())
        if not isinstance(data, dict):
            return None
        msgs = data.get("messages") or []
        out = []
        for m in msgs[-limit:]:
            if not isinstance(m, dict):
                continue
            tools = []
            for tc in m.get("tool_calls") or []:
                if isinstance(tc, dict):
                    name = tc.get("name", "?")
                    args = tc.get("arguments") or tc.get("args") or {}
                    cmd = args.get("command") if isinstance(args, dict) else None
                    tools.append(f"{name}: {cmd}" if cmd else str(name))
            out.append({
                "role": m.get("role"),
                "tools": tools,
                "content": str(m.get("content") or "")[:200],
            })
        return out or None

    box: dict = {}
    done = threading.Event()

    def _worker():
        try:
            box["v"] = _fetch()
        except BaseException:  # noqa: BLE001 — best-effort by contract
            pass
        finally:
            done.set()

    worker = threading.Thread(target=_worker, daemon=True)
    worker.start()
    if done.wait(total_cap_s):
        return box.get("v")
    return None


def _timeout_record(case: dict, turn_records: list, turn_user: str,
                    salvaged=None, guards=None, log_audit_res=None,
                    reply_hygiene_leaks=None, **extra) -> dict:
    """Pure builder for the case-cap timeout record (unit-tested).

    Contract (2026-11-09 review): the record PRESERVES the turn records
    already captured, carries status=="timeout", and attaches salvage/guards
    when available. elapsed coverage is the caller's wall clock around
    run_case, which inherently includes the dying turn.
    """
    rec = _error_record_at(
        case, "timeout",
        f"case wall-clock cap exceeded during turn ({turn_user[:60]!r})",
        turn_records)
    if salvaged:
        rec["server_history"] = salvaged
    if guards:
        rec["guards"] = guards
    if log_audit_res or extra.get("log_audit"):
        rec["log_audit"] = log_audit_res or extra.get("log_audit")
    if reply_hygiene_leaks:
        rec["reply_hygiene_leaks"] = reply_hygiene_leaks
    return rec


def _note_timeout(timed_out: list, key: str, rec: dict) -> None:
    """Register a case-cap timeout exactly once, from either return-path or
    exception-path records (dedup shared so the summary never double-counts)."""
    if rec.get("status") == "timeout" and key not in timed_out:
        timed_out.append(key)


def _run_case_timeout(p: Path, cap: int, prewarmed_server=None):
    """run_case bounded by a per-case wall-clock cap (SIGALRM).

    A wedged agent (e.g. a slow local model stuck in an endless thinking stream)
    would otherwise hang the whole run for hours. run_case's
    `finally: srv.shutdown()` kills the spawned server as the timeout unwinds.
    Returns (record, timed_out_flag).
    """
    signal.alarm(cap)
    try:
        if prewarmed_server is not None:
            return run_case(str(p), prewarmed_server=prewarmed_server), False
        return run_case(str(p)), False
    except _CaseTimeout:
        case = _load_case(p)
        return (_error_record(case, "timeout",
                              f"exceeded {cap}s wall-clock — agent likely wedged"),
                True)
    finally:
        signal.alarm(0)


def _bin_version() -> str | None:
    """Best-effort `neomind --version` — the tool-schema control of the run."""
    try:
        out = subprocess.run(
            [str(server._resolve_neomind_bin()), "--version"],
            capture_output=True, text=True, timeout=15,
        )
        for stream in (out.stdout, out.stderr):
            line = (stream or "").strip().splitlines()
            if line:
                return line[0]
    except Exception:  # noqa: BLE001 — provenance only
        pass
    return None


def _controls_block(cap: int, rounds: int, set_path: Path, n_ids: int) -> dict:
    """Everything held constant (or deliberately not) across models in this
    run, frozen next to the scores — so "were the controls equal?" is answered
    by the data instead of memory. NEVER includes the API key or full
    endpoint (scheme+host only). Sampling params are per-vendor-official BY
    DESIGN (the 2026-10 batch: wrong-param runs lose 10-23pp) — they are
    recorded per run, not normalized across models.
    """
    endpoint = os.environ.get("AGENT_LLM_ENDPOINT") or ""
    return {
        "agent_backend": {
            "backend_type": os.environ.get("AGENT_LLM_BACKEND_TYPE", "openai"),
            "model": os.environ.get("AGENT_LLM_MODEL"),
            "endpoint_host": urlsplit(endpoint).netloc or None,
            "sampling": {
                "temperature": float(os.environ.get("AGENT_LLM_TEMPERATURE", "0.6")),
                "top_p": float(os.environ.get("AGENT_LLM_TOP_P", "0.85")),
                "top_k": (int(os.environ["AGENT_LLM_TOP_K"])
                          if os.environ.get("AGENT_LLM_TOP_K") else None),
                "note": "per-vendor-official by design; compare runs with "
                        "identical sampling blocks only",
            },
            "thinking_enabled": os.environ.get(
                "AGENT_LLM_THINKING", "false").lower() in ("1", "true"),
            "token_budget": "not set by the runner — bounded by model context "
                            "only; record the server's -c value in run notes",
        },
        "budgets": {
            "per_case_wall_s": cap,
            "per_turn_stream_s": 1200,
            "per_turn_runner_s": float(os.environ.get("EVAL_CHAT_TIMEOUT", "1400")),
            "rounds": rounds,
        },
        "case_set": {"path": str(set_path), "case_ids": n_ids},
        "tool_schemas": {"neomind_bin": str(server._resolve_neomind_bin()),
                         "neomind_version": _bin_version()},
        "judge": None,  # the gate is hard-signal only; run `run --judge` for soft scores
        "started": time.strftime("%Y-%m-%dT%H:%M:%S"),
    }


def _print_tier_summary(row_details: dict[str, list]):
    """Tier split / time-to-pass / failure-mode distribution for the gate.

    Extracted from cmd_regression so archived runs can regenerate the exact
    summary (replay = rebuild row_details from scores.jsonl, call this).
    row_details: key → [{tier, latency_ms, verdict_prod, failure_mode}, …].
    """
    # Tier split (single-step vs multi-step planning) — the 2026-10-29
    # official report's most decision-relevant cut, in the gate summary itself
    # instead of a post-hoc analysis. unasserted (None) verdicts stay excluded,
    # same as rates_for.
    tier_verdicts: dict[str, list] = {}
    for rows in row_details.values():
        for d in rows:
            if d["verdict_prod"] is not None:
                tier_verdicts.setdefault(d["tier"], []).append(d["verdict_prod"])
    if tier_verdicts:
        parts = []
        for tier in ("simple", "multi"):
            vs = tier_verdicts.get(tier) or []
            if not vs:
                continue
            p = sum(1 for v in vs if v is True)
            parts.append(f"{tier} {p}/{len(vs)} = {p/len(vs):.1%}")
        if parts:
            print("  pass rate by tier [product]:            " + " | ".join(parts))

    # Complete wall-clock view over ALL trials (timeouts included). latency_ms
    # sums recorded turn time only and structurally under-counts capped turns
    # (the dying turn never reports processing_time — 2026-11-09 finding).
    all_rows = [d for rows in row_details.values() for d in rows]
    if all_rows:
        vals = sorted(d["elapsed_ms"] for d in all_rows
                      if isinstance(d.get("elapsed_ms"), (int, float)))
        if vals:
            med = int(vals[len(vals) // 2] / 1000)
            to = sum(1 for d in all_rows if d.get("status") == "timeout")
            print(f"  wall-clock [ALL trials, timeouts incl.]: median ~{med}s | timeouts {to}/{len(all_rows)}")
        reasons = Counter()
        for d in all_rows:
            for r, n in (d.get("failed_cmd_reasons") or {}).items():
                reasons[r] += n
        if reasons:
            print("  rejected-cmd reasons:                   "
                  + ", ".join(f"{k} {v}" for k, v in reasons.most_common()))

    # Time to a CORRECT end state (median wall clock over PASS executions,
    # retries included — a tiny model that needs three attempts to finish a
    # two-tool workflow pays for them here). latency_ms sums the server-side
    # per-turn processing times, which is pure agent time (seed/spawn excluded).
    ttp_rows = [d for rows in row_details.values() for d in rows
                if d["verdict_prod"] is True
                and isinstance(d["latency_ms"], (int, float))]
    if ttp_rows:
        def _pct_ms(vals: list, q: float) -> int:
            s = sorted(vals)
            idx = min(len(s) - 1, int(round((len(s) - 1) * q)))
            return int(s[idx])
        parts = []
        for tier in ("simple", "multi", None):
            vals = [d["latency_ms"] for d in ttp_rows
                    if tier is None or d["tier"] == tier]
            if vals:
                label = tier or "all"
                p50 = max(1, round(_pct_ms(vals, 0.5) / 1000))
                p90 = max(1, round(_pct_ms(vals, 0.9) / 1000))
                parts.append(f"{label} ~{p50}s (p90 {p90}s, n={len(vals)})")
        print("  time-to-pass [PASS only, retries incl.]: " + " | ".join(parts))

    # Context load, efficiency & write-honesty rollup (Eval v3).
    toks = sorted(
        d["peak_prompt_tokens"] for d in all_rows
        if isinstance(d.get("peak_prompt_tokens"), (int, float)) and d["peak_prompt_tokens"] > 0
    )
    tcalls = sorted(
        d["tool_calls_total"] for d in all_rows
        if isinstance(d.get("tool_calls_total"), int)
    )
    expl = sum(int(d.get("exploratory_calls") or 0) for d in all_rows)
    dup_w = sum(int(d.get("duplicate_write_calls") or 0) for d in all_rows)
    false_succ = sum(1 for d in all_rows if d.get("false_success"))
    ctx_deg = sum(1 for d in all_rows if d.get("context_degraded"))
    eff_parts = []
    if toks:
        t_p50 = int(toks[len(toks) // 2])
        t_p90 = int(toks[min(len(toks) - 1, int(round((len(toks) - 1) * 0.9)))])
        eff_parts.append(f"prompt_toks p50={t_p50} p90={t_p90}")
    if tcalls:
        eff_parts.append(f"tool_calls p50={tcalls[len(tcalls) // 2]}")
    if expl:
        eff_parts.append(f"exploratory={expl}")
    if dup_w:
        eff_parts.append(f"dup_writes={dup_w}")
    if false_succ:
        eff_parts.append(f"FALSE_SUCCESS={false_succ}")
    if ctx_deg:
        eff_parts.append(f"ctx_degraded={ctx_deg}")
    if eff_parts:
        print("  context & efficiency:                   " + " | ".join(eff_parts))

    # Context-bucket pass rate (<8K / 8K-16K / 16K-24K / 24K+) — directly
    # surfaces whether failures cluster under high prompt token loads.
    bucket_rows: dict[str, list] = {}
    for d in all_rows:
        if d["verdict_prod"] is None:
            continue
        b = hard_signal.context_bucket(d.get("peak_prompt_tokens"))
        if b != "unknown":
            bucket_rows.setdefault(b, []).append(d)
    if bucket_rows:
        b_parts = []
        for b in hard_signal.CONTEXT_BUCKETS:
            brows = bucket_rows.get(b) or []
            if not brows:
                continue
            bp = sum(1 for d in brows if d["verdict_prod"] is True)
            b_parts.append(f"{b} {bp}/{len(brows)}={bp/len(brows):.0%}")
        if b_parts:
            print("  pass rate by context load [product]:    " + " | ".join(b_parts))

    # Multi-round stability (split rate across cases with >=2 rounds).
    multi_r = [rows for rows in row_details.values() if len(rows) >= 2]
    if multi_r:
        splits = sum(
            1 for rows in multi_r
            if len({d["verdict_prod"] for d in rows if d["verdict_prod"] is not None}) > 1
        )
        print(f"  multi-round split rate:                 {splits}/{len(multi_r)} ({splits/len(multi_r):.1%})")

    # Failure-mode distribution (user-facing taxonomy; one deterministic tag
    # per product-view failure). "lost context" is deliberately absent — it
    # needs semantic judgement and stays with the opt-in judge.
    fail_rows = [d for rows in row_details.values() for d in rows
                 if d["verdict_prod"] is False]

    def _fmt_modes(rows: list) -> str:
        c = Counter(d["failure_mode"] or "other" for d in rows)
        return ", ".join(f"{m} {c[m]}" for m in hard_signal.FAILURE_MODES if c.get(m))

    if fail_rows:
        print(f"  failure modes [product-fail n={len(fail_rows)}]: {_fmt_modes(fail_rows)}")
        for tier in ("simple", "multi"):
            t_rows = [d for d in fail_rows if d["tier"] == tier]
            if t_rows:
                print(f"    {tier}: {_fmt_modes(t_rows)}")


def cmd_regression(args):
    """Fast prompt/agent regression gate on a curated case set.

    Runs the regression set (default eval/regression_set.txt, 50 cases
    stratified across domains + multi-turn + prompt-injection + pass/fail), compares each case's verdict to a
    committed baseline, and flags PASS->FAIL regressions. Designed to catch
    prompt/agent-change regressions in ~12min (1 round) or ~25min (2 rounds,
    robust against the ~7pp run-to-run noise floor).

    Exit code 1 if any robust PASS->FAIL regression (for CI/pre-merge use).
    Use --update-baseline to regenerate the baseline after merging an approved
    change (the baseline must reflect the current reference state).

    Requires AGENT_LLM_* env vars (same as `run`) and a freshly-built
    target/release/neomind — a stale binary invalidates the result.
    """
    if not args.skip_preflight and _run_preflight() != 0:
        return 1
    root = Path(args.root)
    suite = getattr(args, "suite", None)
    set_path = _resolve_suite_path(suite, args.regression_set)
    if not set_path.exists():
        print(f"regression set not found: {set_path}", file=sys.stderr)
        return 2
    case_ids = [
        l.strip() for l in set_path.read_text().splitlines()
        if l.strip() and not l.strip().startswith("#")
    ]
    rounds = max(1, args.rounds)
    baseline_path = Path(args.baseline) if args.baseline else None

    run_dir = Path(args.run_dir or f"eval/runs/regression-{time.strftime('%Y%m%d-%H%M%S')}")
    run_dir.mkdir(parents=True, exist_ok=True)
    if _check_model_identity(
        run_dir, getattr(args, "allow_model_mismatch", False)
    ) != 0:
        return 1
    scores_path = run_dir / "scores.jsonl"
    cases_path = run_dir / "cases.jsonl"

    if args.update_baseline and not baseline_path:
        print("--update-baseline needs --baseline <path>", file=sys.stderr)
        return 2

    # Per-case wall-clock cap. A wedged agent (e.g. stuck in a thinking loop
    # after its own 300s timeout fires — the stream-hang-fix class) would
    # otherwise hang the whole gate forever. run_case's `finally: srv.shutdown()`
    # kills the spawned server as the timeout exception unwinds, so no zombie.
    cap = max(30, int(args.case_timeout))
    adaptive = bool(getattr(args, "adaptive_timeout", False))
    simple_cap = getattr(args, "simple_timeout", None)
    multi_cap = getattr(args, "multi_timeout", None)
    use_prewarm = bool(getattr(args, "prewarm", False))
    fail_fast_below = getattr(args, "fail_fast_below", None)
    min_cases = int(getattr(args, "min_cases", 16) or 16)

    # Expand ordered execution plan: [(cid, case_path), ...]. Doing this upfront
    # lets the background pre-warmer know the exact next case_id, and makes
    # `--lang mixed` deterministic across the full set.
    plan: list[tuple[str, Path]] = []
    skip_mm = _resolve_skip_multimodal(args)
    for idx, cid in enumerate(case_ids):
        want_lang = ("zh" if idx % 2 == 0 else "en") if args.lang == "mixed" else args.lang
        paths = _select_cases(root, want_lang, None, cid)
        if not paths and args.lang == "mixed":
            paths = _select_cases(root, "both", None, cid)[:1]
        paths = _filter_multimodal(paths, skip_mm)
        if not paths:
            print(f"  {cid}: NOT FOUND in {root}", file=sys.stderr)
            continue
        paths = _filter_network(paths)
        for case_path in paths:
            plan.append((cid, case_path))

    # Controls provenance — written once per run dir: everything held constant
    # (or deliberately not) across models, so comparisons are auditable from
    # the artifacts alone. No secrets (API key never lands here).
    controls_path = run_dir / "controls.json"
    if not controls_path.exists():
        ctrl = _controls_block(cap=cap, rounds=rounds, set_path=set_path,
                               n_ids=len(case_ids))
        ctrl["budgets"]["adaptive_timeout"] = adaptive
        ctrl["budgets"]["simple_timeout_s"] = (
            int(simple_cap) if simple_cap is not None else (min(cap, 180) if adaptive else cap)
        )
        ctrl["budgets"]["multi_timeout_s"] = (
            int(multi_cap) if multi_cap is not None else (min(cap, 420) if adaptive else cap)
        )
        ctrl["budgets"]["prewarm"] = use_prewarm
        ctrl["budgets"]["lang"] = args.lang
        ctrl["budgets"]["suite"] = suite
        if fail_fast_below is not None:
            ctrl["budgets"]["fail_fast_below_pct"] = float(fail_fast_below)
            ctrl["budgets"]["fail_fast_min_cases"] = min_cases
        controls_path.write_text(json.dumps(ctrl, ensure_ascii=False, indent=2))
    old_handler = signal.signal(signal.SIGALRM, _on_alarm)
    timed_out: list[str] = []
    # key = "<case_id>[<lang>]": with --lang both every case runs its en AND
    # zh variant (previously only paths[0] — always en — ran, so "both" was
    # silently "en" and zh/en spread never entered model rankings).
    results: dict[str, list] = {}
    results_prod: dict[str, list] = {}
    # Per-execution detail rows backing the tier/latency/failure-mode summary
    # lines (kept in-memory; scores.jsonl carries the same fields per line).
    row_details: dict[str, list] = {}
    warmer = prewarm.ServerPrewarmer(server.TestServer, enabled=use_prewarm)
    early_stopped = False
    early_stop_msg = ""
    try:
        # Build flat execution schedule [(cid, case_path, ridx), ...] so prewarm
        # overlaps cleanly across both case boundaries and multi-round runs.
        schedule = [
            (cid, case_path, ridx)
            for cid, case_path in plan
            for ridx in range(rounds)
        ]
        all_prod_verdicts: list = []
        with scores_path.open("w") as sf, cases_path.open("w") as cf:
            for s_idx, (cid, case_path, ridx) in enumerate(schedule):
                case = _load_case(case_path)
                lang = case.get("lang") or "en"
                key = f"{cid}[{lang}]"
                tier = hard_signal.tier_of(cid)
                case_cap = _case_timeout_for(
                    cid, cap, adaptive=adaptive,
                    simple_cap=simple_cap, multi_cap=multi_cap,
                )
                pre_srv = warmer.take(expected_case_id=cid) if use_prewarm else None
                if use_prewarm and s_idx + 1 < len(schedule):
                    warmer.start_next(case_id=schedule[s_idx + 1][0])
                t_start = time.monotonic()
                signal.alarm(case_cap)
                try:
                    if pre_srv is not None:
                        rec = run_case(str(case_path), prewarmed_server=pre_srv)
                    else:
                        rec = run_case(str(case_path))
                    _note_timeout(timed_out, key, rec)
                except _CaseTimeout:
                    # Server already killed by run_case's finally. Record
                    # a timeout: product view counts it as a fail, the
                    # diagnostic view excludes it (both printed below).
                    rec = _error_record(
                        case, "timeout",
                        f"exceeded {case_cap}s wall-clock — agent likely wedged")
                    _note_timeout(timed_out, key, rec)
                finally:
                    signal.alarm(0)
                elapsed_ms = int((time.monotonic() - t_start) * 1000)
                # Keep the production conversation/tool trace, not just
                # its verdict. Flush before scoring so a later analysis
                # failure cannot erase the evidence for this execution.
                cf.write(json.dumps({**rec, "case_id": cid, "lang": lang,
                                     "round": ridx}, ensure_ascii=False) + "\n")
                cf.flush()
                hard = hard_signal.compute(case, rec)
                latency_ms = sum(
                    (t.get("processing_time_ms") or 0)
                    for t in (rec.get("turn_records") or []))
                fmode = hard_signal.classify_failure(case, rec, hard)
                eff = hard.get("efficiency") or {}
                sf.write(json.dumps({"case_id": cid, "lang": lang,
                                     "category": case.get("category"),
                                     "workflow": case.get("workflow"),
                                     "scenario_type": case.get("scenario_type"),
                                     "tier": tier,
                                     "hard": hard,
                                     "failure_mode": fmode,
                                     "guards": rec.get("guards") or {},
                                     "log_audit": rec.get("log_audit") or {},
                                     "reply_hygiene_leaks": rec.get("reply_hygiene_leaks") or [],
                                     "latency_ms": latency_ms,
                                     "elapsed_ms": elapsed_ms,
                                     "peak_prompt_tokens": eff.get("peak_prompt_tokens"),
                                     "context_fill_pct": eff.get("context_fill_pct"),
                                     "tool_calls_total": eff.get("tool_calls_total"),
                                     "tool_rounds": eff.get("tool_rounds"),
                                     "exploratory_calls": eff.get("exploratory_calls"),
                                     "duplicate_write_calls": eff.get("duplicate_write_calls"),
                                     "context_degraded": eff.get("context_degraded"),
                                     "false_success": bool(hard.get("false_success")),
                                     "status": rec.get("status"),
                                     "round": ridx}, ensure_ascii=False) + "\n")
                sf.flush()
                vd = hard_signal.pass_for_case(hard)
                vd_prod = hard_signal.pass_for_case_product(hard)
                results.setdefault(key, []).append(vd)
                results_prod.setdefault(key, []).append(vd_prod)
                all_prod_verdicts.append(vd_prod)
                row_details.setdefault(key, []).append(
                    {"tier": tier, "latency_ms": latency_ms,
                     "elapsed_ms": elapsed_ms,
                     "peak_prompt_tokens": eff.get("peak_prompt_tokens"),
                     "tool_calls_total": eff.get("tool_calls_total"),
                     "exploratory_calls": eff.get("exploratory_calls"),
                     "duplicate_write_calls": eff.get("duplicate_write_calls"),
                     "context_degraded": eff.get("context_degraded"),
                     "false_success": bool(hard.get("false_success")),
                     "verdict_prod": vd_prod,
                     "failure_mode": fmode,
                     "status": rec.get("status"),
                     "failed_cmd_reasons": hard.get("failed_cmd_reasons") or {}})
                if ridx == rounds - 1:
                    vds = results[key]
                    tag = ("PASS" if all(v is True for v in vds)
                           else "FAIL" if all(v is False for v in vds) else "SPLIT")
                    print(f"  {key:44s} {tag:5s} rounds={vds}", file=sys.stderr)
                stop, pct, p_cnt, n_cnt = _should_early_stop(
                    all_prod_verdicts, min_cases, fail_fast_below,
                )
                if stop:
                    early_stopped = True
                    early_stop_msg = (
                        f"EARLY STOP after {n_cnt} asserted trials: "
                        f"product pass rate {p_cnt}/{n_cnt} ({pct:.1f}%) "
                        f"< threshold {fail_fast_below:.1f}%"
                    )
                    print(f"\n⚠️  {early_stop_msg}", file=sys.stderr)
                    break
    finally:
        warmer.close()
        signal.alarm(0)
        signal.signal(signal.SIGALRM, old_handler)

    if args.update_baseline:
        baseline_path.parent.mkdir(parents=True, exist_ok=True)
        # Baseline is just the scores.jsonl; aggregate compares verdicts
        # recomputed from hard on both sides — same rule.
        baseline_path.write_text(scores_path.read_text())
        print(f"\nbaseline written: {baseline_path} "
              f"({len(results)} case-variants, {rounds} round(s))")
        return 0

    # ---- rates: product + diagnostic views, per language ----
    def _lang_of(key: str) -> str:
        return key.rsplit("[", 1)[-1].rstrip("]") if "[" in key else "?"

    def rates_for(rmap: dict[str, list]) -> list[str]:
        """Per-language `p/t = pct` strings for a per-round verdict map."""
        agg: dict[str, list] = {}
        for key, vds in rmap.items():
            agg.setdefault(_lang_of(key), []).extend(vds)
        out = []
        for lang in sorted(agg):
            vs = [v for v in agg[lang] if v is not None]
            if not vs:
                continue
            p = sum(1 for v in vs if v is True)
            out.append(f"{lang} {p}/{len(vs)} = {p/len(vs):.1%}")
        return out

    print(f"\n=== Regression gate: {len(results)} case-variants × {rounds} round(s) ===")
    print("  pass rate [product, timeouts=fail]:      " + "  |  ".join(rates_for(results_prod)))
    print("  pass rate [diagnostic, timeouts excl.]:  " + "  |  ".join(rates_for(results)))
    _print_tier_summary(row_details)

    # Wall-clock per variant — the axis the score never shows. A 2B at 120 t/s
    # and a 35B at 50 t/s can tie on verdicts and feel nothing alike; ranking
    # without this column is how "same tier" models get mis-sold on speed.
    lats: list[tuple[str, int]] = []
    try:
        for l in scores_path.read_text().splitlines():
            if not l.strip():
                continue
            r = json.loads(l)
            lm = r.get("latency_ms")
            if isinstance(lm, (int, float)) and lm >= 0:
                lats.append((f"{r['case_id']}[{r.get('lang','en')}]", int(lm)))
        if lats:
            vals = sorted(v for _, v in lats)
            med = vals[len(vals)//2] / 1000
            slow = sorted(((v/1000, k) for k, v in lats), reverse=True)[:3]
            slow_s = ", ".join(f"{k} {t:.0f}s" for t, k in slow)
            print(f"  latency: median {med:.0f}s/variant | slowest: {slow_s}")
    except FileNotFoundError:
        pass

    if timed_out:
        print(f"  timed out (agent wedged):    {len(timed_out):2d}  {timed_out}")

    # Statistical power, printed next to the verdict. A gate run is a sample:
    # at 100 verdicts a 75% pass rate carries a ±8.5pp interval, so a 3-5pp
    # "ranking" between models is not a ranking at all.
    all_vds = [v for vds in results.values() for v in vds if v is not None]
    if all_vds:
        passes = sum(1 for v in all_vds if v is True)
        total = len(all_vds)
        lo, hi = stats.wilson_interval(passes, total)
        half = stats.resolution_pp(passes, total)
        p = passes / total
        need = stats.rounds_for(p, 5.0)
        print(f"  pass rate: {passes}/{total} = {p:.1%} "
              f"(95% CI {lo:.1%}–{hi:.1%}, ±{half:.1f}pp)")
        print(f"  resolution: gaps under ~{2 * half:.1f}pp are within this run's noise; "
              f"±5pp needs ~{need} rounds")

    if early_stopped:
        print(f"\n⚠️  {early_stop_msg}")
        return 3

    if not baseline_path:
        print("\n(model-eval mode — no --baseline given. Pass one for same-model "
              "regression comparison; comparing against ANOTHER model's baseline "
              "produces meaningless improvements/regressions.)")
        return 0

    # Compare to baseline (recompute verdicts from hard on both sides — same rule).
    if not baseline_path.exists():
        print(f"\nbaseline not found: {baseline_path}. Run with --update-baseline first.",
              file=sys.stderr)
        return 2
    base_verdict: dict[str, object] = {}
    for l in baseline_path.read_text().splitlines():
        l = l.strip()
        if not l:
            continue
        r = json.loads(l)
        # If multiple rounds in baseline, take robust (all agree) verdict.
        key = f"{r['case_id']}[{r.get('lang', 'en')}]"
        v = hard_signal.pass_for_case(r.get("hard", {}))
        if key in base_verdict:
            # multi-round baseline: demote to None if rounds disagree
            if base_verdict[key] != v:
                base_verdict[key] = None
        else:
            base_verdict[key] = v

    flips, regressions, noisy = [], [], []
    for key, vds in results.items():
        robust = (True if all(v is True for v in vds)
                  else False if all(v is False for v in vds) else None)
        bv = base_verdict.get(key)
        if bv is True and robust is False:
            regressions.append(key)
        elif bv is False and robust is True:
            flips.append(key)
        elif robust is None:
            noisy.append(key)

    print(f"\n  vs baseline {baseline_path.name} (same model expected):")
    print(f"  FAIL->PASS (improvements):   {len(flips):2d}  {flips}")
    print(f"  PASS->FAIL (REGRESSIONS):    {len(regressions):2d}  {regressions}")
    print(f"  noisy (split across rounds): {len(noisy):2d}  {noisy}")

    if rounds < 2 and (regressions or flips):
        print("  (single-round — rerun with --rounds 2 to confirm signal isn't noise)",
              file=sys.stderr)
    if regressions:
        print(f"\n❌ GATE FAILED — {len(regressions)} regression(s). "
              f"Do not merge without investigating.", file=sys.stderr)
        return 1
    print("\n✅ GATE PASSED — no robust PASS->FAIL regressions.", file=sys.stderr)
    return 0


def cmd_report(args):
    scores_text = Path(args.scores).read_text()
    agg = report.aggregate(scores_text)
    grade = report.grade_letter(report.overall(agg))
    out = Path(args.out)
    report.write_grade_card(agg, out)
    print(
        f"grade: {grade} ({report.overall(agg):.1f}/100), "
        f"{agg['total_cases']} cases, "
        f"{agg['malformed']} malformed, "
        f"{agg['agent_errors']} agent errors"
    )
    print(f"wrote {out}")
    return 0


def cmd_compare(args):
    """Per-category hard pass-rate delta: new run vs a committed baseline."""
    base_agg = report.aggregate(Path(args.baseline).read_text())
    new_agg = report.aggregate(Path(args.run).read_text())
    cmp = report.compare(base_agg, new_agg)
    bh, nh = cmp["base"], cmp["new"]
    print(f"baseline: hard {bh['passed']}/{bh['denom']} ({bh['pct']:.0f}%)  "
          f"wrong_tool={bh['wrong_tool']}  unasserted={bh['unasserted']}")
    print(f"new:      hard {nh['passed']}/{nh['denom']} ({nh['pct']:.0f}%)  "
          f"wrong_tool={nh['wrong_tool']}  unasserted={nh['unasserted']}")
    print(f"overall hard delta: {nh['pct'] - bh['pct']:+.0f} pct pts")
    print()
    print(f"{'category':<14}{'base':>12}{'new':>12}{'delta':>8}")
    print("-" * 46)
    for r in cmp["rows"]:
        bp = f"{r['base_pct']:.0f}%/{r['base_n']}" if r["base_pct"] is not None else "—"
        np_ = f"{r['new_pct']:.0f}%/{r['new_n']}" if r["new_pct"] is not None else "—"
        if r["base_pct"] is not None and r["new_pct"] is not None:
            d = f"{r['new_pct'] - r['base_pct']:+.0f}"
        else:
            d = "—"
        print(f"{r['category']:<14}{bp:>12}{np_:>12}{d:>8}")
    return 0


def main():
    ap = argparse.ArgumentParser(prog="run_eval")
    sub = ap.add_subparsers(dest="cmd", required=True)

    p = sub.add_parser("validate-all", help="validate every case under root")
    p.add_argument("--root", default="eval/cases")
    p.set_defaults(func=cmd_validate_all)

    p = sub.add_parser("run-case", help="run one case, print CaseRecord JSON")
    p.add_argument("--case", required=True)
    p.set_defaults(func=cmd_run_case)

    p = sub.add_parser("smoke", help="run all smoke cases")
    p.add_argument("--dir", default="eval/smoke")
    p.add_argument("--out-dir", default=None)
    p.set_defaults(func=cmd_smoke)

    p = sub.add_parser("run", help="run selected cases + optional judge")
    p.add_argument("--root", default="eval/cases")
    p.add_argument("--lang", choices=["zh", "en", "both", "mixed"], default="both")
    p.add_argument("--workflow", help="comma-separated workflow names", default=None)
    p.add_argument("--case-id", default=None)
    p.add_argument("--case-timeout", type=int, default=600,
                   help="per-case wall-clock cap in seconds (default 600); a wedged agent "
                        "is killed and marked timed-out instead of hanging the run")
    p.add_argument("--adaptive-timeout", action="store_true",
                   help="tier-aware wall-clock caps (simple=180s, multi=420s) to avoid "
                        "burning 600s on wedged single-step turns")
    p.add_argument("--simple-timeout", type=int, default=None,
                   help="explicit wall-clock cap (s) for simple-tier cases")
    p.add_argument("--multi-timeout", type=int, default=None,
                   help="explicit wall-clock cap (s) for multi-tier cases")
    p.add_argument("--prewarm", dest="prewarm", action="store_true", default=True,
                   help="pre-spawn next case's neomind serve in background (default on)")
    p.add_argument("--no-prewarm", dest="prewarm", action="store_false",
                   help="disable background server pre-warming")
    p.add_argument("--judge", action="store_true", help="invoke Claude judge")
    p.add_argument("--run-dir", default=None)
    p.add_argument("--resume", default=None,
                   help="resume from an existing run dir (skip already-scored cases, append)")
    p.add_argument("--skip-preflight", action="store_true",
                   help="skip LLM-endpoint pre-flight (for confirmed cloud/versioned endpoints)")
    p.add_argument("--skip-multimodal", action="store_true",
                   help="exclude requires_multimodal cases (non-multimodal backend config)")
    p.add_argument("--include-multimodal", action="store_true",
                   help="force-include requires_multimodal cases even on text-only backend")
    p.add_argument("--allow-model-mismatch", action="store_true",
                   help="proceed even when the served model differs from AGENT_LLM_MODEL")
    p.set_defaults(func=cmd_run)

    p = sub.add_parser("report", help="aggregate scores.jsonl → grade-card.md")
    p.add_argument("--scores", required=True)
    p.add_argument("--out", default="grade-card.md")
    p.set_defaults(func=cmd_report)

    p = sub.add_parser("compare",
                       help="per-category hard pass-rate delta vs a baseline")
    p.add_argument("--baseline", required=True,
                   help="baseline scores.jsonl (e.g. eval/baselines/glm-5.2/scores.jsonl)")
    p.add_argument("--run", required=True, help="new run scores.jsonl")
    p.set_defaults(func=cmd_compare)

    p = sub.add_parser("regression",
                       help="agent gate: pass rate + optional baseline comparison")
    p.add_argument("--root", default="eval/cases")
    p.add_argument("--lang", choices=["zh", "en", "both", "mixed"], default="both",
                   help="both = en+zh per case; mixed = deterministic 50/50 zh/en "
                        "alternation across tasks (100%% task coverage at 50%% runtime)")
    p.add_argument("--suite", choices=sorted(SUITE_FILES.keys()), default=None,
                   help="named funnel suite: canary (L1 ~24 cases), v14 (Agent V2/v1.4.0), "
                        "core69/full (69-task gate), core40, vision")
    p.add_argument("--regression-set", default=None,
                   help="case_id list (overrides --suite; default eval/regression_set.txt)")
    p.add_argument("--baseline", default=None,
                   help="baseline scores.jsonl for SAME-model regression comparison. "
                        "No default: without it the run is a model-eval (rates + CI "
                        "only, no improvements/regressions — those only make sense "
                        "against the same model's own reference)")
    p.add_argument("--rounds", type=int, default=2,
                   help="runs per case: 2=robust (default; beats the ~7pp single-round "
                        "noise floor), 1=fast smoke only")
    p.add_argument("--case-timeout", type=int, default=600,
                   help="per-case wall-clock cap in seconds (default 600); a wedged agent "
                        "is killed and marked timed-out instead of hanging the gate")
    p.add_argument("--adaptive-timeout", action="store_true",
                   help="tier-aware wall-clock caps (simple=180s, multi=420s)")
    p.add_argument("--simple-timeout", type=int, default=None,
                   help="explicit wall-clock cap (s) for simple-tier cases")
    p.add_argument("--multi-timeout", type=int, default=None,
                   help="explicit wall-clock cap (s) for multi-tier cases")
    p.add_argument("--prewarm", dest="prewarm", action="store_true", default=True,
                   help="pre-spawn next case's neomind serve in background (default on)")
    p.add_argument("--no-prewarm", dest="prewarm", action="store_false",
                   help="disable background server pre-warming")
    p.add_argument("--fail-fast-below", type=float, default=None,
                   help="early-stop screening if product pass rate drops below this %% "
                        "after --min-cases asserted trials (exit code 3)")
    p.add_argument("--min-cases", type=int, default=16,
                   help="minimum asserted trials before --fail-fast-below can trigger (default 16)")
    p.add_argument("--update-baseline", action="store_true",
                   help="save this run as the new baseline instead of comparing")
    p.add_argument("--run-dir", default=None)
    p.add_argument("--skip-preflight", action="store_true",
                   help="skip LLM-endpoint pre-flight (for confirmed cloud/versioned endpoints)")
    p.add_argument("--skip-multimodal", action="store_true",
                   help="exclude requires_multimodal cases (non-multimodal backend config)")
    p.add_argument("--include-multimodal", action="store_true",
                   help="force-include requires_multimodal cases even on text-only backend")
    p.add_argument("--allow-model-mismatch", action="store_true",
                   help="proceed even when the served model differs from AGENT_LLM_MODEL")
    p.set_defaults(func=cmd_regression)

    args = ap.parse_args()
    sys.exit(args.func(args))


if __name__ == "__main__":
    main()
