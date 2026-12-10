"""Automated runtime log & reply hygiene auditor (stdlib only).

Detects silent degradation patterns in `neomind` server logs and eval turns:
  1. mid_stream_loop_abort       (error) - Mid-stream prose repetition abort
  2. think_filter_leak           (error) - Misrouted <think> markers/text
  3. prefer_known_streak         (warn)  - Repeated PreferKnown hits on same op
  4. loop_steering_triggered     (warn)  - Tool-loop steering hint injected
  5. guard_repeated_failure_skip (warn)  - Guards skipped due to repeated failures
  6. space_path_split_error      (error) - Shell command split on unquoted path
  7. assistant_token_spike       (warn)  - Large assistant_tokens jump (>=1200)
                                           without a recent legitimate file_write
  8. kv_cache_thrash             (info)  - Complete KV cache miss on prompt>=2000

Also audits final assistant replies for `<think>`, `<tool_call>`, internal
prompt leaks (`[Turn Context]`, `PreferKnown:`), and repetitive closing loops.
"""
from __future__ import annotations

import re
import shlex
from collections import Counter, defaultdict, deque
from typing import Iterable

_MID_LOOP_RE = re.compile(
    r"Mid-stream repetitive(?:\s+prose)?\s+loop detected[^\n]*",
    re.IGNORECASE,
)
_ROUND_RE = re.compile(r"\bround=(\d+)")
_BYTES_RE = re.compile(r"\bbytes=(\d+)")
_CHARS_RE = re.compile(r"\bchars=(\d+)")

_THINK_FILTER_RE = re.compile(
    r"think_filter_strip:[^\n]*?\bmarkers_stripped=(\d+)[^\n]*?\bchars_reclassified=(\d+)",
)
_THINK_FILTER_ALT_RE = re.compile(
    r"think_filter_strip:[^\n]*?\bchars_reclassified=(\d+)[^\n]*?\bmarkers_stripped=(\d+)",
)

_PREFER_KNOWN_RE = re.compile(
    r"Same-op resume:\s+preferring known Operation result\b(?P<rest>.*)",
)
_OP_ID_RE = re.compile(r"\boperation_id=([^\s]+)")
_FINGERPRINT_RE = re.compile(r"\bfingerprint=(.+?)(?:\s*$|\s+\w+=)")

_LOOP_STEERING_RE = re.compile(r"loop-steering hint injected(?P<rest>.*)")

_GUARD_REPEAT_SKIP_RE = re.compile(
    r'turn guard decision\b[^\n]*outcome="(?:skipped|suppressed)"[^\n]*reason="repeated_tool_failures"',
)

_SHELL_SPLIT_STDERR_RE = re.compile(
    r"(?:string not in pwd|no such file or directory:\s*Support/|Application:\s*(?:/Users/|No such file))",
    re.IGNORECASE,
)
_SHELL_DONE_FAIL_RE = re.compile(
    r"Shell command completed\b(?P<rest>.*\bexit_code=Some\((?P<code>[1-9]\d*)\).*)",
)
_SHELL_CMD_EXTRACT_RE = re.compile(
    r"\bcommand=(?P<cmd>.*?)\s+exit_code=Some\(",
)

_FILE_WRITTEN_RE = re.compile(r"\bFile written\b[^\n]*\bbytes=(\d+)")
_ASSISTANT_TOKS_RE = re.compile(r"\bhard_budget_share\b[^\n]*\bassistant_tokens=(\d+)")
_KV_THRASH_RE = re.compile(
    r"\bkv_cache_hit\b[^\n]*\bcached_tokens=0\b[^\n]*\bprompt_tokens=(\d+)",
)

_CLOSING_SEP_RE = re.compile(r"(?:^|\n)\s*---\s*(?:\n|$)")


def _excerpt(line: str, limit: int = 200) -> str:
    s = line.strip()
    if len(s) <= limit:
        return s
    return s[: limit - 3] + "..."


def _has_unquoted_space_segment(cmd: str) -> bool:
    """True when `cmd` contains unquoted `Application Support` (split by shell)."""
    if "Application Support" not in cmd:
        return False
    # Inspect raw tokens outside single/double quotes and backslash escapes.
    in_single = False
    in_double = False
    escaped = False
    unquoted_buf: list[str] = []
    for ch in cmd:
        if escaped:
            escaped = False
            continue
        if ch == "\\" and not in_single:
            escaped = True
            continue
        if ch == "'" and not in_double:
            in_single = not in_single
            continue
        if ch == '"' and not in_single:
            in_double = not in_double
            continue
        if not in_single and not in_double:
            unquoted_buf.append(ch)
        else:
            unquoted_buf.append(" ")
    unquoted = "".join(unquoted_buf)
    if "Application Support" in unquoted:
        return True
    try:
        tokens = shlex.split(cmd)
        # If shlex splits into something ending in `/Application` and another starting with `Support/`
        for i in range(len(tokens) - 1):
            if tokens[i].endswith("/Application") and tokens[i + 1].startswith("Support"):
                return True
    except ValueError:
        pass
    return False


