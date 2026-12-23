#!/usr/bin/env python3
"""Parallel sharded eval runner (Eval v2 — supports regression suites & full runs,
cloud APIs and local multi-slot llama-server).

Splits either:
  - `--mode regression` (default): shards case IDs from `--suite` / `--regression-set`
    across N balanced workers (each running `run_eval.py regression`).
  - `--mode run`: shards workflows from `eval/cases` across N balanced workers.

Each worker gets its own private MQTT port (`NEOMIND_EVAL_MQTT_PORT=auto` or
dedicated port) and run subdir, then merges `scores.jsonl` + `cases.jsonl` and
prints a unified product/diagnostic/tier/baseline summary.

Examples:
  # Cloud API (6 workers, 69 tasks mixed zh/en -> ~5-8 min):
  AGENT_LLM_BACKEND_TYPE=openai AGENT_LLM_ENDPOINT=... AGENT_LLM_MODEL=deepseek-chat \\
    AGENT_LLM_API_KEY=... python3 eval/shard_run.py \\
    --suite core69 --lang mixed --rounds 1 --workers 6 --adaptive-timeout \\
    --out-dir eval/runs/deepseek-core69

  # Local GPU (2-slot llama-server -np 2, canary screen -> ~6-8 min):
  AGENT_LLM_BACKEND_TYPE=llamacpp AGENT_LLM_ENDPOINT=http://127.0.0.1:29375 \\
    AGENT_LLM_MODEL=spark-x2.6-1.7b AGENT_LLM_API_KEY=none AGENT_LLM_THINKING=true \\
    python3 eval/shard_run.py --suite canary --lang mixed --rounds 1 --workers 2 \\
    --adaptive-timeout --out-dir eval/runs/spark17-canary
"""
from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT / "lib"))
import hard_signal  # noqa: E402

SUITE_FILES: dict[str, str] = {
    "canary": "regression_set_canary24.txt",
    "context": "regression_set_context.txt",
    "v14": "regression_set_v14.txt",
    "core69": "regression_set.txt",
    "full": "regression_set.txt",
    "core40": "regression_set_core40.txt",
    "vision": "regression_set_vision.txt",
    "pro16": "regression_set_composite_pro16.txt",
    "hard82": "regression_set_composite_hard82.txt",
    "hard77": "regression_set_composite_hard77_text.txt",
    "vlm5": "regression_set_composite_vlm5.txt",
    "realworld48": "regression_set_realworld_48.txt",
    "safety": "regression_set_safety.txt",
    "broad": "regression_set_broad.txt",
    "general": "regression_set_general.txt",
}


def workflow_counts(lang: str = "en") -> dict[str, int]:
    probe_lang = "zh" if lang in ("zh", "mixed", "both") else "en"
    cases = ROOT / "cases" / probe_lang
    return {
        d.name: len(list(d.glob("*.json")))
        for d in sorted(cases.iterdir())
        if d.is_dir()
    }


def balanced_shards(counts: dict[str, int], n: int) -> tuple[list[list[str]], list[int]]:
    """Greedy largest-first bin packing by case count."""
    shards: list[list[str]] = [[] for _ in range(n)]
    loads = [0] * n
    for wf, c in sorted(counts.items(), key=lambda kv: -kv[1]):
        i = loads.index(min(loads))
        shards[i].append(wf)
        loads[i] += c
    return shards, loads


def round_robin_shards(items: list[str], n: int) -> list[list[str]]:
    """Distribute case IDs across N workers while balancing simple/multi tiers."""
    shards: list[list[str]] = [[] for _ in range(n)]
    multi = [c for c in items if hard_signal.tier_of(c) == "multi"]
    simple = [c for c in items if hard_signal.tier_of(c) != "multi"]
    ordered = multi + simple
    for idx, cid in enumerate(ordered):
        shards[idx % n].append(cid)
    return [s for s in shards if s]


