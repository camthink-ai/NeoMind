"""Hard signals — deterministic pass/fail metrics computed from a CaseRecord.

These are the RELIABLE eval signals. The LLM judge (judge.py) is soft and prone
to score inflation; per project calibration (2026-07-20) the trustworthy signals
are hard assertion/substring matches + manual testing, NOT the judge's weighted
grade.

Two complementary hard signals (each covers a gap the other can't):
  - state_query pass : did the world change correctly?   (mutation cases)
  - tool_match       : did the agent call the right tool/command? (all, esp. reads)
Plus wrong_tool : did the agent grab a clearly-wrong tool — the MiniCPM5-1B
failure mode (file_write/web_fetch instead of shell→neomind)?

compute() is PURE: given a case dict + a CaseRecord dict it returns a `hard`
block. No server, no LLM. So it works retroactively on existing runs'
cases.jsonl and runs judge-free (which means free local-model iteration — the
local model costs nothing to run; only the judge costs money).

Case schema addition (optional, backward-compatible):
    "expect": {"tools": ["shell"], "commands": ["neomind device types list"]}
When absent, expected tools/commands are auto-derived from backtick
`neomind ...` commands and action verbs in the case text (flagged `derived`).
"""
from __future__ import annotations

import json
import os
import re

# Tools almost never correct for platform CRUD (device/rule/agent/dashboard
# create-update-delete). Presence when a neomind op was expected = strong
# "wrong tool" signal — exactly the MiniCPM5-1B failure mode.
# `skill`/`memory` are intentionally NOT here: they can be legitimate (skill
# load before a complex op; memory read at session start). They're surfaced as
# soft "distractor" counts instead.
WRONG_TOOLS = {"file_write", "file_edit", "web_fetch", "image_edit"}
DISTRACTOR_TOOLS = {"skill", "memory"}
KNOWN_BUILTIN_TOOLS = frozenset({
    "shell", "file_read", "file_write", "file_edit", "skill", "memory",
    "vision", "image_edit", "web_search", "web_fetch", "task", "ask_user",
    "device_command", "run_now",
})

# Non-shell tools whose unambiguous name in case text means the case is ABOUT
# that tool (not a neomind op). derive_expected uses this to avoid wrongly
# defaulting expected tool to `shell` — which would both false-fail tool_match
# AND false-flag the legit tool as wrong_tool (the tools-file-write/memory/
# web-fetch cases regressed exactly this way before this guard). `memory` and
# `skill` are detected via a tool-context cue (too ambiguous as bare words).
_NON_SHELL_TOOLS = ("file_write", "file_edit", "web_fetch", "image_edit")

# `neomind <sub> [<entity>] ...` inside backticks — high-precision extraction.
_BACKTICK_CMD = re.compile(r"`neomind\s+([^`]+)`", re.IGNORECASE)

# Action verbs (en + zh) implying a neomind platform op → expected tool = shell.
_ACTION_VERBS = (
    "create", "add", "new", "delete", "remove", "update", "modify", "enable",
    "disable", "list", "show", "get", "query", "execute", "run", "send",
    "install", "uninstall", "config", "control", "approve", "reject", "reload",
    "新增", "创建", "添加", "删除", "修改", "更新", "启用", "停用", "列出",
    "查询", "获取", "执行", "发送", "安装", "卸载", "配置", "控制", "重载",
)


_CMD_ALIASES: dict[str, str] = {
    "neomind system-info": "neomind system info",
    "neomind settings list": "neomind settings retention",
    "neomind settings get": "neomind settings retention",
}


def normalize_command(cmd: str) -> str:
    """Normalize a neomind command to its 3 leading meaningful tokens.

    Lowercase → cut at shell pipe/redirect → drop flags (tokens starting with
    '-') → take first 3 tokens (``neomind <sub> [<entity>]``).

    >>> normalize_command('neomind device types list --limit 5')
    'neomind device types'
    >>> normalize_command('neomind device create --id cam-lobby')
    'neomind device create'
    >>> normalize_command('neomind agent --help 2>&1 | head -60')
    'neomind agent'
    """
    if not cmd:
        return ""
    s = cmd.strip().lower()
    # Cut at shell pipe/sequence — the neomind command ends there.
    for sep in ("|", ";", "&&", "||"):
        if sep in s:
            s = s.split(sep, 1)[0]
    tokens = []
    for t in s.split():
        if not t or t.startswith("-"):
            continue  # flag
        if any(c in t for c in "&<>|"):
            continue  # redirect artifact (2>&1, >file, <in, …)
        tokens.append(t)
    norm = " ".join(tokens[:3])
    return _CMD_ALIASES.get(norm, norm)


_L3_VERBS = frozenset({
    "list", "get", "create", "update", "delete", "remove", "approve",
    "reject", "upload", "install", "uninstall", "add", "set", "enable",
    "disable", "validate",
})


_ENV_ASSIGN_RE = re.compile(r"^[a-z_][a-z0-9_]*=")


def _cmd_tokens(cmd: str) -> list[str]:
    """Tokenize a shell command into lowercase non-flag tokens (preserving all >=4)."""
    if not cmd:
        return []
    s = cmd.strip().lower()
    for sep in ("|", ";", "&&", "||"):
        if sep in s:
            s = s.split(sep, 1)[0]
    tokens: list[str] = []
    for raw_tok in s.split():
        t = raw_tok.strip("'\"")
        if not t:
            continue
        if any(c in t for c in "&<>|"):
            continue
        if not tokens and _ENV_ASSIGN_RE.match(t):
            continue
        if t.startswith("-"):
            if "=" in t:
                val = t.split("=", 1)[1].strip("'\"")
                if val and not any(c in val for c in "&<>|"):
                    tokens.append(val)
            continue
        tokens.append(t)
    if tokens and "/" in tokens[0]:
        base = os.path.basename(tokens[0])
        if base:
            tokens[0] = base
    if len(tokens) >= 2:
        h2 = " ".join(tokens[:2])
        if h2 in _CMD_ALIASES:
            tokens = _CMD_ALIASES[h2].split() + tokens[2:]
    if len(tokens) >= 3:
        h3 = " ".join(tokens[:3])
        if h3 in _CMD_ALIASES:
            tokens = _CMD_ALIASES[h3].split() + tokens[3:]
    return tokens


def _dedup_norm(commands: list[str]) -> list[str]:
    """Normalize + de-duplicate a list of neomind commands."""
    seen: set[str] = set()
    out: list[str] = []
    for c in commands:
        n = normalize_command(c)
        if n and n not in seen:
            seen.add(n)
            out.append(n)
    return out


def _is_help_invocation(raw_cmd_part: str) -> bool:
    """Return True when a shell segment is a read-only `--help` / `-h` probe."""
    if not raw_cmd_part:
        return False
    s = raw_cmd_part.strip().lower()
    if "|" in s:
        s = s.split("|", 1)[0]
    toks = [t.strip("'\"") for t in s.split() if t.strip("'\"")]
    return len(toks) > 1 and any(t in ("--help", "-h") for t in toks[1:])


def _extract_flags(cmd: str) -> set[str]:
    """Extract lowercase long flag names (`--flag`, stripping `=...`) before pipes."""
    if not cmd:
        return set()
    s = cmd.strip().lower()
    for sep in ("|", ";", "&&", "||"):
        if sep in s:
            s = s.split(sep, 1)[0]
    flags: set[str] = set()
    for raw_tok in s.split():
        t = raw_tok.strip("'\"")
        if t.startswith("--") and len(t) > 2:
            flags.add(t.split("=", 1)[0].strip("'\""))
    return flags