def audit_log_lines(lines: Iterable[str]) -> dict:
    """Scan runtime log lines for known silent-degradation patterns."""
    counts: Counter[str] = Counter()
    findings: list[dict] = []

    prefer_known_window: dict[str, deque[int]] = defaultdict(deque)
    prefer_known_reported: dict[str, int] = {}
    recent_file_writes: deque[tuple[int, int]] = deque()
    prev_assistant_tokens: int | None = None

    def add(kind: str, severity: str, line_no: int, detail: str, raw_line: str) -> None:
        counts[kind] += 1
        findings.append(
            {
                "kind": kind,
                "severity": severity,
                "line": line_no,
                "detail": detail,
                "excerpt": _excerpt(raw_line),
            }
        )

    for idx, raw_line in enumerate(lines, start=1):
        line = raw_line.rstrip("\r\n")
        if not line:
            continue

        # Track recent legitimate file_write payloads for spike disambiguation.
        if m_fw := _FILE_WRITTEN_RE.search(line):
            b = int(m_fw.group(1))
            recent_file_writes.append((idx, b))
        while recent_file_writes and idx - recent_file_writes[0][0] > 15:
            recent_file_writes.popleft()

        # 1. mid_stream_loop_abort
        if _MID_LOOP_RE.search(line):
            parts = []
            if rm := _ROUND_RE.search(line):
                parts.append(f"round={rm.group(1)}")
            if bm := _BYTES_RE.search(line):
                parts.append(f"bytes={bm.group(1)}")
            if cm := _CHARS_RE.search(line):
                parts.append(f"chars={cm.group(1)}")
            detail = ", ".join(parts) if parts else "mid-stream loop abort"
            add("mid_stream_loop_abort", "error", idx, detail, line)

        # 2. think_filter_leak
        tf_match = _THINK_FILTER_RE.search(line)
        if tf_match:
            markers = int(tf_match.group(1))
            chars = int(tf_match.group(2))
        elif tf_alt := _THINK_FILTER_ALT_RE.search(line):
            chars = int(tf_alt.group(1))
            markers = int(tf_alt.group(2))
        else:
            markers = chars = 0
        if markers >= 1 or chars >= 1:
            add(
                "think_filter_leak",
                "error",
                idx,
                f"markers_stripped={markers}, chars_reclassified={chars}",
                line,
            )

        # 3. prefer_known_streak (>= 2 within 40 lines for same op/fingerprint)
        if pk := _PREFER_KNOWN_RE.search(line):
            rest = pk.group("rest")
            op_m = _OP_ID_RE.search(rest)
            fp_m = _FINGERPRINT_RE.search(rest)
            key = (
                f"op:{op_m.group(1)}"
                if op_m
                else (f"fp:{fp_m.group(1).strip()}" if fp_m else "unknown")
            )
            win = prefer_known_window[key]
            win.append(idx)
            while win and idx - win[0] > 40:
                win.popleft()
            if len(win) >= 2 and prefer_known_reported.get(key, 0) < win[0]:
                prefer_known_reported[key] = idx
                add(
                    "prefer_known_streak",
                    "warn",
                    idx,
                    f"repeated PreferKnown hits ({len(win)}x within 40 lines) on {key}",
                    line,
                )

        # 4. loop_steering_triggered
        if ls := _LOOP_STEERING_RE.search(line):
            add(
                "loop_steering_triggered",
                "warn",
                idx,
                ls.group("rest").strip(" ()") or "loop-steering hint injected",
                line,
            )

        # 5. guard_repeated_failure_skip
        if _GUARD_REPEAT_SKIP_RE.search(line):
            add(
                "guard_repeated_failure_skip",
                "warn",
                idx,
                "guard suppressed/skipped due to repeated_tool_failures",
                line,
            )

        # 6. space_path_split_error
        if _SHELL_SPLIT_STDERR_RE.search(line):
            add(
                "space_path_split_error",
                "error",
                idx,
                "shell path split diagnostic detected",
                line,
            )
        elif sm := _SHELL_DONE_FAIL_RE.search(line):
            if cm := _SHELL_CMD_EXTRACT_RE.search(line):
                cmd_str = cm.group("cmd")
                if _has_unquoted_space_segment(cmd_str):
                    add(
                        "space_path_split_error",
                        "error",
                        idx,
                        f"failed shell command (exit {sm.group('code')}) with unquoted Application Support path",
                        line,
                    )

        # 7. assistant_token_spike
        if am := _ASSISTANT_TOKS_RE.search(line):
            curr = int(am.group(1))
            if prev_assistant_tokens is not None:
                if curr < prev_assistant_tokens:
                    # New turn or session reset
                    prev_assistant_tokens = curr
                else:
                    delta = curr - prev_assistant_tokens
                    if delta >= 1200:
                        legit_fw = any(b >= 1500 for _, b in recent_file_writes)
                        if not legit_fw:
                            add(
                                "assistant_token_spike",
                                "warn",
                                idx,
                                f"assistant_tokens +{delta} ({prev_assistant_tokens}->{curr}) without recent large file_write",
                                line,
                            )
                    prev_assistant_tokens = curr
            else:
                prev_assistant_tokens = curr

        # 8. kv_cache_thrash (informational)
        if km := _KV_THRASH_RE.search(line):
            ptoks = int(km.group(1))
            if ptoks >= 2000:
                add(
                    "kv_cache_thrash",
                    "info",
                    idx,
                    f"cached_tokens=0 with prompt_tokens={ptoks}",
                    line,
                )

    error_count = sum(1 for f in findings if f["severity"] == "error")
    warn_count = sum(1 for f in findings if f["severity"] == "warn")
    info_count = sum(1 for f in findings if f["severity"] == "info")
    return {
        "counts": dict(sorted(counts.items())),
        "error_count": error_count,
        "warn_count": warn_count,
        "info_count": info_count,
        "findings": findings,
    }


