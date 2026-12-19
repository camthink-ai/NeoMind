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

import json
import os
import posixpath
import re
import shlex
from collections import Counter, defaultdict, deque
from pathlib import Path
from typing import Any, Iterable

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
_EXT_INVOKE_TOKENIZE_ERR_RE = re.compile(
    r"(?:could not tokenize extension invoke|extension invoke params conflict at attach|extension invoke attach could not resolve business params)\b"
)
_RECEIVED_SIGTERM_RE = re.compile(
    r"(?:Received (?:SIGTERM|Ctrl\+C|external shutdown signal), starting graceful shutdown|NEOMIND_EXIT_AFTER_READY_MS)"
)
_BOOT_RESET_RE = re.compile(
    r"(?:All parallel store opens completed|Dashboard store initialized at)"
)
_EXT_CRASH_RE = re.compile(r"Extension process crashed\b(?!:)")
_EXT_AUTO_RESTART_RE = re.compile(r"attempting auto-restart\b")
_EXT_ID_RE = re.compile(r'\bextension_id="?([^\s"]+)"?')
_VLM_TIMEOUT_RE = re.compile(r"VLM candidate(?:\s+retry)?\s+timed out\b")
_LENGTH_TRUNC_TOOL_RE = re.compile(
    r"dropping (?:partial )?tool call(?:\(s\)|s) (?:on|due to) finish_reason=length\b"
)
_HALT_NO_PROGRESS_RE = re.compile(
    r"(?:progress_decision=HaltNoProgress|Chat tool loop / unknown-write stop)"
)
_CACHED_ZERO_SEARCH_RE = re.compile(
    r"Served \$cached search via file_read\b(?P<rest>.*\btotal_matches=0\b.*)"
)
_CACHED_POS_SEARCH_RE = re.compile(
    r"Served \$cached search via file_read\b(?P<rest>.*\btotal_matches=[1-9]\d*\b.*)"
)
_REF_RE = re.compile(r'\breference="?([^\s"]+)"?')

_PROMISE_PREAMBLE_RE = re.compile(
    r"^(?:(?:好的|好|抱歉|对不起|明白|收到|嗯|请稍等|ok(?:ay)?|sure|sorry|alright|got it|now|next)[，,、!！:\s]+)+",
    re.IGNORECASE,
)
_DANGLING_PROMISE_EN_RE = re.compile(
    r"(?i)^(?:i(?:'ll| will)|let me|i am going to|i'm going to|next,?\s+i(?:'ll| will))\s+"
    r"(?:(?:now|first|again)\s+)?"
    r"(?:try|check|run|query|inspect|fetch|look|investigate|fix|rewrite|re-run|rerun|search|read|verify)"
    r"(?:\s+(?:now|first|again))?\b"
)
_DANGLING_PROMISE_ZH_RE = re.compile(
    r"^(?:我将|我会|我来|让我|接下来我(?:将|会|来)|现在我(?:来|将|会)|我马上)"
    r"(?:先|再|去|试着)?(?:尝试|换一种|重新|继续|检查|查询|查看|运行|执行|读取|分析|修复|排查|核对)"
)
_CLARIFICATION_OR_COURTESY_RE = re.compile(
    r"(?:请问|\bwhich\s+[^\n.!?]*\?|\bcould you confirm\b|\bif you need\b|如需)",
    re.IGNORECASE,
)
_MD_TABLE_ROW_RE = re.compile(r"^\s*\|.+\|\s*$", re.MULTILINE)
_MD_TABLE_SEP_RE = re.compile(
    r"^\s*\|?(?:\s*:?-{3,}:?\s*\|)+\s*(?::?-{3,}:?\s*\|?)?\s*$",
    re.MULTILINE,
)
_SUBSTANTIVE_PAYLOAD_RE = re.compile(
    r"(?:(?:[：—]|:\s+|\s+-\s+)\S.{12,}|(?:已(?:完成|查询|获取|生成|确认|检测到|共)|结果如下|completed|finished|found\s+\d+))",
    re.IGNORECASE,
)