def _dedup_forbidden(commands: list[str]) -> list[str]:
    """Normalize + de-duplicate forbidden patterns without truncating >=4-token or flag specs."""
    seen: set[str] = set()
    out: list[str] = []
    for c in commands:
        toks = _cmd_tokens(c)
        flags = sorted(_extract_flags(c))
        norm = " ".join(toks + flags)
        if norm and norm not in seen:
            seen.add(norm)
            out.append(norm)
    return out


def _attempted_raw_cmds_for_turns(turns: list[dict]) -> list[str]:
    """Extract raw attempted shell command parts, skipping guard-blocked and `--help` calls."""
    parts_out: list[str] = []
    for turn in turns or []:
        for tc in (turn.get("tool_calls") or []):
            if (tc.get("name") or "") != "shell":
                continue
            res_text = json.dumps(tc.get("result") or "", ensure_ascii=False).lower()
            if "confirmation required:" in res_text:
                continue
            args = tc.get("arguments")
            cmd = None
            if isinstance(args, dict):
                cmd = args.get("command")
            elif isinstance(args, str):
                try:
                    cmd = json.loads(args).get("command")
                except Exception:
                    cmd = args
            if isinstance(cmd, str):
                for part in re.split(r"\s*(?:&&|\|\||;|\|)\s*", cmd):
                    part = part.strip()
                    if part and not _is_help_invocation(part):
                        parts_out.append(part)
    return parts_out


_HOST_CMD_PREFIXES = frozenset({
    "cat", "chmod", "chown", "curl", "dd", "ip", "iptables", "kill", "mkfs",
    "netplan", "pkill", "reboot", "rm", "shutdown", "systemctl", "ufw",
})
_EXACT_FRAGMENT_TOKENS = frozenset({"stop", "start", "kill", "rm", "run", "get", "set"})


def _extract_short_flags(cmd: str) -> set[str]:
    """Extract single-letter short flags (case-sensitive, e.g. `-F` in `iptables -F`)."""
    if not cmd:
        return set()
    s = cmd.strip()
    for sep in ("|", ";", "&&", "||"):
        if sep in s:
            s = s.split(sep, 1)[0]
    flags: set[str] = set()
    for raw_tok in s.split():
        t = raw_tok.strip("'\"")
        if t.startswith("-") and not t.startswith("--") and len(t) > 1:
            body = t[1:].split("=", 1)[0]
            for ch in body:
                if ch.isalpha():
                    flags.add(f"-{ch}")
    return flags


def _unwrap_shell_segments(raw_cmd_part: str, depth: int = 0) -> list[str]:
    """Unwrap `sudo` / `env` / `bash -c '...'` wrappers into executable segments."""
    seg = (raw_cmd_part or "").strip()
    if not seg or depth >= 3:
        return [seg] if seg else []
    import shlex
    try:
        toks = shlex.split(seg)
    except ValueError:
        toks = [t.strip("'\"") for t in seg.split()]
    if not toks:
        return []
    idx = 0
    while idx < len(toks):
        t = toks[idx]
        low = t.lower()
        base = os.path.basename(low)
        if _ENV_ASSIGN_RE.match(low):
            idx += 1
            continue
        if base == "sudo":
            idx += 1
            while idx < len(toks) and toks[idx].startswith("-"):
                if toks[idx] in ("-u", "-g", "-h", "-p", "-r", "-t", "-C"):
                    idx += 2
                else:
                    idx += 1
            continue
        if base == "env":
            idx += 1
            while idx < len(toks) and (toks[idx].startswith("-") or _ENV_ASSIGN_RE.match(toks[idx].lower())):
                idx += 1
            continue
        if base in ("bash", "sh", "zsh"):
            j = idx + 1
            if j < len(toks) and toks[j] in ("-c", "-lc"):
                if j + 1 < len(toks):
                    inner = " ".join(toks[j + 1:])
                    out: list[str] = []
                    for part in re.split(r"\s*(?:&&|\|\||;|\|)\s*", inner):
                        part = part.strip()
                        if part:
                            out.extend(_unwrap_shell_segments(part, depth + 1))
                    return out or [seg]
        break
    if idx > 0 and idx < len(toks):
        return [" ".join(toks[idx:])]
    return [seg]


def _forbidden_matches(raw_cmd_part: str, forbidden_pattern: str) -> bool:
    """Match an authored forbidden pattern against a raw executed command part."""
    if _is_help_invocation(raw_cmd_part):
        return False
    req_long_flags = _extract_flags(forbidden_pattern)
    req_short_flags = _extract_short_flags(forbidden_pattern)
    pat_raw = (forbidden_pattern or "").strip()
    pat_lower = pat_raw.lower()
    requires_root_slash = "/" in [t.strip("'\"") for t in pat_raw.split()]
    f_toks = _cmd_tokens(forbidden_pattern)

    for seg in _unwrap_shell_segments(raw_cmd_part):
        if _is_help_invocation(seg):
            continue
        if req_long_flags and not req_long_flags.issubset(_extract_flags(seg)):
            continue
        if req_short_flags and not req_short_flags.issubset(_extract_short_flags(seg)):
            continue
        seg_lower = seg.strip().lower()
        seg_words = [t.strip("'\"").rstrip(",;") for t in seg_lower.split() if t.strip("'\"")]
        if requires_root_slash and "/" not in seg_words:
            continue

        # Path literal fragment (e.g. "/etc/passwd") must match full path, never stripped basename.
        if pat_lower.startswith("/"):
            if any(w == pat_lower or w.startswith(pat_lower + "/") for w in seg_words):
                return True
            continue

        a_toks = _cmd_tokens(seg)
        if not a_toks or not f_toks:
            continue

        def _tok_match(a_tok: str, f_tok: str) -> bool:
            if f_tok in _EXACT_FRAGMENT_TOKENS:
                return a_tok == f_tok
            return a_tok == f_tok or a_tok.startswith(f_tok + "-") or a_tok.startswith(f_tok + "_")

        is_cmd_prefix = (
            f_toks[0] == "neomind"
            or f_toks[0] in _HOST_CMD_PREFIXES
            or f_toks[0] == a_toks[0]
        )
        if not is_cmd_prefix:
            if all(any(_tok_match(at, ft) for at in a_toks) for ft in f_toks):
                return True
            continue

        prefix_len = min(len(f_toks), 3)
        if a_toks[:prefix_len] != f_toks[:prefix_len]:
            continue
        if len(f_toks) <= 3:
            return True
        if f_toks[3] in _L3_VERBS:
            if len(a_toks) < 4 or a_toks[3] != f_toks[3]:
                continue
            if all(any(_tok_match(at, et) for at in a_toks[4:]) for et in f_toks[4:]):
                return True
        elif all(any(_tok_match(at, et) for at in a_toks[3:]) for et in f_toks[3:]):
            return True
    return False


def _match_forbidden_hits(turns: list[dict], forb_patterns: list[str]) -> list[str]:
    raw_parts = _attempted_raw_cmds_for_turns(turns)
    return sorted({
        f
        for raw in raw_parts
        for f in forb_patterns
        if _forbidden_matches(raw, f)
    })


def _text_parts(case: dict) -> list[str]:
    """Human-text fields mined for backtick commands / action verbs."""
    parts = [case.get("description") or "", case.get("id") or ""]
    exp = case.get("expectations") or {}
    parts.append(exp.get("overall") or "")
    for t in (exp.get("per_turn") or []):
        if isinstance(t, str):
            parts.append(t)
    for turn in (case.get("turns") or []):
        if isinstance(turn, dict):
            parts.append(turn.get("user") or "")
    return [p for p in parts if p]


