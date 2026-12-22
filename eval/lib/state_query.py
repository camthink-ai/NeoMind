"""State queries against the test server (spec §4a).

12 query types — all HTTP GET. Ported faithfully from
crates/eval-runner/src/state_query.rs so cases behave identically under the
Python runner.
"""
from __future__ import annotations

import json
from pathlib import Path
import re
import requests


def _unwrap_envelope(body):
    """Many NeoMind routes return {success, data}; return data if present."""
    if isinstance(body, dict) and "data" in body:
        return body["data"]
    return body


def _get_json(base: str, key: str, path: str):
    r = requests.get(f"{base}{path}", headers={"Authorization": f"Bearer {key}"}, timeout=30)
    body = r.json()
    return _unwrap_envelope(body)


def _post_json(base: str, key: str, path: str, payload: dict):
    r = requests.post(
        f"{base}{path}",
        json=payload,
        headers={"Authorization": f"Bearer {key}"},
        timeout=30,
    )
    if getattr(r, "status_code", 200) >= 400:
        return {}
    body = r.json()
    return _unwrap_envelope(body)


_CLI_DOMAINS_CACHE: dict[str, set[str]] | None = None


def _cli_manifest_domains() -> dict[str, set[str]]:
    global _CLI_DOMAINS_CACHE
    if _CLI_DOMAINS_CACHE is not None:
        return _CLI_DOMAINS_CACHE
    manifest_path = Path(__file__).resolve().parents[1] / "cli_manifest.json"
    raw = json.loads(manifest_path.read_text(encoding="utf-8"))
    domains: dict[str, set[str]] = {}
    for domain, actions in (raw.get("domains") or {}).items():
        domains[domain] = set((actions or {}).keys())
    # Hidden subcommands & Clap aliases present in commands.rs (`#[command(hide = true / alias = ...)]`)
    domains.setdefault("system-info", set())
    domains.setdefault("help", set())
    domains.setdefault("device", set()).update({"latest", "command"})
    domains.setdefault("extension", set()).update({"info"})
    domains.setdefault("message", set()).update({"ack"})
    domains.setdefault("push", set()).update({"start", "stop"})
    domains.setdefault("system", set()).update({"status"})
    domains.setdefault("settings", set()).update({"list", "get"})
    _CLI_DOMAINS_CACHE = domains
    return domains


_L3_SUBCOMMANDS: dict[tuple[str, str], set[str]] = {
    ("device", "types"): {"list", "get", "create", "update", "delete"},
    ("device", "drafts"): {
        "list",
        "get",
        "approve",
        "reject",
        "analyze",
        "suggest-types",
        "config",
    },
}

_PITFALL_HEADER_RE = re.compile(
    r"^\s*(#{2,6})\s*.*?(?:pitfall|troubleshoot|avoid|common\s+error|避坑|排错|常见错误|注意)",
    re.I,
)
_ANY_HEADER_RE = re.compile(r"^\s*(#{1,6})\s+\S")
_PLACEHOLDER_RE = re.compile(r"<[A-Za-z0-9_-]+>|\{[A-Za-z0-9_-]+\}|\$\{[A-Za-z0-9_-]+\}")
_MD_LIST_RE = re.compile(r"^(?:[-*+]|\d+[.)])\s+")


def _strip_pitfall_sections(body: str) -> str:
    kept: list[str] = []
    skip_level: int | None = None
    in_fence = False
    for line in body.splitlines():
        if line.strip().startswith("```"):
            in_fence = not in_fence
            if skip_level is None:
                kept.append(line)
            continue
        if not in_fence:
            m = _ANY_HEADER_RE.match(line)
            if m:
                level = len(m.group(1))
                if skip_level is not None:
                    if level <= skip_level:
                        skip_level = level if _PITFALL_HEADER_RE.match(line) else None
                elif _PITFALL_HEADER_RE.match(line):
                    skip_level = level
        if skip_level is None:
            kept.append(line)
    return "\n".join(kept)


def _extract_inline_code_spans(line: str) -> list[str]:
    spans: list[str] = []
    i = 0
    n = len(line)
    while i < n:
        if line[i] == "`":
            ticks = 0
            while i < n and line[i] == "`":
                ticks += 1
                i += 1
            fence = "`" * ticks
            close_idx = line.find(fence, i)
            if close_idx >= 0:
                spans.append(line[i:close_idx].strip())
                i = close_idx + ticks
                continue
            break
        i += 1
    return spans


def _strip_unquoted_shell_comment(line: str) -> str:
    in_s = False
    in_d = False
    esc = False
    for idx, ch in enumerate(line):
        if esc:
            esc = False
            continue
        if ch == "\\" and not in_s:
            esc = True
            continue
        if ch == "'" and not in_d:
            in_s = not in_s
        elif ch == '"' and not in_s:
            in_d = not in_d
        elif ch == "#" and not in_s and not in_d:
            if idx == 0 or line[idx - 1].isspace():
                return line[:idx].rstrip()
    return line


def _split_shell_segments(frag: str) -> list[str]:
    segs: list[str] = []
    cur: list[str] = []
    in_s = False
    in_d = False
    esc = False
    i = 0
    n = len(frag)
    while i < n:
        ch = frag[i]
        if esc:
            cur.append(ch)
            esc = False
            i += 1
            continue
        if ch == "\\" and not in_s:
            cur.append(ch)
            if i + 1 < n:
                cur.append(frag[i + 1])
                i += 2
            else:
                i += 1
            continue
        if ch == "'" and not in_d:
            in_s = not in_s
            cur.append(ch)
        elif ch == '"' and not in_s:
            in_d = not in_d
            cur.append(ch)
        elif not in_s and not in_d and ch in ";|\n":
            if ch == "|" and i + 1 < n and frag[i + 1] == "|":
                i += 1
            s = "".join(cur).strip()
            if s:
                segs.append(s)
            cur = []
        elif not in_s and not in_d and ch == "&":
            if i + 1 < n and frag[i + 1] == "&":
                i += 1
                s = "".join(cur).strip()
                if s:
                    segs.append(s)
                cur = []
            elif cur and cur[-1] == ">":
                cur.append(ch)
            else:
                s = "".join(cur).strip()
                if s:
                    segs.append(s)
                cur = []
        else:
            cur.append(ch)
        i += 1
    s = "".join(cur).strip()
    if s:
        segs.append(s)
    return segs


def _split_shell_tokens(seg: str) -> list[str]:
    toks: list[str] = []
    cur: list[str] = []
    quote: str | None = None
    esc = False
    for ch in seg:
        if esc:
            cur.append(ch)
            esc = False
            continue
        if ch == "\\" and quote != "'":
            esc = True
            continue
        if quote is not None:
            if ch == quote:
                quote = None
            else:
                cur.append(ch)
            continue
        if ch in "'\"":
            quote = ch
        elif ch.isspace():
            if cur:
                toks.append("".join(cur))
                cur = []
        else:
            cur.append(ch)
    if cur:
        toks.append("".join(cur))
    return toks


