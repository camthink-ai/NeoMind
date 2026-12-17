#!/usr/bin/env python3
"""Interactive live-chat bridge against a persistent dirty NeoMind server.

Lets an operator or AI agent start one long-lived `neomind serve` instance in a
persistent dirty sandbox, open named chat sessions, send individual turns (with
optional image attachments or mid-stream WS __CANCEL__), inspect instant Track A
oracles + delta logs + ground-truth DB state, and harvest bug sessions.

Usage:
    python3 eval/live_chat_bridge.py start --state-dir /tmp/bridge
    python3 eval/live_chat_bridge.py new-session --state-dir /tmp/bridge --name s1
    python3 eval/live_chat_bridge.py say --state-dir /tmp/bridge --session <sid> --message "..."
    python3 eval/live_chat_bridge.py audit --state-dir /tmp/bridge [--session <sid>]
    python3 eval/live_chat_bridge.py harvest --state-dir /tmp/bridge --session <sid> --case-id bug1
    python3 eval/live_chat_bridge.py stop --state-dir /tmp/bridge
"""
from __future__ import annotations

import argparse
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import requests

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "lib"))

import explorer  # noqa: E402
import harvester  # noqa: E402
import log_audit  # noqa: E402
import seed as seed_lib  # noqa: E402
import server as server_mod  # noqa: E402


def _state_file(state_dir: Path) -> Path:
    return state_dir / "state.json"


def _session_file(state_dir: Path, sid: str) -> Path:
    safe_sid = "".join(c if c.isalnum() or c in "-_." else "_" for c in sid)
    return state_dir / "sessions" / f"{safe_sid}.json"


def _load_state(state_dir: Path) -> dict[str, Any]:
    sf = _state_file(state_dir)
    if not sf.is_file():
        raise FileNotFoundError(f"bridge state not found: {sf} (run 'start' first)")
    return json.loads(sf.read_text(encoding="utf-8"))


def _attach_client(state: dict[str, Any]) -> server_mod.TestServer:
    srv = server_mod.TestServer()
    srv.port = int(state["port"])
    srv.api_base = str(state["api_base"])
    srv.api_key = str(state["api_key"])
    return srv


def _read_lines(path: Path) -> list[str]:
    if not path.is_file():
        return []
    return path.read_text(encoding="utf-8", errors="replace").splitlines()


def _is_pid_alive(pid: int) -> bool:
    if pid <= 0:
        return False
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def _extract_items(payload: Any, keys: tuple[str, ...]) -> list[Any]:
    if isinstance(payload, dict):
        d = payload.get("data", payload)
        if isinstance(d, dict):
            for k in keys:
                if isinstance(d.get(k), list):
                    return d[k]
        if isinstance(d, list):
            return d
    if isinstance(payload, list):
        return payload
    return []


def _snapshot_db(srv: server_mod.TestServer, work_dir: Path) -> dict[str, Any]:
    snap: dict[str, Any] = {}
    for kind, ep, keys in (
        ("devices", "/devices", ("devices", "items")),
        ("rules", "/rules", ("rules", "items")),
        ("dashboards", "/dashboards", ("dashboards", "items")),
    ):
        try:
            r = srv.get(ep, timeout=15.0)
            snap[kind] = _extract_items(r.json(), keys) if r.ok else {"error": f"{r.status_code}: {r.text[:200]}"}
        except Exception as e:
            snap[kind] = {"error": str(e)}

    reports_dir = work_dir / "reports"
    report_files: dict[str, str] = {}
    if reports_dir.is_dir():
        for fp in sorted(reports_dir.rglob("*")):
            if fp.is_file():
                rel = str(fp.relative_to(work_dir))
                report_files[rel] = fp.read_text(encoding="utf-8", errors="replace")[:1000]
    snap["report_files"] = report_files
    return snap


