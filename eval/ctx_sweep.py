#!/usr/bin/env python3
"""Per-model Context Window (`n_ctx`) Sweep & Recommendation Driver (16K / 32K / 64K / 128K).

Answers a direct product question for NeoMind's built-in LLM catalog:
  "For model X on NeoMind's harness, what is `min_viable_ctx`, what is the
   Pareto-optimal `recommended_ctx`, and does going to 64K / 128K actually help
   or just burn VRAM & decode speed?"

Two modes:
  1. Live sweep against a local GGUF + `llama-server`:
       python3 eval/ctx_sweep.py \\
         --llama-server /path/to/llama-server \\
         --model-path /path/to/Spark-X2.6-1.7B-Q4_K_M.gguf \\
         --model-name spark-x2.6-1.7b \\
         --ctxs 16384,32768,65536,131072 \\
         --suite context --lang mixed --rounds 1 \\
         --out-dir eval/runs/ctx-sweep-spark17

  2. Offline Pareto report from already-completed run dirs (`<ctx>=<dir>`):
       python3 eval/ctx_sweep.py --analyze \\
         16384=eval/runs/s17-16k 32768=eval/runs/s17-32k \\
         65536=eval/runs/s17-64k 131072=eval/runs/s17-128k
"""
from __future__ import annotations

import argparse
import json
import os
import socket
import subprocess
import sys
import time
from pathlib import Path

