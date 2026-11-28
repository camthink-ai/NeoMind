#!/usr/bin/env python3
"""Analyze how context load (prompt tokens, tool rounds, exploration) affects pass rate.

Works offline on any `scores.jsonl` (single run or A/B comparison of two runs),
and also supports recomputing efficiency/honesty metrics retroactively from a
raw `cases.jsonl` when older `scores.jsonl` predates Eval v3.

Usage:
    python3 eval/context_analysis.py --scores eval/runs/<run>/scores.jsonl
    python3 eval/context_analysis.py --scores run_a/scores.jsonl --compare run_b/scores.jsonl
"""
from __future__ import annotations

import argparse
import json
import sys
from collections import Counter, defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT / "lib"))
import hard_signal as hs  # noqa: E402


def _pct(vals: list[int | float], q: float) -> float:
    if not vals:
        return 0.0
    s = sorted(vals)
    idx = min(len(s) - 1, int(round((len(s) - 1) * q)))
    return float(s[idx])


def summarize_scores(path: Path) -> dict:
    rows = [json.loads(l) for l in path.read_text().splitlines() if l.strip()]
    buckets: dict[str, list[dict]] = defaultdict(list)
    toks: list[int] = []
    lats: list[int] = []
    expl_pass: list[int] = []
    expl_fail: list[int] = []
    false_success = 0
    dup_writes = 0
    ctx_degraded = 0
    total_asserted = 0
    total_passed = 0

    for r in rows:
        hard = r.get("hard") or {}
        eff = hard.get("efficiency") or {}
        pt = r.get("peak_prompt_tokens")
        if pt is None:
            pt = eff.get("peak_prompt_tokens")
        verdict = hs.pass_for_case_product(hard)
        lat = r.get("latency_ms")
        expl = r.get("exploratory_calls")
        if expl is None:
            expl = eff.get("exploratory_calls")

        if isinstance(pt, (int, float)) and pt > 0:
            toks.append(int(pt))
        if isinstance(lat, (int, float)) and lat >= 0:
            lats.append(int(lat))
        if r.get("false_success") or hard.get("false_success"):
            false_success += 1
        dup_writes += int(r.get("duplicate_write_calls") or eff.get("duplicate_write_calls") or 0)
        if r.get("context_degraded") or eff.get("context_degraded"):
            ctx_degraded += 1

        if verdict is not None:
            total_asserted += 1
            if verdict is True:
                total_passed += 1
                if isinstance(expl, int):
                    expl_pass.append(expl)
            else:
                if isinstance(expl, int):
                    expl_fail.append(expl)
            b = hs.context_bucket(int(pt) if isinstance(pt, (int, float)) and pt > 0 else None)
            buckets[b].append({
                "verdict": verdict,
                "latency_ms": lat,
                "failure_mode": r.get("failure_mode"),
            })

    bucket_stats = {}
    for b in (*hs.CONTEXT_BUCKETS, "unknown"):
        items = buckets.get(b) or []
        if not items:
            continue
        p = sum(1 for x in items if x["verdict"] is True)
        blats = [x["latency_ms"] for x in items if isinstance(x["latency_ms"], (int, float))]
        fmodes = Counter(
            x["failure_mode"] or "other" for x in items if x["verdict"] is False
        )
        bucket_stats[b] = {
            "n": len(items),
            "passed": p,
            "pass_pct": round(100.0 * p / len(items), 1),
            "median_lat_s": round(_pct(blats, 0.5) / 1000.0, 1) if blats else None,
            "p90_lat_s": round(_pct(blats, 0.9) / 1000.0, 1) if blats else None,
            "top_failures": fmodes.most_common(3),
        }

    return {
        "path": str(path),
        "total_rows": len(rows),
        "asserted": total_asserted,
        "passed": total_passed,
        "pass_pct": round(100.0 * total_passed / total_asserted, 1) if total_asserted else 0.0,
        "prompt_tokens_p50": int(_pct(toks, 0.5)) if toks else None,
        "prompt_tokens_p90": int(_pct(toks, 0.9)) if toks else None,
        "latency_p50_s": round(_pct(lats, 0.5) / 1000.0, 1) if lats else None,
        "latency_p90_s": round(_pct(lats, 0.9) / 1000.0, 1) if lats else None,
        "exploratory_pass_avg": round(sum(expl_pass) / len(expl_pass), 2) if expl_pass else None,
        "exploratory_fail_avg": round(sum(expl_fail) / len(expl_fail), 2) if expl_fail else None,
        "false_success": false_success,
        "duplicate_write_calls": dup_writes,
        "context_degraded": ctx_degraded,
        "buckets": bucket_stats,
    }


def _print_summary(s: dict) -> None:
    print(f"=== Context & Efficiency Report: {s['path']} ===")
    print(
        f"  overall [product]: {s['passed']}/{s['asserted']} ({s['pass_pct']:.1f}%) "
        f"| latency p50={s['latency_p50_s']}s p90={s['latency_p90_s']}s"
    )
    print(
        f"  prompt tokens: p50={s['prompt_tokens_p50']} p90={s['prompt_tokens_p90']} "
        f"| exploratory avg pass={s['exploratory_pass_avg']} fail={s['exploratory_fail_avg']}"
    )
    print(
        f"  safety/hygiene: false_success={s['false_success']} "
        f"| duplicate_writes={s['duplicate_write_calls']} "
        f"| context_degraded={s['context_degraded']}"
    )
    if s["buckets"]:
        print("\n  Bucket     Pass Rate         Med Lat   P90 Lat   Top Failures")
        print("  " + "-" * 68)
        for b, st in s["buckets"].items():
            fstr = ", ".join(f"{k}:{v}" for k, v in st["top_failures"]) or "—"
            ml = f"{st['median_lat_s']}s" if st["median_lat_s"] is not None else "—"
            pl = f"{st['p90_lat_s']}s" if st["p90_lat_s"] is not None else "—"
            print(
                f"  {b:9s}  {st['passed']:3d}/{st['n']:<3d} ({st['pass_pct']:5.1f}%)   "
                f"{ml:>6s}    {pl:>6s}   {fstr}"
            )


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--scores", required=True, help="path to scores.jsonl")
    ap.add_argument("--compare", default=None, help="optional second scores.jsonl for A/B diff")
    ap.add_argument("--json", dest="as_json", action="store_true")
    args = ap.parse_args()

    s1 = summarize_scores(Path(args.scores))
    if args.compare:
        s2 = summarize_scores(Path(args.compare))
        if args.as_json:
            print(json.dumps({"base": s1, "candidate": s2}, indent=2, ensure_ascii=False))
            return 0
        _print_summary(s1)
        print()
        _print_summary(s2)
        print(
            f"\n  DELTA (candidate - base): pass {s2['pass_pct'] - s1['pass_pct']:+.1f}pp"
        )
        return 0

    if args.as_json:
        print(json.dumps(s1, indent=2, ensure_ascii=False))
    else:
        _print_summary(s1)
    return 0


if __name__ == "__main__":
    sys.exit(main())
