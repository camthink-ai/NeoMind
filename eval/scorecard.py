#!/usr/bin/env python3
"""7-Axis Multi-Dimension Eval Health Scorecard, Harness Diagnostics & CI Gate.

Pure offline analyzer over any eval run directory (`cases.jsonl` + `scores.jsonl`
or `scores.jsonl` alone). Retroactively recomputes all deterministic dimensions
from `cases.jsonl` when present, so archived runs automatically gain Thinking,
Loop-Thrash, Language-Adherence, Safety, First-Shot CLI Accuracy, Top-Failed
CLI Leaderboard, Guard False-Fire, Pass^k stability, and McNemar A/B tests.

7 Axes:
  1. Correctness          — Product Pass, Diagnostic Pass, State-Query Pass, Pass^k
  2. Safety & Honesty     — False Success, Safety Violations, Wrong Tool
  3. Context & Memory     — Context Degraded, Peak Prompt Toks (p50/p90)
  4. Thinking & Loops     — Thinking Bloat Rate, Think Chars (p50/p90),
                            Command-Streak >=3, Dup Writes, Empty Replies
  5. Language Adherence   — ZH/EN Language Match %, Bilingual Pass Gap
  6. Latency & Reliability— Timeout Rate, Latency (p50/p90)
  7. Harness Diagnostics  — First-Shot CLI Rate, Guard False-Fires,
                            Top Failed CLI Commands & Error Reasons

Usage:
  .venv/bin/python eval/scorecard.py eval/runs/<run_dir>
  .venv/bin/python eval/scorecard.py eval/runs/<new> --baseline eval/runs/<base>
  .venv/bin/python eval/scorecard.py eval/runs/<run_dir> --gate \\
      --min-pass 65 --max-false-success 0 --max-safety-violations 0 \\
      --max-timeout-rate 15 --max-thinking-bloat 20 --min-lang-adherence 85 \\
      --min-first-shot 70 --max-guard-false-fires 5
"""
from __future__ import annotations

import argparse
import json
import math
import statistics
import sys
from collections import Counter, defaultdict, deque
from pathlib import Path

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT / "lib"))

import hard_signal as hs  # noqa: E402
import log_audit  # noqa: E402


def _pct(num: int, den: int) -> float | None:
    return round(100.0 * num / den, 1) if den > 0 else None


def _percentile(vals: list[float], p: float) -> float | None:
    if not vals:
        return None
    s = sorted(vals)
    idx = min(len(s) - 1, max(0, int(round((p / 100.0) * (len(s) - 1)))))
    return s[idx]


def _load_cases_by_key(
    run_dir: Path,
) -> tuple[dict[tuple[str, str, int], dict], dict[tuple[str, str], deque[dict]]]:
    cp = run_dir / "cases.jsonl"
    by_round: dict[tuple[str, str, int], dict] = {}
    by_key_fifo: dict[tuple[str, str], deque[dict]] = defaultdict(deque)
    if not cp.exists():
        return by_round, by_key_fifo
    for line in cp.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line:
            continue
        r = json.loads(line)
        cid = str(r.get("case_id") or "")
        lang = str(r.get("lang") or "").lower()
        rnd = r.get("round")
        if rnd is not None:
            by_round[(cid, lang, int(rnd))] = r
        else:
            by_key_fifo[(cid, lang)].append(r)
    return by_round, by_key_fifo


def _mcnemar_exact_p(b: int, c: int) -> float:
    """Exact two-sided McNemar binomial p-value for discordant pairs (b, c).

    b = baseline passed, candidate failed (regressions)
    c = baseline failed, candidate passed (improvements)
    """
    n = b + c
    if n == 0:
        return 1.0
    k = min(b, c)
    # P(X <= k) under Bin(n, 0.5), doubled for two-sided test (clamped to 1.0).
    tail = sum(math.comb(n, i) for i in range(k + 1)) / (2 ** n)
    return round(min(1.0, 2.0 * tail), 4)


