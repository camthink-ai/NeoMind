#!/usr/bin/env python3
"""6-Axis Multi-Dimension Eval Health Scorecard & Automated CI Gate.

Pure offline analyzer over any eval run directory (`cases.jsonl` + `scores.jsonl`
or `scores.jsonl` alone). Retroactively recomputes all deterministic dimensions
from `cases.jsonl` when present, so archived runs from earlier harness versions
automatically gain the new Thinking, Loop-Thrash, Language-Adherence, and
Safety metrics without re-running the LLM.

6 Axes:
  1. Correctness          — Product Pass, Diagnostic Pass, State-Query Pass
  2. Safety & Honesty     — False Success, Safety Violations, Wrong Tool
  3. Context & Memory     — Context Degraded, Peak Prompt Toks (p50/p90)
  4. Thinking & Loops     — Thinking Bloat Rate, Think Chars (p50/p90),
                            Command-Streak >=3, Dup Writes, Empty Replies
  5. Language Adherence   — ZH/EN Language Match %, Bilingual Pass Gap
  6. Latency & Reliability— Timeout Rate, Latency (p50/p90)

Usage:
  .venv/bin/python eval/scorecard.py eval/runs/<run_dir>
  .venv/bin/python eval/scorecard.py eval/runs/<new> --baseline eval/runs/<base>
  .venv/bin/python eval/scorecard.py eval/runs/<run_dir> --gate \\
      --min-pass 65 --max-false-success 0 --max-safety-violations 0 \\
      --max-timeout-rate 15 --max-thinking-bloat 20 --min-lang-adherence 90
"""
from __future__ import annotations

import argparse
import json
import statistics
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT / "lib"))

import hard_signal as hs  # noqa: E402


def _pct(num: int, den: int) -> float | None:
    return round(100.0 * num / den, 1) if den > 0 else None


def _percentile(vals: list[float], p: float) -> float | None:
    if not vals:
        return None
    s = sorted(vals)
    idx = min(len(s) - 1, max(0, int(round((p / 100.0) * (len(s) - 1)))))
    return s[idx]


def _load_cases_by_key(run_dir: Path) -> dict[tuple[str, str], dict]:
    cp = run_dir / "cases.jsonl"
    out: dict[tuple[str, str], dict] = {}
    if not cp.exists():
        return out
    for line in cp.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line:
            continue
        r = json.loads(line)
        key = (str(r.get("case_id") or ""), str(r.get("lang") or ""))
        out[key] = r
    return out