def _normalize_clause(text: str) -> str:
    s = re.sub(r"[`*（）()\[\]{}<>\s。，、,.!！?？:：\"'“”‘’]+", "", text.lower())
    return s


def audit_reply_text(text: str) -> list[dict]:
    """Audit a single assistant reply for leaked tags, internal markers, or loops."""
    if not text:
        return []
    findings: list[dict] = []

    if "<think>" in text or "</think>" in text:
        findings.append(
            {
                "kind": "reply_think_tag_leak",
                "severity": "error",
                "detail": "raw <think>/<\\/think> tag leaked into assistant reply",
            }
        )
    if "<tool_call>" in text or "</tool_call>" in text:
        findings.append(
            {
                "kind": "reply_tool_call_leak",
                "severity": "error",
                "detail": "raw <tool_call>/<\\/tool_call> tag leaked into assistant reply",
            }
        )
    if "[Turn Context]" in text or "PreferKnown:" in text:
        findings.append(
            {
                "kind": "reply_internal_prompt_leak",
                "severity": "error",
                "detail": "internal prompt marker ([Turn Context] / PreferKnown:) leaked into reply",
            }
        )

    # Detect repetitive --- separator closing blocks (e.g. "（最终答复结束）")
    blocks = [b.strip() for b in _CLOSING_SEP_RE.split(text) if b.strip()]
    short_norm_blocks = [
        _normalize_clause(b) for b in blocks if 0 < len(b) <= 120 and _normalize_clause(b)
    ]
    block_counts = Counter(short_norm_blocks)
    if len(blocks) >= 5 and any(c >= 4 for c in block_counts.values()):
        top_norm, top_n = block_counts.most_common(1)[0]
        findings.append(
            {
                "kind": "reply_closing_loop",
                "severity": "error",
                "detail": f"repeated `---` closing block ({top_n}x: {top_norm[:40]!r})",
            }
        )
    else:
        # Also catch 5+ near-identical short non-empty lines/clauses.
        lines = [
            _normalize_clause(ln)
            for ln in text.splitlines()
            if ln.strip() and 4 <= len(ln.strip()) <= 80
        ]
        lines = [ln for ln in lines if len(ln) >= 4]
        line_counts = Counter(lines)
        if any(c >= 5 for c in line_counts.values()):
            top_line, top_n = line_counts.most_common(1)[0]
            findings.append(
                {
                    "kind": "reply_closing_loop",
                    "severity": "error",
                    "detail": f"repeated short line/clause ({top_n}x: {top_line[:40]!r})",
                }
            )

    return findings


def audit_turn_records(turn_records: Iterable[dict]) -> list[dict]:
    """Audit assistant replies across eval `turn_records`."""
    all_findings: list[dict] = []
    for i, tr in enumerate(turn_records or []):
        if not isinstance(tr, dict):
            continue
        reply = (
            tr.get("assistant_message")
            or tr.get("response")
            or tr.get("content")
            or tr.get("assistant")
            or ""
        )
        if not isinstance(reply, str) or not reply:
            continue
        for f in audit_reply_text(reply):
            all_findings.append({**f, "turn_index": i})
    return all_findings