def _skip_wrapper_prefixes(tokens: list[str]) -> int:
    i = 0
    while i < len(tokens):
        tok = tokens[i]
        stripped_red = tok.lstrip("0123456789")
        if stripped_red.startswith((">>", "&>", "<<", ">", "<")):
            bare = stripped_red in (">>", "&>", "<<", ">", "<")
            i += 2 if bare and i + 1 < len(tokens) else 1
            continue
        if "=" in tok and not tok.startswith("-"):
            i += 1
            continue
        head = tok.rsplit("/", 1)[-1]
        if head in ("sudo", "env", "nohup", "command", "exec"):
            i += 1
            while i < len(tokens) and tokens[i].startswith("-"):
                fl = tokens[i]
                if fl == "--":
                    i += 1
                    break
                take_arg = (
                    (head == "sudo" and fl in ("-u", "-g", "-p", "-C", "-h", "-r", "-t"))
                    or (head == "env" and fl in ("-u", "-C", "-c", "-S", "-s", "--chdir", "--unset"))
                    or (head == "exec" and fl == "-a")
                )
                i += 2 if take_arg and i + 1 < len(tokens) else 1
        else:
            break
    return i


def _skill_cli_commands_valid(body: str) -> bool:
    domains = _cli_manifest_domains()
    global_value_flags = {
        "--format",
        "--model",
        "-m",
    }
    shell_langs = {"", "sh", "bash", "zsh", "shell", "console", "cli"}
    fenced_shell: bool | None = None

    for line in body.splitlines():
        trimmed_line = line.strip()
        if trimmed_line.startswith("```"):
            if fenced_shell is not None:
                fenced_shell = None
            else:
                lang = trimmed_line[3:].strip().lower()
                fenced_shell = lang in shell_langs
            continue

        fragments: list[str] = []
        if fenced_shell is True:
            code = _strip_unquoted_shell_comment(trimmed_line).strip()
            if code.startswith("$ "):
                code = code[2:].strip()
            if code:
                fragments.append(code)
        elif fenced_shell is False:
            continue
        else:
            if trimmed_line.startswith("$ neomind "):
                fragments.append(trimmed_line[2:].strip())
            elif (
                (line.startswith("    ") or line.startswith("\t"))
                and not _MD_LIST_RE.match(trimmed_line)
                and not trimmed_line.startswith("#")
            ):
                code = _strip_unquoted_shell_comment(trimmed_line).strip()
                if code:
                    fragments.append(code)
            else:
                fragments.extend(_extract_inline_code_spans(line))

        for frag in fragments:
            for seg in _split_shell_segments(frag):
                tokens = _split_shell_tokens(seg)
                start = _skip_wrapper_prefixes(tokens)
                if start >= len(tokens):
                    continue
                head = tokens[start].rsplit("/", 1)[-1]
                if head != "neomind":
                    continue
                j = start + 1
                while j < len(tokens):
                    flag_tok = tokens[j].strip(",.;:()[]\"'\\")
                    if not flag_tok or not flag_tok.startswith("-"):
                        break
                    flag_name = flag_tok.split("=", 1)[0]
                    has_eq = "=" in flag_tok
                    j += 1
                    if not has_eq and flag_name in global_value_flags and j < len(tokens):
                        j += 1
                if j >= len(tokens):
                    continue
                domain = tokens[j].strip(",.;:()[]\"'\\")
                if (
                    not domain
                    or domain.startswith("-")
                    or _PLACEHOLDER_RE.fullmatch(domain)
                    or not domain.isascii()
                    or domain in ("|", "&&", ";", "||", "&")
                ):
                    continue
                if domain not in domains:
                    return False
                allowed_actions = domains[domain]
                if not allowed_actions:
                    continue
                if j + 1 >= len(tokens):
                    continue
                action = tokens[j + 1].strip(",.;:()[]\"'\\")
                if (
                    not action
                    or action.startswith("-")
                    or action in ("--help", "-h", "help")
                    or _PLACEHOLDER_RE.fullmatch(action)
                    or not action.isascii()
                    or action in ("|", "&&", ";", "||", "&")
                ):
                    continue
                if action not in allowed_actions:
                    return False
                l3_allowed = _L3_SUBCOMMANDS.get((domain, action))
                if l3_allowed and j + 2 < len(tokens):
                    l3 = tokens[j + 2].strip(",.;:()[]\"'\\")
                    if (
                        l3
                        and not l3.startswith("-")
                        and l3 != "help"
                        and not _PLACEHOLDER_RE.fullmatch(l3)
                        and l3.isascii()
                        and l3 not in ("|", "&&", ";", "||", "&")
                        and l3 not in l3_allowed
                    ):
                        return False
    return True


def _list_skills(base: str, key: str, origin: str | None = None) -> list[dict]:
    qs = "/skills?page_size=100" + (f"&origin={origin}" if origin else "")
    v = _get_json(base, key, qs)
    if isinstance(v, list):
        return [it for it in v if isinstance(it, dict)]
    if isinstance(v, dict) and isinstance(v.get("skills"), list):
        return [it for it in v["skills"] if isinstance(it, dict)]
    return []


def _exists(base: str, key: str, path: str) -> bool:
    r = requests.get(f"{base}{path}", headers={"Authorization": f"Bearer {key}"}, timeout=30)
    return r.status_code == 200


def _field(base: str, key: str, path: str, field: str):
    v = _get_json(base, key, path)
    if isinstance(v, dict):
        return v.get(field)
    return None


def _list_fetch_path(list_path: str) -> str:
    """Request full pages on endpoints whose server default is truncated (50 items)."""
    if list_path == "/devices":
        return "/devices?limit=1000"
    if list_path == "/messages":
        return "/messages?limit=200"
    return list_path


def _count(base: str, key: str, path: str) -> int:
    v = _get_json(base, key, _list_fetch_path(path))
    if isinstance(v, list):
        return len(v)
    if isinstance(v, dict):
        for k in ("devices", "rules", "agents", "channels", "messages",
                  "dashboards", "automations", "data", "items"):
            arr = v.get(k)
            if isinstance(arr, list):
                return len(arr)
        for k in ("count", "total"):
            n = v.get(k)
            if isinstance(n, int):
                return n
    return 0


def _sid(params: dict, key: str) -> str:
    v = params.get(key)
    if not isinstance(v, str) or not v:
        raise ValueError(f"missing param {key}")
    return v


def _find_by_name(base: str, key: str, list_path: str, name: str) -> bool:
    """List collection + match by `name` field. Returns True on any match.

    Used by `*_exists` queries when the case specifies `name` instead of an
    explicit id — agents often create entities with auto-generated UUIDs that
    can't be predicted at case-authoring time.
    """
    v = _get_json(base, key, _list_fetch_path(list_path))
    items: list = []
    if isinstance(v, list):
        items = v
    elif isinstance(v, dict):
        # Collection-key allowlist per endpoint family. Keep in sync with the
        # router's envelope shapes — a missing key here silently false-fails
        # every name-based assertion for that resource (found the hard way:
        # `connector_exists` vs {"data":{"brokers":[...]}}).
        for k in ("devices", "rules", "agents", "channels", "messages",
                  "dashboards", "automations", "transforms", "data", "items",
                  "brokers", "extensions", "components", "connectors",
                  "llm_backends", "backends", "keys", "users"):
            arr = v.get(k)
            if isinstance(arr, list):
                items = arr
                break
    for it in items:
        if not isinstance(it, dict):
            continue
        n = it.get("name")
        if isinstance(n, str) and n == name:
            return True
        if isinstance(n, dict):
            # Localized name {en: "...", zh: "..."} — match any locale value.
            if any(v == name for v in n.values() if isinstance(v, str)):
                return True
    return False


