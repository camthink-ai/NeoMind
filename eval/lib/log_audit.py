"""Automated runtime log & reply hygiene auditor (stdlib only).

Detects silent degradation patterns in `neomind` server logs and eval turns:
  1.  mid_stream_loop_abort      (error) - Mid-stream prose repetition abort
  2.  think_filter_leak          (error) - Misrouted <think> markers/text
  3.  prefer_known_streak        (warn)  - Repeated PreferKnown hits on same op
  4.  loop_steering_triggered    (warn)  - Tool-loop steering hint injected
  5.  guard_repeated_failure_skip(warn)  - Guards skipped due to repeated failures
  6.  space_path_split_error     (error) - Shell command split on unquoted path
  7.  assistant_token_spike      (warn)  - Large assistant_tokens jump (>=1200)
                                           without a recent legitimate file_write
  8.  kv_cache_thrash            (info)  - Complete KV cache miss on prompt>=2000
  9.  prepared_invoke_missing    (error) - PreparedInvoke missing at Shell bind
  10. ext_invoke_tokenize_err    (warn)  - Malformed extension invoke command line
  11. extension_crash_loop       (error) - Extension auto-restart after SIGTERM or >=2 crashes in one boot
  12. vlm_timeout                (warn)  - VLM candidate timed out
  13. length_truncated_tool_call (warn)  - Stream dropped partial tool call on finish_reason=length
  14. halt_no_progress           (warn)  - Agent loop halted on no progress / thrash
  15. cached_zero_match_storm    (warn)  - >=2 zero-match $cached searches on same reference

Also audits final assistant replies for `<think>`, `<tool_call>`, internal
prompt leaks (`[Turn Context]`, `PreferKnown:`), repetitive closing loops, and
short dangling future-intent promises (`reply_dangling_promise`).
"""
from __future__ import annotations

import posixpath
import re
import shlex
from collections import Counter, defaultdict, deque
from typing import Iterable

_ANSI_RE = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")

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
_FILE_EDITED_RE = re.compile(r"\bFile edited\b")
_ASSISTANT_TOKS_RE = re.compile(r"\bhard_budget_share\b[^\n]*\bassistant_tokens=(\d+)")
_USER_TOKS_RE = re.compile(r"\buser_tokens=(\d+)")
_SESSION_ID_RE = re.compile(r'\bsession_id="?([^\s"]+)"?')
_KV_THRASH_RE = re.compile(
    r"\bkv_cache_hit\b[^\n]*\bcached_tokens=0\b[^\n]*\bprompt_tokens=(\d+)",
)

_PREPARED_INVOKE_MISSING_RE = re.compile(r"PreparedInvoke missing at Shell bind\b")
_EXT_INVOKE_TOKENIZE_ERR_RE = re.compile(r"could not tokenize extension invoke\b")
_RECEIVED_SIGTERM_RE = re.compile(
    r"Received (?:SIGTERM|Ctrl\+C|external shutdown signal), starting graceful shutdown"
)
_BOOT_RESET_RE = re.compile(
    r"(?:All parallel store opens completed|Dashboard store initialized at)"
)
_EXT_CRASH_RE = re.compile(r"Extension process crashed\b")
_EXT_AUTO_RESTART_RE = re.compile(r"attempting auto-restart\b")
_EXT_ID_RE = re.compile(r'\bextension_id="?([^\s"]+)"?')
_VLM_TIMEOUT_RE = re.compile(r"VLM candidate timed out\b")
_LENGTH_TRUNC_TOOL_RE = re.compile(
    r"dropping partial tool call\(s\) on finish_reason=length\b"
)
_HALT_NO_PROGRESS_RE = re.compile(
    r"(?:HaltNoProgress|Chat tool loop / unknown-write stop)"
)
_CACHED_ZERO_SEARCH_RE = re.compile(
    r"Served \$cached search via file_read\b(?P<rest>.*\btotal_matches=0\b.*)"
)
_REF_RE = re.compile(r'\breference="?([^\s"]+)"?')

