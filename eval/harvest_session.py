#!/usr/bin/env python3
"""Harvest real NeoMind sessions or trace files into sanitized eval regression drafts.

Usage:
    python3 eval/harvest_session.py --list
    python3 eval/harvest_session.py --session <SESSION_ID> [--local-log] [--case-id bug-name]
    python3 eval/harvest_session.py --from-trace eval/runs/explore-.../traces/vague_novice_zh.json
"""
from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "lib"))

import harvester  # noqa: E402
import log_audit  # noqa: E402


def _read_log_lines(log_paths: list[str], use_local_log: bool) -> list[str] | None:
    paths: list[Path] = [Path(p) for p in log_paths]
    if use_local_log:
        for lp in log_audit.discover_local_log_files(max_files=2):
            if lp not in paths:
                paths.append(lp)
    if not paths:
        return None
    lines: list[str] = []
    for p in paths:
        if not p.is_file():
            raise FileNotFoundError(f"log file not found: {p}")
        lines.extend(p.read_text(encoding="utf-8", errors="replace").splitlines())
    return lines


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(
        description="Harvest real NeoMind sessions/traces into sanitized eval regression cases",
    )
    ap.add_argument("--list", action="store_true", help="List recent live sessions from the server")
    ap.add_argument("--session", help="Live session ID to fetch via GET /api/sessions/{id}/history")
    ap.add_argument(
        "--api-base",
        default=os.environ.get("NEOMIND_API_BASE", "http://127.0.0.1:9375/api"),
        help="NeoMind API base URL (default: $NEOMIND_API_BASE or http://127.0.0.1:9375/api)",
    )
    ap.add_argument(
        "--api-key",
        default=os.environ.get("NEOMIND_API_KEY", ""),
        help="NeoMind API bearer key (default: $NEOMIND_API_KEY)",
    )
    ap.add_argument("--from-trace", help="Offline trace/history JSON file to harvest instead of live API")
    ap.add_argument("--log", action="append", default=[], help="Server log file path to audit (repeatable)")
    ap.add_argument("--local-log", action="store_true", help="Auto-discover local NeoMind server log files")
    ap.add_argument("--case-id", help="Output regression case ID (auto-derived if omitted)")
    ap.add_argument("--lang", choices=("auto", "zh", "en"), default="auto", help="Override case language")
    ap.add_argument("--description", default="", help="Optional bug description")
    ap.add_argument(
        "--out-dir",
        default=str(ROOT / "runs" / "harvested"),
        help="Output directory (default: eval/runs/harvested; never eval/cases/)",
    )
    ap.add_argument("--json", action="store_true", help="Print JSON summary to stdout")
    args = ap.parse_args(argv)

    if args.list:
        sessions = harvester.list_live_sessions(args.api_base, args.api_key or None)
        if args.json:
            print(json.dumps(sessions, ensure_ascii=False, indent=2))
        else:
            if not sessions:
                print("No live sessions returned.")
            for s in sessions:
                sid = s.get("sessionId") or s.get("id") or "?"
                title = s.get("title") or s.get("name") or "(untitled)"
                cnt = s.get("messageCount") or s.get("message_count") or "?"
                print(f"{sid}  msgs={cnt}  title={title}")
        return 0

    if not args.session and not args.from_trace:
        ap.error("specify --list, --session <id>, or --from-trace <path>")

    snapshot = None
    setup_files = None
    derived_id = "harvested-session"
    derived_desc = args.description
    forced_lang = None if args.lang == "auto" else args.lang

    if args.from_trace:
        loaded = harvester.load_trace_file(Path(args.from_trace))
        turn_records = loaded["turn_records"]
        log_lines = _read_log_lines(args.log, args.local_log)
        if log_lines is None:
            log_lines = loaded.get("log_lines")
        meta = loaded.get("meta") or {}
        derived_id = str(meta.get("case_id") or Path(args.from_trace).stem)
        if not derived_desc:
            derived_desc = str(meta.get("description") or "")
        if forced_lang is None and meta.get("lang") in ("zh", "en"):
            forced_lang = meta["lang"]
        setup_files = meta.get("setup_files")
        snapshot = meta.get("snapshot")
    else:
        fetched = harvester.fetch_live_session(args.api_base, args.api_key or None, args.session)
        turn_records = fetched["turn_records"]
        snapshot = fetched.get("snapshot")
        log_lines = _read_log_lines(args.log, args.local_log)
        derived_id = f"harvest-{args.session[:16]}"

    raw_case_id = args.case_id or derived_id
    sanitized_turns = harvester.sanitize_obj(turn_records)
    audit_res = harvester.audit_harvested_session(sanitized_turns, log_lines=log_lines)
    case = harvester.build_harvested_case(
        case_id=raw_case_id,
        turn_records=sanitized_turns,
        lang=forced_lang,
        description=derived_desc,
        setup_files=setup_files,
    )

    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    cid = case["id"]
    case_path = out_dir / f"{cid}.json"
    audit_path = out_dir / f"{cid}.audit.json"
    case_path.write_text(json.dumps(case, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    audit_path.write_text(json.dumps(audit_res, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

    fixture_path = None
    if isinstance(snapshot, dict) and any(snapshot.get(k) for k in ("devices", "rules", "dashboards")):
        fixture_path = out_dir / f"{cid}.fixture.json"
        fixture_path.write_text(
            json.dumps(harvester.sanitize_obj(snapshot), ensure_ascii=False, indent=2) + "\n",
            encoding="utf-8",
        )

    output = {
        "case_id": cid,
        "lang": case["lang"],
        "turns": len(case["turns"]),
        "case_path": str(case_path),
        "audit_path": str(audit_path),
        "fixture_path": str(fixture_path) if fixture_path else None,
        "error_count": audit_res["error_count"],
        "warn_count": audit_res["warn_count"],
        "coverage_gap": audit_res["coverage_gap"],
        "summary": audit_res["summary"],
    }
    if args.json:
        print(json.dumps(output, ensure_ascii=False, indent=2))
    else:
        print(f"Harvested case: {case_path} (id={cid}, lang={case['lang']}, turns={len(case['turns'])}, schema=VALID)")
        if fixture_path:
            print(f"Entity snapshot: {fixture_path}")
        print(f"Audit report:   {audit_path}")
        print(f"Oracle status:  {audit_res['summary']}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