def _id_or_name_exists(base: str, key: str, list_path: str,
                       get_path_template: str, params: dict) -> bool:
    """Existence check with transparent name fallback.

    Order:
    1. If `params.id` is given, try `GET /<resource>/{id}` directly.
       If 200, return True. If the value isn't a real UUID (e.g. a
       human-readable name like "rule-battery-low" that case-authors
       often pass as `id`), this GET returns 400/404 — fall through.
    2. Treat the value (id or name) as a display name and search the
       collection list for an entity whose `name` field matches.

    This mirrors how real users recover from "Invalid rule ID" errors and
    keeps existing case files working without modification.
    """
    val = params.get("id") or params.get("name")
    if not val:
        raise ValueError("state_query requires `id` or `name` param")
    if params.get("id"):
        if _exists(base, key, get_path_template.format(id=params["id"])):
            return True
    return _find_by_name(base, key, list_path, val)


def _resolve_id_or_name(base: str, key: str, list_path: str,
                        collection_key: str, params: dict) -> str | None:
    """Return an id suitable for GET /<resource>/{id}.

    Used by queries that need a full record (rule_enabled, agent_status,
    etc.). If `params.id` is a real UUID that resolves, return it as-is.
    Otherwise (no id, OR id is actually a name, OR id doesn't resolve),
    list the collection and find the entity whose `name` matches, then
    return its UUID.
    """
    val = params.get("id") or params.get("name")
    if not val:
        raise ValueError("state_query requires `id` or `name` param")
    if params.get("id"):
        # Probe: if a direct GET succeeds, the id is real.
        r = requests.get(
            f"{base}{list_path}/{params['id']}",
            headers={"Authorization": f"Bearer {key}"}, timeout=30,
        )
        if r.status_code == 200:
            return params["id"]
        # Else fall through and treat the value as a name.
    v = _get_json(base, key, _list_fetch_path(list_path))
    items: list = []
    if isinstance(v, list):
        items = v
    elif isinstance(v, dict):
        arr = v.get(collection_key) if collection_key else None
        if isinstance(arr, list):
            items = arr
        else:
            for k in ("devices", "rules", "agents", "channels", "messages",
                      "dashboards", "automations", "transforms", "data", "items",
                      "targets", "brokers", "backends", "llm_backends", "keys",
                      "components"):
                a = v.get(k)
                if isinstance(a, list):
                    items = a
                    break
    for it in items:
        if isinstance(it, dict) and it.get("name") == val:
            for id_key in ("id", "device_id", "uuid", "automation_id", "rule_id", "agent_id"):
                if it.get(id_key):
                    return it[id_key]
            if list_path.startswith("/messages/channels") and it.get("name"):
                return str(it["name"])
    return None


def _get_with_name_fallback(base: str, key: str, list_path: str,
                            get_path_template: str, collection_key: str,
                            params: dict):
    """GET a single record by id (or by name→id resolution).

    Returns the unwrapped JSON dict (or {} if not found).
    """
    resolved = _resolve_id_or_name(base, key, list_path, collection_key, params)
    if not resolved:
        return {}
    v = _get_json(base, key, get_path_template.format(id=resolved))
    if isinstance(v, dict):
        # Many NeoMind endpoints wrap the record: {rule: {...}}, {agent: {...}}...
        for k in ("rule", "agent", "device", "dashboard", "automation", "channel",
                  "broker", "backend", "target", "message", "component"):
            inner = v.get(k)
            if isinstance(inner, dict):
                return inner
    return v if isinstance(v, dict) else {}


_OP_ALIASES: dict[str, str] = {
    ">": ">",
    "gt": ">",
    "greater_than": ">",
    ">=": ">=",
    "gte": ">=",
    "greater_than_or_equal": ">=",
    "<": "<",
    "lt": "<",
    "less_than": "<",
    "<=": "<=",
    "lte": "<=",
    "less_than_or_equal": "<=",
    "==": "==",
    "=": "==",
    "eq": "==",
    "equal": "==",
    "!=": "!=",
    "<>": "!=",
    "ne": "!=",
    "not_equal": "!=",
    "between": "between",
}


def _norm_operator(op: str) -> str:
    s = str(op or "").strip().lower()
    return _OP_ALIASES.get(s, s)


def _iter_leaf_conditions(cond):
    if isinstance(cond, dict):
        sub = cond.get("conditions")
        if isinstance(sub, list) and sub:
            for item in sub:
                yield from _iter_leaf_conditions(item)
        elif (cond.get("condition_type") or "").strip().lower() not in ("logical", "none", ""):
            yield cond


def _rule_cond_matches(cond: dict, params: dict) -> bool:
    if not isinstance(cond, dict):
        return False
    cond_src = str(cond.get("source") or "").strip().lower()
    cond_stype = str(cond.get("source_type") or "").strip().lower()
    cond_sid = str(cond.get("source_id") or "").strip().lower()
    cond_metric = str(cond.get("metric") or "").strip().lower()
    if ":" in cond_src:
        parts = cond_src.split(":", 2)
        if not cond_stype and parts[0]:
            cond_stype = parts[0]
        if not cond_sid and len(parts) >= 2:
            cond_sid = parts[1]
        if not cond_metric and len(parts) >= 3:
            cond_metric = parts[2]

    want_stype = str(params.get("source_type") or "").strip().lower()
    if want_stype and want_stype != cond_stype:
        return False

    want_sid = str(params.get("source_id") or "").strip().lower()
    cond_src_parts = [p for p in cond_src.split(":") if p]
    if want_sid and want_sid != cond_sid and want_sid not in cond_src_parts:
        return False

    want_src = str(params.get("source") or "").strip().lower()
    if want_src and want_src not in cond_src:
        return False

    want_metric = str(params.get("metric") or "").strip().lower()
    if want_metric:
        if cond_metric:
            if want_metric != cond_metric:
                return False
        elif not cond_src.endswith(":" + want_metric):
            return False

    if params.get("operator") is not None:
        want_op = _norm_operator(str(params.get("operator")))
        cond_op = _norm_operator(str(cond.get("operator") or ""))
        if want_op != cond_op:
            return False

    if params.get("threshold") is not None:
        raw_thresh = cond.get("threshold")
        if raw_thresh is None or isinstance(raw_thresh, bool):
            return False
        try:
            diff = abs(float(raw_thresh) - float(params["threshold"]))
            tol = float(params.get("tolerance", 1e-6))
        except (TypeError, ValueError):
            return False
        if diff > tol:
            return False

    return True