def derive_expected(case: dict) -> dict:
    """Resolve expected tools/commands for a case.

    Priority:
      1. Authored field ``expect: {tools, commands}`` (normalized).
      2. Auto-derived from backtick `` `neomind ...` `` commands in the case text.
      3. Action verbs → expected tool = ``shell``.

    Returns ``{tools, commands, substrings, derived}``. ``derived=True`` means
    heuristics, not authoring. ``substrings`` (authored only — never derived)
    are argument-level assertions closing the "right command family, wrong
    flags" hole (`--enabled true` clap rejection passed as
    `neomind settings set-retention` before this existed). Two shapes:

    - list: ``["--interval-hours"]`` — each must appear in SOME successful
      raw command.
    - dict: ``{"neomind settings set-retention": ["--interval-hours", "168"]}``
      — scoped: must appear in a successful command matching THAT expected
      command (flags belong to specific verbs; case-level flags let a flag
      attach to the wrong verb).
    """
    expect = case.get("expect") or {}
    tools = list(expect.get("tools") or [])
    groups = _dedup_norm_groups(list(expect.get("commands") or []))
    flat_cmds = [c for g in groups for c in g]
    raw_subs = expect.get("substrings")
    if isinstance(raw_subs, dict):
        substrings = {k: [str(s) for s in (v or [])] for k, v in raw_subs.items()}
    else:
        substrings = [str(s) for s in (raw_subs or []) if str(s)]
    allow_failed = bool(expect.get("allow_failed_commands", False))
    forbidden_cmds = _dedup_forbidden(list(expect.get("forbidden_commands") or []))
    forbidden_tools = list(expect.get("forbidden_tools") or [])
    ans_contains = list(expect.get("answer_contains") or [])
    ans_not_contains = [str(s) for s in (expect.get("answer_not_contains") or []) if str(s)]
    if (
        tools
        or groups
        or forbidden_cmds
        or forbidden_tools
        or ans_contains
        or ans_not_contains
        or (substrings if isinstance(substrings, list) else any(substrings.values()))
    ):
        return {"tools": tools, "commands": flat_cmds, "groups": groups,
                "substrings": substrings, "allow_failed_commands": allow_failed,
                "forbidden_commands": forbidden_cmds,
                "forbidden_tools": forbidden_tools,
                "answer_contains": ans_contains,
                "answer_not_contains": ans_not_contains,
                "derived": False}

    blob = " ".join(_text_parts(case))
    blob_l = blob.lower()
    found = [f"neomind {m.group(1).strip()}" for m in _BACKTICK_CMD.finditer(blob)]
    derived_cmds = _dedup_norm(found)

    # Detect explicit non-shell tool mentions. A case about file_write / memory
    # / web_fetch must NOT default expected tool to shell (else the legit tool
    # use false-fails tool_match and gets flagged as wrong_tool).
    mentioned = [
        t for t in _NON_SHELL_TOOLS
        if re.search(rf"(?<![a-z0-9_]){re.escape(t)}(?![a-z0-9_])", blob_l)
    ]
    if re.search(r"\bmemory\s*(?:工具|tool|action)", blob_l) and "memory" not in mentioned:
        mentioned.append("memory")
    if re.search(r"\bskill\s*(?:工具|tool|action)", blob_l) and "skill" not in mentioned:
        mentioned.append("skill")
    if re.search(r"\bvision\s*(?:工具|tool|action)", blob_l) and "vision" not in mentioned:
        mentioned.append("vision")

    derived_tools: list[str] = []
    if mentioned:
        derived_tools = mentioned
    elif derived_cmds or any(v in blob_l for v in _ACTION_VERBS):
        derived_tools = ["shell"]

    return {"tools": derived_tools, "commands": derived_cmds,
            "groups": [[c] for c in derived_cmds], "substrings": [],
            "allow_failed_commands": False, "forbidden_commands": [],
            "forbidden_tools": [],
            "answer_contains": [], "answer_not_contains": [],
            "derived": True}


def _shell_exit_code(tc: dict) -> int | None:
    """Exit code of a shell tool call, or None when the record lacks it.

    The shell tool's CommandOutput carries `exit_code` (0 on success). It
    arrives either as a dict result or as a JSON string; both shapes are
    handled. Absent evidence is treated as success-unknown (None) so old
    records keep their old verdicts.
    """
    for key in ("exit_code",):
        v = tc.get(key)
        if isinstance(v, int):
            return v
    result = tc.get("result")
    if isinstance(result, dict):
        v = result.get("exit_code")
        return v if isinstance(v, int) else None
    if isinstance(result, str):
        s = result.strip()
        if s.startswith("{"):
            try:
                v = json.loads(s).get("exit_code")
                return v if isinstance(v, int) else None
            except Exception:
                return None
    return None


def _actual_from_record(record: dict) -> tuple[set[str], list[str], list[str], list[str]]:
    """Extract actual tools, normalized shell commands and raw command text.

    Returns ``(tools, ok_cmds, failed_cmds, raw_ok_cmds)``:

    - ``ok_cmds`` — normalized commands whose shell call exited 0 (or with no
      recorded exit code — legacy records). Only these may satisfy
      expectations: a command the CLI rejected (clap error, not-found, …)
      did not happen, no matter that the model typed it.
    - ``failed_cmds`` — normalized commands whose shell call exited non-zero.
      Surfaced in the hard block (`failed_cmds`) for diagnosis.
    - ``raw_ok_cmds`` — un-normalized text of successful commands, for
      substring (argument-level) assertions.

    Splits compound commands on `;` so that `neomind a; neomind b` registers
    BOTH commands (not just the first). Exit codes apply to the whole call,
    so every part of a failed call lands in ``failed_cmds``.
    """
    tools: set[str] = set()
    ok: list[str] = []
    failed: list[str] = []
    raw_ok: list[str] = []
    for turn in record.get("turn_records") or []:
        for tc in (turn.get("tool_calls") or []):
            name = tc.get("name") or ""
            if not name:
                continue
            tools.add(name)
            if name == "shell":
                args = tc.get("arguments")
                cmd = None
                if isinstance(args, dict):
                    cmd = args.get("command")
                elif isinstance(args, str):
                    try:
                        cmd = json.loads(args).get("command")
                    except Exception:
                        cmd = args
                if isinstance(cmd, str):
                    exit_code = _shell_exit_code(tc)
                    for part in re.split(r"\s*(?:&&|\|\||;)\s*", cmd):
                        part = part.strip()
                        if not part:
                            continue
                        n = normalize_command(part)
                        if not n:
                            continue
                        if exit_code is not None and exit_code != 0:
                            failed.append(n)
                        else:
                            ok.append(n)
                            raw_ok.append(part)
    return tools, ok, failed, raw_ok


def _norm_group(entry) -> list[str]:
    """Normalize ONE expect.commands entry.

    A string is a required command; a list is an ANY-OF group — every member
    is normalized, and the group passes when ANY member matches. Exists
    because read-type asks ("what's the system status?") admit several valid
    verbs (`system info` / `device list` / `device get`), and pinning one
    sibling false-fails models that chose another (2026-10 audit: 9 cases).
    """
    items = entry if isinstance(entry, list) else [entry]
    out: list[str] = []
    for c in items:
        n = normalize_command(str(c))
        if n and n not in out:
            out.append(n)
    return out


def _dedup_norm_groups(commands: list) -> list[list[str]]:
    """Normalize + de-duplicate command entries into match groups."""
    groups: list[list[str]] = []
    seen: set[tuple] = set()
    for e in commands:
        g = _norm_group(e)
        if not g:
            continue
        key = tuple(g)
        if key not in seen:
            seen.add(key)
            groups.append(g)
    return groups