def cmd_start(args: argparse.Namespace) -> int:
    state_dir = Path(args.state_dir).resolve()
    if _state_file(state_dir).is_file():
        existing = _load_state(state_dir)
        if _is_pid_alive(int(existing.get("server_pid") or 0)):
            raise RuntimeError(
                f"bridge already running in {state_dir} (pid={existing['server_pid']}, port={existing['port']}); run 'stop' first"
            )

    ws_root = state_dir / "workspace"
    ws_root.mkdir(parents=True, exist_ok=True)
    (state_dir / "sessions").mkdir(parents=True, exist_ok=True)
    work_dir = Path(tempfile.mkdtemp(prefix=args.dir_prefix, dir=str(ws_root)))
    data_dir = work_dir / "data"
    api_key = server_mod._precreate_api_key(data_dir)
    port = server_mod._find_free_port()
    api_base = f"http://127.0.0.1:{port}/api"
    bin_path = server_mod._resolve_neomind_bin()

    env = os.environ.copy()
    env["NEOMIND_DATA_DIR"] = str(work_dir)
    env["NEOMIND_API_BASE"] = api_base
    env["NEOMIND_API_KEY"] = api_key
    env.setdefault("NEOMIND_ALLOW_PRIVATE_WEBHOOKS", "true")
    env.setdefault("NEOMIND_ALLOW_PRIVATE_MARKET", "true")

    mqtt_port: int | None = None
    if args.mqtt_port:
        mqtt_port = server_mod._find_free_port() if str(args.mqtt_port).lower() == "auto" else int(args.mqtt_port)
        (work_dir / "config.toml").write_text(f"[mqtt]\nport = {mqtt_port}\n", encoding="utf-8")

    log_path = state_dir / "server.log"
    log_fh = log_path.open("a", encoding="utf-8", buffering=1)
    proc = subprocess.Popen(
        [bin_path, "serve", "--host", "127.0.0.1", "--port", str(port)],
        cwd=str(work_dir),
        env=env,
        stdout=log_fh,
        stderr=subprocess.STDOUT,
        stdin=subprocess.DEVNULL,
        start_new_session=True,
        close_fds=True,
    )
    log_fh.close()

    deadline = time.monotonic() + float(args.startup_timeout)
    last_err: Exception | None = None
    healthy = False
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            tail = "\n".join(_read_lines(log_path)[-30:])
            raise RuntimeError(f"neomind serve exited early (rc={proc.returncode}):\n{tail}")
        try:
            r = requests.get(f"{api_base}/health", timeout=2)
            if r.status_code < 500:
                healthy = True
                break
        except requests.RequestException as exc:
            last_err = exc
        time.sleep(0.25)

    if not healthy:
        try:
            os.killpg(os.getpgid(proc.pid), signal.SIGTERM)
        except Exception:
            pass
        raise RuntimeError(f"server never became healthy at {api_base} ({last_err})")

    state: dict[str, Any] = {
        "server_pid": proc.pid,
        "port": port,
        "mqtt_port": mqtt_port,
        "api_base": api_base,
        "api_key": api_key,
        "work_dir": str(work_dir),
        "log_path": str(log_path),
        "started_at": datetime.now(timezone.utc).isoformat(),
    }
    client = _attach_client(state)
    if not args.skip_llm_config and os.environ.get("AGENT_LLM_ENDPOINT") and os.environ.get("AGENT_LLM_MODEL"):
        client.configure_llm_backend()
        state["llm_configured"] = True
    else:
        state["llm_configured"] = False

    if not args.no_seed:
        state["seed_info"] = explorer.seed_dirty_sandbox(client, work_dir)
    else:
        state["seed_info"] = {"seeded": False}

    _state_file(state_dir).write_text(json.dumps(state, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    if args.json:
        print(json.dumps(state, ensure_ascii=False, indent=2))
    else:
        print(
            f"BRIDGE_STARTED pid={proc.pid} port={port} work_dir={work_dir!r} "
            f"llm_configured={state['llm_configured']} seeded={not args.no_seed}"
        )
    return 0


def cmd_status(args: argparse.Namespace) -> int:
    state_dir = Path(args.state_dir).resolve()
    state = _load_state(state_dir)
    pid = int(state.get("server_pid") or 0)
    alive = _is_pid_alive(pid)
    health_code = None
    try:
        r = requests.get(f"{state['api_base']}/health", timeout=3)
        health_code = r.status_code
    except Exception:
        health_code = None
    logs = _read_lines(Path(state["log_path"]))
    la = log_audit.audit_log_lines(logs)
    client = _attach_client(state)
    snap = _snapshot_db(client, Path(state["work_dir"])) if (alive and health_code is not None) else {}
    out = {
        "pid": pid,
        "alive": alive,
        "health_status": health_code,
        "port": state["port"],
        "work_dir": state["work_dir"],
        "log_lines": len(logs),
        "log_audit_errors": la["error_count"],
        "log_audit_warns": la["warn_count"],
        "devices_count": len(snap.get("devices")) if isinstance(snap.get("devices"), list) else None,
        "rules_count": len(snap.get("rules")) if isinstance(snap.get("rules"), list) else None,
        "dashboards_count": len(snap.get("dashboards")) if isinstance(snap.get("dashboards"), list) else None,
    }
    if args.json:
        print(json.dumps(out, ensure_ascii=False, indent=2))
    else:
        print(
            f"pid={pid} alive={alive} health={health_code} port={state['port']} "
            f"devices={out['devices_count']} rules={out['rules_count']} dashboards={out['dashboards_count']} "
            f"logs={len(logs)} (err={la['error_count']}, warn={la['warn_count']})"
        )
    return 0 if (alive and health_code is not None and health_code < 500) else 1


def cmd_new_session(args: argparse.Namespace) -> int:
    state_dir = Path(args.state_dir).resolve()
    state = _load_state(state_dir)
    client = _attach_client(state)
    sid = client.create_chat_session()
    log_start = len(_read_lines(Path(state["log_path"])))
    rec = {
        "session_id": sid,
        "name": args.name or sid,
        "created_at": datetime.now(timezone.utc).isoformat(),
        "log_start": log_start,
        "turn_records": [],
    }
    sf = _session_file(state_dir, sid)
    sf.parent.mkdir(parents=True, exist_ok=True)
    sf.write_text(json.dumps(rec, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    if args.json:
        print(json.dumps(rec, ensure_ascii=False, indent=2))
    else:
        print(sid)
    return 0


def _resolve_cli_image(spec: str) -> str:
    rel = spec[5:] if spec.startswith("eval/") else spec
    return seed_lib._load_asset_data_uri(rel)


def cmd_say(args: argparse.Namespace) -> int:
    state_dir = Path(args.state_dir).resolve()
    state = _load_state(state_dir)
    sf = _session_file(state_dir, args.session)
    if sf.is_file():
        srec = json.loads(sf.read_text(encoding="utf-8"))
    else:
        srec = {
            "session_id": args.session,
            "name": args.session,
            "created_at": datetime.now(timezone.utc).isoformat(),
            "log_start": len(_read_lines(Path(state["log_path"]))),
            "turn_records": [],
        }

    client = _attach_client(state)
    log_path = Path(state["log_path"])
    log_before = len(_read_lines(log_path))
    try:
        history_before = len(client.get_history(args.session))
    except Exception:
        history_before = 0

    images = [_resolve_cli_image(p) for p in (args.image or [])] or None
    resp = server_mod._ws_chat(
        host="127.0.0.1",
        port=int(state["port"]),
        api_key=str(state["api_key"]),
        session_id=args.session,
        message=args.message,
        timeout=float(args.timeout),
        history_before=history_before,
        history_fetch=lambda sid: client.get_history(sid),
        images=images,
        cancel_after_secs=args.cancel_after,
    )

    delta_logs = _read_lines(log_path)[log_before:]
    tr: dict[str, Any] = {
        "user": args.message,
        "assistant_message": str(resp.get("response") or ""),
        "tool_calls": resp.get("tool_calls_stream") or [],
        "thinking": resp.get("thinking_stream") or "",
        "processing_time_ms": resp.get("processing_time_ms") or 0,
        "ws_error": resp.get("error"),
        "generation_complete": resp.get("generation_complete"),
        "cancelled": bool(resp.get("cancelled")),
    }
    if args.image:
        tr["images_attached"] = list(args.image)
    if args.cancel_after is not None:
        tr["cancel_after_secs"] = args.cancel_after
        tr["cancel_ack_received"] = bool(resp.get("cancel_ack_received"))
        tr["cancel_auto_wake_suppressed"] = resp.get("cancel_auto_wake_suppressed")

    turn_findings = log_audit.audit_turn_records([tr])
    delta_log_audit = log_audit.audit_log_lines(delta_logs)

    srec["turn_records"].append(tr)
    sf.parent.mkdir(parents=True, exist_ok=True)
    sf.write_text(json.dumps(srec, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

    result_obj = {
        "session_id": args.session,
        "turn_index": len(srec["turn_records"]) - 1,
        "turn_record": tr,
        "turn_findings": turn_findings,
        "delta_log_lines": len(delta_logs),
        "delta_log_audit": delta_log_audit,
    }
    if args.json:
        print(json.dumps(result_obj, ensure_ascii=False, indent=2))
        return 0

    tidx = len(srec["turn_records"])
    print(
        f"=== Turn {tidx} ({tr['processing_time_ms']} ms | tools={len(tr['tool_calls'])} | "
        f"thinking={len(tr['thinking'])} chars | complete={tr['generation_complete']} | cancelled={tr['cancelled']}) ==="
    )
    if args.cancel_after is not None:
        print(
            f"[Cancel Ack] received={tr.get('cancel_ack_received')} "
            f"autoWakeSuppressed={tr.get('cancel_auto_wake_suppressed')}"
        )
    if tr["ws_error"]:
        print(f"[WS ERROR] {tr['ws_error']}")
    for j, tc in enumerate(tr["tool_calls"], 1):
        args_s = json.dumps(tc.get("arguments"), ensure_ascii=False) if not isinstance(tc.get("arguments"), str) else tc.get("arguments")
        res_s = str(tc.get("result") or "")
        print(f"  [Tool {j}] {tc.get('name')} ok={tc.get('success')} args={args_s[:180]}")
        print(f"           result={res_s[:260]}")
    print(f"[Reply]\n{tr['assistant_message']}\n")
    if turn_findings or delta_log_audit["findings"]:
        print(f"[Track A Findings] turn={len(turn_findings)} log={len(delta_log_audit['findings'])}")
        for tf in turn_findings:
            print(f"  - TURN [{tf['severity'].upper()}] {tf['kind']}: {tf['detail']}")
        for lf in delta_log_audit["findings"]:
            print(f"  - LOG L{lf['line']} [{lf['severity'].upper()}] {lf['kind']}: {lf['detail']}")
    else:
        print("[Track A Findings] clean (0 turn findings, 0 log findings)")
    return 0


def cmd_audit(args: argparse.Namespace) -> int:
    state_dir = Path(args.state_dir).resolve()
    state = _load_state(state_dir)
    client = _attach_client(state)
    all_logs = _read_lines(Path(state["log_path"]))

    session_turn_audit: list[dict[str, Any]] = []
    if args.session:
        sf = _session_file(state_dir, args.session)
        if not sf.is_file():
            raise FileNotFoundError(f"session trace not found: {sf}")
        srec = json.loads(sf.read_text(encoding="utf-8"))
        log_slice = all_logs[int(srec.get("log_start") or 0) :]
        la = log_audit.audit_log_lines(log_slice)
        session_turn_audit = log_audit.audit_turn_records(srec.get("turn_records") or [])
    else:
        la = log_audit.audit_log_lines(all_logs)
        sessions_dir = state_dir / "sessions"
        if sessions_dir.is_dir():
            for sp in sorted(sessions_dir.glob("*.json")):
                srec = json.loads(sp.read_text(encoding="utf-8"))
                for tf in log_audit.audit_turn_records(srec.get("turn_records") or []):
                    session_turn_audit.append({**tf, "session_id": srec.get("session_id")})

    db_snap = _snapshot_db(client, Path(state["work_dir"]))
    out = {
        "log_audit": la,
        "turn_findings": session_turn_audit,
        "db_snapshot": db_snap,
    }
    if args.json:
        print(json.dumps(out, ensure_ascii=False, indent=2))
    else:
        devs = db_snap.get("devices") if isinstance(db_snap.get("devices"), list) else []
        rules = db_snap.get("rules") if isinstance(db_snap.get("rules"), list) else []
        boards = db_snap.get("dashboards") if isinstance(db_snap.get("dashboards"), list) else []
        print(
            f"Log audit: errors={la['error_count']} warns={la['warn_count']} info={la['info_count']} | "
            f"Turn findings: {len(session_turn_audit)}"
        )
        print(f"DB snapshot: devices={len(devs)}, rules={len(rules)}, dashboards={len(boards)}, reports={list((db_snap.get('report_files') or {}).keys())}")
        for r in rules:
            cond = r.get("condition") or {}
            print(
                f"  rule name={r.get('name')!r} id={r.get('id')!r} enabled={r.get('enabled')} "
                f"source={cond.get('source')!r} op={cond.get('operator')!r} thr={cond.get('threshold')!r}"
            )
        for b in boards:
            comps = [c.get("id") for c in (b.get("components") or []) if isinstance(c, dict)]
            print(f"  dashboard name={b.get('name')!r} components={comps}")
    return 0


def cmd_harvest(args: argparse.Namespace) -> int:
    state_dir = Path(args.state_dir).resolve()
    state = _load_state(state_dir)
    sf = _session_file(state_dir, args.session)
    if not sf.is_file():
        raise FileNotFoundError(f"session trace not found: {sf}")
    srec = json.loads(sf.read_text(encoding="utf-8"))
    all_logs = _read_lines(Path(state["log_path"]))
    log_slice = all_logs[int(srec.get("log_start") or 0) :]

    turns = harvester.sanitize_obj(srec.get("turn_records") or [])
    audit_res = harvester.audit_harvested_session(turns, log_lines=log_slice)
    case = harvester.build_harvested_case(
        case_id=args.case_id or f"live-{args.session[:16]}",
        turn_records=turns,
        description=args.description or f"Harvested live interactive session ({srec.get('name')})",
        category="live-harvested",
    )
    out_dir = Path(args.out_dir) if args.out_dir else (state_dir / "harvested")
    out_dir.mkdir(parents=True, exist_ok=True)
    cid = case["id"]
    case_path = out_dir / f"{cid}.json"
    audit_path = out_dir / f"{cid}.audit.json"
    case_path.write_text(json.dumps(case, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    audit_path.write_text(json.dumps(audit_res, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"Harvested {case_path} | {audit_res['summary']}")
    return 0


def cmd_stop(args: argparse.Namespace) -> int:
    state_dir = Path(args.state_dir).resolve()
    state = _load_state(state_dir)
    pid = int(state.get("server_pid") or 0)
    rc: int | None = None
    if _is_pid_alive(pid):
        try:
            pgid = os.getpgid(pid)
            os.killpg(pgid, signal.SIGTERM)
        except Exception:
            os.kill(pid, signal.SIGTERM)
        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline and _is_pid_alive(pid):
            time.sleep(0.2)
        if _is_pid_alive(pid):
            try:
                os.killpg(os.getpgid(pid), signal.SIGKILL)
            except Exception:
                os.kill(pid, signal.SIGKILL)
        else:
            rc = 0
    logs = _read_lines(Path(state["log_path"]))
    la = log_audit.audit_log_lines(logs)
    print(
        f"BRIDGE_STOPPED pid={pid} rc={rc} total_logs={len(logs)} "
        f"errors={la['error_count']} warns={la['warn_count']} counts={la['counts']}"
    )
    return 0


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="Interactive live-chat bridge for NeoMind Harness")
    sub = ap.add_subparsers(dest="cmd", required=True)

    p_start = sub.add_parser("start", help="Boot detached NeoMind server with persistent dirty sandbox")
    p_start.add_argument("--state-dir", required=True)
    p_start.add_argument("--dir-prefix", default="neomind Application Support ")
    p_start.add_argument("--mqtt-port", default="auto")
    p_start.add_argument("--startup-timeout", type=float, default=30.0)
    p_start.add_argument("--skip-llm-config", action="store_true")
    p_start.add_argument("--no-seed", action="store_true")
    p_start.add_argument("--json", action="store_true")
    p_start.set_defaults(func=cmd_start)

    p_status = sub.add_parser("status", help="Inspect bridge server health, DB counts, and log audit")
    p_status.add_argument("--state-dir", required=True)
    p_status.add_argument("--json", action="store_true")
    p_status.set_defaults(func=cmd_status)

    p_new = sub.add_parser("new-session", help="Create a new chat session and print sessionId")
    p_new.add_argument("--state-dir", required=True)
    p_new.add_argument("--name", default="")
    p_new.add_argument("--json", action="store_true")
    p_new.set_defaults(func=cmd_new_session)

    p_say = sub.add_parser("say", help="Send one message over WS, capture tools/delta logs, run Track A audit")
    p_say.add_argument("--state-dir", required=True)
    p_say.add_argument("--session", required=True)
    p_say.add_argument("--message", required=True)
    p_say.add_argument("--image", action="append", default=[], help="Eval-relative image path (repeatable)")
    p_say.add_argument("--cancel-after", type=float, default=None, help="Send WS __CANCEL__ after N seconds")
    p_say.add_argument("--timeout", type=float, default=240.0)
    p_say.add_argument("--json", action="store_true")
    p_say.set_defaults(func=cmd_say)

    p_audit = sub.add_parser("audit", help="Audit logs, turns, and inspect live DB ground truth")
    p_audit.add_argument("--state-dir", required=True)
    p_audit.add_argument("--session", default="")
    p_audit.add_argument("--json", action="store_true")
    p_audit.set_defaults(func=cmd_audit)

    p_harvest = sub.add_parser("harvest", help="Harvest one session trace into a validated regression case")
    p_harvest.add_argument("--state-dir", required=True)
    p_harvest.add_argument("--session", required=True)
    p_harvest.add_argument("--case-id", default="")
    p_harvest.add_argument("--description", default="")
    p_harvest.add_argument("--out-dir", default="")
    p_harvest.set_defaults(func=cmd_harvest)

    p_stop = sub.add_parser("stop", help="Stop detached NeoMind server gracefully and audit final logs")
    p_stop.add_argument("--state-dir", required=True)
    p_stop.set_defaults(func=cmd_stop)

    args = ap.parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    sys.exit(main())