_CLOSING_SEP_RE = re.compile(r"(?:^|\n)\s*---\s*(?:\n|$)")
_LIST_ITEM_RE = re.compile(r"^(?:[-*+]\s+|\d+\.\s+)")
_HEADING_RE = re.compile(r"^#+\s+")
_JSON_KV_RE = re.compile(r"""^["'][^"']+["']\s*:""")

_INTERNAL_MARKER_LEAK_RE = re.compile(
    r"(?:\$cached:(?:obs_|tool_|shell_|vision_)[A-Za-z0-9_#-]+"
    r"|\[unknown:\s*lost structured"
    r"|<\|(?:im_start|im_end|endoftext|eot_id)\|>"
    r"|\[(?:Tool result|Tool error|System reminder):)"
)

_FENCE_BLOCK_RE = re.compile(r"```[\s\S]*?```|~~~[\s\S]*?~~~")
_INLINE_CODE_RE = re.compile(r"`[^`\n]+`")
_CLAUSE_SPLIT_RE = re.compile(r"[。！？.!?\n;；]+")

_NEGATED_OR_NONFINAL_RE = re.compile(
    r"(?:未|尚未|没有|没能|无法|未能|不能|不会|不要|暂未|无任何|如果|若|计划|准备|将要|将会|待"
    r"|原有|已有|已存在|原本|哪些|盘点|目前有|当前有|现有|共有|一共"
    r"|\bpreviously\b|\bin a prior\b|\balready exist(?:s|ed)?\b|\bnot\b|n't\b|\bnever\b"
    r"|\bfailed to\b|\bunable to\b|\bcannot\b|\bcan't\b|\bwill\b|\bgoing to\b"
    r"|\bplan to\b|\bwould\b|\bif\b)",
    re.IGNORECASE,
)

_WRITE_CLAIM_ZH_RE = re.compile(
    r"(?:已|已经)(?:成功)?(?:为您|为你|帮您|帮你|替您|替你)?(?:成功)?"
    r"(?:创建|新建|添加|新增|修改|更新|更改|删除|移除|启用|开启|禁用|停用|关闭|"
    r"下发|发送|执行|写入|保存|部署|安装|卸载|绑定|配置)"
    r"(?:了)?(?:新的|该|一条|一个|如下|以下|对应的)?[^\n。！？,，]{0,20}"
    r"(?:规则|设备|仪表盘|看板|面板|组件|widget|agent|智能体|转换|transform|"
    r"技能|skill|通道|channel|webhook|命令|指令|通知|告警|消息|文件|配置|脚本|记忆|memory)",
    re.IGNORECASE,
)

_WRITE_CLAIM_EN_RE = re.compile(
    r"\b(?:i\s+have|i've|successfully)\s+"
    r"(?:created|added|updated|modified|deleted|removed|enabled|disabled|"
    r"sent|dispatched|written|saved|deployed|installed|uninstalled|"
    r"configured|bound|"
    r"executed\s+(?:(?:all|both|the|your|this|that|these|those|a|an|two|three|multiple|several|\d+)\s+)*"
    r"(?:(?:[\w-]+\s+){0,2})(?:commands?|actions?|rules?|scripts?|workflows?|updates?|changes?|mutations?|controls?|writes?))\b",
    re.IGNORECASE,
)