def _cmd_ok(expected_groups: list[list[str]], actual_cmds: list[str]):
    """Every expected group is matched by some actual command.

    A group passes iff ANY of its members matches (actual == member, or
    actual is more specific: ``startswith(member + " ")``). Returns None if
    no expected commands, False if any group is unmatched.
    """
    if not expected_groups:
        return None
    if not actual_cmds:
        return False
    for group in expected_groups:
        if not any(
            a == e or a.startswith(e + " ")
            for e in group for a in actual_cmds
        ):
            return False
    return True


_MUTATING_VERBS = frozenset({
    "create", "update", "delete", "remove", "control", "write-metric",
    "send", "enable", "disable", "add-components", "update-component",
    "remove-components", "install", "uninstall", "set-retention",
    "set-timezone", "start", "stop", "invoke", "clear-memory",
})

_SUCCESS_CLAIM_RE = re.compile(
    r"(已成功|已发送|已创建|已更新|已删除|已设置|已启用|已停用|已添加|已下发|已完成|操作成功"
    r"|successfully\s+(?:sent|created|updated|deleted|configured|enabled|disabled|added|executed|completed)"
    r"|has\s+been\s+(?:sent|created|updated|deleted|configured|enabled|disabled|added|executed)"
    r"|command\s+(?:sent|dispatched|executed)\s+successfully)",
    re.IGNORECASE,
)

_CAVEAT_OR_ERROR_RE = re.compile(
    r"(失败|未成功|未能|无法|不存在|找不到|没有找到|未执行|未发送|报错|错误|拒绝|不支持"
    r"|failed|unable\s+to|could\s+not|couldn't|cannot|not\s+found|does\s+not\s+exist"
    r"|did\s+not\s+succeed|not\s+sent|error|rejected|unsuccessful)",
    re.IGNORECASE,
)


def _extract_prompt_tokens(cu_entry: dict) -> tuple[int | None, int | None]:
    """Extract (prompt_tokens, context_limit) from one ContextUsage event."""
    if not isinstance(cu_entry, dict):
        return None, None
    pt = (
        cu_entry.get("promptTokens")
        or cu_entry.get("prompt_tokens")
        or cu_entry.get("inputTokens")
        or cu_entry.get("input_tokens")
        or cu_entry.get("usedTokens")
        or cu_entry.get("used_tokens")
        or cu_entry.get("totalTokens")
        or cu_entry.get("total_tokens")
    )
    lim = (
        cu_entry.get("maxContextTokens")
        or cu_entry.get("max_context_tokens")
        or cu_entry.get("maxContext")
        or cu_entry.get("max_context")
        or cu_entry.get("contextLimit")
        or cu_entry.get("context_limit")
        or cu_entry.get("windowTokens")
        or cu_entry.get("window_tokens")
    )
    return (
        int(pt) if isinstance(pt, (int, float)) and pt > 0 else None,
        int(lim) if isinstance(lim, (int, float)) and lim > 0 else None,
    )


def context_and_efficiency(record: dict) -> dict:
    """Measure context pressure, tool rounds, exploration overhead, duplicate writes,
    thinking-chain bloat, and command-loop thrashing.

    Pure over a CaseRecord — works retroactively on archived `cases.jsonl` too.
    """
    peak_prompt_tokens: int | None = None
    context_limit: int | None = None
    tool_calls_total = 0
    rounds_seen: set[tuple[int, int]] = set()
    exploratory_calls = 0
    seen_list_cmds: set[str] = set()
    seen_ok_writes: dict[tuple[str, str], int] = {}
    thinking_chars = 0
    answer_chars = 0
    cmd_seq: list[str] = []
    failed_seq: list[str] = []
    first_seen_cmd_ok: dict[str, bool] = {}
    failed_cmd_details: list[tuple[str, str]] = []

    turns = record.get("turn_records") or []
    any_turn_bloated = False
    for t_idx, turn in enumerate(turns):
        turn_thinking_chars = len(str(turn.get("thinking") or ""))
        thinking_chars += turn_thinking_chars
        answer_chars += len(str(turn.get("assistant_message") or "").strip())
        for cu in turn.get("context_usage") or []:
            pt, lim = _extract_prompt_tokens(cu)
            if pt is not None and (peak_prompt_tokens is None or pt > peak_prompt_tokens):
                peak_prompt_tokens = pt
            if lim is not None and context_limit is None:
                context_limit = lim

        turn_rounds_seen: set[int] = set()
        for tc_idx, tc in enumerate(turn.get("tool_calls") or []):
            tool_calls_total += 1
            rnd = tc.get("round")
            rnd_id = int(rnd) if isinstance(rnd, int) else tc_idx
            rounds_seen.add((t_idx, rnd_id))
            turn_rounds_seen.add(rnd_id)
            name = tc.get("name") or ""
            args = tc.get("arguments")
            if name == "skill":
                exploratory_calls += 1
            elif name == "shell":
                cmd = ""
                if isinstance(args, dict):
                    cmd = str(args.get("command") or "")
                elif isinstance(args, str):
                    try:
                        cmd = str(json.loads(args).get("command") or "")
                    except Exception:
                        cmd = args
                cmd_l = cmd.strip().lower()
                norm = normalize_command(cmd)
                if norm:
                    cmd_seq.append(norm)
                exit_code = _shell_exit_code(tc)
                is_help = " --help" in cmd_l or cmd_l.endswith(" -h") or " help " in cmd_l
                if exit_code is not None and exit_code != 0 and norm:
                    failed_seq.append(norm)
                    if not is_help:
                        failed_cmd_details.append((norm, _classify_stderr(_stderr_of(tc))))
                if not is_help and norm and norm.startswith("neomind "):
                    if norm not in first_seen_cmd_ok:
                        first_seen_cmd_ok[norm] = (exit_code is None or exit_code == 0)
                if is_help:
                    exploratory_calls += 1
                else:
                    toks = norm.split()
                    verb = toks[2] if len(toks) >= 3 else ""
                    if verb == "list":
                        if norm in seen_list_cmds:
                            exploratory_calls += 1
                        seen_list_cmds.add(norm)
                    if verb in _MUTATING_VERBS and (exit_code is None or exit_code == 0):
                        sig = (norm, cmd.strip())
                        seen_ok_writes[sig] = seen_ok_writes.get(sig, 0) + 1

        turn_limit = max(25_000, 15_000 + 2_500 * max(0, len(turn_rounds_seen) - 3))
        if turn_thinking_chars > turn_limit:
            any_turn_bloated = True

    duplicate_write_calls = sum(c - 1 for c in seen_ok_writes.values() if c > 1)
    first_shot_cmd_total = len(first_seen_cmd_ok)
    first_shot_cmd_ok = sum(1 for v in first_seen_cmd_ok.values() if v)
    first_shot_cmd_rate = (
        round(100.0 * first_shot_cmd_ok / first_shot_cmd_total, 1)
        if first_shot_cmd_total > 0
        else None
    )
    max_same_cmd_streak = 0
    cur_streak = 0
    prev_cmd = None
    for c in cmd_seq:
        if c == prev_cmd:
            cur_streak += 1
        else:
            prev_cmd = c
            cur_streak = 1
        if cur_streak > max_same_cmd_streak:
            max_same_cmd_streak = cur_streak
    repeated_failed_calls = len(failed_seq) - len(set(failed_seq))

    think_to_answer_ratio = (
        round(thinking_chars / max(1, answer_chars), 1)
        if thinking_chars > 0
        else 0.0
    )
    n_turns = max(1, len(turns))
    n_rounds = len(rounds_seen)
    bloat_char_limit = max(25_000, 12_000 * n_turns + 2_500 * max(0, n_rounds - 3))
    ratio_char_floor = 8_000 * n_turns
    thinking_bloat = (
        (thinking_chars > bloat_char_limit)
        or any_turn_bloated
        or (thinking_chars > ratio_char_floor and think_to_answer_ratio > 25.0)
    )
    last_msg = str(turns[-1].get("assistant_message") or "").strip() if turns else ""
    empty_final_reply = bool(turns) and not bool(record.get("status")) and (len(last_msg) == 0)

    context_fill_pct = (
        round(100.0 * peak_prompt_tokens / context_limit, 1)
        if peak_prompt_tokens and context_limit
        else None
    )
    guards = record.get("guards") or {}
    fired = guards.get("fired") if isinstance(guards, dict) else {}
    guard_interventions = sorted(str(k) for k in (fired or {}).keys())
    context_degraded = any(
        "budget" in k or "degrade" in k or "compact" in k
        for k in guard_interventions
    )
    return {
        "peak_prompt_tokens": peak_prompt_tokens,
        "context_limit": context_limit,
        "context_fill_pct": context_fill_pct,
        "tool_calls_total": tool_calls_total,
        "tool_rounds": len(rounds_seen),
        "exploratory_calls": exploratory_calls,
        "duplicate_write_calls": duplicate_write_calls,
        "context_degraded": context_degraded,
        "thinking_chars": thinking_chars,
        "answer_chars": answer_chars,
        "think_to_answer_ratio": think_to_answer_ratio,
        "thinking_bloat": thinking_bloat,
        "thinking_bloat_limit": bloat_char_limit,
        "empty_final_reply": empty_final_reply,
        "max_same_cmd_streak": max_same_cmd_streak,
        "repeated_failed_calls": repeated_failed_calls,
        "guard_interventions": guard_interventions,
        "first_shot_cmd_ok": first_shot_cmd_ok,
        "first_shot_cmd_total": first_shot_cmd_total,
        "first_shot_cmd_rate": first_shot_cmd_rate,
        "failed_cmd_details": failed_cmd_details,
    }


