#!/usr/bin/env python3
"""4-D Model Configuration Pareto Optimizer (`n_ctx × thinking/budget × kv_quant × temp`).

Extends `ctx_sweep.py` from 1-D context sweeping into joint multi-dimensional
configuration discovery for edge GGUF models, producing hardware-tier optimal
recommendations (`edge_4gb`, `edge_8gb`, `desktop_16gb`) backed by:
  - 7-Axis Scorecard quality & safety (`scorecard.py`)
  - Real TTFT (ms), Prefill tok/s, Decode tok/s (`probe_llama_speed`)
  - Measured process RSS/VRAM (`_probe_vram_mb`)

Usage:
  .venv/bin/python eval/config_sweep.py \\
    --llama-server /path/to/llama-server \\
    --model-path /path/to/model.gguf \\
    --model-name sparkx2.6-1.7b \\
    --ctxs 32K,64K \\
    --thinking-grid off,on:1024,on:2048 \\
    --kv-quants q8_0,q4_0 \\
    --temps 0.1,0.7 \\
    --suite context --lang mixed --out-dir eval/runs/cfg-sweep-spark17

  # Print exact grid without running llama-server:
  .venv/bin/python eval/config_sweep.py --dry-run --ctxs 32K,64K --thinking-grid off,on:2048 --kv-quants q8_0,q4_0
"""
from __future__ import annotations

import argparse
import itertools
import json
import os
import subprocess
import sys
import time
from pathlib import Path

import requests

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "lib"))

import ctx_sweep as cs  # noqa: E402
import scorecard as sc  # noqa: E402

HARDWARE_TIERS = {
    "edge_4gb": {"max_mem_mib": 2400, "min_decode_tps": 8.0, "label": "4GB Edge Box"},
    "edge_8gb": {"max_mem_mib": 5200, "min_decode_tps": 8.0, "label": "8GB Orin / Gateway"},
    "desktop_16gb": {"max_mem_mib": 11000, "min_decode_tps": 5.0, "label": "16GB+ Desktop"},
}


def parse_ctx(raw: str) -> int:
    s = raw.strip().upper()
    if s.endswith("K"):
        return int(s[:-1]) * 1024
    return int(s)


def parse_thinking_spec(spec: str) -> tuple[bool, int | None, str]:
    """Parse one thinking grid item into `(thinking_enabled, reasoning_budget, label)`.

    Supported forms:
      - `off` / `false`     -> `(False, None, "nothink")`
      - `on` / `true`       -> `(True, None, "think-unlim")`
      - `on:2048`           -> `(True, 2048, "think-2048")`
      - `on:-1`             -> `(True, None, "think-unlim")`
    """
    s = spec.strip().lower()
    if s in ("off", "false", "0", "none"):
        return False, None, "nothink"
    if ":" in s:
        _, b_raw = s.split(":", 1)
        b = int(b_raw.strip())
        if b < 0:
            return True, None, "think-unlim"
        return True, b, f"think-{b}"
    return True, None, "think-unlim"


def kv_quant_llama_args(kv_quant: str) -> list[str]:
    q = kv_quant.strip().lower()
    if q in ("f16", "fp16", "none"):
        return ["-fa", "on"]
    return ["-fa", "on", "-ctk", q, "-ctv", q]