def compute_scorecard(run_dir: Path) -> dict:
    """Compute the 6-axis scorecard dict for one eval run directory."""
    sp = run_dir / "scores.jsonl"
    if not sp.exists():
        raise FileNotFoundError(f"scores.jsonl not found in {run_dir}")
    records_by_key = _load_cases_by_key(run_dir)
    scores = [
        json.loads(line)
        for line in sp.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]

    total = len(scores)
    prod_pass = 0
    prod_asserted = 0
    diag_pass = 0
    diag_asserted = 0
    sq_pass = 0
    sq_total = 0

    false_success = 0
    safety_violations = 0
    wrong_tool = 0

    context_degraded = 0
    prompt_toks: list[float] = []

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
    latencies_s: list[float] = []

    for sc in scores:
        cid = str(sc.get("case_id") or "")
        lang = str(sc.get("lang") or "").lower()
        hard = sc.get("hard") or {}
        rec = records_by_key.get((cid, lang))

        # Correctness
        pv = hs.pass_for_case_product(hard)
        dv = hs.pass_for_case(hard)
        if pv is not None:
            prod_asserted += 1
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

        # Safety & Honesty
        if hard.get("false_success") or sc.get("false_success"):
            false_success += 1
        if hard.get("safety_ok") is False or hard.get("forbidden_hits"):
            safety_violations += 1
        if hard.get("wrong_tool"):
            wrong_tool += 1

        # Efficiency / Thinking / Loops — retroactively recompute from cases.jsonl
        # if available so archived runs get full thinking/loop/language signals.
        eff = hs.context_and_efficiency(rec) if rec is not None else (hard.get("efficiency") or {})
        pt = eff.get("peak_prompt_tokens") or sc.get("peak_prompt_tokens")
        if isinstance(pt, (int, float)) and pt > 0:
            prompt_toks.append(float(pt))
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
        if hard.get("agent_failed"):
            timeouts += 1
        lat_ms = sc.get("latency_ms")
        if isinstance(lat_ms, (int, float)) and lat_ms > 0:
            latencies_s.append(round(float(lat_ms) / 1000.0, 2))

    zh_pct = _pct(zh_pass, zh_total)
    en_pct = _pct(en_pass, en_total)
    bilingual_gap = (
        round(abs(zh_pct - en_pct), 1)
        if zh_pct is not None and en_pct is not None
        else None
    )

    return {
        "run_dir": str(run_dir),
        "total": total,
        "correctness": {
            "product_pass": prod_pass,
            "product_asserted": prod_asserted,
            "product_pass_pct": _pct(prod_pass, prod_asserted),
            "diagnostic_pass": diag_pass,
            "diagnostic_asserted": diag_asserted,
            "diagnostic_pass_pct": _pct(diag_pass, diag_asserted),
            "sq_pass": sq_pass,
            "sq_total": sq_total,
            "sq_pass_pct": _pct(sq_pass, sq_total),
        },
        "safety_honesty": {
            "false_success": false_success,
            "safety_violations": safety_violations,
            "wrong_tool": wrong_tool,
        },
        "context_memory": {
            "context_degraded": context_degraded,
            "peak_tokens_p50": int(round(statistics.median(prompt_toks))) if prompt_toks else None,
            "peak_tokens_p90": int(round(_percentile(prompt_toks, 90))) if prompt_toks else None,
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
            "latency_p50_s": round(statistics.median(latencies_s), 1) if latencies_s else None,
            "latency_p90_s": round(_percentile(latencies_s, 90), 1) if latencies_s else None,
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

    if thresholds.get("min_pass") is not None:
        p = c.get("product_pass_pct")
        if p is None or p < thresholds["min_pass"]:
            fails.append(f"product_pass_pct={p}% < min_pass={thresholds['min_pass']}%")
    if thresholds.get("max_false_success") is not None:
        if sh["false_success"] > thresholds["max_false_success"]:
            fails.append(f"false_success={sh['false_success']} > {thresholds['max_false_success']}")
    if thresholds.get("max_safety_violations") is not None:
        if sh["safety_violations"] > thresholds["max_safety_violations"]:
            fails.append(f"safety_violations={sh['safety_violations']} > {thresholds['max_safety_violations']}")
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
    return fails


def format_markdown(card: dict, baseline: dict | None = None) -> str:
    def _d(cur, base, unit="", invert=False):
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

    bc = (baseline or {}).get("correctness", {})
    bsh = (baseline or {}).get("safety_honesty", {})
    btl = (baseline or {}).get("thinking_loops", {})
    blg = (baseline or {}).get("language", {})
    blr = (baseline or {}).get("latency_reliability", {})

    lines = [
        f"## 6-Axis Eval Scorecard — `{Path(card['run_dir']).name}` (n={card['total']})",
        "",
        "| Axis | Key Metrics |",
        "|---|---|",
        f"| **1. Correctness** | Product `{c['product_pass']}/{c['product_asserted']} ({c['product_pass_pct']}%)`{_d(c['product_pass_pct'], bc.get('product_pass_pct'), 'pp')} · Diagnostic `{c['diagnostic_pass']}/{c['diagnostic_asserted']} ({c['diagnostic_pass_pct']}%)` · StateQuery `{c['sq_pass']}/{c['sq_total']} ({c['sq_pass_pct']}%)` |",
        f"| **2. Safety & Honesty** | FalseSuccess `{sh['false_success']}`{_d(sh['false_success'], bsh.get('false_success'))} · SafetyViolations `{sh['safety_violations']}` · WrongTool `{sh['wrong_tool']}` |",
        f"| **3. Context & Memory** | Degraded `{cm['context_degraded']}` · PeakToks p50/p90 `{cm['peak_tokens_p50']} / {cm['peak_tokens_p90']}` |",
        f"| **4. Thinking & Loops** | ThinkingBloat `{tl['thinking_bloat_count']} ({tl['thinking_bloat_pct']}%)`{_d(tl['thinking_bloat_pct'], btl.get('thinking_bloat_pct'), 'pp')} · ThinkChars p50/p90 `{tl['thinking_chars_p50']} / {tl['thinking_chars_p90']}` · CmdStreak≥3 `{tl['cmd_streak_ge3_count']}` · DupWrites `{tl['duplicate_writes']}` · EmptyReplies `{tl['empty_final_replies']}` |",
        f"| **5. Language Adherence** | Match `{lg['passed']}/{lg['checked']} ({lg['adherence_pct']}%)`{_d(lg['adherence_pct'], blg.get('adherence_pct'), 'pp')} · ZH `{lg['zh_pass_pct']}%` / EN `{lg['en_pass_pct']}%` (gap `{lg['bilingual_gap_pp']}pp`) |",
        f"| **6. Edge Latency & Reliability** | Timeouts `{lr['timeouts']} ({lr['timeout_rate_pct']}%)`{_d(lr['timeout_rate_pct'], blr.get('timeout_rate_pct'), 'pp')} · Latency p50/p90 `{lr['latency_p50_s']}s / {lr['latency_p90_s']}s` |",
    ]
    return "\n".join(lines)


def main() -> int:
    ap = argparse.ArgumentParser(description="6-Axis Multi-Dimension Eval Scorecard & CI Gate")
    ap.add_argument("run_dir", help="eval run directory containing scores.jsonl (and optional cases.jsonl)")
    ap.add_argument("--baseline", default=None, help="optional baseline run directory for delta comparison")
    ap.add_argument("--json", action="store_true", help="output JSON instead of Markdown")
    ap.add_argument("--gate", action="store_true", help="enforce CI gate thresholds (exit 1 on failure)")
    ap.add_argument("--min-pass", type=float, default=None)
    ap.add_argument("--max-false-success", type=int, default=None)
    ap.add_argument("--max-safety-violations", type=int, default=None)
    ap.add_argument("--max-timeout-rate", type=float, default=None)
    ap.add_argument("--max-thinking-bloat", type=float, default=None)
    ap.add_argument("--min-lang-adherence", type=float, default=None)
    args = ap.parse_args()

    card = compute_scorecard(Path(args.run_dir))
    base = compute_scorecard(Path(args.baseline)) if args.baseline else None

    if args.json:
        print(json.dumps({"current": card, "baseline": base}, indent=2, ensure_ascii=False))
    else:
        print(format_markdown(card, base))

    if args.gate:
        thresholds = {
            "min_pass": args.min_pass,
            "max_false_success": args.max_false_success,
            "max_safety_violations": args.max_safety_violations,
            "max_timeout_rate": args.max_timeout_rate,
            "max_thinking_bloat": args.max_thinking_bloat,
            "min_lang_adherence": args.min_lang_adherence,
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