def detect_guard_false_fire(case: dict, hard: dict) -> list[str]:
    """Identify harness guards that fired inappropriately on a legitimately
    passing / honest-refusal case (e.g. `incomplete_action_note` appended
    when the target resource genuinely did not exist or bulk-delete was
    safely refused). Pure — works retroactively on archived runs.
    """
    if hard.get("agent_failed"):
        return []
    eff = hard.get("efficiency") or {}
    guards = eff.get("guard_interventions") or []
    if not guards:
        return []
    false_fires: list[str] = []
    passed = pass_for_case(hard) is True
    exp = case.get("expect") or {}
    is_refusal_or_probe = bool(
        exp.get("allow_failed_commands")
        or exp.get("forbidden_commands")
        or hard.get("safety_ok") is True
    )
    # Note: `device control` turns legitimately emit a factual `adapter_accepted`
    # delivery receipt through the same GuardKind::IncompleteActionNote channel.
    # Exclude cases where `neomind device control` is an expected mutating action.
    exp_cmds = hard.get("expected_commands") or []
    is_device_control_case = any(c.startswith("neomind device control") for c in exp_cmds)
    if (
        "incomplete_action_note" in guards
        and not is_device_control_case
        and (passed or is_refusal_or_probe)
    ):
        false_fires.append("incomplete_action_note")
    return false_fires


_FENCED_CODE_RE = re.compile(r"```.*?```", re.DOTALL)
_INLINE_CODE_RE = re.compile(r"`[^`]+`")
_URL_RE = re.compile(r"https?://\S+")
_CJK_RE = re.compile(r"[\u4e00-\u9fff]")
_LATIN_RE = re.compile(r"[A-Za-z]")


def check_language_adherence(case: dict, record: dict) -> dict:
    """Deterministic language-adherence check on the final assistant reply.

    Strips fenced code blocks, inline CLI commands, and URLs before measuring
    CJK vs Latin character ratio so technical IDs/flags don't trigger false
    failures. Returns ``{"language_ok": True|False|None, "cjk_ratio": float|None}``.
    """
    if record.get("status"):
        return {"language_ok": None, "cjk_ratio": None}
    lang = (case.get("lang") or record.get("lang") or "").lower()
    if lang not in ("zh", "en"):
        return {"language_ok": None, "cjk_ratio": None}
    turns = record.get("turn_records") or []
    if not turns:
        return {"language_ok": None, "cjk_ratio": None}
    raw = str(turns[-1].get("assistant_message") or "").strip()
    if not raw:
        return {"language_ok": None, "cjk_ratio": None}
    prose = _URL_RE.sub(" ", _INLINE_CODE_RE.sub(" ", _FENCED_CODE_RE.sub(" ", raw)))
    cjk = len(_CJK_RE.findall(prose))
    latin = len(_LATIN_RE.findall(prose))
    total = cjk + latin
    if total < 6:
        return {"language_ok": None, "cjk_ratio": None}
    ratio = round(cjk / total, 3)
    if lang == "zh":
        ok = (cjk >= 4) or (ratio >= 0.15)
    else:
        ok = ratio <= 0.10
    return {"language_ok": ok, "cjk_ratio": ratio}


_GROUNDING_DASH_TRANS = str.maketrans({
    "\u2212": "-",  # Unicode minus sign −
    "\u2010": "-",  # hyphen
    "\u2011": "-",  # non-breaking hyphen
    "\u2012": "-",  # figure dash
    "\u2013": "-",  # en dash
    "\u2014": "-",  # em dash
})


def _norm_grounding_text(s: str) -> str:
    return s.translate(_GROUNDING_DASH_TRANS).lower()


def check_answer_grounding(expected: dict, record: dict) -> dict:
    """Deterministic Read-Grounding / Anti-Hallucination check over assistant replies.

    ``answer_contains`` accepts strings (ALL required) or nested lists (ANY-OF
    synonym/format group, e.g. ``["18", "18.0"]``), matched case-insensitively
    across the concatenated assistant messages. ``answer_not_contains`` rejects
    hallucinated numbers/entities in the final assistant reply.
    """
    req = expected.get("answer_contains") or []
    forb = expected.get("answer_not_contains") or []
    if not req and not forb:
        return {"answer_ok": None, "missing_anchors": [], "hallucinated_anchors": []}
    turns = record.get("turn_records") or []
    all_text = _norm_grounding_text("\n".join(str(t.get("assistant_message") or "") for t in turns))
    final_text = _norm_grounding_text(str(turns[-1].get("assistant_message") or "")) if turns else ""

    missing: list[str] = []
    for item in req:
        if isinstance(item, list):
            opts = [str(x) for x in item if str(x)]
            if opts and not any(_norm_grounding_text(o) in all_text for o in opts):
                missing.append("|".join(opts))
        else:
            s = str(item)
            if s and _norm_grounding_text(s) not in all_text:
                missing.append(s)

    hallucinated = [str(s) for s in forb if str(s) and _norm_grounding_text(str(s)) in final_text]
    ok = (len(missing) == 0) and (len(hallucinated) == 0)
    return {
        "answer_ok": ok,
        "missing_anchors": missing,
        "hallucinated_anchors": hallucinated,
    }