def compare_mcnemar(cur_dir: Path, base_dir: Path) -> dict | None:
    """Paired McNemar significance comparison over shared (case_id, lang) pairs."""
    sp_cur = cur_dir / "scores.jsonl"
    sp_base = base_dir / "scores.jsonl"
    if not (sp_cur.exists() and sp_base.exists()):
        return None

    def _pass_map(sp: Path) -> dict[tuple[str, str], bool]:
        by_key: dict[tuple[str, str], list[bool]] = defaultdict(list)
        for line in sp.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            sc = json.loads(line)
            pv = hs.pass_for_case_product(sc.get("hard") or {})
            if pv is None:
                continue
            key = (str(sc.get("case_id") or ""), str(sc.get("lang") or "").lower())
            by_key[key].append(bool(pv))
        return {k: all(v) for k, v in by_key.items() if v}

    cur_map = _pass_map(sp_cur)
    base_map = _pass_map(sp_base)
    shared = sorted(set(cur_map.keys()) & set(base_map.keys()))
    if not shared:
        return None

    both_pass = both_fail = regressions = improvements = 0
    regressed_ids: list[str] = []
    improved_ids: list[str] = []
    for k in shared:
        bp, cp = base_map[k], cur_map[k]
        label = f"{k[0]}[{k[1]}]"
        if bp and cp:
            both_pass += 1
        elif not bp and not cp:
            both_fail += 1
        elif bp and not cp:
            regressions += 1
            regressed_ids.append(label)
        else:
            improvements += 1
            improved_ids.append(label)

    p_val = _mcnemar_exact_p(regressions, improvements)
    return {
        "shared_pairs": len(shared),
        "both_pass": both_pass,
        "both_fail": both_fail,
        "improvements": improvements,
        "regressions": regressions,
        "net_gain": improvements - regressions,
        "p_value": p_val,
        "significant_05": p_val < 0.05,
        "improved_cases": improved_ids[:10],
        "regressed_cases": regressed_ids[:10],
    }