import requests

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "lib"))
import context_analysis as ca  # noqa: E402


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def _probe_vram_mb(pid: int) -> int | None:
    """Best-effort GPU VRAM (NVIDIA) or process RSS (macOS/CPU) in MiB."""
    try:
        out = subprocess.run(
            ["nvidia-smi", "--query-compute-apps=pid,used_memory", "--format=csv,noheader,nounits"],
            capture_output=True, text=True, timeout=5,
        )
        if out.returncode == 0:
            for line in out.stdout.splitlines():
                parts = [p.strip() for p in line.split(",")]
                if len(parts) == 2 and parts[0].isdigit() and int(parts[0]) == pid:
                    return int(float(parts[1]))
    except Exception:
        pass
    try:
        out = subprocess.run(
            ["ps", "-o", "rss=", "-p", str(pid)],
            capture_output=True, text=True, timeout=5,
        )
        if out.returncode == 0 and out.stdout.strip().isdigit():
            return max(1, int(out.stdout.strip()) // 1024)
    except Exception:
        pass
    return None


def _wait_llama_ready(port: int, proc: subprocess.Popen, timeout: float = 90.0) -> tuple[bool, int | None, str]:
    """Wait for llama-server /health + read actual n_ctx from /props."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            return False, None, f"llama-server exited rc={proc.returncode} (likely OOM at this n_ctx)"
        try:
            r = requests.get(f"http://127.0.0.1:{port}/health", timeout=2)
            if r.status_code == 200:
                actual_ctx = None
                try:
                    p = requests.get(f"http://127.0.0.1:{port}/props", timeout=3).json()
                    actual_ctx = (
                        (p.get("default_generation_settings") or {}).get("n_ctx")
                        or p.get("n_ctx")
                    )
                except Exception:
                    pass
                return True, (int(actual_ctx) if actual_ctx else None), "ok"
        except requests.RequestException:
            pass
        time.sleep(0.5)
    return False, None, f"llama-server did not become healthy within {timeout:.0f}s"


def recommend_ctx(rows: list[dict], *, plateau_pp: float = 3.0) -> dict:
    """Compute `min_viable_ctx`, `recommended_ctx`, and `max_tested_ok_ctx`
    from an ordered list of per-n_ctx sweep summary dicts.

    Rules (deterministic, transparent):
      - Valid points: `status == "ok"` and `asserted > 0`.
      - Best pass rate = max(`pass_pct`) across valid points.
      - `min_viable_ctx`: smallest `n_ctx` with `context_degraded == 0` AND
        `pass_pct >= best_pass_pct - 10.0` (falls back to smallest valid if all degraded).
      - `recommended_ctx` (Pareto knee): smallest `n_ctx` within `plateau_pp`
        (default 3.0pp) of `best_pass_pct` with `context_degraded == 0` (or
        lowest `context_degraded` among top-scoring points).
      - `max_tested_ok_ctx`: largest `n_ctx` that launched & completed without OOM.
    """
    valid = sorted(
        [r for r in rows if r.get("status") == "ok" and (r.get("asserted") or 0) > 0],
        key=lambda r: int(r["n_ctx"]),
    )
    if not valid:
        return {
            "min_viable_ctx": None,
            "recommended_ctx": None,
            "max_tested_ok_ctx": None,
            "best_pass_pct": None,
        }
    best = max(float(r["pass_pct"]) for r in valid)
    clean = [r for r in valid if int(r.get("context_degraded") or 0) == 0]
    pool = clean if clean else valid

    viable = [r for r in pool if float(r["pass_pct"]) >= best - 10.0]
    min_viable = int(viable[0]["n_ctx"]) if viable else int(pool[0]["n_ctx"])

    top_tier = [r for r in pool if float(r["pass_pct"]) >= best - plateau_pp]
    recommended = int(top_tier[0]["n_ctx"]) if top_tier else int(
        max(pool, key=lambda r: (float(r["pass_pct"]), -int(r["n_ctx"])))["n_ctx"]
    )
    return {
        "min_viable_ctx": min_viable,
        "recommended_ctx": recommended,
        "max_tested_ok_ctx": int(valid[-1]["n_ctx"]),
        "best_pass_pct": round(best, 1),
    }


def _fmt_ctx(n: int | None) -> str:
    if n is None:
        return "—"
    return f"{n // 1024}K" if n % 1024 == 0 else str(n)


def print_table(model_name: str, rows: list[dict], rec: dict) -> str:
    lines = [
        f"## Context Sweep — {model_name}",
        "",
        "| n_ctx | Status | Pass (Product) | Peak Toks (p50/p90) | Lat (p50/p90) | Degraded | FalseSucc | Mem (MiB) |",
        "|---:|---|---|---:|---:|---:|---:|---:|",
    ]
    for r in sorted(rows, key=lambda x: int(x["n_ctx"])):
        ctx_s = _fmt_ctx(int(r["n_ctx"]))
        if r.get("status") != "ok":
            lines.append(f"| {ctx_s} | `{r.get('status')}` | — | — | — | — | — | — |")
            continue
        pr = f"{r['passed']}/{r['asserted']} ({r['pass_pct']:.1f}%)"
        toks = f"{r.get('prompt_tokens_p50') or '—'} / {r.get('prompt_tokens_p90') or '—'}"
        lat = f"{r.get('latency_p50_s') or '—'}s / {r.get('latency_p90_s') or '—'}s"
        mem = str(r.get("mem_mib")) if r.get("mem_mib") is not None else "—"
        lines.append(
            f"| {ctx_s} | ok | {pr} | {toks} | {lat} | "
            f"{r.get('context_degraded', 0)} | {r.get('false_success', 0)} | {mem} |"
        )
    lines.extend([
        "",
        f"- **min_viable_ctx**: `{_fmt_ctx(rec['min_viable_ctx'])}`",
        f"- **recommended_ctx (Pareto knee)**: `{_fmt_ctx(rec['recommended_ctx'])}` "
        f"(best pass {rec['best_pass_pct']}%)",
        f"- **max_tested_ok_ctx**: `{_fmt_ctx(rec['max_tested_ok_ctx'])}`",
    ])
    text = "\n".join(lines)
    print(text)
    return text


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--analyze", nargs="+", default=None,
                    help="offline mode: `<n_ctx>=<run_dir>` pairs to summarize without running")
    ap.add_argument("--llama-server", default=None, help="path to llama-server binary")
    ap.add_argument("--model-path", default=None, help="path to GGUF model file")
    ap.add_argument("--model-name", default="model", help="model identifier for AGENT_LLM_MODEL")
    ap.add_argument("--ctxs", default="16384,32768,65536,131072",
                    help="comma-separated n_ctx values to sweep (default 16K,32K,64K,128K)")
    ap.add_argument("--suite", default="context",
                    choices=["canary", "context", "safety", "v14", "core69", "full"])
    ap.add_argument("--lang", default="mixed", choices=["zh", "en", "both", "mixed"])
    ap.add_argument("--rounds", type=int, default=1)
    ap.add_argument("--thinking", default="true", help="AGENT_LLM_THINKING value")
    ap.add_argument("--reasoning-budget", type=int, default=None,
                    help="optional --reasoning-budget N passed to llama-server")
    ap.add_argument("--extra-llama-args", default="-ngl 99 -fa on -ctk q8_0 -ctv q8_0",
                    help="extra flags forwarded to llama-server")
    ap.add_argument("--out-dir", default=None)
    args = ap.parse_args()

    rows: list[dict] = []
    if args.analyze:
        for item in args.analyze:
            if "=" not in item:
                print(f"invalid --analyze item (expected <n_ctx>=<dir>): {item}", file=sys.stderr)
                return 2
            k, d = item.split("=", 1)
            n_ctx = int(k)
            sp = Path(d) / "scores.jsonl" if Path(d).is_dir() else Path(d)
            if not sp.exists():
                rows.append({"n_ctx": n_ctx, "status": "missing"})
                continue
            s = ca.summarize_scores(sp)
            rows.append({"n_ctx": n_ctx, "status": "ok", "mem_mib": None, **s})
        rec = recommend_ctx(rows)
        print_table(args.model_name, rows, rec)
        return 0

    if not (args.llama_server and args.model_path):
        print("Live sweep requires --llama-server and --model-path (or use --analyze)", file=sys.stderr)
        return 2

    def _parse_ctx(raw: str) -> int:
        s = raw.strip().upper()
        if s.endswith("K"):
            return int(s[:-1]) * 1024
        return int(s)

    ctxs = [_parse_ctx(x) for x in args.ctxs.split(",") if x.strip()]
    out = Path(args.out_dir or f"eval/runs/ctx-sweep-{args.model_name}-{time.strftime('%Y%m%d-%H%M%S')}")
    out.mkdir(parents=True, exist_ok=True)

    for n_ctx in ctxs:
        port = _free_port()
        tag = f"ctx-{_fmt_ctx(n_ctx).lower()}"
        run_dir = out / tag
        log_path = out / f"llama-{tag}.log"
        cmd = [
            args.llama_server,
            "-m", args.model_path,
            "--host", "127.0.0.1",
            "--port", str(port),
            "-c", str(n_ctx),
            "-np", "1",
            *(["--reasoning-budget", str(args.reasoning_budget)]
              if args.reasoning_budget is not None else []),
            *args.extra_llama_args.split(),
        ]
        print(f"\n[ctx_sweep] launching llama-server n_ctx={n_ctx} on :{port} ...", file=sys.stderr)
        logf = open(log_path, "w")
        proc = subprocess.Popen(cmd, stdout=logf, stderr=subprocess.STDOUT)
        try:
            ok, actual_ctx, msg = _wait_llama_ready(port, proc, timeout=90.0)
            if not ok:
                print(f"[ctx_sweep] n_ctx={n_ctx} FAILED to start: {msg}", file=sys.stderr)
                rows.append({"n_ctx": n_ctx, "status": "oom_or_launch_fail", "error": msg})
                continue
            mem_mib = _probe_vram_mb(proc.pid)
            print(
                f"[ctx_sweep] ready: requested={n_ctx} actual={actual_ctx} mem={mem_mib} MiB",
                file=sys.stderr,
            )
            env = dict(os.environ)
            env.update({
                "AGENT_LLM_BACKEND_TYPE": "llamacpp",
                "AGENT_LLM_ENDPOINT": f"http://127.0.0.1:{port}",
                "AGENT_LLM_MODEL": args.model_name,
                "AGENT_LLM_API_KEY": "none",
                "AGENT_LLM_THINKING": args.thinking,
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
            sp = run_dir / "scores.jsonl"
            if sp.exists():
                s = ca.summarize_scores(sp)
                rows.append({
                    "n_ctx": actual_ctx or n_ctx,
                    "requested_ctx": n_ctx,
                    "status": "ok" if rc in (0, 1) else f"rc={rc}",
                    "mem_mib": mem_mib,
                    **s,
                })
            else:
                rows.append({"n_ctx": n_ctx, "status": f"no_scores(rc={rc})", "mem_mib": mem_mib})
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)
            logf.close()

    rec = recommend_ctx(rows)
    md = print_table(args.model_name, rows, rec)
    (out / "summary.md").write_text(md + "\n")
    (out / "summary.json").write_text(json.dumps(
        {"model": args.model_name, "suite": args.suite, "lang": args.lang,
         "rows": rows, "recommendation": rec},
        indent=2, ensure_ascii=False,
    ))
    print(f"\nSaved report to {out / 'summary.md'}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
