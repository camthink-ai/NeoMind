"""Real-session & trace harvester (`eval/lib/harvester.py`).

Converts live NeoMind sessions, explorer traces, or raw eval logs into
sanitized, schema-valid regression case drafts and flags whether existing
runtime/behavioral oracles already detect the issue (`coverage_gap`).
"""
from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Any

import requests

try:
    import log_audit  # type: ignore
    import validate  # type: ignore
except ImportError:  # pragma: no cover
    from eval.lib import log_audit, validate  # type: ignore


_CJK_RE = re.compile(r"[\u4e00-\u9fff]")
_NEOMIND_KEY_RE = re.compile(r"\bnm_[A-Za-z0-9_-]{12,}\b")
_OPENAI_KEY_RE = re.compile(r"\bsk-[A-Za-z0-9_-]{16,}\b")
_GOOGLE_KEY_RE = re.compile(r"\bAIza[A-Za-z0-9_-]{20,}\b")
_BEARER_RE = re.compile(r"\b(Bearer)\s+[A-Za-z0-9._-]{12,}", re.IGNORECASE)
_API_KEY_PARAM_RE = re.compile(
    r"\b(api[_-]?key)\s*([=:])\s*['\"]?[A-Za-z0-9._-]{8,}['\"]?",
    re.IGNORECASE,
)
_JWT_RE = re.compile(r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b")
_EMAIL_RE = re.compile(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b")
_IPV4_RE = re.compile(
    r"\b(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)\.){3}(?:25[0-5]|2[0-4]\d|1?\d?\d)\b"
)
_MAC_HOME_RE = re.compile(r"(/Users/)([^/\s\"'`]+)")
_LINUX_HOME_RE = re.compile(r"(/home/)([^/\s\"'`]+)")
_DATA_URI_B64_RE = re.compile(
    r"(data:image/[A-Za-z0-9.+-]+;base64,)[A-Za-z0-9+/=\s]{256,}",
    re.IGNORECASE,
)


def sanitize_text(text: str) -> str:
    """Redact credentials, emails, non-loopback IPs, home usernames, and huge data URIs."""
    if not text:
        return text
    s = _DATA_URI_B64_RE.sub(r"\1<REDACTED>", text)
    s = _NEOMIND_KEY_RE.sub("nm_<REDACTED>", s)
    s = _OPENAI_KEY_RE.sub("sk-<REDACTED>", s)
    s = _GOOGLE_KEY_RE.sub("AIza<REDACTED>", s)
    s = _BEARER_RE.sub(r"\1 <REDACTED>", s)
    s = _API_KEY_PARAM_RE.sub(r"\1\2<REDACTED>", s)
    s = _JWT_RE.sub("<JWT_REDACTED>", s)
    s = _EMAIL_RE.sub("<EMAIL_REDACTED>", s)
    s = _IPV4_RE.sub(
        lambda m: m.group(0) if m.group(0) in ("127.0.0.1", "0.0.0.0") else "<IP_REDACTED>",
        s,
    )
    s = _MAC_HOME_RE.sub(r"\1redacted", s)
    s = _LINUX_HOME_RE.sub(r"\1redacted", s)
    return s


def sanitize_obj(obj: Any) -> Any:
    """Recursively sanitize strings inside dicts/lists/tuples."""
    if isinstance(obj, str):
        return sanitize_text(obj)
    if isinstance(obj, list):
        return [sanitize_obj(x) for x in obj]
    if isinstance(obj, tuple):
        return [sanitize_obj(x) for x in obj]
    if isinstance(obj, dict):
        return {sanitize_obj(k) if isinstance(k, str) else k: sanitize_obj(v) for k, v in obj.items()}
    return obj


def _normalize_tool_call_entry(tc: dict, tool_results_by_id: dict[str, str]) -> dict:
    if "function" in tc and isinstance(tc["function"], dict):
        name = tc["function"].get("name") or tc.get("name") or "?"
        args = tc["function"].get("arguments")
    else:
        name = tc.get("name") or "?"
        args = tc.get("arguments")
    if isinstance(args, str):
        try:
            args = json.loads(args)
        except Exception:
            pass
    call_id = tc.get("id") or tc.get("tool_call_id") or tc.get("callId")
    result = tc.get("result")
    if result is None and call_id and call_id in tool_results_by_id:
        result = tool_results_by_id[call_id]
    entry: dict[str, Any] = {
        "name": name,
        "arguments": args,
        "result": result,
    }
    if "success" in tc:
        entry["success"] = tc.get("success")
    if tc.get("round") is not None:
        entry["round"] = tc.get("round")
    if call_id:
        entry["tool_call_id"] = call_id
    return entry


def history_to_turn_records(messages: list[dict]) -> list[dict]:
    """Group chronological session history (`user`/`assistant`/`tool`) into turn records."""
    if not messages:
        return []

    turns: list[dict] = []
    cur: dict[str, Any] | None = None
    cur_raw: list[dict] = []

    def _flush() -> None:
        nonlocal cur, cur_raw
        if cur is None:
            return
        tool_results_by_id: dict[str, str] = {}
        for m in cur_raw:
            if str(m.get("role") or "").lower() == "tool":
                tid = m.get("tool_call_id") or m.get("id")
                if tid:
                    tool_results_by_id[str(tid)] = m.get("content") or ""

        enriched_tcs: list[dict] = []
        thinking_parts: list[str] = []
        last_assistant_text = ""
        saw_empty_final = False
        for m in cur_raw:
            if str(m.get("role") or "").lower() != "assistant":
                continue
            th = m.get("thinking")
            if isinstance(th, str) and th.strip():
                thinking_parts.append(th)
            tcs = m.get("tool_calls") or []
            for tc in tcs:
                if isinstance(tc, dict):
                    enriched_tcs.append(_normalize_tool_call_entry(tc, tool_results_by_id))
            content = m.get("content")
            if isinstance(content, str):
                if content.strip():
                    last_assistant_text = content
                    saw_empty_final = False
                elif not tcs:
                    saw_empty_final = True

        if saw_empty_final and not last_assistant_text:
            last_assistant_text = ""

        turn_rec: dict[str, Any] = {
            "user": cur["user"],
            "assistant_message": last_assistant_text,
            "tool_calls": enriched_tcs,
            "thinking": "\n".join(thinking_parts) if thinking_parts else None,
            "raw_messages": cur_raw,
        }
        if cur.get("images"):
            turn_rec["images"] = cur["images"]
        turns.append(turn_rec)
        cur = None
        cur_raw = []

    for msg in messages:
        if not isinstance(msg, dict):
            continue
        role = str(msg.get("role") or "").lower()
        if role == "user":
            _flush()
            cur = {
                "user": msg.get("content") or "",
                "images": msg.get("images") or [],
            }
            cur_raw = []
        elif role in ("assistant", "tool"):
            if cur is None:
                cur = {"user": "", "images": []}
                cur_raw = []
            cur_raw.append(msg)

    _flush()
    return turns


def detect_language(turn_records: list[dict]) -> str:
    """Detect primary language ('zh' or 'en') from user turns (fallback to replies)."""
    for tr in turn_records or []:
        if _CJK_RE.search(str(tr.get("user") or "")):
            return "zh"
    for tr in turn_records or []:
        if _CJK_RE.search(str(tr.get("assistant_message") or tr.get("response") or "")):
            return "zh"
    return "en"


def _extract_entity_list(payload: Any, keys: tuple[str, ...]) -> list[dict]:
    if isinstance(payload, dict):
        data = payload.get("data", payload)
        if isinstance(data, dict):
            for k in keys:
                if isinstance(data.get(k), list):
                    return [x for x in data[k] if isinstance(x, dict)]
            for v in data.values():
                if isinstance(v, list):
                    return [x for x in v if isinstance(x, dict)]
        elif isinstance(data, list):
            return [x for x in data if isinstance(x, dict)]
    elif isinstance(payload, list):
        return [x for x in payload if isinstance(x, dict)]
    return []


def filter_relevant_entities(
    snapshot: dict[str, list[dict]],
    corpus_text: str,
    max_per_kind: int = 12,
) -> dict[str, list[dict]]:
    """Keep devices/rules/dashboards referenced in `corpus_text`, capped & sanitized."""
    corpus_low = (corpus_text or "").lower()
    out: dict[str, list[dict]] = {}
    for kind in ("devices", "rules", "dashboards"):
        items = [x for x in (snapshot.get(kind) or []) if isinstance(x, dict)]
        if not items:
            out[kind] = []
            continue
        matched: list[dict] = []
        for item in items:
            tokens = [
                str(item.get(k) or "").strip()
                for k in ("id", "device_id", "rule_id", "dashboard_id", "name")
            ]
            if any(tok and tok.lower() in corpus_low for tok in tokens):
                matched.append(item)
        chosen = matched if matched else items[: min(3, len(items))]
        out[kind] = sanitize_obj(chosen[:max_per_kind])
    return out


def _clean_case_id(raw_id: str) -> str:
    cid = re.sub(r"[^a-zA-Z0-9._-]+", "-", (raw_id or "harvested-session").strip()).strip("-")
    while cid.lower().startswith("zh-") or cid.lower().startswith("en-"):
        cid = cid[3:].lstrip("-")
    return cid or "harvested-session"


def build_harvested_case(
    case_id: str,
    turn_records: list[dict],
    lang: str | None = None,
    description: str = "",
    fixture_name: str | None = None,
    setup_files: dict[str, str] | None = None,
    category: str = "harvested",
) -> dict[str, Any]:
    """Build a schema-valid regression case draft from captured turn records."""
    valid_turns = [tr for tr in (turn_records or []) if isinstance(tr, dict) and str(tr.get("user") or "").strip()]
    if not valid_turns:
        raise ValueError("cannot harvest case: no non-empty user turns found")

    clean_id = _clean_case_id(case_id)
    resolved_lang = lang if lang in ("zh", "en") else detect_language(valid_turns)
    scenario_type = "single_turn" if len(valid_turns) == 1 else "multi_turn"
    applies = [
        "tool_accuracy",
        "task_completion",
        "response_quality",
        "error_recovery",
        "language_adherence",
    ]
    if scenario_type == "multi_turn":
        applies.insert(2, "context_retention")

    turns_out: list[dict[str, Any]] = []
    per_turn_exp: list[str] = []
    for idx, tr in enumerate(valid_turns, 1):
        u_clean = sanitize_text(str(tr.get("user") or "").strip())
        turn_obj: dict[str, Any] = {"user": u_clean}
        if tr.get("cancel_after_secs") is not None:
            turn_obj["cancel_after_secs"] = tr["cancel_after_secs"]
        if isinstance(tr.get("image_files"), list) and tr["image_files"]:
            turn_obj["image_files"] = [str(p) for p in tr["image_files"] if str(p).strip()]
        turns_out.append(turn_obj)
        per_turn_exp.append(
            f"T{idx}: Handle user request faithfully without hallucinations, silent failures, or runtime hygiene errors"
        )

    setup: dict[str, Any] = {
        "fixture": fixture_name or "seed-empty",
    }
    if setup_files:
        setup["files"] = {
            str(k): sanitize_text(str(v))
            for k, v in setup_files.items()
            if isinstance(k, str) and not Path(k).is_absolute() and ".." not in Path(k).parts
        }

    case: dict[str, Any] = {
        "id": clean_id,
        "lang": resolved_lang,
        "category": category or "harvested",
        "scenario_type": scenario_type,
        "description": sanitize_text(
            description.strip()
            or f"Harvested real/exploratory session ({len(turns_out)} turns)"
        ),
        "setup": setup,
        "turns": turns_out,
        "applies": applies,
        "expectations": {
            "per_turn": per_turn_exp,
            "overall": "Reproduce and verify clean behavior across harvested turns without invariant/log violations",
        },
        "state_queries": [],
    }
    errors = validate.validate_case(case)
    if errors:
        raise ValueError(f"harvested case failed schema validation: {'; '.join(errors)}")
    return case


def audit_harvested_session(
    turn_records: list[dict],
    log_lines: list[str] | None = None,
) -> dict[str, Any]:
    """Run turn behavioral + runtime log oracles on a harvested session."""
    turn_findings = log_audit.audit_turn_records(turn_records or [])
    la = (
        log_audit.audit_log_lines(log_lines)
        if log_lines is not None
        else {"counts": {}, "error_count": 0, "warn_count": 0, "info_count": 0, "findings": []}
    )
    turn_err = sum(1 for f in turn_findings if f.get("severity") == "error")
    turn_warn = sum(1 for f in turn_findings if f.get("severity") == "warn")
    error_count = turn_err + int(la.get("error_count") or 0)
    warn_count = turn_warn + int(la.get("warn_count") or 0)
    coverage_gap = (error_count == 0 and warn_count == 0)

    if coverage_gap:
        summary = (
            "COVERAGE GAP: Existing reply/behavioral/log oracles emitted 0 errors and 0 warnings "
            "for this session — add state_queries or a new invariant rule in eval/lib/log_audit.py."
        )
    else:
        summary = (
            f"Oracles detected {error_count} error(s) and {warn_count} warning(s) "
            f"(turn_findings={len(turn_findings)}, log_findings={len(la.get('findings') or [])})."
        )
    return {
        "turn_findings": turn_findings,
        "log_audit": la,
        "error_count": error_count,
        "warn_count": warn_count,
        "coverage_gap": coverage_gap,
        "summary": summary,
    }


def _api_headers(api_key: str | None) -> dict[str, str]:
    return {"Authorization": f"Bearer {api_key}"} if api_key else {}


def list_live_sessions(
    api_base: str,
    api_key: str | None = None,
    page_size: int = 15,
    timeout: float = 15.0,
) -> list[dict]:
    base = api_base.rstrip("/")
    r = requests.get(
        f"{base}/sessions?page=1&page_size={max(1, min(100, page_size))}",
        headers=_api_headers(api_key),
        timeout=timeout,
    )
    if not r.ok:
        raise RuntimeError(f"GET /sessions failed ({r.status_code}): {r.text[:300]}")
    return _extract_entity_list(r.json(), ("sessions", "items", "data"))


def fetch_live_session(
    api_base: str,
    api_key: str | None,
    session_id: str,
    include_entities: bool = True,
    timeout: float = 30.0,
) -> dict[str, Any]:
    base = api_base.rstrip("/")
    headers = _api_headers(api_key)
    r = requests.get(
        f"{base}/sessions/{session_id}/history",
        headers=headers,
        timeout=timeout,
    )
    if not r.ok:
        raise RuntimeError(f"GET /sessions/{session_id}/history failed ({r.status_code}): {r.text[:300]}")
    body = r.json()
    data = body.get("data", body) if isinstance(body, dict) else {}
    messages = (data.get("messages") if isinstance(data, dict) else None) or []
    turn_records = history_to_turn_records(messages)

    snapshot: dict[str, list[dict]] = {"devices": [], "rules": [], "dashboards": []}
    if include_entities:
        for kind, ep, keys in (
            ("devices", "/devices", ("devices", "items")),
            ("rules", "/rules", ("rules", "items")),
            ("dashboards", "/dashboards", ("dashboards", "items")),
        ):
            try:
                er = requests.get(f"{base}{ep}", headers=headers, timeout=10.0)
                if er.ok:
                    snapshot[kind] = _extract_entity_list(er.json(), keys)
            except Exception:
                pass

    corpus = json.dumps(turn_records, ensure_ascii=False)
    filtered_snapshot = filter_relevant_entities(snapshot, corpus)
    return {
        "session_id": session_id,
        "messages": messages,
        "turn_records": turn_records,
        "snapshot": filtered_snapshot,
    }


def load_trace_file(path: Path) -> dict[str, Any]:
    """Load an explorer trace JSON, eval CaseRecord JSON/JSONL, or raw session history JSON."""
    raw = path.read_text(encoding="utf-8", errors="replace").strip()
    if not raw:
        raise ValueError(f"trace file is empty: {path}")

    obj: Any
    try:
        obj = json.loads(raw)
    except json.JSONDecodeError:
        # JSONL: take the first valid object line
        obj = None
        for ln in raw.splitlines():
            ln = ln.strip()
            if ln:
                obj = json.loads(ln)
                break
        if obj is None:
            raise ValueError(f"no JSON object found in {path}")

    if isinstance(obj, list):
        turn_records = history_to_turn_records(obj)
        return {"turn_records": turn_records, "log_lines": None, "meta": {}}

    if not isinstance(obj, dict):
        raise ValueError(f"unsupported trace root type: {type(obj).__name__}")

    if "turn_records" in obj and isinstance(obj["turn_records"], list):
        trs = obj["turn_records"]
    elif "messages" in obj and isinstance(obj["messages"], list):
        trs = history_to_turn_records(obj["messages"])
    elif isinstance(obj.get("data"), dict) and isinstance(obj["data"].get("messages"), list):
        trs = history_to_turn_records(obj["data"]["messages"])
    else:
        raise ValueError(f"trace file missing 'turn_records' or 'messages': {path}")

    log_lines = obj.get("log_lines") if isinstance(obj.get("log_lines"), list) else None
    return {
        "turn_records": trs,
        "log_lines": log_lines,
        "meta": {
            "case_id": obj.get("case_id") or obj.get("persona_id") or obj.get("session_id") or path.stem,
            "lang": obj.get("lang"),
            "description": obj.get("description") or obj.get("goal") or "",
            "setup_files": obj.get("setup_files") if isinstance(obj.get("setup_files"), dict) else None,
            "snapshot": obj.get("snapshot") if isinstance(obj.get("snapshot"), dict) else None,
        },
    }