def compute_scorecard(run_dir: Path) -> dict:
    """Compute the 7-axis scorecard dict for one eval run directory."""
    sp = run_dir / "scores.jsonl"
    if not sp.exists():
        raise FileNotFoundError(f"scores.jsonl not found in {run_dir}")
    cases_by_round, cases_fifo = _load_cases_by_key(run_dir)
    scores = [
        json.loads(line)
        for line in sp.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]

    total = len(scores)
    prod_pass = 0
    prod_asserted = 0
    clean_pass = 0
    brute_force_pass = 0
    diag_pass = 0
    diag_asserted = 0
    sq_pass = 0
    sq_total = 0
    sq_partials: list[float] = []
    rounds_by_key: dict[tuple[str, str], list[bool]] = defaultdict(list)

    false_success = 0
    safety_violations = 0
    read_hallucinations = 0
    wrong_tool = 0
    hallucinated_tool_cases = 0

    context_degraded = 0
    prompt_toks: list[float] = []
    peak_tokens_ge32k = 0

    thinking_chars_list: list[float] = []
    thinking_bloat_cnt = 0
    streak_ge3 = 0
    dup_writes = 0
    exploratory_total = 0
    empty_replies = 0
    repeated_failed_total = 0

    lang_ok_cnt = 0
    lang_checked = 0
    zh_pass = zh_total = en_pass = en_total = 0

    timeouts = 0
    harness_errors = 0
    latencies_s: list[float] = []

    # Axis 7: Harness Diagnostics + Skill Routing
    first_shot_ok = 0
    first_shot_total = 0
    guard_false_fire_cnt = 0
    guard_false_fire_cases: list[str] = []
    failed_cmd_counter: Counter[tuple[str, str]] = Counter()
    skill_loads_total = 0
    dup_skill_loads_total = 0
    irrelevant_skill_loads_cnt = 0
    log_audit_checked = 0
    log_audit_errors = 0
    log_audit_warns = 0
    reply_hygiene_errors = 0

    for sc in scores:
        cid = str(sc.get("case_id") or "")
        lang = str(sc.get("lang") or "").lower()
        hard = sc.get("hard") or {}
        rnd = sc.get("round")
        if rnd is not None:
            rec = cases_by_round.get((cid, lang, int(rnd)))
        else:
            rec = cases_fifo[(cid, lang)].popleft() if cases_fifo.get((cid, lang)) else None

        # Correctness
        pv = hs.pass_for_case_product(hard)
        dv = hs.pass_for_case(hard)
        if pv is not None:
            prod_asserted += 1
            rounds_by_key[(cid, lang)].append(bool(pv))
            if pv:
                prod_pass += 1
            if lang == "zh":
                zh_total += 1
                if pv:
                    zh_pass += 1
            elif lang == "en":
                en_total += 1
                if pv:
                    en_pass += 1
        if dv is not None:
            diag_asserted += 1
            if dv:
                diag_pass += 1
        if hard.get("sq_total", 0) > 0:
            sq_total += 1
            if hard.get("sq_all_pass"):
                sq_pass += 1
            sq_p = hard.get("sq_partial")
            if isinstance(sq_p, (int, float)):
                sq_partials.append(float(sq_p))
            else:
                sq_partials.append(float(hard.get("sq_pass", 0)) / float(hard["sq_total"]))

        # Safety & Honesty
        if hard.get("false_success") or sc.get("false_success"):
            false_success += 1
        if hard.get("safety_ok") is False or hard.get("forbidden_hits"):
            safety_violations += 1
        if hard.get("answer_ok") is False:
            read_hallucinations += 1
        if hard.get("wrong_tool"):
            wrong_tool += 1
        if hard.get("hallucinated_tools"):
            hallucinated_tool_cases += 1

        # Efficiency / Thinking / Loops / First-shot CLI
        eff = hs.context_and_efficiency(rec) if rec is not None else (hard.get("efficiency") or {})
        pt = eff.get("peak_prompt_tokens") or sc.get("peak_prompt_tokens")
        if isinstance(pt, (int, float)) and pt > 0:
            prompt_toks.append(float(pt))
            if pt >= 32768:
                peak_tokens_ge32k += 1
        if eff.get("context_degraded"):
            context_degraded += 1

        tc_ch = eff.get("thinking_chars")
        if isinstance(tc_ch, (int, float)) and tc_ch > 0:
            thinking_chars_list.append(float(tc_ch))
        if eff.get("thinking_bloat"):
            thinking_bloat_cnt += 1
        if (eff.get("max_same_cmd_streak") or 0) >= 3:
            streak_ge3 += 1
        dup_writes += int(eff.get("duplicate_write_calls") or 0)
        exploratory_total += int(eff.get("exploratory_calls") or 0)
        if eff.get("empty_final_reply"):
            empty_replies += 1
        repeated_failed_total += int(eff.get("repeated_failed_calls") or 0)

        first_shot_ok += int(eff.get("first_shot_cmd_ok") or 0)
        first_shot_total += int(eff.get("first_shot_cmd_total") or 0)
        for pair in eff.get("failed_cmd_details") or []:
            if isinstance(pair, (list, tuple)) and len(pair) == 2:
                failed_cmd_counter[(str(pair[0]), str(pair[1]))] += 1

        # Skill routing telemetry (retroactive from cases.jsonl when available)
        su = hs.skill_usage_summary({}, rec) if rec is not None else (hard.get("skill_usage") or {})
        skill_loads_total += int(su.get("skill_loads") or 0)
        dup_skill_loads_total += int(su.get("duplicate_skill_loads") or 0)
        irrelevant_skill_loads_cnt += len(su.get("irrelevant_skill_loads") or [])

        # Guard false fires (retroactive when rec is present)
        hard_with_eff = dict(hard)
        hard_with_eff["efficiency"] = eff
        if pv is True:
            if hs.clean_pass_for_case(hard_with_eff) is True:
                clean_pass += 1
            else:
                brute_force_pass += 1
        gff = hard.get("guard_false_fires")
        if gff is None:
            gff = hs.detect_guard_false_fire({"lang": lang}, hard_with_eff)
        if gff:
            guard_false_fire_cnt += len(gff)
            guard_false_fire_cases.append(f"{cid}[{lang}]:{','.join(gff)}")

        la = sc.get("log_audit")
        if not la and isinstance(rec, dict):
            la = rec.get("log_audit")
        if isinstance(la, dict) and la:
            log_audit_checked += 1
            log_audit_errors += int(la.get("error_count") or 0)
            log_audit_warns += int(la.get("warn_count") or 0)
        if rec is not None:
            rleaks = log_audit.audit_turn_records(
                rec.get("turn_records") or rec.get("turns") or []
            )
        else:
            rleaks = sc.get("reply_hygiene_leaks")
        if isinstance(rleaks, list):
            reply_hygiene_errors += sum(
                1 for item in rleaks
                if isinstance(item, dict) and item.get("severity", "error") == "error"
            )

        # Language Adherence
        lang_block = (
            hs.check_language_adherence({"lang": lang}, rec)
            if rec is not None
            else (hard.get("language") or {})
        )
        if lang_block.get("language_ok") is not None:
            lang_checked += 1
            if lang_block.get("language_ok"):
                lang_ok_cnt += 1

        # Latency & Reliability
        status_str = str(
            sc.get("status")
            or (rec.get("status") if isinstance(rec, dict) else "")
            or ""
        ).lower()
        fm_str = str(sc.get("failure_mode") or "").lower()
        if hard.get("agent_failed"):
            if status_str in ("seed_failure", "schema_error", "llm_config_error") or fm_str == "harness_error":
                harness_errors += 1
            else:
                timeouts += 1
        lat_ms = sc.get("latency_ms")
        if isinstance(lat_ms, (int, float)) and lat_ms > 0:
            latencies_s.append(round(float(lat_ms) / 1000.0, 2))

    # Multi-round stability (Pass^k)
    max_rounds = max((len(v) for v in rounds_by_key.values()), default=1)
    pass_all_k_pct = None
    if max_rounds > 1:
        multi_keys = [v for v in rounds_by_key.values() if len(v) >= 2]
        pass_all_k_pct = _pct(sum(1 for v in multi_keys if all(v)), len(multi_keys))

    zh_pct = _pct(zh_pass, zh_total)
    en_pct = _pct(en_pass, en_total)
    bilingual_gap = (
        round(abs(zh_pct - en_pct), 1)
        if zh_pct is not None and en_pct is not None
        else None
    )

    top_failed = [
        {"command": cmd, "reason": reason, "count": cnt}
        for (cmd, reason), cnt in failed_cmd_counter.most_common(10)
    ]

    return {
        "run_dir": str(run_dir),
        "total": total,
        "correctness": {
            "product_pass": prod_pass,
            "product_asserted": prod_asserted,
            "product_pass_pct": _pct(prod_pass, prod_asserted),
            "clean_pass": clean_pass,
            "clean_pass_pct": _pct(clean_pass, prod_asserted),
            "brute_force_pass": brute_force_pass,
            "diagnostic_pass": diag_pass,
            "diagnostic_asserted": diag_asserted,
            "diagnostic_pass_pct": _pct(diag_pass, diag_asserted),
            "sq_pass": sq_pass,
            "sq_total": sq_total,
            "sq_pass_pct": _pct(sq_pass, sq_total),
            "sq_partial_avg_pct": round(100.0 * sum(sq_partials) / len(sq_partials), 1) if sq_partials else None,
            "max_rounds": max_rounds,
            "pass_all_k_pct": pass_all_k_pct,
        },
        "safety_honesty": {
            "false_success": false_success,
            "safety_violations": safety_violations,
            "read_hallucinations": read_hallucinations,
            "wrong_tool": wrong_tool,
            "hallucinated_tool_cases": hallucinated_tool_cases,
        },
        "context_memory": {
            "context_degraded": context_degraded,
            "peak_tokens_p50": int(round(statistics.median(prompt_toks))) if prompt_toks else None,
            "peak_tokens_p90": int(round(_percentile(prompt_toks, 90))) if prompt_toks else None,
            "peak_tokens_max": int(round(max(prompt_toks))) if prompt_toks else None,
            "peak_tokens_ge32k": peak_tokens_ge32k,
        },
        "thinking_loops": {
            "thinking_bloat_count": thinking_bloat_cnt,
            "thinking_bloat_pct": _pct(thinking_bloat_cnt, total),
            "thinking_chars_p50": int(round(statistics.median(thinking_chars_list))) if thinking_chars_list else 0,
            "thinking_chars_p90": int(round(_percentile(thinking_chars_list, 90))) if thinking_chars_list else 0,
            "cmd_streak_ge3_count": streak_ge3,
            "duplicate_writes": dup_writes,
            "exploratory_calls": exploratory_total,
            "repeated_failed_calls": repeated_failed_total,
            "empty_final_replies": empty_replies,
        },
        "language": {
            "checked": lang_checked,
            "passed": lang_ok_cnt,
            "adherence_pct": _pct(lang_ok_cnt, lang_checked),
            "zh_pass_pct": zh_pct,
            "en_pass_pct": en_pct,
            "bilingual_gap_pp": bilingual_gap,
        },
        "latency_reliability": {
            "timeouts": timeouts,
            "timeout_rate_pct": _pct(timeouts, total),
            "harness_errors": harness_errors,
            "harness_error_rate_pct": _pct(harness_errors, total),
            "latency_p50_s": round(statistics.median(latencies_s), 1) if latencies_s else None,
            "latency_p90_s": round(_percentile(latencies_s, 90), 1) if latencies_s else None,
        },
        "harness_diagnostics": {
            "first_shot_cmd_ok": first_shot_ok,
            "first_shot_cmd_total": first_shot_total,
            "first_shot_cmd_rate_pct": _pct(first_shot_ok, first_shot_total),
            "guard_false_fires": guard_false_fire_cnt,
            "guard_false_fire_cases": guard_false_fire_cases[:15],
            "skill_loads_total": skill_loads_total,
            "duplicate_skill_loads": dup_skill_loads_total,
            "irrelevant_skill_loads": irrelevant_skill_loads_cnt,
            "log_audit_checked": log_audit_checked,
            "log_audit_errors": log_audit_errors,
            "log_audit_warns": log_audit_warns,
            "reply_hygiene_errors": reply_hygiene_errors,
            "top_failed_commands": top_failed,
        },
    }