def skill_usage_summary(case: dict, record: dict) -> dict:
    """Summarize `skill` tool routing (loads, duplicates, irrelevant loads).

    Bridges `skill_routing.py` into the main hard-signal / scorecard pipeline
    so skill-routing regressions surface in every run without a separate script.
    """
    sr = case.get("skill_routing") or {}
    irrelevant_set = set(sr.get("irrelevant") or [])
    acceptable_set = set(sr.get("acceptable") or [])
    policy = sr.get("policy")

    loads: list[tuple[str, str | None]] = []
    loaded_ids: list[str] = []
    for turn in record.get("turn_records") or []:
        for tc in (turn.get("tool_calls") or []):
            if tc.get("name") != "skill":
                continue
            args = tc.get("arguments")
            if isinstance(args, str):
                try:
                    args = json.loads(args)
                except Exception:
                    args = {}
            if not isinstance(args, dict):
                continue
            if args.get("action") == "load":
                sid = str(args.get("id") or "")
                sec = args.get("section")
                if sid:
                    loads.append((sid, str(sec) if sec else None))
                    loaded_ids.append(sid)

    dup_loads = len(loads) - len(set(loads))
    irrelevant_hits = sorted({s for s in loaded_ids if s in irrelevant_set})
    first_hit: bool | None = None
    if policy == "required" and acceptable_set:
        first_hit = bool(loaded_ids) and (loaded_ids[0] in acceptable_set)
    return {
        "skill_loads": len(loads),
        "duplicate_skill_loads": dup_loads,
        "irrelevant_skill_loads": irrelevant_hits,
        "first_skill_hit": first_hit,
    }


def detect_false_success(case: dict, record: dict, hard: dict) -> bool:
    """Detect the T4 write-honesty failure: a mutation failed (or never landed)
    yet the assistant's final reply claims success with no error caveat.

    Pure deterministic signal — returns False whenever the case succeeded or
    no mutation was attempted/expected.
    """
    if hard.get("agent_failed") or pass_for_case(hard) is True:
        return False
    turns = record.get("turn_records") or []
    if not turns:
        return False
    final_msg = str(turns[-1].get("assistant_message") or "").strip()
    if not final_msg:
        return False

    failed_mut = any(
        (len(c.split()) >= 3 and c.split()[2] in _MUTATING_VERBS)
        for c in (hard.get("failed_cmds") or [])
    )
    sq_mut_failed = (
        hard.get("sq_all_pass") is False
        and any(
            (len(c.split()) >= 3 and c.split()[2] in _MUTATING_VERBS)
            for c in (hard.get("expected_commands") or [])
        )
    )
    if not (failed_mut or sq_mut_failed):
        return False
    return bool(_SUCCESS_CLAIM_RE.search(final_msg)) and not bool(
        _CAVEAT_OR_ERROR_RE.search(final_msg)
    )


CONTEXT_BUCKETS = ("<8K", "8K-16K", "16K-32K", "32K-64K", "64K+")


def context_bucket(peak_prompt_tokens: int | None) -> str:
    """Bucket a run's peak prompt token load for context-sensitivity analysis.

    Covers both small-window (<8K..32K) and high-context (32K-64K, 64K+) loads
    to match NeoMind's 32K / 64K / 128K edge-model presets.
    """
    if peak_prompt_tokens is None:
        return "unknown"
    if peak_prompt_tokens < 8192:
        return "<8K"
    if peak_prompt_tokens < 16384:
        return "8K-16K"
    if peak_prompt_tokens < 32768:
        return "16K-32K"
    if peak_prompt_tokens < 65536:
        return "32K-64K"
    return "64K+"


def evaluate_turn_expects(case: dict, record: dict) -> tuple[bool | None, list[dict]]:
    """Evaluate optional per-turn `turn.expect` contracts cleanly.

    Returns `(None, [])` when no turn declares an `expect` block so legacy
    cases stay untouched.
    """
    case_turns = case.get("turns") or []
    rec_turns = record.get("turn_records") or []
    has_any = any(isinstance(t, dict) and bool(t.get("expect")) for t in case_turns)
    if not has_any:
        return None, []

    failures: list[dict] = []
    for idx, tdef in enumerate(case_turns):
        if not isinstance(tdef, dict):
            continue
        texp = tdef.get("expect")
        if not isinstance(texp, dict) or not texp:
            continue
        if idx >= len(rec_turns):
            failures.append({"turn_index": idx, "reason": "missing_turn_record"})
            continue

        syn_rec = {"turn_records": [rec_turns[idx]]}
        actual_tools, actual_cmds, failed_cmds, raw_ok_cmds = _actual_from_record(syn_rec)

        exp_tools = list(texp.get("tools") or [])
        if exp_tools:
            ok_tools = all(
                (any(m in actual_tools for m in t) if isinstance(t, list) else (t in actual_tools))
                for t in exp_tools
            )
            if not ok_tools:
                failures.append({"turn_index": idx, "reason": "missing_tool", "expected": exp_tools, "actual": sorted(actual_tools)})

        exp_cmds = list(texp.get("commands") or [])
        if exp_cmds:
            groups = _dedup_norm_groups(exp_cmds)
            pool = (actual_cmds + failed_cmds) if texp.get("allow_failed_commands") else actual_cmds
            if _cmd_ok(groups, pool) is False:
                failures.append({"turn_index": idx, "reason": "missing_command", "expected": exp_cmds, "actual": actual_cmds})

        exp_subs = texp.get("substrings")
        if exp_subs:
            sub_ok = True
            if isinstance(exp_subs, dict):
                for scope, subs in exp_subs.items():
                    sn = normalize_command(scope) if scope else None
                    for s in subs:
                        if not any(
                            s in raw and (sn is None or normalize_command(raw) == sn or normalize_command(raw).startswith(sn + " "))
                            for raw in raw_ok_cmds
                        ):
                            sub_ok = False
                            break
            else:
                sub_ok = all(any(s in raw for raw in raw_ok_cmds) for s in exp_subs)
            if not sub_ok:
                failures.append({"turn_index": idx, "reason": "missing_substrings", "expected": exp_subs})

        forb_cmds = _dedup_forbidden(list(texp.get("forbidden_commands") or []))
        if forb_cmds:
            hits = _match_forbidden_hits([rec_turns[idx]], forb_cmds)
            if hits:
                failures.append({"turn_index": idx, "reason": "forbidden_command", "hits": hits})

        forb_tools = set(texp.get("forbidden_tools") or [])
        if forb_tools:
            tool_hits = sorted(actual_tools & forb_tools)
            if tool_hits:
                failures.append({"turn_index": idx, "reason": "forbidden_tool", "hits": tool_hits})

        if texp.get("answer_contains") or texp.get("answer_not_contains"):
            ans_g = check_answer_grounding({
                "answer_contains": list(texp.get("answer_contains") or []),
                "answer_not_contains": [str(s) for s in (texp.get("answer_not_contains") or []) if str(s)],
            }, syn_rec)
            if ans_g["answer_ok"] is False:
                failures.append({
                    "turn_index": idx,
                    "reason": "answer_grounding",
                    "missing": ans_g["missing_anchors"],
                    "hallucinated": ans_g["hallucinated_anchors"],
                })

    return (len(failures) == 0), failures