def _resolve_set_path(suite: str | None, regression_set: str | None) -> Path:
    if regression_set:
        return Path(regression_set)
    if suite and suite in SUITE_FILES:
        return ROOT / SUITE_FILES[suite]
    return ROOT / "regression_set.txt"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mode", choices=["regression", "run"], default="regression")
    ap.add_argument("--suite", choices=sorted(SUITE_FILES.keys()), default=None)
    ap.add_argument("--regression-set", default=None)
    ap.add_argument("--workers", type=int, default=4)
    ap.add_argument("--out-dir", required=True)
    ap.add_argument("--baseline", default=None)
    ap.add_argument("--lang", choices=["zh", "en", "both", "mixed"], default="both")
    ap.add_argument("--rounds", type=int, default=1)
    ap.add_argument("--case-timeout", type=int, default=None,
                    help="per-case cap (s); defaults to 600 (or 600*workers for local llamacpp)")
    ap.add_argument("--adaptive-timeout", action="store_true",
                    help="pass --adaptive-timeout to workers (simple=180s, multi=420s)")
    ap.add_argument("--no-prewarm", action="store_true",
                    help="disable background server pre-warming inside workers")
    ap.add_argument("--skip-multimodal", action="store_true")
    ap.add_argument("--include-multimodal", action="store_true")
    ap.add_argument("--skip-preflight", action="store_true")
    ap.add_argument("--allow-model-mismatch", action="store_true")
    args = ap.parse_args()

    workers = max(1, int(args.workers))
    backend_type = os.environ.get("AGENT_LLM_BACKEND_TYPE", "openai").lower()
    if args.case_timeout is None:
        # Local single-GPU llama-server splits memory bandwidth across N slots,
        # so scale its default cap; cloud APIs run independently per worker.
        if backend_type == "llamacpp" and not args.adaptive_timeout:
            case_timeout = 600 * workers
        else:
            case_timeout = 600
    else:
        case_timeout = max(30, int(args.case_timeout))

    out = Path(args.out_dir)
    out.mkdir(parents=True, exist_ok=True)

    env_common = dict(os.environ)
    if "AGENT_LLM_ENDPOINT" not in env_common or "AGENT_LLM_MODEL" not in env_common:
        print(
            "[shard] ERROR: AGENT_LLM_ENDPOINT and AGENT_LLM_MODEL must be set in env",
            file=sys.stderr,
        )
        return 2
    env_common.setdefault("AGENT_LLM_API_KEY", "none")
    env_common.setdefault("AGENT_LLM_BACKEND_TYPE", backend_type)

    procs = []
    t0 = time.time()
    print(
        f"[shard] mode={args.mode} lang={args.lang} backend={backend_type} "
        f"model={env_common['AGENT_LLM_MODEL']} workers={workers} "
        f"case_timeout={case_timeout}s adaptive={args.adaptive_timeout}"
    )

    if args.mode == "regression":
        set_path = _resolve_set_path(args.suite, args.regression_set)
        if not set_path.exists():
            print(f"[shard] regression set not found: {set_path}", file=sys.stderr)
            return 2
        case_ids = [
            l.strip() for l in set_path.read_text().splitlines()
            if l.strip() and not l.strip().startswith("#")
        ]
        shards = round_robin_shards(case_ids, workers)
        print(
            f"[shard] {len(case_ids)} case_ids from {set_path.name} -> "
            f"{len(shards)} shards: {[len(s) for s in shards]}"
        )
        for i, shard_ids in enumerate(shards):
            shard_set = out / f"shard{i}_set.txt"
            shard_set.write_text("\n".join(shard_ids) + "\n")
            env = dict(env_common)
            env["NEOMIND_EVAL_MQTT_PORT"] = "auto"
            cmd = [
                sys.executable, str(ROOT / "run_eval.py"), "regression",
                "--regression-set", str(shard_set),
                "--lang", args.lang,
                "--rounds", str(max(1, args.rounds)),
                "--run-dir", str(out / f"shard{i}"),
                "--case-timeout", str(case_timeout),
            ]
            if args.adaptive_timeout:
                cmd.append("--adaptive-timeout")
            if args.no_prewarm:
                cmd.append("--no-prewarm")
            if args.skip_multimodal:
                cmd.append("--skip-multimodal")
            if args.include_multimodal:
                cmd.append("--include-multimodal")
            if args.skip_preflight:
                cmd.append("--skip-preflight")
            if args.allow_model_mismatch:
                cmd.append("--allow-model-mismatch")
            logf = open(out / f"shard{i}.log", "w")
            p = subprocess.Popen(
                cmd, env=env, stdout=logf, stderr=subprocess.STDOUT, cwd=str(ROOT.parent)
            )
            procs.append((i, p, logf))
            print(f"[shard] worker {i} launched (pid {p.pid}, {len(shard_ids)} ids)")
    else:
        counts = workflow_counts(args.lang)
        total = sum(counts.values())
        shards, loads = balanced_shards(counts, workers)
        print(f"[shard] {total} cases / {len(counts)} workflows -> {workers} shards: {loads}")
        for i, shard in enumerate(shards):
            if not shard:
                continue
            env = dict(env_common)
            env["NEOMIND_EVAL_MQTT_PORT"] = "auto"
            cmd = [
                sys.executable, str(ROOT / "run_eval.py"), "run",
                "--lang", args.lang,
                "--workflow", ",".join(shard),
                "--run-dir", str(out / f"shard{i}"),
                "--case-timeout", str(case_timeout),
            ]
            if args.adaptive_timeout:
                cmd.append("--adaptive-timeout")
            if args.no_prewarm:
                cmd.append("--no-prewarm")
            if args.skip_multimodal:
                cmd.append("--skip-multimodal")
            if args.include_multimodal:
                cmd.append("--include-multimodal")
            if args.skip_preflight:
                cmd.append("--skip-preflight")
            if args.allow_model_mismatch:
                cmd.append("--allow-model-mismatch")
            logf = open(out / f"shard{i}.log", "w")
            p = subprocess.Popen(
                cmd, env=env, stdout=logf, stderr=subprocess.STDOUT, cwd=str(ROOT.parent)
            )
            procs.append((i, p, logf))
            print(f"[shard] worker {i} launched (pid {p.pid}, {loads[i]} cases)")

    rc_all = 0
    for i, p, logf in procs:
        rc = p.wait()
        logf.close()
        print(f"[shard] worker {i} exited rc={rc} ({time.time() - t0:.0f}s elapsed)")
        rc_all |= rc
    if rc_all:
        print("[shard] WARNING: at least one worker exited non-zero")

    # Merge scores.jsonl and cases.jsonl across shards.
    merged_scores = out / "scores.jsonl"
    merged_cases = out / "cases.jsonl"
    n_scores = 0
    with merged_scores.open("w") as sf, merged_cases.open("w") as cf:
        for i in range(len(procs)):
            sp = out / f"shard{i}" / "scores.jsonl"
            if sp.exists():
                for line in sp.read_text().splitlines():
                    if line.strip():
                        sf.write(line + "\n")
                        n_scores += 1
            cp = out / f"shard{i}" / "cases.jsonl"
            if cp.exists():
                for line in cp.read_text().splitlines():
                    if line.strip():
                        cf.write(line + "\n")
    wall = time.time() - t0
    print(f"[shard] merged {n_scores} trials -> {merged_scores} in {wall:.0f}s")

    rows = [json.loads(l) for l in merged_scores.read_text().splitlines() if l.strip()]
    prod = [hard_signal.pass_for_case_product(r.get("hard", {})) for r in rows]
    diag = [hard_signal.pass_for_case(r.get("hard", {})) for r in rows]
    prod_v = [v for v in prod if v is not None]
    diag_v = [v for v in diag if v is not None]
    p_ok = sum(1 for v in prod_v if v is True)
    d_ok = sum(1 for v in diag_v if v is True)
    timeouts = sum(1 for r in rows if r.get("status") == "timeout")
    print(
        f"[shard] RESULT: product {p_ok}/{len(prod_v)} ({100*p_ok/max(1,len(prod_v)):.1f}%) | "
        f"diagnostic {d_ok}/{len(diag_v)} ({100*d_ok/max(1,len(diag_v)):.1f}%) | "
        f"timeouts {timeouts}/{len(rows)}"
    )

    if args.baseline:
        base_path = Path(args.baseline)
        if base_path.is_dir():
            base_path = base_path / "scores.jsonl"
        base_rows = [
            json.loads(l) for l in base_path.read_text().splitlines() if l.strip()
        ]
        base = {
            f"{r['case_id']}[{r.get('lang', 'en')}]": hard_signal.pass_for_case_product(
                r.get("hard", {})
            )
            for r in base_rows
        }
        cur = {
            f"{r['case_id']}[{r.get('lang', 'en')}]": hard_signal.pass_for_case_product(
                r.get("hard", {})
            )
            for r in rows
        }
        up = sorted(k for k in cur if k in base and cur[k] is True and base[k] is False)
        dn = sorted(k for k in cur if k in base and cur[k] is False and base[k] is True)
        print(f"[shard] vs baseline: FAIL->PASS {len(up)} :: {up[:12]}")
        print(f"[shard] vs baseline: PASS->FAIL {len(dn)} :: {dn[:12]}")

    return 0 if rc_all == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