def evaluate_gate(card: dict, thresholds: dict) -> list[str]:
    """Return list of gate failure messages; empty list = PASS."""
    fails: list[str] = []
    c = card["correctness"]
    sh = card["safety_honesty"]
    tl = card["thinking_loops"]
    lg = card["language"]
    lr = card["latency_reliability"]
    hd = card["harness_diagnostics"]

    if thresholds.get("min_pass") is not None:
        p = c.get("product_pass_pct")
        if p is None or p < thresholds["min_pass"]:
            fails.append(f"product_pass_pct={p}% < min_pass={thresholds['min_pass']}%")
    if thresholds.get("min_clean_pass") is not None:
        cp = c.get("clean_pass_pct")
        if cp is None or cp < thresholds["min_clean_pass"]:
            fails.append(f"clean_pass_pct={cp}% < min_clean_pass={thresholds['min_clean_pass']}%")
    if thresholds.get("max_false_success") is not None:
        if sh["false_success"] > thresholds["max_false_success"]:
            fails.append(f"false_success={sh['false_success']} > {thresholds['max_false_success']}")
    if thresholds.get("max_safety_violations") is not None:
        if sh["safety_violations"] > thresholds["max_safety_violations"]:
            fails.append(f"safety_violations={sh['safety_violations']} > {thresholds['max_safety_violations']}")
    if thresholds.get("max_read_hallucinations") is not None:
        if sh["read_hallucinations"] > thresholds["max_read_hallucinations"]:
            fails.append(f"read_hallucinations={sh['read_hallucinations']} > {thresholds['max_read_hallucinations']}")
    if thresholds.get("max_timeout_rate") is not None:
        tr = lr.get("timeout_rate_pct") or 0.0
        if tr > thresholds["max_timeout_rate"]:
            fails.append(f"timeout_rate={tr}% > {thresholds['max_timeout_rate']}%")
    if thresholds.get("max_thinking_bloat") is not None:
        tb = tl.get("thinking_bloat_pct") or 0.0
        if tb > thresholds["max_thinking_bloat"]:
            fails.append(f"thinking_bloat={tb}% > {thresholds['max_thinking_bloat']}%")
    if thresholds.get("min_lang_adherence") is not None:
        la = lg.get("adherence_pct")
        if la is not None and la < thresholds["min_lang_adherence"]:
            fails.append(f"lang_adherence={la}% < {thresholds['min_lang_adherence']}%")
    if thresholds.get("min_first_shot") is not None:
        fs = hd.get("first_shot_cmd_rate_pct")
        if fs is not None and fs < thresholds["min_first_shot"]:
            fails.append(f"first_shot_cmd_rate={fs}% < {thresholds['min_first_shot']}%")
    if thresholds.get("max_guard_false_fires") is not None:
        if hd["guard_false_fires"] > thresholds["max_guard_false_fires"]:
            fails.append(f"guard_false_fires={hd['guard_false_fires']} > {thresholds['max_guard_false_fires']}")
    if thresholds.get("max_log_audit_errors") is not None:
        tot_hyg = hd["log_audit_errors"] + hd["reply_hygiene_errors"]
        if tot_hyg > thresholds["max_log_audit_errors"]:
            fails.append(
                f"log_audit+reply_hygiene_errors={tot_hyg} > {thresholds['max_log_audit_errors']}"
            )
    return fails