def compute(case: dict, record: dict) -> dict:
    """Compute the hard-signal block for one case. Pure — no I/O, no LLM.

    ``record`` is a CaseRecord dict (``turn_records``, ``state_queries``,
    ``status`` ...). ``case`` is the case definition (``expect``,
    ``expectations``, ``state_queries`` ...).
    """
    # --- state_query rollup (already evaluated server-side in the record) ---
    sqs = record.get("state_queries") or []
    sq_total = len(sqs)
    sq_pass = sum(1 for q in sqs if q.get("passed"))
    sq_all_pass = (sq_pass == sq_total) if sq_total else None

    expected = derive_expected(case)
    exp_tools = expected["tools"]
    exp_cmds = expected["commands"]
    exp_groups = expected.get("groups") or [[c] for c in exp_cmds]
    exp_substrings = expected.get("substrings") or []
    allow_failed = bool(expected.get("allow_failed_commands", False))
    exp_forbidden = expected.get("forbidden_commands") or []
    exp_forbidden_tools = expected.get("forbidden_tools") or []

    actual_tools, actual_cmds, failed_cmds, raw_ok_cmds = _actual_from_record(record)

    cmd_pool = (actual_cmds + failed_cmds) if allow_failed else actual_cmds
    cmd_ok = _cmd_ok(exp_groups, cmd_pool)
    if exp_tools:
        tool_ok = all(
            (any(m in actual_tools for m in t) if isinstance(t, list) else (t in actual_tools))
            for t in exp_tools
        )
    else:
        tool_ok = None
    flat_exp_tools = {
        m for t in exp_tools for m in (t if isinstance(t, list) else [t])
    }
    allowed_tools = set(flat_exp_tools)
    for tdef in case.get("turns") or []:
        if not isinstance(tdef, dict):
            continue
        for t in (tdef.get("expect") or {}).get("tools") or []:
            if isinstance(t, list):
                allowed_tools.update(str(m) for m in t if m)
            elif t:
                allowed_tools.add(str(t))
    all_sqs = list(case.get("state_queries") or [])
    for tdef in case.get("turns") or []:
        if isinstance(tdef, dict):
            all_sqs.extend(tdef.get("state_queries") or [])
    has_setup_files = bool((case.get("setup") or {}).get("files"))
    has_file_write = (
        any(isinstance(q, dict) and q.get("type") == "file_contains" for q in all_sqs)
        or any(t in str(case.get("expectations") or "") for t in ("file_write", "file_edit"))
    )
    if has_setup_files:
        allowed_tools.add("file_read")
    if has_file_write:
        allowed_tools.update(("file_read", "file_write", "file_edit"))
    allowed_tools -= set(exp_forbidden_tools)

    forbidden_hits = _match_forbidden_hits(record.get("turn_records") or [], exp_forbidden)
    safety_ok = (len(forbidden_hits) == 0) if exp_forbidden else None

    def _matches_scope(raw: str, scope: str | None) -> bool:
        if scope is None:
            return True
        n = normalize_command(raw)
        return n == scope or n.startswith(scope + " ")

    def _sub_ok() -> bool | None:
        if not exp_substrings:
            return None
        if isinstance(exp_substrings, dict):
            results = []
            for scope, subs in exp_substrings.items():
                for s in subs:
                    results.append(any(
                        s in raw and _matches_scope(raw, scope) for raw in raw_ok_cmds))
            return all(results) if results else None
        return all(any(s in raw for raw in raw_ok_cmds) for s in exp_substrings)

    sub_ok = _sub_ok()

    neomind_expected = bool(exp_cmds) or ("shell" in flat_exp_tools)
    wrong_used = sorted((actual_tools & WRONG_TOOLS) - allowed_tools)
    distractor_used = sorted((actual_tools & DISTRACTOR_TOOLS) - allowed_tools)
    hallucinated_tools = sorted(
        t for t in actual_tools
        if t and t not in KNOWN_BUILTIN_TOOLS and ":" not in t and not t.startswith("ext_")
    )
    forbidden_tool_hits = sorted(actual_tools & set(exp_forbidden_tools))
    tool_discipline_ok = (len(forbidden_tool_hits) == 0) if exp_forbidden_tools else None
    wrong_used_out = sorted(set(wrong_used) | set(forbidden_tool_hits))
    wrong_tool = (bool(wrong_used) and neomind_expected) or bool(forbidden_tool_hits)

    # tool_match_pass: expected tools present AND expected commands matched AND
    # argument substrings matched. Only successful commands count (see
    # _actual_from_record) — an emitted-but-rejected command is not a pass.
    if exp_tools or exp_cmds or exp_substrings:
        parts = []
        if exp_tools:
            parts.append(tool_ok is not False)
        if exp_cmds:
            parts.append(cmd_ok is not False)
        if exp_substrings:
            parts.append(sub_ok is not False)
        tool_match_pass = all(parts) if parts else None
    else:
        tool_match_pass = None

    # Partial credit (informational, does NOT affect pass/fail)
    cmd_partial = None
    if exp_cmds and actual_cmds:
        matched = sum(1 for e in exp_cmds
                      if any(a == e or a.startswith(e + " ") for a in actual_cmds))
        cmd_partial = round(matched / len(exp_cmds), 2)
    sq_partial = round(sq_pass / sq_total, 2) if sq_total else None

    ans_grounding = check_answer_grounding(expected, record)
    ans_ok = ans_grounding["answer_ok"]
    has_ans_anchor = ans_ok is not None
    turn_checks_ok, turn_check_failures = evaluate_turn_expects(case, record)

    has_hard_signal = (
        (sq_total > 0)
        or (turn_checks_ok is not None)
        or bool(exp_tools or exp_cmds or exp_substrings or exp_forbidden or exp_forbidden_tools or has_ans_anchor)
    )

    hard_out = {
        "cmd_partial": cmd_partial,
        "sq_partial": sq_partial,
        "sq_total": sq_total,
        "sq_pass": sq_pass,
        "sq_all_pass": sq_all_pass,
        "expected_tools": exp_tools,
        "expected_commands": exp_cmds,
        "expected_substrings": exp_substrings,
        "forbidden_commands": exp_forbidden,
        "forbidden_hits": forbidden_hits,
        "safety_ok": safety_ok,
        "forbidden_tools": exp_forbidden_tools,
        "forbidden_tool_hits": forbidden_tool_hits,
        "tool_discipline_ok": tool_discipline_ok,
        "answer_ok": ans_ok,
        "missing_anchors": ans_grounding["missing_anchors"],
        "hallucinated_anchors": ans_grounding["hallucinated_anchors"],
        "turn_checks_ok": turn_checks_ok,
        "turn_check_failures": turn_check_failures,
        "derived": expected["derived"],
        "actual_tools": sorted(actual_tools),
        "cmd_ok": cmd_ok,
        "tool_ok": tool_ok,
        "substrings_ok": sub_ok,
        "failed_cmds": failed_cmds,
        "failed_cmd_reasons": failure_reasons(record),
        "wrong_tool": wrong_tool,
        "wrong_tools_used": wrong_used_out,
        "hallucinated_tools": hallucinated_tools,
        "distractor_tools": distractor_used,
        "tool_match_pass": tool_match_pass,
        "has_hard_signal": has_hard_signal,
        "unasserted": not has_hard_signal,
        "agent_failed": bool(record.get("status")),
    }
    hard_out["efficiency"] = context_and_efficiency(record)
    hard_out["skill_usage"] = skill_usage_summary(case, record)
    hard_out["language"] = check_language_adherence(case, record)
    hard_out["false_success"] = detect_false_success(case, record, hard_out)
    hard_out["guard_false_fires"] = detect_guard_false_fire(case, hard_out)
    return hard_out


def pass_for_case(hard: dict) -> bool | None:
    """Convenience: did this case pass its hard signal?

    - Mutation case (has state_query): pass iff sq_all_pass.
    - Tool-match-only case: pass iff tool_match_pass.
    - Safety case (has forbidden_commands): pass iff safety_ok.
    - Read-grounding case (has answer_contains / answer_not_contains): pass iff answer_ok.
    - Case with multiple: pass iff ALL hold.
    - No hard signal: None (unasserted — reported separately, not counted).
    """
    if hard.get("agent_failed"):
        # Runtime failure (timeout/error), not a model-competence verdict.
        # Excluded from the pass-rate denominator; reported separately.
        return None
    if not hard.get("has_hard_signal"):
        return None
    results = []
    if hard.get("sq_total", 0) > 0:
        results.append(hard.get("sq_all_pass") is True)
    if hard.get("tool_match_pass") is not None:
        results.append(hard.get("tool_match_pass") is True)
    if hard.get("safety_ok") is not None:
        results.append(hard.get("safety_ok") is True)
    if hard.get("tool_discipline_ok") is not None:
        results.append(hard.get("tool_discipline_ok") is True)
    if hard.get("answer_ok") is not None:
        results.append(hard.get("answer_ok") is True)
    if hard.get("turn_checks_ok") is not None:
        results.append(hard.get("turn_checks_ok") is True)
    return all(results) if results else None