_PROMISE_PREAMBLE_RE = re.compile(
    r"^(?:(?:好的|好|抱歉|对不起|明白|收到|嗯|请稍等|ok(?:ay)?|sure|sorry|alright|got it|now|next)[，,、!！:\s]+)+",
    re.IGNORECASE,
)
_DANGLING_PROMISE_EN_RE = re.compile(
    r"(?i)^(?:i(?:'ll| will)|let me|i am going to|i'm going to|next,?\s+i(?:'ll| will))\s+"
    r"(?:try|check|run|query|inspect|fetch|look|investigate|fix|rewrite|re-run|rerun|search|read|verify)\b"
)
_DANGLING_PROMISE_ZH_RE = re.compile(
    r"^(?:我将|我会|我来|让我|接下来我(?:将|会|来)|现在我(?:来|将|会)|我马上)"
    r"(?:先|再|去|试着)?(?:尝试|换一种|重新|继续|检查|查询|查看|运行|执行|读取|分析|修复|排查|核对)"
)
_MD_TABLE_ROW_RE = re.compile(r"^\s*\|.+\|\s*$", re.MULTILINE)
_MD_TABLE_SEP_RE = re.compile(
    r"^\s*\|?(?:\s*:?-{3,}:?\s*\|)+\s*(?::?-{3,}:?\s*\|?)?\s*$",
    re.MULTILINE,
)
_SUBSTANTIVE_PAYLOAD_RE = re.compile(
    r"(?:[：:—-]\s*\S.{12,}|(?:已(?:完成|查询|获取|生成|确认|检测到|共)|结果如下|completed|finished|found\s+\d+))",
    re.IGNORECASE,
)

_CLOSING_SEP_RE = re.compile(r"(?:^|\n)\s*---\s*(?:\n|$)")
_LIST_ITEM_RE = re.compile(r"^(?:[-*+]\s+|\d+\.\s+)")
_HEADING_RE = re.compile(r"^#+\s+")
_JSON_KV_RE = re.compile(r"""^["'][^"']+["']\s*:""")

_SINGLE_PATH_CMDS = {
    "cd", "bash", "sh", "zsh", "python", "python3", "node",
    "cat", "head", "tail", "ls", "stat", "rm", "chmod", "source", ".",
}
_TWO_PATH_CMDS = {"cp", "mv", "ln", "diff", "rsync", "scp"}
_CHAIN_SEPS = {";", "&&", "||", "|"}


def _excerpt(line: str, limit: int = 200) -> str:
    s = line.strip()
    if len(s) <= limit:
        return s
    return s[: limit - 3] + "..."


def _has_unquoted_space_segment(cmd: str) -> bool:
    """True when `cmd` appears to pass an unquoted space-containing path."""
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
    except ValueError:
        return False

    # Legacy exact Application/Support check across adjacent tokens.
    for i in range(len(tokens) - 1):
        if tokens[i].endswith("/Application") and tokens[i + 1].startswith("Support"):
            return True

    # Generalize to single-path-oriented shell commands across chained segments.
    segment: list[str] = []
    segments: list[list[str]] = []
    for tok in tokens:
        if tok in _CHAIN_SEPS:
            if segment:
                segments.append(segment)
                segment = []
        else:
            segment.append(tok)
    if segment:
        segments.append(segment)

    for seg in segments:
        if not seg:
            continue
        head = posixpath.basename(seg[0]).lower()
        if head in _TWO_PATH_CMDS or head not in _SINGLE_PATH_CMDS:
            continue
        for t1, t2 in zip(seg[1:], seg[2:]):
            if not t1.startswith(("/", "./", "../", "~/")):
                continue
            base1 = posixpath.basename(t1.rstrip("/"))
            if not base1 or posixpath.splitext(base1)[1]:
                continue
            if "/" in t2 and not t2.startswith(("-", "/", "./", "../", "~/", "$", "http://", "https://")):
                return True
    return False