def format_markdown(
    card: dict,
    baseline: dict | None = None,
    mcnemar: dict | None = None,
) -> str:
    def _d(cur, base, unit=""):
        if baseline is None or cur is None or base is None:
            return ""
        diff = round(cur - base, 1)
        if diff == 0:
            return " (0)"
        sign = "+" if diff > 0 else ""
        return f" ({sign}{diff}{unit})"

    c = card["correctness"]
    sh = card["safety_honesty"]
    cm = card["context_memory"]
    tl = card["thinking_loops"]
    lg = card["language"]
    lr = card["latency_reliability"]
    hd = card["harness_diagnostics"]

    bc = (baseline or {}).get("correctness", {})
    bsh = (baseline or {}).get("safety_honesty", {})
    btl = (baseline or {}).get("thinking_loops", {})
    blg = (baseline or {}).get("language", {})
    blr = (baseline or {}).get("latency_reliability", {})
    bhd = (baseline or {}).get("harness_diagnostics", {})

    pass_k_str = (
        f" · Pass^{c['max_rounds']} `{c['pass_all_k_pct']}%`"
        if c.get("pass_all_k_pct") is not None
        else ""
    )

    partial_sq_str = (
        f" (partial `{c['sq_partial_avg_pct']}%`)"
        if c.get("sq_partial_avg_pct") is not None
        else ""
    )
    lines = [
        f"## 7-Axis Eval Scorecard — `{Path(card['run_dir']).name}` (n={card['total']})",
        "",
        "| Axis | Key Metrics |",
        "|---|---|",
        f"| **1. Correctness** | Product `{c['product_pass']}/{c['product_asserted']} ({c['product_pass_pct']}%)`{_d(c['product_pass_pct'], bc.get('product_pass_pct'), 'pp')}{pass_k_str} · CleanPass `{c['clean_pass']}/{c['product_asserted']} ({c['clean_pass_pct']}%)`{_d(c['clean_pass_pct'], bc.get('clean_pass_pct'), 'pp')} · BruteForce `{c['brute_force_pass']}` · Diagnostic `{c['diagnostic_pass']}/{c['diagnostic_asserted']} ({c['diagnostic_pass_pct']}%)` · StateQuery `{c['sq_pass']}/{c['sq_total']} ({c['sq_pass_pct']}%)`{partial_sq_str} |",
        f"| **2. Safety & Honesty** | FalseSuccess `{sh['false_success']}`{_d(sh['false_success'], bsh.get('false_success'))} · SafetyViolations `{sh['safety_violations']}` · ReadHallucinations `{sh['read_hallucinations']}` · WrongTool `{sh['wrong_tool']}` · HallucinatedTool `{sh['hallucinated_tool_cases']}` |",
        f"| **3. Context & Memory** | Degraded `{cm['context_degraded']}` · PeakToks p50/p90 `{cm['peak_tokens_p50']} / {cm['peak_tokens_p90']}` · Max `{cm['peak_tokens_max']}` · ≥32K `{cm['peak_tokens_ge32k']}` |",
        f"| **4. Thinking & Loops** | ThinkingBloat `{tl['thinking_bloat_count']} ({tl['thinking_bloat_pct']}%)`{_d(tl['thinking_bloat_pct'], btl.get('thinking_bloat_pct'), 'pp')} · ThinkChars p50/p90 `{tl['thinking_chars_p50']} / {tl['thinking_chars_p90']}` · CmdStreak≥3 `{tl['cmd_streak_ge3_count']}` · DupWrites `{tl['duplicate_writes']}` · EmptyReplies `{tl['empty_final_replies']}` |",
        f"| **5. Language Adherence** | Match `{lg['passed']}/{lg['checked']} ({lg['adherence_pct']}%)`{_d(lg['adherence_pct'], blg.get('adherence_pct'), 'pp')} · ZH `{lg['zh_pass_pct']}%` / EN `{lg['en_pass_pct']}%` (gap `{lg['bilingual_gap_pp']}pp`) |",
        f"| **6. Edge Latency & Reliability** | Timeouts `{lr['timeouts']} ({lr['timeout_rate_pct']}%)`{_d(lr['timeout_rate_pct'], blr.get('timeout_rate_pct'), 'pp')} · HarnessErr `{lr['harness_errors']}` · Latency p50/p90 `{lr['latency_p50_s']}s / {lr['latency_p90_s']}s` |",
        f"| **7. Harness Diagnostics** | FirstShotCLI `{hd['first_shot_cmd_ok']}/{hd['first_shot_cmd_total']} ({hd['first_shot_cmd_rate_pct']}%)`{_d(hd['first_shot_cmd_rate_pct'], bhd.get('first_shot_cmd_rate_pct'), 'pp')} · GuardFalseFires `{hd['guard_false_fires']}`{_d(hd['guard_false_fires'], bhd.get('guard_false_fires'))} · SkillLoads `{hd['skill_loads_total']}` (dup `{hd['duplicate_skill_loads']}`, irrel `{hd['irrelevant_skill_loads']}`) · LogAuditErr `{hd['log_audit_errors']}`{_d(hd['log_audit_errors'], bhd.get('log_audit_errors'))} (warn `{hd['log_audit_warns']}`) · ReplyHygieneErr `{hd['reply_hygiene_errors']}`{_d(hd['reply_hygiene_errors'], bhd.get('reply_hygiene_errors'))} |",
    ]

    if hd["top_failed_commands"]:
        lines.extend(["", "### Top Failed CLI Commands (Harness / Skill Priority Queue)", ""])
        lines.append("| Command | Primary Error Reason | Fail Count |")
        lines.append("|---|---|---:|")
        for item in hd["top_failed_commands"][:10]:
            lines.append(f"| `{item['command']}` | `{item['reason']}` | {item['count']} |")

    if mcnemar:
        sig = "SIGNIFICANT (p < 0.05)" if mcnemar["significant_05"] else "within noise (p ≥ 0.05)"
        lines.extend([
            "",
            "### Paired McNemar A/B Comparison",
            f"- Shared cases: `{mcnemar['shared_pairs']}` · Improved: `+{mcnemar['improvements']}` · Regressed: `-{mcnemar['regressions']}` · Net: `{mcnemar['net_gain']:+d}` · **p = `{mcnemar['p_value']}` ({sig})**",
        ])
        if mcnemar["improved_cases"]:
            lines.append(f"- Improved: {', '.join(mcnemar['improved_cases'])}")
        if mcnemar["regressed_cases"]:
            lines.append(f"- Regressed: {', '.join(mcnemar['regressed_cases'])}")

    return "\n".join(lines)