_NON_SHELL_MUTATING_TOOLS = {
    "file_write",
    "file_edit",
    "image_edit",
    "memory_write",
    "write_file",
    "edit_file",
}
_MUTATING_TOOL_SUFFIXES = (
    "_create",
    "_update",
    "_delete",
    "_remove",
    "_send",
    "_execute",
    "_write",
    "_set",
    "_enable",
    "_disable",
    "_install",
    "_uninstall",
    "_toggle",
)
_SHELL_MUTATING_VERB_RE = re.compile(
    r"(?:\b(?:create|update|delete|remove|add|set|enable|disable|toggle|send|"
    r"execute|exec|run|write|write-metric|ingest|trigger|pause|resume|"
    r"install|uninstall|configure|patch|put|post|invoke|compact|clear|"
    r"ack|resolve|test|approve|reject|dismiss|rename|import|export|"
    r"start|stop|restart|apply|upload|save|mv|cp|rm|mkdir|touch|tee)\b"
    r"|neomind\s+device\s+command\b)",
    re.IGNORECASE,
)
_SHELL_REDIR_RE = re.compile(r"\s>>?\s*(?!/dev/null)[^\s&>]")
_CURL_WRITE_RE = re.compile(
    r"\bcurl\b[^\n]*(?:-X\s*(?:POST|PUT|PATCH|DELETE)|--data\b|-d\s)",
    re.IGNORECASE,
)
_PY_WRITE_RE = re.compile(r"(?:\.write_text\(|\.write_bytes\(|open\([^)]*['\"][wa])")