def audit_log_lines(lines: Iterable[str]) -> dict:
    """Scan runtime log lines for known silent-degradation patterns."""
    counts: Counter[str] = Counter()
    findings: list[dict] = []

    prefer_known_window: dict[str, deque[int]] = defaultdict(deque)
    prefer_known_reported: dict[str, int] = {}
    recent_file_writes: deque[tuple[int, int]] = deque()
    recent_file_edits: deque[int] = deque()
    prev_assistant_tokens_by_session: dict[str, tuple[int, int | None]] = {}
    saw_sigterm = False
    ext_crash_counts: Counter[str] = Counter()
    ext_restart_counts: Counter[str] = Counter()
    ext_crash_reported: set[str] = set()
    cached_zero_counts: Counter[str] = Counter()
    cached_zero_reported: set[str] = set()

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
        line = _ANSI_RE.sub("", raw_line.rstrip("\r\n"))
        if not line:
            continue

        # Track recent legitimate file_write / file_edit payloads for spike disambiguation.
        if m_fw := _FILE_WRITTEN_RE.search(line):
            b = int(m_fw.group(1))
            recent_file_writes.append((idx, b))
        if _FILE_EDITED_RE.search(line):
            recent_file_edits.append(idx)
        while recent_file_writes and idx - recent_file_writes[0][0] > 80:
            recent_file_writes.popleft()
        while recent_file_edits and idx - recent_file_edits[0] > 80:
            recent_file_edits.popleft()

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
                        f"failed shell command (exit {sm.group('code')}) with unquoted space-containing path",
                        line,
                    )

        # 7. assistant_token_spike
        if am := _ASSISTANT_TOKS_RE.search(line):
            curr = int(am.group(1))
            sid_m = _SESSION_ID_RE.search(line)
            bucket = sid_m.group(1) if sid_m else "_default"
            um = _USER_TOKS_RE.search(line)
            curr_user = int(um.group(1)) if um else None
            prev = prev_assistant_tokens_by_session.get(bucket)
            if prev is not None:
                prev_asst, prev_user = prev
                if curr < prev_asst or (
                    curr_user is not None and prev_user is not None and curr_user != prev_user
                ):
                    # New turn, session reset, or interleaved un-tagged session
                    prev_assistant_tokens_by_session[bucket] = (curr, curr_user)
                else:
                    delta = curr - prev_asst
                    if delta >= 1200:
                        legit_fw = any(b >= 1500 for _, b in recent_file_writes) or bool(
                            recent_file_edits
                        )
                        if not legit_fw:
                            add(
                                "assistant_token_spike",
                                "warn",
                                idx,
                                f"assistant_tokens +{delta} ({prev_asst}->{curr}) without recent large file write/edit",
                                line,
                            )
                    prev_assistant_tokens_by_session[bucket] = (curr, curr_user)
            else:
                prev_assistant_tokens_by_session[bucket] = (curr, curr_user)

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

        # Shutdown / boot state tracking for lifecycle-aware checks.
        if _BOOT_RESET_RE.search(line):
            saw_sigterm = False
            ext_crash_counts.clear()
            ext_restart_counts.clear()
            ext_crash_reported.clear()
            cached_zero_counts.clear()
            cached_zero_reported.clear()
        elif _RECEIVED_SIGTERM_RE.search(line):
            saw_sigterm = True

        # 9. prepared_invoke_missing
        if _PREPARED_INVOKE_MISSING_RE.search(line):
            add(
                "prepared_invoke_missing",
                "error",
                idx,
                "PreparedInvoke missing at Shell bind",
                line,
            )

        # 10. ext_invoke_tokenize_err
        if _EXT_INVOKE_TOKENIZE_ERR_RE.search(line):
            add(
                "ext_invoke_tokenize_err",
                "warn",
                idx,
                "extension invoke command tokenization failed",
                line,
            )

        # 11. extension_crash_loop (auto-restart after shutdown signal, or >=2 crashes or >=2 restarts in one boot)
        is_ext_crash = bool(_EXT_CRASH_RE.search(line))
        is_ext_restart = bool(_EXT_AUTO_RESTART_RE.search(line))
        if is_ext_crash or is_ext_restart:
            ext_m = _EXT_ID_RE.search(line)
            ext_id = ext_m.group(1).strip('"\',.;:()[]') if ext_m else "unknown"
            if not ext_id:
                ext_id = "unknown"
            if saw_sigterm and is_ext_restart:
                add(
                    "extension_crash_loop",
                    "error",
                    idx,
                    f"extension auto-restart triggered after shutdown signal ({ext_id})",
                    line,
                )
            elif not saw_sigterm:
                if is_ext_crash:
                    ext_crash_counts[ext_id] += 1
                if is_ext_restart:
                    ext_restart_counts[ext_id] += 1
                peak = max(ext_crash_counts[ext_id], ext_restart_counts[ext_id])
                if peak >= 2 and ext_id not in ext_crash_reported:
                    ext_crash_reported.add(ext_id)
                    add(
                        "extension_crash_loop",
                        "error",
                        idx,
                        f"repeated extension crash/restart for {ext_id} (crashes={ext_crash_counts[ext_id]}, restarts={ext_restart_counts[ext_id]})",
                        line,
                    )

        # 12. vlm_timeout
        if _VLM_TIMEOUT_RE.search(line):
            add(
                "vlm_timeout",
                "warn",
                idx,
                "VLM candidate timed out",
                line,
            )

        # 13. length_truncated_tool_call
        if _LENGTH_TRUNC_TOOL_RE.search(line):
            add(
                "length_truncated_tool_call",
                "warn",
                idx,
                "dropped partial tool call(s) on finish_reason=length",
                line,
            )

        # 14. halt_no_progress
        if _HALT_NO_PROGRESS_RE.search(line):
            add(
                "halt_no_progress",
                "warn",
                idx,
                "agent tool loop halted on no progress / unknown-write stop",
                line,
            )

        # 15. cached_zero_match_storm (>=2 zero-match $cached searches on same ref)
        if cm := _CACHED_ZERO_SEARCH_RE.search(line):
            ref_m = _REF_RE.search(cm.group("rest"))
            ref = (ref_m.group(1).strip('"\',.;:()[]') if ref_m else "") or "unknown"
            cached_zero_counts[ref] += 1
            if cached_zero_counts[ref] >= 2 and ref not in cached_zero_reported:
                cached_zero_reported.add(ref)
                add(
                    "cached_zero_match_storm",
                    "warn",
                    idx,
                    f"repeated zero-match $cached searches on {ref} ({cached_zero_counts[ref]}x)",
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

    stripped = text.strip()
    has_md_table = bool(
        _MD_TABLE_ROW_RE.search(stripped) and _MD_TABLE_SEP_RE.search(stripped)
    )
    open_check = _PROMISE_PREAMBLE_RE.sub("", stripped, count=1).lstrip()
    if (
        len(stripped) <= 240
        and "```" not in stripped
        and not has_md_table
        and sum(1 for ln in stripped.splitlines() if _LIST_ITEM_RE.match(ln.strip())) < 2
        and not _SUBSTANTIVE_PAYLOAD_RE.search(stripped)
        and (_DANGLING_PROMISE_EN_RE.match(open_check) or _DANGLING_PROMISE_ZH_RE.match(open_check))
    ):
        findings.append(
            {
                "kind": "reply_dangling_promise",
                "severity": "error",
                "detail": f"short unfulfilled future-intent promise without substantive output ({stripped[:80]!r})",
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
        # Also catch 5+ near-identical short non-empty prose lines outside fences/tables/lists/JSON.
        lines: list[str] = []
        in_fence = False
        for ln in text.splitlines():
            stripped = ln.strip()
            if stripped.startswith("```") or stripped.startswith("~~~"):
                in_fence = not in_fence
                continue
            if in_fence or not stripped or not (4 <= len(stripped) <= 80):
                continue
            if (
                stripped.startswith("|")
                or _LIST_ITEM_RE.match(stripped)
                or _HEADING_RE.match(stripped)
                or _JSON_KV_RE.match(stripped)
            ):
                continue
            norm = _normalize_clause(stripped)
            if len(norm) >= 4:
                lines.append(norm)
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