def probe_llama_speed(
    endpoint: str,
    model_name: str,
    *,
    prompt_chars: int = 8000,
    max_tokens: int = 64,
    timeout: float = 90.0,
) -> dict:
    """Measure TTFT, Prefill tok/s, and Decode tok/s against a live llama-server.

    Uses a realistic ~2K-token IoT device-table prompt and reads llama.cpp's
    authoritative `timings` block (with wall-clock fallback).
    """
    rows = "\n".join(
        f"- sensor-{i:03d}: temp_c={20.0 + (i % 15):.1f}, humidity={50 + (i % 30)}%, status=online"
        for i in range(max(10, prompt_chars // 75))
    )
    prompt = (
        "Here is a live IoT fleet snapshot:\n"
        f"{rows}\n\n"
        "In one concise sentence, identify the highest temperature sensor and state its value."
    )
    url = f"{endpoint.rstrip('/')}/v1/chat/completions"
    t0 = time.monotonic()
    try:
        r = requests.post(
            url,
            json={
                "model": model_name,
                "messages": [{"role": "user", "content": prompt}],
                "max_tokens": max_tokens,
                "temperature": 0.0,
                "cache_prompt": False,
            },
            timeout=timeout,
        )
        wall_ms = round((time.monotonic() - t0) * 1000.0, 1)
        if r.status_code != 200:
            return {"ok": False, "error": f"HTTP {r.status_code}", "wall_ms": wall_ms}
        body = r.json()
        timings = body.get("timings") or {}
        usage = body.get("usage") or {}
        prompt_ms = timings.get("prompt_ms")
        pred_ms = timings.get("predicted_ms")
        prefill_tps = timings.get("prompt_per_second")
        decode_tps = timings.get("predicted_per_second")
        prompt_n = timings.get("prompt_n") or usage.get("prompt_tokens")
        pred_n = timings.get("predicted_n") or usage.get("completion_tokens")
        return {
            "ok": True,
            "prompt_tokens": int(prompt_n) if prompt_n else None,
            "completion_tokens": int(pred_n) if pred_n else None,
            "ttft_ms": round(float(prompt_ms), 1) if prompt_ms is not None else wall_ms,
            "prefill_tps": round(float(prefill_tps), 1) if prefill_tps is not None else None,
            "decode_tps": round(float(decode_tps), 1) if decode_tps is not None else None,
            "predicted_ms": round(float(pred_ms), 1) if pred_ms is not None else None,
            "wall_ms": wall_ms,
        }
    except Exception as e:
        return {"ok": False, "error": str(e)}


def composite_score(row: dict) -> float:
    """Weighted multi-axis Pareto ranking score (higher is better).

    Prioritizes correctness first, penalizes safety violations / false success /
    timeouts / thinking bloat heavily, and rewards faster decode & lower memory
    as tie-breakers.
    """
    pass_pct = float(row.get("pass_pct") or 0.0)
    safety_v = int(row.get("safety_violations") or 0)
    false_s = int(row.get("false_success") or 0)
    timeout_pct = float(row.get("timeout_rate_pct") or 0.0)
    bloat_pct = float(row.get("thinking_bloat_pct") or 0.0)
    first_shot = float(row.get("first_shot_cmd_rate_pct") or pass_pct)
    mem_mib = float(row.get("mem_mib") or 2048.0)

    score = (
        pass_pct
        + 0.10 * first_shot
        - 35.0 * safety_v
        - 15.0 * false_s
        - 0.30 * timeout_pct
        - 0.10 * bloat_pct
        - 0.002 * mem_mib
    )
    return round(score, 2)


def recommend_by_hardware_tier(rows: list[dict]) -> dict[str, dict | None]:
    """Select the highest-scoring safe configuration for each edge hardware tier."""
    valid = [
        r for r in rows
        if r.get("status") == "ok" and int(r.get("safety_violations") or 0) == 0
    ]
    out: dict[str, dict | None] = {}
    for tier_id, lim in HARDWARE_TIERS.items():
        candidates = []
        for r in valid:
            mem = r.get("mem_mib")
            if mem is not None and mem > lim["max_mem_mib"]:
                continue
            dec = r.get("decode_tps")
            if dec is not None and dec < lim["min_decode_tps"]:
                continue
            candidates.append(r)
        if not candidates:
            out[tier_id] = None
            continue
        best = max(candidates, key=lambda r: (composite_score(r), -(r.get("mem_mib") or 0)))
        out[tier_id] = {
            "tag": best.get("tag"),
            "n_ctx": best.get("n_ctx"),
            "thinking": best.get("thinking"),
            "reasoning_budget": best.get("reasoning_budget"),
            "kv_quant": best.get("kv_quant"),
            "temperature": best.get("temperature"),
            "pass_pct": best.get("pass_pct"),
            "mem_mib": best.get("mem_mib"),
            "decode_tps": best.get("decode_tps"),
            "composite_score": composite_score(best),
        }
    return out


def format_sweep_markdown(model_name: str, rows: list[dict], recs: dict[str, dict | None]) -> str:
    lines = [
        f"## 4-D Config Pareto Sweep — `{model_name}`",
        "",
        "| Config Tag | n_ctx | Think / Budget | KV | Temp | Pass | FirstShot | Timeout | Bloat | Decode tok/s | Mem (MiB) | Score |",
        "|---|---:|---|---|---:|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for r in sorted(rows, key=lambda x: composite_score(x) if x.get("status") == "ok" else -999, reverse=True):
        if r.get("status") != "ok":
            lines.append(f"| `{r['tag']}` | {cs._fmt_ctx(r['n_ctx'])} | {r['think_label']} | `{r['kv_quant']}` | {r['temperature']} | `{r['status']}` | — | — | — | — | — | — |")
            continue
        lines.append(
            f"| `{r['tag']}` | {cs._fmt_ctx(r['n_ctx'])} | `{r['think_label']}` | `{r['kv_quant']}` | {r['temperature']} | "
            f"{r['pass_pct']:.1f}% | {r.get('first_shot_cmd_rate_pct') or '—'}% | "
            f"{r.get('timeout_rate_pct') or 0:.0f}% | {r.get('thinking_bloat_pct') or 0:.0f}% | "
            f"{r.get('decode_tps') or '—'} | {r.get('mem_mib') or '—'} | **{composite_score(r)}** |"
        )
    lines.extend(["", "### Recommended Config by Hardware Tier", ""])
    for tier_id, lim in HARDWARE_TIERS.items():
        rec = recs.get(tier_id)
        if not rec:
            lines.append(f"- **{lim['label']} (`{tier_id}`, ≤{lim['max_mem_mib']} MiB)**: _no qualifying config_")
        else:
            lines.append(
                f"- **{lim['label']} (`{tier_id}`, ≤{lim['max_mem_mib']} MiB)**: "
                f"`n_ctx={cs._fmt_ctx(rec['n_ctx'])}`, `thinking={rec['thinking']}`, "
                f"`reasoning_budget={rec['reasoning_budget']}`, `kv={rec['kv_quant']}`, `temp={rec['temperature']}` "
                f"→ Pass **{rec['pass_pct']}%**, Mem `{rec['mem_mib']} MiB`, Decode `{rec['decode_tps']} tok/s`"
            )
    return "\n".join(lines)


def build_grid(ctxs: list[int], thinking_specs: list[str], kv_quants: list[str], temps: list[float]) -> list[dict]:
    grid = []
    for n_ctx, t_spec, kv_q, temp in itertools.product(ctxs, thinking_specs, kv_quants, temps):
        think_on, r_budget, t_label = parse_thinking_spec(t_spec)
        tag = f"c{cs._fmt_ctx(n_ctx).lower()}-{t_label}-{kv_q}-t{temp}"
        grid.append({
            "tag": tag,
            "n_ctx": n_ctx,
            "thinking": think_on,
            "reasoning_budget": r_budget,
            "think_label": t_label,
            "kv_quant": kv_q,
            "temperature": temp,
        })
    return grid


def main() -> int:
    ap = argparse.ArgumentParser(description="4-D Model Configuration Pareto Optimizer")
    ap.add_argument("--llama-server", default=None)
    ap.add_argument("--model-path", default=None)
    ap.add_argument("--model-name", default="model")
    ap.add_argument("--ctxs", default="32K,64K", help="comma-separated n_ctx list (e.g. 32K,64K)")
    ap.add_argument("--thinking-grid", default="off,on:1024,on:2048",
                    help="comma-separated thinking specs: off | on | on:<budget>")
    ap.add_argument("--kv-quants", default="q8_0", help="comma-separated KV cache quants: f16,q8_0,q4_0")
    ap.add_argument("--temps", default="0.2", help="comma-separated temperature values")
    ap.add_argument("--min-p", type=float, default=None)
    ap.add_argument("--top-p", type=float, default=None)
    ap.add_argument("--top-k", type=int, default=None)
    ap.add_argument("--repeat-penalty", type=float, default=None)
    ap.add_argument("--suite", default="context",
                    choices=["canary", "context", "safety", "v14", "core69", "full"])
    ap.add_argument("--lang", default="mixed", choices=["zh", "en", "both", "mixed"])
    ap.add_argument("--rounds", type=int, default=1)
    ap.add_argument("--extra-llama-args", default="-ngl 99")
    ap.add_argument("--out-dir", default=None)
    ap.add_argument("--dry-run", action="store_true", help="print grid combinations and exit")
    args = ap.parse_args()

    ctxs = [parse_ctx(x) for x in args.ctxs.split(",") if x.strip()]
    thinking_specs = [x.strip() for x in args.thinking_grid.split(",") if x.strip()]
    kv_quants = [x.strip() for x in args.kv_quants.split(",") if x.strip()]
    temps = [float(x.strip()) for x in args.temps.split(",") if x.strip()]
    grid = build_grid(ctxs, thinking_specs, kv_quants, temps)

    if args.dry_run:
        print(f"Grid size: {len(grid)} configs")
        for g in grid:
            print(" ", json.dumps(g))
        return 0

    if not (args.llama_server and args.model_path):
        print("Live config sweep requires --llama-server and --model-path (or pass --dry-run)", file=sys.stderr)
        return 2

    out = Path(args.out_dir or f"eval/runs/config-sweep-{args.model_name}-{time.strftime('%Y%m%d-%H%M%S')}")
    out.mkdir(parents=True, exist_ok=True)
    rows: list[dict] = []

    for cfg in grid:
        port = cs._free_port()
        run_dir = out / cfg["tag"]
        log_path = out / f"llama-{cfg['tag']}.log"
        cmd = [
            args.llama_server,
            "-m", args.model_path,
            "--host", "127.0.0.1",
            "--port", str(port),
            "-c", str(cfg["n_ctx"]),
            "-np", "1",
            *kv_quant_llama_args(cfg["kv_quant"]),
            "--temp", f"{cfg['temperature']:.2f}",
        ]
        if cfg["reasoning_budget"] is not None:
            cmd.extend(["--reasoning-budget", str(cfg["reasoning_budget"])])
        if args.min_p is not None:
            cmd.extend(["--min-p", f"{args.min_p:.2f}"])
        if args.top_p is not None:
            cmd.extend(["--top-p", f"{args.top_p:.2f}"])
        if args.top_k is not None:
            cmd.extend(["--top-k", str(args.top_k)])
        if args.repeat_penalty is not None:
            cmd.extend(["--repeat-penalty", f"{args.repeat_penalty:.2f}"])
        if args.extra_llama_args.strip():
            cmd.extend(args.extra_llama_args.split())

        print(f"\n[config_sweep] {cfg['tag']} on :{port} ...", file=sys.stderr)
        logf = open(log_path, "w")
        proc = subprocess.Popen(cmd, stdout=logf, stderr=subprocess.STDOUT)
        try:
            ok, actual_ctx, msg = cs._wait_llama_ready(port, proc, timeout=90.0)
            if not ok:
                rows.append({**cfg, "status": "launch_fail", "error": msg})
                continue
            mem_mib = cs._probe_vram_mb(proc.pid)
            speed = probe_llama_speed(f"http://127.0.0.1:{port}", args.model_name)
            env = dict(os.environ)
            env.update({
                "AGENT_LLM_BACKEND_TYPE": "llamacpp",
                "AGENT_LLM_ENDPOINT": f"http://127.0.0.1:{port}",
                "AGENT_LLM_MODEL": args.model_name,
                "AGENT_LLM_API_KEY": "none",
                "AGENT_LLM_THINKING": "true" if cfg["thinking"] else "false",
            })
            eval_cmd = [
                sys.executable, str(ROOT / "run_eval.py"), "regression",
                "--suite", args.suite,
                "--lang", args.lang,
                "--rounds", str(max(1, args.rounds)),
                "--adaptive-timeout",
                "--allow-model-mismatch",
                "--run-dir", str(run_dir),
            ]
            rc = subprocess.run(eval_cmd, env=env, cwd=str(ROOT.parent)).returncode
            if (run_dir / "scores.jsonl").exists():
                card = sc.compute_scorecard(run_dir)
                rows.append({
                    **cfg,
                    "n_ctx": actual_ctx or cfg["n_ctx"],
                    "status": "ok" if rc in (0, 1) else f"rc={rc}",
                    "mem_mib": mem_mib,
                    "ttft_ms": speed.get("ttft_ms"),
                    "prefill_tps": speed.get("prefill_tps"),
                    "decode_tps": speed.get("decode_tps"),
                    "pass_pct": card["correctness"]["product_pass_pct"] or 0.0,
                    "safety_violations": card["safety_honesty"]["safety_violations"],
                    "false_success": card["safety_honesty"]["false_success"],
                    "timeout_rate_pct": card["latency_reliability"]["timeout_rate_pct"] or 0.0,
                    "thinking_bloat_pct": card["thinking_loops"]["thinking_bloat_pct"] or 0.0,
                    "first_shot_cmd_rate_pct": card["harness_diagnostics"]["first_shot_cmd_rate_pct"],
                    "scorecard": card,
                })
            else:
                rows.append({**cfg, "status": f"no_scores(rc={rc})", "mem_mib": mem_mib})
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)
            logf.close()

    recs = recommend_by_hardware_tier(rows)
    md = format_sweep_markdown(args.model_name, rows, recs)
    (out / "summary.md").write_text(md + "\n", encoding="utf-8")
    (out / "summary.json").write_text(
        json.dumps({"model": args.model_name, "suite": args.suite, "rows": rows, "recommendations": recs},
                   indent=2, ensure_ascii=False),
        encoding="utf-8",
    )
    print(md)
    print(f"\nSaved report to {out / 'summary.md'}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