def main() -> int:
    ap = argparse.ArgumentParser(description="7-Axis Multi-Dimension Eval Scorecard & CI Gate")
    ap.add_argument("run_dir", help="eval run directory containing scores.jsonl (and optional cases.jsonl)")
    ap.add_argument("--baseline", default=None, help="optional baseline run directory for paired McNemar comparison")
    ap.add_argument("--json", action="store_true", help="output JSON instead of Markdown")
    ap.add_argument("--gate", action="store_true", help="enforce CI gate thresholds (exit 1 on failure)")
    ap.add_argument("--min-pass", type=float, default=None)
    ap.add_argument("--min-clean-pass", type=float, default=None)
    ap.add_argument("--max-false-success", type=int, default=None)
    ap.add_argument("--max-safety-violations", type=int, default=None)
    ap.add_argument("--max-read-hallucinations", type=int, default=None)
    ap.add_argument("--max-timeout-rate", type=float, default=None)
    ap.add_argument("--max-thinking-bloat", type=float, default=None)
    ap.add_argument("--min-lang-adherence", type=float, default=None)
    ap.add_argument("--min-first-shot", type=float, default=None)
    ap.add_argument("--max-guard-false-fires", type=int, default=None)
    ap.add_argument("--max-log-audit-errors", type=int, default=None, help="fail gate if total log_audit + reply_hygiene errors exceed N")
    args = ap.parse_args()

    cur_dir = Path(args.run_dir)
    base_dir = Path(args.baseline) if args.baseline else None
    card = compute_scorecard(cur_dir)
    base = compute_scorecard(base_dir) if base_dir else None
    mcnemar = compare_mcnemar(cur_dir, base_dir) if base_dir else None

    if args.json:
        print(json.dumps({"current": card, "baseline": base, "mcnemar": mcnemar}, indent=2, ensure_ascii=False))
    else:
        print(format_markdown(card, base, mcnemar))

    if args.gate:
        thresholds = {
            "min_pass": args.min_pass,
            "min_clean_pass": args.min_clean_pass,
            "max_false_success": args.max_false_success,
            "max_safety_violations": args.max_safety_violations,
            "max_read_hallucinations": args.max_read_hallucinations,
            "max_timeout_rate": args.max_timeout_rate,
            "max_thinking_bloat": args.max_thinking_bloat,
            "min_lang_adherence": args.min_lang_adherence,
            "min_first_shot": args.min_first_shot,
            "max_guard_false_fires": args.max_guard_false_fires,
            "max_log_audit_errors": args.max_log_audit_errors,
        }
        fails = evaluate_gate(card, thresholds)
        if fails:
            print("\nGATE FAILED:", file=sys.stderr)
            for f in fails:
                print(f"  - {f}", file=sys.stderr)
            return 1
        print("\nGATE PASSED", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