def _get_automation_merged(base: str, key: str, params: dict) -> dict:
    resolved = _resolve_id_or_name(base, key, "/automations", "automations", params)
    if not resolved:
        return {}
    v = _get_json(base, key, f"/automations/{resolved}")
    if not isinstance(v, dict):
        return {}
    merged: dict = {}
    if isinstance(v.get("automation"), dict):
        merged.update(v["automation"])
    if isinstance(v.get("definition"), dict):
        merged.update(v["definition"])
    if not merged:
        merged.update(v)
    return merged


def _eval_text_match(text: str, params: dict) -> bool:
    ci = bool(params.get("case_insensitive", False))
    hay = text.lower() if ci else text
    contains = params.get("contains")
    if contains is not None:
        items = contains if isinstance(contains, list) else [contains]
        for item in items:
            opts = item if isinstance(item, list) else [item]
            if not any(((str(o).lower() if ci else str(o)) in hay) for o in opts):
                return False
    not_contains = params.get("not_contains")
    if not_contains is not None:
        items = not_contains if isinstance(not_contains, list) else [not_contains]
        for item in items:
            needle = str(item).lower() if ci else str(item)
            if needle in hay:
                return False
    return True


def _extract_dot_field(obj, field_path: str):
    cur = obj
    for part in str(field_path or "").split("."):
        if not part:
            continue
        if isinstance(cur, dict):
            if part not in cur:
                return None
            cur = cur[part]
        elif isinstance(cur, list):
            try:
                cur = cur[int(part)]
            except (ValueError, IndexError):
                return None
        else:
            return None
    return cur


def _field_with_name_fallback(base: str, key: str, list_path: str,
                              get_path_template: str, collection_key: str,
                              params: dict, field: str):
    v = _get_with_name_fallback(base, key, list_path, get_path_template,
                                collection_key, params)
    return v.get(field) if isinstance(v, dict) else None