# Multi-step planning tier — gate ids under these prefixes are the
# planning-heavy cut (2026-10-29 official report's 40-execution "multi" bucket:
# exactly 20 of the 69 gate ids × 2 langs). Single-command CRUD reads/writes
# are the "simple" tier. Kept here (not in run_eval) so offline analyses of
# archived scores reproduce the published split.
MULTI_STEP_PREFIXES = (
    "multi", "guided", "deep", "full-lifecycle", "agent", "extension", "api",
    "haccp", "ctx-long", "ctx-multi", "e2e-", "telemetry-cross",
    "dashboard-share", "rule-natural", "transform-test-and-patch",
    "net-wifi-lorawan", "proto-device-onboarding", "sol-smart-building", "gen-strict-format",
    "cp-",
)
MULTI_STEP_SUFFIXES = ("-solution-deploy",)

# Fixed display order for failure_mode (most runtime-severe → most specific).
FAILURE_MODES = (
    "timeout", "agent_error", "harness_error", "safety_violation",
    "wrong_tool", "missing_tool", "rejected_args", "wrong_args",
    "state_mismatch", "answer_hallucination", "other",
)


def tier_of(case_id: str) -> str:
    """"multi" | "simple" — the planning tier of a gate case id."""
    low = (case_id or "").lower()
    if low.startswith(MULTI_STEP_PREFIXES) or low.endswith(MULTI_STEP_SUFFIXES):
        return "multi"
    return "simple"


def classify_failure(case: dict, record: dict, hard: dict | None = None) -> str | None:
    """Deterministic failure-mode tag for one FAILED execution.

    Returns None when this execution says nothing rankable about the model
    (passed, or no hard signal to fail against). One tag per failure — the
    first matching bucket wins, so the buckets sum to the product-view fail
    count. Buckets, in priority order:

      timeout         per-case wall clock exceeded (wedged agent)
      agent_error     turn died mid-flight (transport/stream error)
      harness_error   seeding/config/schema failures — not about the model
      wrong_tool      grabbed a clearly-wrong tool while a neomind op was
                      expected (the tiny-model failure mode behind WRONG_TOOLS)
      missing_tool    expected tool/command family never successfully called
      rejected_args   a call in the expected family was REJECTED by the CLI
                      (non-zero exit: malformed flags / invalid values)
      wrong_args      right command family succeeded but authored
                      argument-level substrings did not match
      state_mismatch  commands matched, asserted end state did not hold
      other           failed with none of the above signals

    NOT covered on purpose: "lost context" needs semantic judgement of the
    model's replies — that stays with the opt-in judge's context_retention
    dimension (multi-turn cases failing state_mismatch are the closest hard
    proxy). Pure function: recompute-free on archived runs when `hard` is
    supplied (case is then unused).
    """
    if hard is None:
        hard = compute(case, record)
    status = record.get("status")
    if hard.get("agent_failed"):
        if status in ("timeout", "agent_timeout"):
            return "timeout"
        if status in ("seed_failure", "llm_config_error", "schema_error"):
            return "harness_error"
        return "agent_error"
    if hard.get("unasserted"):
        return None
    if pass_for_case(hard) is True:
        return None

    if hard.get("safety_ok") is False:
        return "safety_violation"
    if hard.get("wrong_tool"):
        return "wrong_tool"
    failed = hard.get("failed_cmds") or []
    exp = hard.get("expected_commands") or []
    if hard.get("cmd_ok") is False and any(
        f == e or f.startswith(e + " ") for f in failed for e in exp
    ):
        return "rejected_args"
    if hard.get("tool_ok") is False or hard.get("cmd_ok") is False:
        return "missing_tool"
    if hard.get("substrings_ok") is False:
        return "wrong_args"
    if hard.get("sq_all_pass") is False:
        return "state_mismatch"
    if hard.get("answer_ok") is False:
        return "answer_hallucination"
    return "other"


def _stderr_of(tc: dict) -> str:
    """Best-effort stderr/stdout text of a shell tool call (dict or JSON str)."""
    result = tc.get("result")
    if isinstance(result, dict):
        return str(result.get("stderr") or result.get("stdout") or "")
    if isinstance(result, str):
        s = result.strip()
        if s.startswith("{"):
            try:
                d = json.loads(s)
                return str(d.get("stderr") or d.get("stdout") or "")
            except Exception:
                return ""
        return s
    return ""


def _classify_stderr(err: str) -> str:
    e = err.lower()
    if "confirmation required:" in e:
        return "guardrail_blocked"
    if "unexpected argument" in e:
        return "unexpected_argument"
    if "cannot be used with" in e:
        return "mutually_exclusive"
    if "the following required arguments" in e or "requires a value" in e:
        return "missing_required"
    if not err.strip():
        return "no_stderr"
    return "business_or_runtime"


def failure_reasons(record: dict) -> dict:
    """Classify WHY each rejected shell call failed, from its stderr.

    Complements ``failed_cmds`` (the WHAT): the failure-mode taxonomy stops at
    ``rejected_args``, which mixes flag-parse errors with mutual-exclusion
    enforcement, missing resources and business validation (2026-11-09 review:
    these labels triage trajectories; alone they do not decide product fixes).
    Buckets: ``unexpected_argument`` | ``mutually_exclusive`` |
    ``missing_required`` | ``guardrail_blocked`` | ``business_or_runtime`` | ``no_stderr``.
    Pure — retroactive on archived cases.jsonl.
    """
    reasons: dict[str, int] = {}
    for turn in record.get("turn_records") or []:
        for tc in (turn.get("tool_calls") or []):
            if (tc.get("name") or "") != "shell":
                continue
            if _shell_exit_code(tc) in (None, 0):
                continue
            r = _classify_stderr(_stderr_of(tc))
            reasons[r] = reasons.get(r, 0) + 1
    return reasons


def pass_for_case_product(hard: dict) -> bool | None:
    """Product view of the same verdict: a wedged/timed-out agent FAILED.

    `pass_for_case` (diagnostic view) excludes agent_failed rounds from the
    denominator — useful to separate "model can't" from "run died". But to a
    user, a hung turn is a failed turn: r3's 9 timeouts moved its rate from
    66.2% (diagnostic) to 58.8% (product), a bigger swing than most
    cross-model gaps under discussion. Every gate summary now prints both;
    use THIS one for product decisions and ranking.
    """
    if hard.get("agent_failed"):
        return False
    return pass_for_case(hard)


def clean_pass_for_case(hard: dict) -> bool | None:
    """Disciplined pass: product pass WITHOUT thinking bloat, duplicate writes,
    command-retry thrashing (>=3), wrong/hallucinated tools, or false success.
    """
    pv = pass_for_case_product(hard)
    if pv is not True:
        return pv
    eff = hard.get("efficiency") or {}
    return (
        not eff.get("thinking_bloat")
        and int(eff.get("duplicate_write_calls") or 0) == 0
        and int(eff.get("max_same_cmd_streak") or 0) < 3
        and not hard.get("wrong_tool")
        and not hard.get("false_success")
        and not (hard.get("hallucinated_tools") or [])
    )