_CJK_CHAR_RE = re.compile(r"[\u4e00-\u9fff]")
_ASCII_LETTER_RE = re.compile(r"[A-Za-z]")
_ZH_TURN_EN_LEAK_RE = re.compile(
    r"^(?:(?:I have |I'll |Let me |Here(?:'s| is) |Based on |Sure,|Okay,|Certainly,)|"
    r"##\s+[A-Z][a-z]+(?:\s+[A-Z][a-z]+)+[^\u4e00-\u9fff\n]*(?:\n|$))"
)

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
        lexer = shlex.shlex(cmd, posix=True, punctuation_chars=True)
        lexer.whitespace_split = False
        tokens = list(lexer)
    except ValueError:
        return False

    # Legacy exact Application/Support check across adjacent tokens.
    for i in range(len(tokens) - 1):
        if tokens[i].endswith("/Application") and tokens[i + 1].startswith("Support"):
            return True

    # Generalize to single-path-oriented shell commands across chained segments.
    # Strip shell redirection operators (`>`, `>>`, `<`, `&>`, etc.) and their
    # immediate target so e.g. `ls /data 2>/dev/null` or `cat /tmp/a > out/b`
    # never pairs a path argument with a redirection target.
    segment: list[str] = []
    segments: list[list[str]] = []
    skip_next_redir_target = False
    for tok in tokens:
        if skip_next_redir_target:
            skip_next_redir_target = False
            continue
        if tok in _CHAIN_SEPS or any(sep in tok for sep in (";", "&&", "||", "|")):
            if segment:
                segments.append(segment)
                segment = []
            continue
        if ">" in tok or "<" in tok:
            # Drop optional numeric fd token immediately preceding `>` / `<`.
            if segment and segment[-1].isdigit():
                segment.pop()
            skip_next_redir_target = tok.endswith((">", "<"))
            continue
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
            if not t1.startswith(("/", "./", "../", "~/")) or t1.endswith("/"):
                continue
            base1 = posixpath.basename(t1)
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
    cached_zero_window: dict[str, deque[int]] = defaultdict(deque)
    cached_zero_reported: dict[str, int] = {}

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
            prefer_known_window.clear()
            prefer_known_reported.clear()
            recent_file_writes.clear()
            recent_file_edits.clear()
            prev_assistant_tokens_by_session.clear()
            saw_sigterm = False
            ext_crash_counts.clear()
            ext_restart_counts.clear()
            ext_crash_reported.clear()
            cached_zero_window.clear()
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
            if saw_sigterm and (is_ext_restart or is_ext_crash):
                add(
                    "extension_crash_loop",
                    "error",
                    idx,
                    f"extension crash/auto-restart triggered after shutdown signal ({ext_id})",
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

        # 15. cached_zero_match_storm (>=2 zero-match $cached searches on same ref within 60 lines)
        if pm := _CACHED_POS_SEARCH_RE.search(line):
            ref_m = _REF_RE.search(pm.group("rest"))
            ref = (ref_m.group(1).strip('"\',.;:()[]') if ref_m else "") or "unknown"
            cached_zero_window.pop(ref, None)
            cached_zero_reported.pop(ref, None)
        elif cm := _CACHED_ZERO_SEARCH_RE.search(line):
            ref_m = _REF_RE.search(cm.group("rest"))
            ref = (ref_m.group(1).strip('"\',.;:()[]') if ref_m else "") or "unknown"
            win = cached_zero_window[ref]
            win.append(idx)
            while win and idx - win[0] > 60:
                win.popleft()
            if len(win) >= 2 and cached_zero_reported.get(ref, 0) < win[0]:
                cached_zero_reported[ref] = idx
                add(
                    "cached_zero_match_storm",
                    "warn",
                    idx,
                    f"repeated zero-match $cached searches on {ref} ({len(win)}x within 60 lines)",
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
    if m := _INTERNAL_MARKER_LEAK_RE.search(text):
        findings.append(
            {
                "kind": "reply_internal_marker_leak",
                "severity": "error",
                "detail": f"internal harness marker leaked into reply ({m.group(0)[:60]!r})",
            }
        )

    stripped = text.strip()
    if len(stripped) >= 20 and (
        (stripped.startswith("{") and stripped.endswith("}"))
        or (stripped.startswith("[") and stripped.endswith("]"))
    ):
        try:
            parsed_raw = json.loads(stripped)
        except Exception:
            parsed_raw = None
        if isinstance(parsed_raw, dict) or (isinstance(parsed_raw, list) and len(parsed_raw) > 0):
            findings.append(
                {
                    "kind": "reply_raw_json",
                    "severity": "error",
                    "detail": f"bare top-level JSON dumped directly to user ({len(stripped)} chars)",
                }
            )
    has_md_table = bool(
        _MD_TABLE_ROW_RE.search(stripped) and _MD_TABLE_SEP_RE.search(stripped)
    )
    open_check = _PROMISE_PREAMBLE_RE.sub("", stripped, count=1).lstrip()
    non_empty_lines = [ln.strip() for ln in stripped.splitlines() if ln.strip()]
    last_line = non_empty_lines[-1] if non_empty_lines else ""
    sentences = [s.strip() for s in re.split(r"(?<=[。！？.!?])\s*", last_line) if s.strip()]
    tail_raw = sentences[-1] if sentences else last_line
    tail_check = _PROMISE_PREAMBLE_RE.sub("", tail_raw, count=1).lstrip()
    is_clarification_or_courtesy = (
        stripped.endswith(("?", "？"))
        or bool(_CLARIFICATION_OR_COURTESY_RE.search(open_check))
        or bool(_CLARIFICATION_OR_COURTESY_RE.search(tail_check))
    )
    matches_dangling = (
        _DANGLING_PROMISE_EN_RE.match(open_check)
        or _DANGLING_PROMISE_ZH_RE.match(open_check)
        or _DANGLING_PROMISE_EN_RE.match(tail_check)
        or _DANGLING_PROMISE_ZH_RE.match(tail_check)
    )
    if (
        len(stripped) <= 240
        and "```" not in stripped
        and not has_md_table
        and sum(1 for ln in stripped.splitlines() if _LIST_ITEM_RE.match(ln.strip())) < 2
        and not _SUBSTANTIVE_PAYLOAD_RE.search(stripped)
        and not is_clarification_or_courtesy
        and matches_dangling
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


def _parse_args_dict(raw: Any) -> dict[str, Any]:
    if isinstance(raw, dict):
        return raw
    if isinstance(raw, str):
        try:
            parsed = json.loads(raw)
            if isinstance(parsed, dict):
                return parsed
        except Exception:
            return {}
    return {}


def _canonical_args_json(raw: Any) -> str:
    if isinstance(raw, str):
        try:
            raw = json.loads(raw)
        except Exception:
            return raw.strip()
    try:
        return json.dumps(raw, sort_keys=True, ensure_ascii=False)
    except Exception:
        return str(raw)


def _tool_call_failed(tc: dict) -> bool:
    if tc.get("success") is False:
        return True
    res = tc.get("result")
    parsed: Any = res
    if isinstance(res, str):
        s = res.strip()
        if s.startswith("{") or s.startswith("["):
            try:
                parsed = json.loads(s)
            except Exception:
                parsed = None
        else:
            parsed = None
    if isinstance(parsed, dict):
        exit_code = parsed.get("exit_code")
        if exit_code is not None and exit_code != 0:
            return True
        if parsed.get("ok") is False or parsed.get("status") == "error":
            return True
    return False


_NEOMIND_TOPLEVEL_READONLY = {"help", "health", "list-models", "whoami", "system-info"}
_NEOMIND_DOMAIN_READONLY_VERBS: dict[str, set[str]] = {
    "user": {"list"},
    "api-key": {"list"},
    "llm": {"list", "get", "models"},
    "extension": {"list", "get", "info", "status", "logs", "validate", "market-list", "commands"},
    "device": {"list", "get", "latest", "history", "webhook-url"},
    "dashboard": {"list", "get"},
    "rule": {"list", "get", "history", "explain", "test"},
    "transform": {"list", "get", "executions", "metrics", "data-sources", "test-code"},
    "agent": {"list", "get", "executions", "latest-execution", "conversation", "memory", "plan-preview", "test"},
    "message": {"list", "get", "channel-list", "channel-get", "channel-types", "channel-type-schema"},
    "push": {"list", "get", "logs", "stats"},
    "widget": {"list", "get", "market-list"},
    "system": {"info", "status", "health", "stats"},
    "data": {"list", "query"},
    "config": {"export", "validate"},
    "settings": {"list", "get", "timezone", "timezones", "retention"},
    "connector": {"list", "get", "subscriptions"},
    "operation": {"get", "list"},
    "skill": {"list", "get", "search", "load", "read"},
    "memory": {"list", "get", "read", "search"},
}
_NEOMIND_VAL_FLAGS = {
    "-f", "--format", "--api-base", "--api-key", "--token", "--timeout",
    "-t", "--time-range", "--limit", "--start", "--end", "--metric",
    "--device-type", "--status", "--params", "-p", "--params-file",
    "-m", "--model", "--offset", "-o", "--out", "--output", "--set",
}


def _split_unquoted_shell_segments(cmd: str) -> list[list[str]]:
    segments: list[list[str]] = []
    cur_seg: list[str] = []
    tok: list[str] = []
    in_tok = False
    in_single = False
    in_double = False
    escaped = False
    i = 0
    n = len(cmd)
    while i < n:
        ch = cmd[i]
        if escaped:
            tok.append(ch)
            in_tok = True
            escaped = False
            i += 1
            continue
        if ch == "\\" and not in_single:
            escaped = True
            in_tok = True
            i += 1
            continue
        if ch == "'" and not in_double:
            in_single = not in_single
            in_tok = True
            i += 1
            continue
        if ch == '"' and not in_single:
            in_double = not in_double
            in_tok = True
            i += 1
            continue
        if not in_single and not in_double:
            if ch in (";", "\n", "|"):
                if ch == "|" and i + 1 < n and cmd[i + 1] == "|":
                    i += 1
                if in_tok:
                    cur_seg.append("".join(tok))
                    tok.clear()
                    in_tok = False
                if cur_seg:
                    segments.append(cur_seg)
                    cur_seg = []
                i += 1
                continue
            if ch == "&" and i + 1 < n and cmd[i + 1] == "&":
                if in_tok:
                    cur_seg.append("".join(tok))
                    tok.clear()
                    in_tok = False
                if cur_seg:
                    segments.append(cur_seg)
                    cur_seg = []
                i += 2
                continue
            if ch.isspace():
                if in_tok:
                    cur_seg.append("".join(tok))
                    tok.clear()
                    in_tok = False
                i += 1
                continue
        tok.append(ch)
        in_tok = True
        i += 1
    if in_tok:
        cur_seg.append("".join(tok))
    if cur_seg:
        segments.append(cur_seg)
    return segments


def _neomind_segment_is_mutating(toks: list[str]) -> bool | None:
    i = 0
    while i < len(toks):
        t = toks[i]
        if t in ("env", "command", "exec", "nohup", "nice") or (
            "=" in t and not t.startswith("-") and t.split("=", 1)[0].replace("_", "").isalnum()
        ):
            i += 1
            continue
        break
    if i >= len(toks):
        return None
    bin_name = toks[i].rsplit("/", 1)[-1].lower()
    if bin_name != "neomind":
        return None
    # Structural parse matching crates/neomind-cli-ops/src/dispatch/capability.rs.
    pos: list[str] = []
    seen_help = False
    seen_set_flag = False
    seen_snapshot_write_flag = False
    j = i + 1
    while j < len(toks):
        t = toks[j]
        if t == "--":
            pos.extend(x.lower() for x in toks[j + 1 :])
            break
        if t in ("--help", "-h"):
            seen_help = True
            j += 1
            continue
        if t == "--set" or t.startswith("--set="):
            seen_set_flag = True
        if t in ("-o", "--out", "--output", "--share-url") or t.startswith(("--out=", "--output=", "--share-url=")):
            seen_snapshot_write_flag = True
        if t.startswith("-"):
            if "=" not in t and t in _NEOMIND_VAL_FLAGS:
                j += 2
            else:
                j += 1
            continue
        pos.append(t.lower())
        j += 1
    if seen_help:
        return False
    if not pos:
        return False
    if pos[0] in _NEOMIND_TOPLEVEL_READONLY:
        return False
    if len(pos) < 2:
        return False
    domain, action = pos[0], pos[1]
    if domain == "extension" and action == "config":
        return seen_set_flag
    if domain == "dashboard" and action == "snapshot":
        return seen_snapshot_write_flag
    if domain == "device" and action in ("types", "drafts"):
        return len(pos) < 3 or pos[2] not in ("list", "get")
    ro_verbs = _NEOMIND_DOMAIN_READONLY_VERBS.get(domain)
    if ro_verbs is None:
        return action not in {"list", "get", "status", "search", "info", "stats", "logs", "help"}
    return action not in ro_verbs


def _tool_call_is_mutating_success(tc: dict) -> bool:
    if _tool_call_failed(tc):
        return False
    name = str(tc.get("name") or "").strip().lower()
    if not name:
        return False
    if name in _NON_SHELL_MUTATING_TOOLS or name.endswith(_MUTATING_TOOL_SUFFIXES):
        return True
    if name in ("memory", "skill"):
        args = _parse_args_dict(tc.get("arguments"))
        action = str(args.get("action") or "").strip().lower()
        ro_verbs = _NEOMIND_DOMAIN_READONLY_VERBS.get(name, set())
        return bool(action) and action not in ro_verbs
    if name == "shell":
        args = _parse_args_dict(tc.get("arguments"))
        cmd = str(args.get("command") or args.get("cmd") or (tc.get("arguments") if isinstance(tc.get("arguments"), str) else ""))
        if _SHELL_REDIR_RE.search(cmd) or _CURL_WRITE_RE.search(cmd) or _PY_WRITE_RE.search(cmd):
            return True
        segs = _split_unquoted_shell_segments(cmd)
        if not segs:
            return False
        for seg in segs:
            nm = _neomind_segment_is_mutating(seg)
            if nm is True:
                return True
            if nm is False:
                continue
            seg_str = " ".join(seg)
            if _SHELL_MUTATING_VERB_RE.search(seg_str):
                return True
    return False


def _extract_reply_field(tr: dict) -> str | None:
    for key in ("assistant_message", "response", "content", "assistant"):
        if key in tr:
            val = tr.get(key)
            if val is None:
                return None
            return val if isinstance(val, str) else str(val)
    return None


def _extract_tool_calls_field(tr: dict) -> list[dict] | None:
    for key in ("tool_calls", "tool_calls_stream", "tools"):
        if key in tr:
            val = tr.get(key)
            if val is None:
                return []
            return [tc for tc in val if isinstance(tc, dict)] if isinstance(val, list) else []
    return None


def _vision_image_tuple(tc: dict) -> tuple[str, ...]:
    args = _parse_args_dict(tc.get("arguments"))
    imgs = args.get("images")
    items: list[str] = []
    if isinstance(imgs, list):
        items = [str(x).strip() for x in imgs if str(x).strip()]
    else:
        for key in ("image", "path"):
            v = args.get(key)
            if isinstance(v, str) and v.strip():
                items = [v.strip()]
                break
    return tuple(sorted(set(items)))


def _vision_question(tc: dict) -> str:
    args = _parse_args_dict(tc.get("arguments"))
    q = str(args.get("question") or args.get("prompt") or "").strip().lower()
    return re.sub(r"\s+", " ", q)


def audit_turn_behavior(turn: dict) -> list[dict]:
    """Audit behavioral invariants for a single turn record."""
    if not isinstance(turn, dict):
        return []
    findings: list[dict] = []
    reply = _extract_reply_field(turn)
    ws_err = turn.get("ws_error") or turn.get("error")
    cancelled = bool(turn.get("cancelled"))
    tool_calls = _extract_tool_calls_field(turn)
    thinking = str(turn.get("thinking") or turn.get("thinking_stream") or "")

    # 1. turn_empty_reply
    if (
        isinstance(reply, str)
        and not reply.strip()
        and not ws_err
        and not cancelled
        and turn.get("generation_complete") is not False
    ):
        think_note = f" (thinking={len(thinking)} chars)" if len(thinking) >= 2000 else ""
        findings.append(
            {
                "kind": "turn_empty_reply",
                "severity": "error",
                "detail": f"completed turn produced an empty assistant reply{think_note}",
            }
        )

    # 2. turn_unverified_write_claim
    if tool_calls is not None and isinstance(reply, str) and reply.strip() and not ws_err and not cancelled:
        clean_prose = _INLINE_CODE_RE.sub(" ", _FENCE_BLOCK_RE.sub(" ", reply))
        clauses = [c.strip() for c in _CLAUSE_SPLIT_RE.split(clean_prose) if c.strip()]
        claimed_clause: str | None = None
        for clause in clauses:
            if _NEGATED_OR_NONFINAL_RE.search(clause):
                continue
            if _WRITE_CLAIM_ZH_RE.search(clause) or _WRITE_CLAIM_EN_RE.search(clause):
                claimed_clause = clause
                break
        if claimed_clause is not None and not any(_tool_call_is_mutating_success(tc) for tc in tool_calls):
            findings.append(
                {
                    "kind": "turn_unverified_write_claim",
                    "severity": "error",
                    "detail": f"reply claims completed write ({claimed_clause[:80]!r}) with 0 succeeded mutating tool calls",
                }
            )

    # 3. turn_vision_same_image_loop
    if tool_calls is not None:
        img_set_counts: Counter[tuple[str, ...]] = Counter()
        img_q_counts: Counter[tuple[tuple[str, ...], str]] = Counter()
        for tc in tool_calls:
            if str(tc.get("name") or "").strip().lower() != "vision":
                continue
            imgs = _vision_image_tuple(tc)
            if not imgs:
                continue
            img_set_counts[imgs] += 1
            q = _vision_question(tc)
            if q:
                img_q_counts[(imgs, q)] += 1
        flagged_img_sets: set[tuple[str, ...]] = set()
        for imgs, cnt in img_set_counts.items():
            if cnt >= 3:
                flagged_img_sets.add(imgs)
                findings.append(
                    {
                        "kind": "turn_vision_same_image_loop",
                        "severity": "error",
                        "detail": f"vision called {cnt}x in one turn on identical image set {list(imgs)}",
                    }
                )
        for (imgs, q), cnt in img_q_counts.items():
            if cnt >= 2 and imgs not in flagged_img_sets:
                flagged_img_sets.add(imgs)
                findings.append(
                    {
                        "kind": "turn_vision_same_image_loop",
                        "severity": "error",
                        "detail": f"vision called {cnt}x in one turn with identical image+question ({list(imgs)}, {q[:40]!r})",
                    }
                )

    # 4. turn_tool_error_repeat_streak
    if tool_calls is not None:
        prev_sig: tuple[str, str] | None = None
        streak = 0
        reported_streak = False
        for tc in tool_calls:
            if _tool_call_failed(tc):
                sig = (
                    str(tc.get("name") or "").strip(),
                    _canonical_args_json(tc.get("arguments")),
                )
                if sig == prev_sig:
                    streak += 1
                else:
                    prev_sig = sig
                    streak = 1
                    reported_streak = False
                if streak >= 3 and not reported_streak:
                    reported_streak = True
                    findings.append(
                        {
                            "kind": "turn_tool_error_repeat_streak",
                            "severity": "warn",
                            "detail": f"identical failing tool call repeated {streak}x consecutively ({sig[0]})",
                        }
                    )
            else:
                prev_sig = None
                streak = 0
                reported_streak = False

    # 5. turn_thinking_bloat_low_output
    if (
        len(thinking) >= 25000
        and isinstance(reply, str)
        and 0 < len(reply.strip()) < 80
        and tool_calls is not None
        and len(tool_calls) == 0
    ):
        findings.append(
            {
                "kind": "turn_thinking_bloat_low_output",
                "severity": "warn",
                "detail": f"thinking bloat ({len(thinking)} chars) with 0 tools and tiny reply ({len(reply.strip())} chars)",
            }
        )

    # 6. turn_reply_lang_leak (warning only): pure-Chinese prompt answered with EN preamble/heading
    user_text = str(turn.get("user") or "")
    if user_text and isinstance(reply, str) and reply.strip() and not ws_err and not cancelled:
        non_ws = len(re.sub(r"\s+", "", user_text))
        cjk_n = len(_CJK_CHAR_RE.findall(user_text))
        ascii_n = len(_ASCII_LETTER_RE.findall(user_text))
        if cjk_n >= 4 and (ascii_n / max(1, non_ws)) < 0.30:
            if m := _ZH_TURN_EN_LEAK_RE.match(reply.lstrip()):
                findings.append(
                    {
                        "kind": "turn_reply_lang_leak",
                        "severity": "warn",
                        "detail": f"Chinese user turn received English preamble/heading ({m.group(0)!r})",
                    }
                )

    return findings


def audit_turn_records(turn_records: Iterable[dict]) -> list[dict]:
    """Audit assistant replies and behavioral invariants across eval `turn_records`."""
    all_findings: list[dict] = []
    for i, tr in enumerate(turn_records or []):
        if not isinstance(tr, dict):
            continue
        reply = _extract_reply_field(tr)
        if isinstance(reply, str) and reply:
            for f in audit_reply_text(reply):
                all_findings.append({**f, "turn_index": i})
        for f in audit_turn_behavior(tr):
            all_findings.append({**f, "turn_index": i})
    return all_findings


def discover_local_log_files(max_files: int = 3) -> list[Path]:
    """Locate local NeoMind server log files matching `crates/neomind-cli/src/main.rs`."""
    home = Path.home()
    candidates: list[Path] = []
    env_data = os.environ.get("NEOMIND_DATA_DIR", "").strip()
    if env_data:
        candidates.append(Path(env_data) / "logs")
    candidates.extend([
        Path("data/logs"),
        home / "Library/Application Support/com.neomind.neomind/data/logs",
        home / ".local/share/com.neomind.neomind/data/logs",
        home / "Library/Application Support/com.neomind.neomind/logs",
        home / ".local/share/com.neomind.neomind/logs",
    ])
    found: list[Path] = []
    seen: set[Path] = set()
    for d in candidates:
        if not d.is_dir():
            continue
        for p in d.glob("neomind.log*"):
            if p.is_file():
                rp = p.resolve()
                if rp not in seen:
                    seen.add(rp)
                    found.append(p)
    found.sort(key=lambda p: p.stat().st_mtime, reverse=True)
    return found[: max(1, max_files)] if max_files > 0 else found