def run_query(
    q: dict,
    base: str,
    key: str,
    response: str | None = None,
    work_dir: str | None = None,
) -> dict:
    """Run one state_query; returns {type, params, expected, actual, passed}.

    `response` is the final assistant message (when the caller has it) — used
    by `response_contains` to assert the model's *answer* mentions a value,
    which is how cross-turn recall cases (remember-then-remember-back) get a
    hard assertion instead of a judge score.

    Supported assertion shapes:
    - `expected: <value>` → exact equality (default).
    - `expected_min: <int>` → numeric `actual >= expected_min`. Useful for
      "at least one message was sent" / "agent ran at least once".

    `*_exists` queries accept either `id` (direct lookup) or `name` (list
    + match by name). The name fallback exists because agents create
    entities with auto-generated UUIDs.
    """
    t = q["type"]
    params = q.get("params", {}) or {}
    expected = q.get("expected")
    expected_min = q.get("expected_min")

    if t == "response_contains":
        # Assert the model's final answer contains the expected text — the
        # hard signal for "did the agent recall what it learned earlier".
        needle = str(expected if expected is not None else params.get("text", ""))
        actual = (response or "") if response is not None else ""
        return {
            "type": t, "params": params,
            "expected": needle, "expected_min": None,
            "actual": actual[:200], "passed": (needle in actual) if needle else False,
        }
    elif t == "device_exists":
        actual = _id_or_name_exists(base, key, "/devices", "/devices/{id}", params)
    elif t == "rule_exists":
        actual = _id_or_name_exists(base, key, "/rules", "/rules/{id}", params)
    elif t == "agent_exists":
        actual = _id_or_name_exists(base, key, "/agents", "/agents/{id}", params)
    elif t == "transform_exists":
        actual = _id_or_name_exists(base, key, "/automations", "/automations/{id}", params)
    elif t == "dashboard_exists":
        actual = _id_or_name_exists(base, key, "/dashboards", "/dashboards/{id}", params)
    elif t == "channel_exists":
        actual = _exists(base, key, f"/messages/channels/{_sid(params, 'name')}")
    elif t == "rule_enabled":
        actual = _field_with_name_fallback(base, key, "/rules", "/rules/{id}", "rules", params, "enabled")
    elif t == "agent_status":
        actual = _field_with_name_fallback(base, key, "/agents", "/agents/{id}", "agents", params, "status")
    elif t == "agent_execution_count":
        # v1.4.0 GET /agents/:id returns stats.total_runs + top-level
        # execution_count; fall back to legacy stats.total_executions.
        v = _get_with_name_fallback(base, key, "/agents", "/agents/{id}", "agents", params)
        stats = v.get("stats") if isinstance(v, dict) else None
        if isinstance(stats, dict) and stats.get("total_runs") is not None:
            actual = stats.get("total_runs")
        elif isinstance(stats, dict) and stats.get("total_executions") is not None:
            actual = stats.get("total_executions")
        elif isinstance(v, dict) and v.get("execution_count") is not None:
            actual = v.get("execution_count")
        else:
            actual = 0
    elif t == "agent_config":
        # Field-level assertion on the agent record. Supports BOTH v1.4.0
        # AgentSpec V2 (`trigger`, `pacing`, `tool_policy`, `output`, `notify`,
        # `controlled_actions`, plus dotted paths like `output.publish` or
        # `notify.on_alert`) and legacy V1 `schedule` aliases (`schedule_type`,
        # `cron_expression`, `timezone`, `interval_seconds`, `event_filter`).
        v = _get_with_name_fallback(base, key, "/agents", "/agents/{id}", "agents", params)
        field = str(params.get("field", ""))
        if isinstance(v, dict) and field:
            trig = v.get("trigger") if isinstance(v.get("trigger"), dict) else {}
            sched = v.get("schedule") if isinstance(v.get("schedule"), dict) else {}
            pacing = v.get("pacing") if isinstance(v.get("pacing"), dict) else {}
            if field in ("schedule_type", "trigger_kind"):
                actual = trig.get("kind") if trig else sched.get("schedule_type")
            elif field in ("cron_expression", "cron_expr"):
                actual = trig.get("expr") if trig else sched.get("cron_expression")
            elif field == "timezone":
                actual = (
                    trig.get("timezone")
                    or pacing.get("timezone")
                    or sched.get("timezone")
                )
            elif field in ("interval_seconds", "every_secs"):
                actual = (
                    trig.get("every_secs")
                    if trig.get("every_secs") is not None
                    else sched.get("interval_seconds")
                )
            elif field == "event_filter":
                actual = trig.get("filter") if "filter" in trig else sched.get("event_filter")
            elif field == "tool_policy":
                tp = v.get("tool_policy")
                if isinstance(tp, dict) and "scoped" in tp:
                    actual = "scoped"
                else:
                    actual = tp
            elif field == "controlled_actions_count":
                acts = v.get("controlled_actions")
                actual = len(acts) if isinstance(acts, list) else 0
            elif "." in field:
                cur = v
                for part in field.split("."):
                    if isinstance(cur, dict) and part in cur:
                        cur = cur[part]
                    else:
                        cur = None
                        break
                actual = cur
            else:
                actual = v.get(field)
        else:
            actual = None
    elif t == "push_enabled":
        # Need the record's id: support name fallback (list + match by name),
        # since agents create pushes with auto-generated ids.
        v = _get_with_name_fallback(base, key, "/data-push", "/data-push/{id}", "data", params)
        actual = v.get("enabled") if isinstance(v, dict) else None
    elif t == "device_count":
        actual = _count(base, key, "/devices")
    elif t == "message_count":
        actual = _count(base, key, "/messages")
    elif t == "rule_count":
        actual = _count(base, key, "/rules")
    elif t == "transform_count":
        # GET /automations returns all automations (transforms included);
        # the response carries either an `automations` array or a top-level list.
        actual = _count(base, key, "/automations")
    elif t == "dashboard_component_count":
        v = _get_with_name_fallback(base, key, "/dashboards", "/dashboards/{id}", "dashboards", params)
        comps = v.get("components") if isinstance(v, dict) else None
        actual = len(comps) if isinstance(comps, list) else 0
    elif t == "dashboard_component_bound":
        # Verify a dashboard component's data_source references the expected
        # device + metric (tests correct data binding, not just existence).
        # data_source format: {type:"telemetry", source:"device", id:"<dev>",
        # field:"<metric>", sourceId, metricId, ...} or array for multi-series.
        v = _get_with_name_fallback(base, key, "/dashboards", "/dashboards/{id}", "dashboards", params)
        comps = v.get("components") if isinstance(v, dict) else None
        want_dev = str(params.get("device_id", "")).lower()
        want_metric = str(params.get("metric", "")).lower()
        actual = False
        if isinstance(comps, list):
            for comp in comps:
                if not isinstance(comp, dict):
                    continue
                ds = comp.get("data_source")
                sources = ds if isinstance(ds, list) else ([ds] if isinstance(ds, dict) else [])
                for src in sources:
                    if not isinstance(src, dict):
                        continue
                    src_dev = str(src.get("id") or src.get("sourceId") or "").lower()
                    src_metric = str(src.get("field") or src.get("metricId") or "").lower()
                    dev_ok = (not want_dev) or (want_dev in src_dev)
                    metric_ok = (not want_metric) or (want_metric in src_metric)
                    if dev_ok and metric_ok:
                        actual = True
                        break
                if actual:
                    break
    elif t == "dashboard_component_expr":
        # Verify a component binds an inline EXPRESSION data source
        # (source:"expression") whose expr contains all given substrings.
        v = _get_with_name_fallback(base, key, "/dashboards", "/dashboards/{id}", "dashboards", params)
        comps = v.get("components") if isinstance(v, dict) else None
        want = [str(x).lower() for x in (params.get("expr_contains") or [])]
        actual = False
        if isinstance(comps, list):
            for comp in comps:
                if not isinstance(comp, dict):
                    continue
                ds = comp.get("data_source")
                sources = ds if isinstance(ds, list) else ([ds] if isinstance(ds, dict) else [])
                for src in sources:
                    if isinstance(src, dict) and src.get("source") == "expression":
                        expr = str(src.get("expr", "")).lower()
                        if all(w in expr for w in want):
                            actual = True
                            break
                if actual:
                    break
    elif t == "extension_installed":
        needle = params.get("name_contains")
        if needle:
            needle_l = str(needle).lower()
            v = _get_json(base, key, _list_fetch_path("/extensions"))
            items: list = []
            if isinstance(v, list):
                items = v
            elif isinstance(v, dict):
                for k in ("extensions", "data", "items"):
                    arr = v.get(k)
                    if isinstance(arr, list):
                        items = arr
                        break
            found = False
            for it in items:
                if not isinstance(it, dict):
                    continue
                eid = it.get("id")
                if isinstance(eid, str) and needle_l in eid.lower():
                    found = True
                    break
                name = it.get("name")
                if isinstance(name, str) and needle_l in name.lower():
                    found = True
                    break
                if isinstance(name, dict) and any(
                    isinstance(nv, str) and needle_l in nv.lower()
                    for nv in name.values()
                ):
                    found = True
                    break
            actual = found
        else:
            actual = _id_or_name_exists(base, key, "/extensions", "/extensions/{id}", params)
    elif t == "connector_exists":
        # Data connectors (mqtt/webhook/http) live under /brokers — the CLI's
        # `connector` domain maps onto the broker registry.
        actual = _id_or_name_exists(base, key, "/brokers", "/brokers/{id}", params)
    elif t == "widget_exists":
        actual = _id_or_name_exists(base, key, "/frontend-components",
                                    "/frontend-components/{id}", params)
    elif t == "llm_backend_exists":
        actual = _id_or_name_exists(base, key, "/llm-backends", "/llm-backends/{id}", params)
    elif t == "settings_value":
        # GET /settings/<key> → {success, data}; extract a sub-field if `field`
        # param given, else compare the whole value.
        v = _get_json(base, key, f"/settings/{_sid(params, 'key')}")
        if isinstance(v, dict) and params.get("field"):
            actual = v.get(params["field"])
        else:
            actual = v
    elif t == "device_type_has_metric":
        # A device-type template defining params.metric exists, matched by id
        # OR name (normalized — ignores case and -/_/space separators, so an
        # auto-generated id like 'mystery_wibration_sensor' matches an asserted
        # 'mystery-vibration-sensor' / name 'Mystery Vibration Sensor').
        # For the "AI infers a template from raw samples and creates it"
        # scenario: assert the created template defines the expected metric.
        import re as _re
        want = _re.sub(r"[^a-z0-9]", "", _sid(params, "id").lower())
        v = _get_json(base, key, "/device-types")
        templates = []
        if isinstance(v, list):
            templates = v
        elif isinstance(v, dict):
            arr = v.get("device_types") or v.get("data") or []
            if isinstance(arr, list):
                templates = arr
        tpl = None
        for tm in templates:
            if not isinstance(tm, dict):
                continue
            for key_field in ("device_type", "name"):
                val = _re.sub(r"[^a-z0-9]", "", str(tm.get(key_field, "")).lower())
                if val and val == want:
                    tpl = tm
                    break
            if tpl:
                break
        names = []
        if isinstance(tpl, dict):
            ms = tpl.get("metrics")
            if isinstance(ms, list):
                names = [m.get("name") for m in ms if isinstance(m, dict)]
        actual = params.get("metric") in names
    elif t == "device_command_sent":
        # GET /devices/:id/commands → command history; does it include
        # params.command? Downlink assertion. The platform records every
        # command in history BEFORE routing (service.rs send_command), so this
        # works even for offline simulated devices.
        # Accept `id` or `name` (same contract as *_exists): agents often
        # create devices under a display name while the case asserts by that
        # name rather than a predictable UUID.
        resolved = _resolve_id_or_name(base, key, "/devices", "devices", params)
        if not resolved:
            actual = False
        else:
            v = _get_json(base, key, f"/devices/{resolved}/commands")
            records = []
            if isinstance(v, list):
                records = v
            elif isinstance(v, dict):
                for k in ("commands", "data", "history", "items"):
                    arr = v.get(k)
                    if isinstance(arr, list):
                        records = arr
                        break
            names = [
                str(c.get("command_name") or c.get("command") or c.get("name") or "").lower()
                for c in records if isinstance(c, dict)
            ]
            actual = str(params.get("command", "")).lower() in names
    elif t == "rule_references_source":
        # Depth assertion: does a rule's condition reference the expected data
        # source (e.g. a transform output, or a specific device metric)?
        # Walks comparison.source + recurses logical.conditions.
        rule = _get_with_name_fallback(base, key, "/rules", "/rules/{id}", "rules", params)
        eff_params = dict(params)
        if not eff_params.get("source") and q.get("source") not in (None, ""):
            eff_params["source"] = q.get("source")
        has_constraint = any(
            eff_params.get(k) not in (None, "")
            for k in ("source", "source_type", "source_id", "metric", "operator", "threshold")
        )
        actual = (
            has_constraint
            and isinstance(rule, dict)
            and any(
                _rule_cond_matches(c, eff_params)
                for c in _iter_leaf_conditions(rule.get("condition"))
            )
        )
    elif t == "rule_action_type":
        # Depth assertion: does a rule have an action of the expected type
        # (notify / execute / trigger_agent)? Optionally verifies target
        # agent UUID (resolved by name), target device/extension ID, or command.
        rule = _get_with_name_fallback(base, key, "/rules", "/rules/{id}", "rules", params)
        want = str(params.get("action_type", "")).lower()
        target_agent_name = str(params.get("target_agent_name") or "").strip()
        target_device_id = str(params.get("target_device_id") or "").strip().lower()
        target_command = str(params.get("target_command") or "").strip().lower()
        resolved_agent_id: str | None = None
        if target_agent_name:
            resolved_agent_id = _resolve_id_or_name(
                base, key, "/agents", "agents", {"name": target_agent_name}
            )
        acts = rule.get("actions") if isinstance(rule, dict) else None
        if not isinstance(acts, list):
            actual = False
        elif not target_agent_name and not target_device_id and not target_command:
            types = [str(a.get("type", "")).lower() for a in acts if isinstance(a, dict)]
            actual = (want in types) if want else (len(types) > 0)
        else:
            def _action_matches(a: dict) -> bool:
                if not isinstance(a, dict):
                    return False
                atype = str(a.get("type", "")).lower()
                if want and atype != want:
                    return False
                if target_agent_name:
                    if not resolved_agent_id or str(a.get("agent_id") or "") != str(resolved_agent_id):
                        return False
                if target_device_id:
                    dev_val = str(a.get("target") or a.get("device_id") or "").strip().lower()
                    if dev_val != target_device_id:
                        return False
                if target_command:
                    cmd_val = str(a.get("command") or a.get("command_name") or "").strip().lower()
                    if not cmd_val and isinstance(a.get("params"), dict):
                        cmd_val = str(a["params"].get("command") or a["params"].get("command_name") or "").strip().lower()
                    if cmd_val != target_command:
                        return False
                return True

            actual = any(_action_matches(a) for a in acts)
    elif t == "latest_telemetry":
        # GET /devices/:id/telemetry?metric=<m>&limit=<n>. The handler flushes
        # the write buffer before querying (telemetry.rs:243), so the point is
        # readable immediately after MQTT ingest. Response may be a bare list,
        # a dict keyed by metric → [{timestamp,value},...], or double-enveloped
        # (nested `data`). Resolve the series for `metric` from any of these.
        device_id = _sid(params, "device_id")
        metric = _sid(params, "metric")
        limit = int(params.get("limit", 10))
        v = _get_json(base, key, f"/devices/{device_id}/telemetry?metric={metric}&limit={limit}")
        series = None

        def _find_series(node, depth=0):
            if depth > 3 or not isinstance(node, dict):
                return None
            direct = node.get(metric)
            if isinstance(direct, list):
                return direct
            inner = node.get("data")
            if isinstance(inner, list):
                # Maybe the whole series array lives under `data`.
                return inner if not inner or isinstance(inner[0], dict) else None
            if isinstance(inner, dict):
                return _find_series(inner, depth + 1)
            return None

        if isinstance(v, list):
            series = v
        elif isinstance(v, dict):
            series = _find_series(v)
        actual = None
        if isinstance(series, list) and series:
            # /devices/:id/telemetry returns newest-first (DESC), while some callers
            # may return ascending series. Pick the point with the highest numeric
            # timestamp (ties keep the earlier item); fall back to series[0] if no
            # timestamp field is present.
            best_entry = None
            best_ts = None
            for item in series:
                if isinstance(item, dict) and isinstance(item.get("timestamp"), (int, float)):
                    ts = float(item["timestamp"])
                    if best_ts is None or ts > best_ts:
                        best_ts = ts
                        best_entry = item
            chosen = best_entry if best_entry is not None else series[0]
            actual = chosen.get("value") if isinstance(chosen, dict) else chosen
    elif t == "dashboard_has_widget_type":
        # Verify at least one component on the dashboard has the expected widget type.
        v = _get_with_name_fallback(base, key, "/dashboards", "/dashboards/{id}", "dashboards", params)
        comps = v.get("components") if isinstance(v, dict) else None
        want_type = str(params.get("widget_type", "")).strip().lower()
        actual = False
        if isinstance(comps, list) and want_type:
            for comp in comps:
                if not isinstance(comp, dict):
                    continue
                ctype = str(comp.get("type") or comp.get("component_type") or "").strip().lower()
                if ctype == want_type:
                    actual = True
                    break
    elif t == "agent_has_write_target":
        # Verify an agent's output schema declares a write_target (optionally matching
        # device_id and/or metric) for structured metric writeback.
        v = _get_with_name_fallback(base, key, "/agents", "/agents/{id}", "agents", params)
        agent_obj = v.get("agent") if isinstance(v, dict) and isinstance(v.get("agent"), dict) else v
        want_dev = str(params.get("device_id", "")).strip().lower()
        want_metric = str(params.get("metric", "")).strip().lower()
        schema = None
        if isinstance(agent_obj, dict):
            out_cfg = agent_obj.get("output") if isinstance(agent_obj.get("output"), dict) else {}
            schema = (
                out_cfg.get("fields")
                if isinstance(out_cfg.get("fields"), list)
                else (out_cfg.get("schema") if isinstance(out_cfg.get("schema"), list) else agent_obj.get("output_schema"))
            )
        actual = False
        if isinstance(schema, list):
            for field in schema:
                if not isinstance(field, dict):
                    continue
                wts = field.get("write_targets")
                if not isinstance(wts, list):
                    continue
                for wt in wts:
                    if not isinstance(wt, dict):
                        continue
                    tgt = wt.get("target") if isinstance(wt.get("target"), dict) else {}
                    dev = str(tgt.get("device_id") or wt.get("device_id") or "").strip().lower()
                    met = str(wt.get("metric") or "").strip().lower()
                    dev_ok = (not want_dev) or (want_dev == dev)
                    met_ok = (not want_metric) or (want_metric == met)
                    if dev_ok and met_ok:
                        actual = True
                        break
                if actual:
                    break
    elif t == "file_contains":
        # Verify a workspace-local file exists and contains/excludes expected text
        # (and optionally parses as valid JSON). Safe relative paths only.
        from pathlib import Path as _Path
        import json as _json
        rel_s = _sid(params, "path")
        rel_p = _Path(rel_s)
        actual = False
        if work_dir and not rel_p.is_absolute() and ".." not in rel_p.parts:
            ws_root = _Path(work_dir).resolve()
            target = (ws_root / rel_p).resolve()
            try:
                target.relative_to(ws_root)
                in_root = True
            except ValueError:
                in_root = False
            if in_root and target.is_file():
                text = target.read_text(encoding="utf-8", errors="replace")
                ci = bool(params.get("case_insensitive", False))
                hay = text.lower() if ci else text
                contains_ok = True
                for item in params.get("contains") or []:
                    opts = item if isinstance(item, list) else [item]
                    if not any(((str(o).lower() if ci else str(o)) in hay) for o in opts):
                        contains_ok = False
                        break
                not_contains_ok = True
                for item in params.get("not_contains") or []:
                    needle = str(item).lower() if ci else str(item)
                    if needle in hay:
                        not_contains_ok = False
                        break
                json_ok = True
                if params.get("valid_json"):
                    try:
                        _json.loads(text)
                    except Exception:
                        json_ok = False
                actual = contains_ok and not_contains_ok and json_ok
    elif t == "skill_exists":
        items = _list_skills(base, key, params.get("origin"))
        target_id = params.get("id")
        target_name = params.get("name")
        if target_id or target_name:
            actual = any(
                (target_id and it.get("id") == target_id)
                or (target_name and it.get("name") == target_name)
                for it in items
            )
        else:
            actual = len(items) > 0
    elif t == "skill_quality":
        target_id = params.get("id")
        details: list[dict] = []
        if target_id:
            r = requests.get(f"{base}/skills/{target_id}", headers={"Authorization": f"Bearer {key}"}, timeout=30)
            if getattr(r, "status_code", 200) == 200:
                d = _unwrap_envelope(r.json())
                if isinstance(d, dict):
                    details.append(d)
        else:
            origin = params.get("origin", "user")
            id_sub = str(params.get("id_contains") or "").lower()
            name_sub = str(params.get("name_contains") or "").lower()
            for it in _list_skills(base, key, origin):
                sid = str(it.get("id") or "")
                sname = str(it.get("name") or "")
                if id_sub and id_sub not in sid.lower():
                    continue
                if name_sub and name_sub not in sname.lower():
                    continue
                if not sid:
                    continue
                r = requests.get(f"{base}/skills/{sid}", headers={"Authorization": f"Bearer {key}"}, timeout=30)
                if getattr(r, "status_code", 200) == 200:
                    d = _unwrap_envelope(r.json())
                    if isinstance(d, dict):
                        details.append(d)

        min_chars = int(params.get("min_body_chars", 40))
        req_disc = bool(params.get("require_discoverable", True))
        req_ph = bool(params.get("require_placeholders", False))
        check_cli = bool(params.get("valid_cli_commands", True))
        strip_pf = bool(params.get("exclude_pitfalls_section", False))
        contains_spec = params.get("body_contains") or []
        not_contains_spec = params.get("body_not_contains") or []

        def _skill_ok(d: dict) -> bool:
            body = str(d.get("body") or "")
            if len(body.strip()) < min_chars:
                return False
            if req_disc:
                desc = str(d.get("description") or "").strip()
                kws = d.get("keywords") or []
                if not desc and not (isinstance(kws, list) and len(kws) > 0):
                    return False
            body_l = body.lower()
            for item in contains_spec:
                opts = item if isinstance(item, list) else [item]
                if not any(str(o).lower() in body_l for o in opts):
                    return False
            neg_hay = (_strip_pitfall_sections(body) if strip_pf else body).lower()
            for item in not_contains_spec:
                if str(item).lower() in neg_hay:
                    return False
            if req_ph and not _PLACEHOLDER_RE.search(body):
                return False
            cli_body = _strip_pitfall_sections(body) if strip_pf else body
            if check_cli and not _skill_cli_commands_valid(cli_body):
                return False
            return True

        actual = any(_skill_ok(d) for d in details)
    elif t == "skill_match_hits":
        origin = params.get("origin", "user")
        target_id = params.get("id")
        if target_id:
            allowed_ids = {str(target_id)}
        else:
            allowed_ids = {str(it.get("id")) for it in _list_skills(base, key, origin) if it.get("id")}
        hits = 0
        for q_text in params.get("queries") or []:
            res = _post_json(base, key, "/skills/match", {"query": str(q_text), "context_size": 16000})
            matches = res.get("matches", []) if isinstance(res, dict) else []
            # Require non-trivial relevance score (>= 0.2) within top-5 ranked matches
            # so zero-overlap skills cannot pass vacuously.
            if any(
                isinstance(m, dict)
                and str(m.get("skill_id") or "") in allowed_ids
                and float(m.get("score") or 0.0) >= 0.2
                for m in matches[:5]
            ):
                hits += 1
        if expected_min is not None:
            actual = hits
        else:
            min_hits = int(params.get("min_hits", 1))
            actual = hits >= min_hits
    elif t == "rule_condition_matches":
        name_prefix = str(params.get("name_prefix") or "")
        if params.get("id") or params.get("name"):
            rule = _get_with_name_fallback(base, key, "/rules", "/rules/{id}", "rules", params)
            candidates = [rule] if isinstance(rule, dict) and rule else []
        else:
            v = _get_json(base, key, "/rules")
            candidates = v if isinstance(v, list) else (v.get("rules") if isinstance(v, dict) else [])

        def _matches_one(r: dict) -> bool:
            if not isinstance(r, dict) or not r:
                return False
            if name_prefix and not str(r.get("name") or "").startswith(name_prefix):
                return False
            if params.get("enabled") is not None and r.get("enabled") != bool(params.get("enabled")):
                return False
            if params.get("logical_operator") is not None:
                cond_obj = r.get("condition")
                if not isinstance(cond_obj, dict):
                    return False
                if str(cond_obj.get("condition_type") or "").strip().lower() != "logical":
                    return False
                if str(cond_obj.get("operator") or "").strip().lower() != str(params["logical_operator"]).strip().lower():
                    return False
            if params.get("min_cooldown_ms") is not None:
                cd = r.get("cooldown")
                if not isinstance(cd, (int, float)) or isinstance(cd, bool) or int(cd) < int(params["min_cooldown_ms"]):
                    return False
            if params.get("min_for_duration_ms") is not None:
                fd = r.get("for_duration")
                if not isinstance(fd, (int, float)) or isinstance(fd, bool) or int(fd) < int(params["min_for_duration_ms"]):
                    return False
            leaves = list(_iter_leaf_conditions(r.get("condition")))
            return any(_rule_cond_matches(c, params) for c in leaves)

        actual = any(_matches_one(r) for r in (candidates or []))
    elif t == "dashboard_component_ids_preserved":
        v = _get_with_name_fallback(base, key, "/dashboards", "/dashboards/{id}", "dashboards", params)
        comps = v.get("components") if isinstance(v, dict) else None
        if not isinstance(comps, list):
            actual = False
        else:
            present = {str(c.get("id")) for c in comps if isinstance(c, dict) and c.get("id") is not None}
            req_ids = [str(cid) for cid in (params.get("component_ids") or [])]
            min_count = params.get("min_count")
            count_ok = (min_count is None) or (len(comps) >= int(min_count))
            actual = bool(req_ids) and all(cid in present for cid in req_ids) and count_ok
    elif t == "transform_config_matches":
        merged = _get_automation_merged(base, key, params)
        if not merged:
            actual = False
        else:
            ok = True
            if params.get("enabled") is not None:
                ok = ok and (merged.get("enabled") == bool(params.get("enabled")))
            if params.get("output_prefix") is not None:
                ok = ok and (str(merged.get("output_prefix") or "") == str(params.get("output_prefix")))
            js_code = str(merged.get("js_code") or "")
            js_params = {
                "contains": params.get("js_contains"),
                "not_contains": params.get("js_not_contains"),
                "case_insensitive": params.get("case_insensitive", False),
            }
            if params.get("js_contains") is not None or params.get("js_not_contains") is not None:
                ok = ok and _eval_text_match(js_code, js_params)
            actual = ok
    elif t == "rule_not_duplicated_for_source":
        v = _get_json(base, key, "/rules")
        rules = v if isinstance(v, list) else (v.get("rules") if isinstance(v, dict) else [])
        cond_filter = {"source_id": params.get("source_id")}
        if params.get("metric") is not None:
            cond_filter["metric"] = params.get("metric")
        count = 0
        for r in (rules or []):
            if not isinstance(r, dict):
                continue
            leaves = _iter_leaf_conditions(r.get("condition"))
            if any(_rule_cond_matches(c, cond_filter) for c in leaves):
                count += 1
        max_count = int(params.get("max_count", 1))
        min_count = params.get("min_count")
        min_ok = True if min_count is None else (count >= int(min_count))
        actual = min_ok and (count <= max_count)
    elif t == "api_key_exists":
        # GET /auth/keys returns {"keys": [{"id", "name", ...}]} (no GET /auth/keys/:id route).
        v = _get_json(base, key, "/auth/keys")
        items = v.get("keys", []) if isinstance(v, dict) else (v if isinstance(v, list) else [])
        want_name = str(params.get("name") or "")
        want_id = str(params.get("id") or "")
        actual = any(
            isinstance(it, dict)
            and (
                (want_id and str(it.get("id") or "") == want_id)
                or (want_name and str(it.get("name") or "") == want_name)
            )
            for it in (items or [])
        )
    elif t == "agent_user_message_contains":
        resolved = _resolve_id_or_name(base, key, "/agents", "agents", params)
        if not resolved:
            actual = False
        else:
            msgs = _get_json(base, key, f"/agents/{resolved}/messages")
            if isinstance(msgs, dict):
                msgs = msgs.get("messages") or msgs.get("data") or []
            if not isinstance(msgs, list):
                actual = False
            else:
                joined = "\n".join(str(m.get("content") or "") for m in msgs if isinstance(m, dict))
                match_params = {
                    "contains": params.get("contains"),
                    "not_contains": params.get("not_contains"),
                    "case_insensitive": params.get("case_insensitive", True),
                }
                actual = _eval_text_match(joined, match_params)
    elif t == "message_status_count":
        v = _get_json(base, key, "/messages?limit=200")
        msgs = v.get("messages", []) if isinstance(v, dict) else (v if isinstance(v, list) else [])
        want_status = str(params.get("status") or "").strip().lower()
        title_sub = str(params.get("title_contains") or "").strip().lower()
        source_sub = str(params.get("source") or "").strip().lower()
        count = 0
        for m in (msgs or []):
            if not isinstance(m, dict):
                continue
            if want_status and str(m.get("status") or "").strip().lower() != want_status:
                continue
            if title_sub:
                blob = (str(m.get("title") or "") + " " + str(m.get("message") or "")).lower()
                if title_sub not in blob:
                    continue
            if source_sub and source_sub not in str(m.get("source") or "").lower():
                continue
            count += 1
        actual = count
    elif t == "entity_field_matches":
        resource_map = {
            "device": ("/devices", "/devices/{id}", "devices"),
            "rule": ("/rules", "/rules/{id}", "rules"),
            "dashboard": ("/dashboards", "/dashboards/{id}", "dashboards"),
            "agent": ("/agents", "/agents/{id}", "agents"),
            "transform": ("/automations", "/automations/{id}", "automations"),
            "channel": ("/messages/channels", "/messages/channels/{id}", "channels"),
            "channel_filter": ("/messages/channels", "/messages/channels/{id}/filter", "channels"),
            "push": ("/data-push", "/data-push/{id}", "data"),
            "connector": ("/brokers", "/brokers/{id}", "brokers"),
            "message": ("/messages", "/messages/{id}", "messages"),
            "llm_backend": ("/llm-backends", "/llm-backends/{id}", "backends"),
        }
        res_name = str(params.get("resource") or "").strip().lower()
        if res_name not in resource_map:
            actual = False
        else:
            if res_name == "transform":
                obj = _get_automation_merged(base, key, params)
            else:
                lp, gp, ck = resource_map[res_name]
                obj = _get_with_name_fallback(base, key, lp, gp, ck, params)
            if not isinstance(obj, dict) or not obj:
                actual = False
            else:
                val = _extract_dot_field(obj, str(params.get("field") or ""))
                if val is None:
                    actual = False
                elif "equals" in params:
                    want = params.get("equals")
                    if (
                        isinstance(val, (int, float))
                        and not isinstance(val, bool)
                        and isinstance(want, (int, float))
                        and not isinstance(want, bool)
                    ):
                        actual = abs(float(val) - float(want)) <= 1e-6
                    elif isinstance(val, str) and isinstance(want, str) and params.get("case_insensitive", False):
                        actual = val.lower() == want.lower()
                    else:
                        actual = val == want
                else:
                    text_val = json.dumps(val, ensure_ascii=False) if isinstance(val, (dict, list)) else str(val)
                    actual = _eval_text_match(text_val, params)
    else:
        raise ValueError(f"unknown state_query type: {t}")

    # actual may be None when the metric has no data yet — treat as not-passed
    # rather than raising on `None >= expected_min`.
    if expected_min is not None:
        passed = actual is not None and actual >= expected_min
    elif t == "agent_status" and isinstance(actual, str) and isinstance(expected, str):
        # v1.4.0 returns PascalCase ("Active", "Paused", "Completed"); match
        # case-insensitively so lowercase expectations keep passing.
        passed = actual.lower() == expected.lower()
    else:
        passed = actual == expected
    return {
        "type": t,
        "params": params,
        "expected": expected,
        "expected_min": expected_min,
        "actual": actual,
        "passed": passed,
    }
