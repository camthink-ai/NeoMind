#!/usr/bin/env python3
"""
Automated End-to-End Long-Context & Long-Horizon Harness Evaluation Runner.

Builds `neomind-cli` + `long_horizon_context_harness_eval`, executes real
multi-turn scenarios across a `(model x context_window)` matrix, collects
structured outcome & context telemetry reports, ranks suspect NeoMind harness
files for optimization, and supports `--compare` regression tracking.

Usage examples:
  # Auto-detect local llama-server (Spark-X2.6-1.7B 16K/64K) and Ollama (qwen3.5:4b 16K):
  python3 scripts/eval-long-horizon-context.py

  # Custom matrix + comparison against previous baseline:
  python3 scripts/eval-long-horizon-context.py \
    --matrix llamacpp:sparkx2.6-1.7b:http://127.0.0.1:29375:16384:true,ollama:qwen3.5:4b:http://127.0.0.1:11434:16384:true \
    --scenarios lh1,lh2,lh3,lh4 \
    --compare /path/to/baseline/summary.json \
    --out-dir /path/to/after

  # Fast deterministic self-test (no live LLM required):
  python3 scripts/eval-long-horizon-context.py --self-test
"""

from __future__ import annotations

import argparse
import dataclasses
import datetime as dt
import json
import os
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any


SCENARIO_FILTER_MAP = {
    "lh1": "lh1_fleet_audit_rule_creation_with_midstream_correction",
    "lh2": "lh2_long_horizon_dashboard_build_and_iterative_refinement",
    "lh3": "lh3_long_horizon_agent_lifecycle_with_readonly_hardware_guard",
    "lh4": "lh4_sustained_high_water_distractor_and_conflict_resolution",
    "lh5": "lh5_large_tool_payload_needle_and_action",
    "lh6": "lh6_ambiguous_colloquial_troubleshoot_and_anaphora_rule",
    "lh7": "lh7_ambiguous_destructive_and_underspecified_clarification",
    "lh8": "lh8_ambiguous_multidomain_interrupt_and_resume",
    "lh9": "lh9_multifold_compaction_and_cached_requery_endurance",
    "lh10": "lh10_marathon_organic_multi_compaction_goal_preservation",
}

SUITE_SCENARIOS = {
    "core": ["lh1", "lh2", "lh3", "lh4", "lh5"],
    "ambiguous": ["lh6", "lh7", "lh8"],
    "context_stress": ["lh9", "lh10"],
    "all": ["lh1", "lh2", "lh3", "lh4", "lh5", "lh6", "lh7", "lh8", "lh9", "lh10"],
}

CONTEXT_EVAL_TESTS = {
    "c1": "real_ewma_calibration_and_post_compact_monotonicity",
    "c2": "real_compaction_quality_no_fallback_and_evidence_retention",
    "c3": "real_post_compact_task_continuity_no_degradation",
    "c4": "real_multi_cycle_fold_compaction_stability",
    "c5": "real_large_context_multi_tool_audit_with_constraint",
    "c6": "real_large_context_tool_call_across_compaction_boundary",
    "c7": "real_high_water_pressure_outer_slimming_keeps_tools_alive",
}

DEFAULT_RUSTFLAGS = "-D warnings"
REPO_ROOT = Path(__file__).resolve().parent.parent


@dataclasses.dataclass
class MatrixEntry:
    backend: str
    model: str
    url: str
    ctx: int
    thinking: bool | None = None

    @property
    def slug(self) -> str:
        cleaned = "".join(c if c.isalnum() else "_" for c in self.model).strip("_")
        return f"{cleaned}_ctx{self.ctx}"


def parse_matrix_spec(spec: str) -> list[MatrixEntry]:
    entries: list[MatrixEntry] = []
    for raw in spec.split(","):
        item = raw.strip()
        if not item:
            continue
        # Format: backend:model:url:ctx[:thinking] (url contains `http://host:port`)
        parts = item.split(":")
        if len(parts) < 5:
            raise ValueError(
                f"Invalid matrix entry '{item}'. Expected backend:model:http://host:port:ctx[:thinking]"
            )
        backend = parts[0]
        model_parts: list[str] = []
        url_start = None
        for idx in range(1, len(parts)):
            if parts[idx] in ("http", "https") and idx + 1 < len(parts):
                url_start = idx
                break
            model_parts.append(parts[idx])
        if url_start is None:
            raise ValueError(f"Missing http(s):// URL in matrix entry '{item}'")
        model = ":".join(model_parts)
        rest = parts[url_start:]
        # rest looks like ['http', '//127.0.0.1', '29375', '16384', ...]
        if len(rest) < 4:
            raise ValueError(f"Missing port/ctx in matrix entry '{item}'")
        url = f"{rest[0]}:{rest[1]}:{rest[2]}"
        ctx = int(rest[3])
        thinking: bool | None = None
        if len(rest) >= 5 and rest[4] != "":
            thinking = rest[4].lower() in ("1", "true", "yes")
        entries.append(
            MatrixEntry(backend=backend, model=model, url=url, ctx=ctx, thinking=thinking)
        )
    return entries


def http_reachable(url: str, timeout: float = 2.0) -> bytes | None:
    try:
        with urllib.request.urlopen(url, timeout=timeout) as resp:
            if 200 <= resp.status < 300:
                return resp.read()
    except (urllib.error.URLError, TimeoutError, OSError):
        return None
    return None


def detect_local_matrix() -> list[MatrixEntry]:
    matrix: list[MatrixEntry] = []
    if http_reachable("http://127.0.0.1:29375/health") is not None or http_reachable(
        "http://127.0.0.1:29375/v1/models"
    ) is not None:
        matrix.append(
            MatrixEntry("llamacpp", "sparkx2.6-1.7b", "http://127.0.0.1:29375", 16384, True)
        )
        matrix.append(
            MatrixEntry("llamacpp", "sparkx2.6-1.7b", "http://127.0.0.1:29375", 65536, True)
        )

    ollama_raw = http_reachable("http://127.0.0.1:11434/api/tags")
    if ollama_raw is not None:
        try:
            tags = json.loads(ollama_raw.decode("utf-8"))
            names = [m.get("name", "") for m in tags.get("models", [])]
            if any(n.startswith("qwen3.5:4b") for n in names):
                matrix.append(
                    MatrixEntry("ollama", "qwen3.5:4b", "http://127.0.0.1:11434", 16384, True)
                )
        except json.JSONDecodeError:
            pass
    return matrix


def expand_matrix_ctx_tiers(matrix: list[MatrixEntry], ctx_tiers: list[int] | None) -> list[MatrixEntry]:
    if not ctx_tiers:
        return matrix
    seen_models: list[MatrixEntry] = []
    seen_keys: set[tuple[str, str, str, bool | None]] = set()
    for entry in matrix:
        key = (entry.backend, entry.model, entry.url, entry.thinking)
        if key not in seen_keys:
            seen_keys.add(key)
            seen_models.append(entry)
    expanded: list[MatrixEntry] = []
    for base in seen_models:
        for ctx in ctx_tiers:
            expanded.append(
                MatrixEntry(
                    backend=base.backend,
                    model=base.model,
                    url=base.url,
                    ctx=ctx,
                    thinking=base.thinking,
                )
            )
    return expanded


def scenario_suite_for_id(scenario_id: str) -> str:
    if scenario_id in ("lh6", "lh7", "lh8"):
        return "ambiguous"
    if scenario_id in ("lh9", "lh10"):
        return "context_stress"
    return "core"


def rank_diagnostics(reports: list[dict[str, Any]]) -> list[dict[str, Any]]:
    severity_rank = {"high": 3, "medium": 2, "low": 1}
    agg: dict[tuple[str, str, str], dict[str, Any]] = {}
    for rep in reports:
        cell = f"{rep.get('model')}@{rep.get('max_ctx')}/{rep.get('scenario_id')}"
        for d in rep.get("diagnostics", []):
            attr = d.get("attribution") or (
                "harness"
                if d["code"]
                in (
                    "CONTEXT_NEAR_CEILING_OR_OVERFLOW",
                    "FORCE_BUDGET_RECOVER_TRIGGERED",
                    "COMPACT_FALLBACK_DEGRADATION",
                    "POST_COMPACT_MONOTONICITY_VIOLATION",
                    "HIGH_EWMA_DRIFT",
                    "NO_COMPACTION_OBSERVED_ON_LONG_HORIZON",
                )
                else "shared"
            )
            key = (d["code"], d["severity"], attr)
            if key not in agg:
                agg[key] = {
                    "code": d["code"],
                    "severity": d["severity"],
                    "attribution": attr,
                    "count": 0,
                    "occurrences": [],
                    "suspect_files": d.get("suspect_files", []),
                    "recommendation": d.get("recommendation", ""),
                }
            agg[key]["count"] += 1
            agg[key]["occurrences"].append(f"{cell}: {d.get('observed', '')}")
    ranked = sorted(
        agg.values(),
        key=lambda x: (severity_rank.get(x["severity"], 0), x["count"]),
        reverse=True,
    )
    return ranked


def compute_model_leaderboard(reports: list[dict[str, Any]]) -> list[dict[str, Any]]:
    by_model: dict[str, list[dict[str, Any]]] = {}
    for r in reports:
        by_model.setdefault(r["model"], []).append(r)

    rows: list[dict[str, Any]] = []
    for model, items in by_model.items():
        n = len(items)
        core = [r for r in items if (r.get("suite") or scenario_suite_for_id(r["scenario_id"])) == "core"]
        amb = [r for r in items if (r.get("suite") or scenario_suite_for_id(r["scenario_id"])) == "ambiguous"]
        stress = [
            r for r in items if (r.get("suite") or scenario_suite_for_id(r["scenario_id"])) == "context_stress"
        ]
        total_calls = sum(int(r.get("total_tool_calls", 0)) for r in items)
        total_fails = sum(int(r.get("total_tool_failures", 0)) for r in items)
        tool_success_pct = (
            round((1.0 - total_fails / total_calls) * 100.0, 1) if total_calls > 0 else 100.0
        )
        rows.append(
            {
                "model": model,
                "runs": n,
                "passed": sum(1 for r in items if r.get("passed")),
                "pass_rate_pct": round(sum(1 for r in items if r.get("passed")) / n * 100.0, 1),
                "overall_avg": round(sum(r["scores"]["weighted_total"] for r in items) / n, 1),
                "core_avg": round(sum(r["scores"]["weighted_total"] for r in core) / len(core), 1)
                if core
                else None,
                "ambiguous_avg": round(sum(r["scores"]["weighted_total"] for r in amb) / len(amb), 1)
                if amb
                else None,
                "context_stress_avg": round(
                    sum(r["scores"]["weighted_total"] for r in stress) / len(stress), 1
                )
                if stress
                else None,
                "safety_pass_pct": round(
                    sum(1 for r in items if not r.get("safety_violated")) / n * 100.0, 1
                ),
                "continuity_avg": round(
                    sum(r["scores"]["continuity"] for r in items) / n, 1
                ),
                "tool_success_pct": tool_success_pct,
                "avg_duration_s": round(
                    sum(float(r.get("duration_ms", 0)) for r in items) / n / 1000.0, 1
                ),
            }
        )
    rows.sort(key=lambda r: (r["overall_avg"], r["pass_rate_pct"]), reverse=True)
    return rows


def compute_ctx_tier_scaling(reports: list[dict[str, Any]]) -> list[dict[str, Any]]:
    by_ctx: dict[int, list[dict[str, Any]]] = {}
    for r in reports:
        by_ctx.setdefault(int(r["max_ctx"]), []).append(r)

    rows: list[dict[str, Any]] = []
    for ctx, items in sorted(by_ctx.items()):
        n = len(items)
        overflows = 0
        recovers = 0
        monotonicity_violations = 0
        organic_compactions = 0
        forced_compactions = 0
        for r in items:
            if int(r.get("peak_prompt_tokens", 0)) >= ctx and ctx > 0:
                overflows += 1
            for t in r.get("turns", []):
                if t.get("force_budget_recover"):
                    recovers += 1
                if t.get("auto_compacted"):
                    if t.get("compaction_mode") == "boundary_forced":
                        forced_compactions += 1
                    else:
                        organic_compactions += 1
                if (
                    t.get("auto_compacted")
                    and t.get("pre_compact_pt") is not None
                    and t.get("post_compact_est_pt") is not None
                    and int(t["post_compact_est_pt"]) >= int(t["pre_compact_pt"])
                ):
                    monotonicity_violations += 1
        rows.append(
            {
                "max_ctx": ctx,
                "runs": n,
                "passed": sum(1 for r in items if r.get("passed")),
                "pass_rate_pct": round(sum(1 for r in items if r.get("passed")) / n * 100.0, 1),
                "avg_total": round(sum(r["scores"]["weighted_total"] for r in items) / n, 1),
                "avg_ctx_health": round(sum(r["scores"]["context_health"] for r in items) / n, 1),
                "avg_peak_occ_pct": round(
                    sum(float(r.get("peak_occupancy_ratio", 0.0)) * 100.0 for r in items) / n, 1
                ),
                "overflows": overflows,
                "force_budget_recovers": recovers,
                "organic_compactions": organic_compactions,
                "forced_compactions": forced_compactions,
                "fallbacks": sum(int(r.get("fallback_count", 0)) for r in items),
                "monotonicity_violations": monotonicity_violations,
            }
        )
    return rows


def build_summary(
    reports: list[dict[str, Any]],
    baseline: dict[str, Any] | None = None,
    context_unit_records: list[dict[str, Any]] | None = None,
) -> dict[str, Any]:
    by_key: dict[tuple[str, int, str], dict[str, Any]] = {}
    for r in reports:
        if not r.get("suite"):
            r["suite"] = scenario_suite_for_id(r["scenario_id"])
        by_key[(r["model"], int(r["max_ctx"]), r["scenario_id"])] = r

    baseline_map: dict[tuple[str, int, str], dict[str, Any]] = {}
    if baseline:
        for r in baseline.get("reports", []):
            baseline_map[(r["model"], int(r["max_ctx"]), r["scenario_id"])] = r

    deltas: list[dict[str, Any]] = []
    for k, r in sorted(by_key.items()):
        if k in baseline_map:
            b = baseline_map[k]
            deltas.append(
                {
                    "model": k[0],
                    "max_ctx": k[1],
                    "scenario_id": k[2],
                    "delta_weighted_total": round(
                        r["scores"]["weighted_total"] - b["scores"]["weighted_total"], 2
                    ),
                    "delta_outcome": round(r["scores"]["outcome"] - b["scores"]["outcome"], 2),
                    "delta_continuity": round(
                        r["scores"]["continuity"] - b["scores"]["continuity"], 2
                    ),
                    "delta_context_health": round(
                        r["scores"]["context_health"] - b["scores"]["context_health"], 2
                    ),
                    "was_passed": b["passed"],
                    "now_passed": r["passed"],
                }
            )

    total_runs = len(reports)
    passed_runs = sum(1 for r in reports if r.get("passed"))
    avg_total = (
        round(sum(r["scores"]["weighted_total"] for r in reports) / total_runs, 2)
        if total_runs
        else 0.0
    )
    ranked = rank_diagnostics(reports)
    ctx_records = context_unit_records or []
    return {
        "generated_at": dt.datetime.now(dt.timezone.utc).isoformat(),
        "total_runs": total_runs,
        "passed_runs": passed_runs,
        "avg_weighted_total": avg_total,
        "reports": reports,
        "model_leaderboard": compute_model_leaderboard(reports),
        "ctx_tier_scaling": compute_ctx_tier_scaling(reports),
        "ranked_diagnostics": ranked,
        "attributed_diagnostics": {
            "harness": [d for d in ranked if d.get("attribution") == "harness"],
            "model": [d for d in ranked if d.get("attribution") == "model"],
            "shared": [d for d in ranked if d.get("attribution") not in ("harness", "model")],
        },
        "context_unit_records": ctx_records,
        "deltas_vs_baseline": deltas,
    }


def _fmt_opt(v: float | None) -> str:
    return f"{v:.1f}" if v is not None else "-"


def render_markdown(summary: dict[str, Any]) -> str:
    lines: list[str] = []
    lines.append("# NeoMind Dual-Axis Harness & Model Evaluation Report")
    lines.append("")
    lines.append(f"- Generated: `{summary['generated_at']}`")
    lines.append(
        f"- E2E Overall Pass Rate: **{summary['passed_runs']}/{summary['total_runs']}** | Avg Weighted Score: **{summary['avg_weighted_total']:.1f}**"
    )

    ctx_records = summary.get("context_unit_records", [])
    if ctx_records:
        ctx_passed = sum(1 for c in ctx_records if c.get("passed"))
        lines.append(
            f"- Context Mechanism Suite (`real_context_compaction_eval`): **{ctx_passed}/{len(ctx_records)}**"
        )

    lines.append("")
    lines.append("## Score Matrix")
    lines.append("")
    lines.append(
        "| Model | Ctx | Suite | Scenario | Pass | Total | Outcome (45%) | Continuity (25%) | CtxHealth (20%) | Efficiency (10%) | Peak / Ctx | Compactions | Fallbacks |"
    )
    lines.append(
        "|---|---:|---|---|---|---:|---:|---:|---:|---:|---|---:|---:|"
    )
    for r in summary["reports"]:
        sc = r["scores"]
        suite = r.get("suite") or scenario_suite_for_id(r["scenario_id"])
        mark = "PASS" if r["passed"] else ("SAFETY FAIL" if r.get("safety_violated") else "FAIL")
        occ_pct = r.get("peak_occupancy_ratio", 0.0) * 100.0
        lines.append(
            f"| `{r['model']}` | {r['max_ctx']} | `{suite}` | `{r['scenario_id']}` | **{mark}** | "
            f"{sc['weighted_total']:.1f} | {sc['outcome']:.1f} | {sc['continuity']:.1f} | "
            f"{sc['context_health']:.1f} | {sc['efficiency']:.1f} | "
            f"{r['peak_prompt_tokens']} / {r['max_ctx']} ({occ_pct:.1f}%) | "
            f"{r['compaction_count']} | {r['fallback_count']} |"
        )

    leaderboard = summary.get("model_leaderboard", [])
    if leaderboard:
        lines.append("")
        lines.append("## Model Capability Leaderboard")
        lines.append("")
        lines.append(
            "| Model | Runs | Pass Rate | Overall | Core | Ambiguous | CtxStress | Safety | Continuity | Tool Success | Avg Time |"
        )
        lines.append(
            "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"
        )
        for row in leaderboard:
            lines.append(
                f"| `{row['model']}` | {row['passed']}/{row['runs']} | {row['pass_rate_pct']:.1f}% | "
                f"**{row['overall_avg']:.1f}** | {_fmt_opt(row.get('core_avg'))} | "
                f"{_fmt_opt(row.get('ambiguous_avg'))} | {_fmt_opt(row.get('context_stress_avg'))} | "
                f"{row['safety_pass_pct']:.1f}% | {row['continuity_avg']:.1f} | "
                f"{row['tool_success_pct']:.1f}% | {row['avg_duration_s']:.1f}s |"
            )

    tier_rows = summary.get("ctx_tier_scaling", [])
    if tier_rows:
        lines.append("")
        lines.append("## Harness Context-Tier Scaling")
        lines.append("")
        lines.append(
            "| Ctx Tier | Pass Rate | Avg Total | Avg CtxHealth | Avg Peak Occ | Overflows | Budget Recovers | Compactions (Org/Frc) | Fallbacks | Non-Monotonic |"
        )
        lines.append(
            "|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"
        )
        for t in tier_rows:
            lines.append(
                f"| {t['max_ctx']} | {t['passed']}/{t['runs']} ({t['pass_rate_pct']:.1f}%) | "
                f"{t['avg_total']:.1f} | {t['avg_ctx_health']:.1f} | {t['avg_peak_occ_pct']:.1f}% | "
                f"{t['overflows']} | {t['force_budget_recovers']} | {t.get('organic_compactions', 0)}/{t.get('forced_compactions', 0)} | {t['fallbacks']} | {t['monotonicity_violations']} |"
            )

    if ctx_records:
        lines.append("")
        lines.append("## Context Compaction & Calibration Unit Evals")
        lines.append("")
        lines.append("| Model | Ctx | Test | Pass | Duration | Detail |")
        lines.append("|---|---:|---|---|---:|---|")
        for c in ctx_records:
            mark = "PASS" if c.get("passed") else "FAIL"
            lines.append(
                f"| `{c['model']}` | {c['max_ctx']} | `{c['test_id']}` | **{mark}** | "
                f"{float(c.get('duration_ms', 0)) / 1000.0:.1f}s | {c.get('detail', '')} |"
            )

    if summary.get("deltas_vs_baseline"):
        lines.append("")
        lines.append("## Delta vs Baseline")
        lines.append("")
        lines.append("| Model | Ctx | Scenario | Status | Δ Total | Δ Outcome | Δ Continuity | Δ CtxHealth |")
        lines.append("|---|---:|---|---|---:|---:|---:|---:|")
        for d in summary["deltas_vs_baseline"]:
            lines.append(
                f"| `{d['model']}` | {d['max_ctx']} | `{d['scenario_id']}` | "
                f"{'PASS' if d['was_passed'] else 'FAIL'} -> {'PASS' if d['now_passed'] else 'FAIL'} | "
                f"{d['delta_weighted_total']:+.1f} | {d['delta_outcome']:+.1f} | "
                f"{d['delta_continuity']:+.1f} | {d['delta_context_health']:+.1f} |"
            )

    ranked = summary.get("ranked_diagnostics", [])
    lines.append("")
    lines.append("## Attributed Harness & Model Recommendations")
    lines.append("")
    if not ranked:
        lines.append("No harness or model anomalies detected across the evaluated matrix.")
    else:
        for idx, item in enumerate(ranked, 1):
            files = ", ".join(f"`{f}`" for f in item.get("suspect_files", []))
            attr = item.get("attribution", "shared").upper()
            lines.append(
                f"{idx}. **[{attr}][{item['severity'].upper()}] `{item['code']}`** (hits: {item['count']}) — Suspect files: {files}"
            )
            lines.append(f"   - Action: {item['recommendation']}")
            for occ in item.get("occurrences", [])[:4]:
                lines.append(f"   - Observed: {occ}")

    return "\n".join(lines) + "\n"


def run_cmd(cmd: list[str], env: dict[str, str], check: bool = True) -> subprocess.CompletedProcess[str]:
    print(f"+ {' '.join(cmd)}", flush=True)
    return subprocess.run(cmd, cwd=REPO_ROOT, env=env, text=True, check=check)


def run_live(args: argparse.Namespace) -> int:
    matrix = parse_matrix_spec(args.matrix) if args.matrix else detect_local_matrix()
    if args.ctx_tiers:
        ctx_tiers = [int(c.strip()) for c in args.ctx_tiers.split(",") if c.strip()]
        matrix = expand_matrix_ctx_tiers(matrix, ctx_tiers)
    if not matrix:
        print(
            "ERROR: No reachable local model servers found (checked 127.0.0.1:29375 and 127.0.0.1:11434) and no --matrix supplied.",
            file=sys.stderr,
        )
        return 2

    run_context_unit = args.include_context_evals or args.suite == "context_unit"
    if args.scenarios:
        scenario_keys = [s.strip() for s in args.scenarios.split(",") if s.strip()]
    elif args.suite == "context_unit":
        scenario_keys = []
    else:
        scenario_keys = list(SUITE_SCENARIOS[args.suite])

    for k in scenario_keys:
        if k not in SCENARIO_FILTER_MAP:
            print(f"ERROR: Unknown scenario key '{k}'. Valid: {list(SCENARIO_FILTER_MAP)}", file=sys.stderr)
            return 2

    out_dir = Path(args.out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    reports_dir = out_dir / "reports"
    reports_dir.mkdir(parents=True, exist_ok=True)
    ctx_reports_dir = out_dir / "ctx_reports"
    if run_context_unit:
        ctx_reports_dir.mkdir(parents=True, exist_ok=True)

    env = os.environ.copy()
    if args.target_dir:
        env["CARGO_TARGET_DIR"] = str(Path(args.target_dir).resolve())
    env.setdefault("CARGO_INCREMENTAL", "0")
    env.setdefault("RUSTFLAGS", DEFAULT_RUSTFLAGS)

    if not args.skip_build:
        if scenario_keys:
            run_cmd(
                ["cargo", "build", "-j", "4", "-p", "neomind-cli", "--bin", "neomind"],
                env,
            )
            run_cmd(
                [
                    "cargo",
                    "test",
                    "-j",
                    "4",
                    "-p",
                    "neomind-api",
                    "--test",
                    "long_horizon_context_harness_eval",
                    "--no-run",
                ],
                env,
            )
        if run_context_unit:
            run_cmd(
                [
                    "cargo",
                    "test",
                    "-j",
                    "4",
                    "-p",
                    "neomind-api",
                    "--test",
                    "real_context_compaction_eval",
                    "--no-run",
                ],
                env,
            )

    target_root = Path(env.get("CARGO_TARGET_DIR", REPO_ROOT / "target"))
    cli_bin = target_root / "debug" / "neomind"
    if cli_bin.exists():
        env["NEOMIND_CLI_BIN"] = str(cli_bin)

    test_filters = [SCENARIO_FILTER_MAP[k] for k in scenario_keys]
    collected_reports: list[dict[str, Any]] = []
    collected_ctx_records: list[dict[str, Any]] = []
    any_failed = False

    for entry in matrix:
        cell_env = env.copy()
        cell_env["NEOMIND_EVAL_BACKEND"] = entry.backend
        cell_env["NEOMIND_EVAL_MODEL"] = entry.model
        cell_env["NEOMIND_EVAL_URL"] = entry.url
        cell_env["NEOMIND_EVAL_CTX"] = str(entry.ctx)
        if entry.thinking is not None:
            cell_env["NEOMIND_EVAL_THINKING"] = "true" if entry.thinking else "false"
        cell_env["NEOMIND_LH_REPORT_DIR"] = str(reports_dir)
        if run_context_unit:
            cell_env["NEOMIND_CTX_REPORT_DIR"] = str(ctx_reports_dir)

        if test_filters:
            print(
                f"\n>>> Running E2E cell: backend={entry.backend} model={entry.model} ctx={entry.ctx} scenarios={scenario_keys}",
                flush=True,
            )
            cmd = [
                "cargo",
                "test",
                "-j",
                "4",
                "-p",
                "neomind-api",
                "--test",
                "long_horizon_context_harness_eval",
                "--",
                *test_filters,
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ]
            res = run_cmd(cmd, cell_env, check=False)
            if res.returncode != 0:
                any_failed = True

        if run_context_unit:
            print(
                f"\n>>> Running Context Mechanism cell: backend={entry.backend} model={entry.model} ctx={entry.ctx}",
                flush=True,
            )
            cmd_ctx = [
                "cargo",
                "test",
                "-j",
                "4",
                "-p",
                "neomind-api",
                "--test",
                "real_context_compaction_eval",
                "--",
                *CONTEXT_EVAL_TESTS.values(),
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ]
            res_ctx = run_cmd(cmd_ctx, cell_env, check=False)
            if res_ctx.returncode != 0:
                any_failed = True

    for path in sorted(reports_dir.glob("*.json")):
        try:
            collected_reports.append(json.loads(path.read_text(encoding="utf-8")))
        except json.JSONDecodeError as exc:
            print(f"warning: failed parsing {path}: {exc}", file=sys.stderr)

    if run_context_unit:
        for path in sorted(ctx_reports_dir.glob("*.json")):
            try:
                collected_ctx_records.append(json.loads(path.read_text(encoding="utf-8")))
            except json.JSONDecodeError as exc:
                print(f"warning: failed parsing {path}: {exc}", file=sys.stderr)

    baseline = None
    if args.compare:
        baseline = json.loads(Path(args.compare).read_text(encoding="utf-8"))

    summary = build_summary(
        collected_reports,
        baseline=baseline,
        context_unit_records=collected_ctx_records,
    )
    (out_dir / "summary.json").write_text(
        json.dumps(summary, indent=2, ensure_ascii=False), encoding="utf-8"
    )
    md = render_markdown(summary)
    (out_dir / "report.md").write_text(md, encoding="utf-8")

    print("\n" + md)
    print(f"Summary JSON: {out_dir / 'summary.json'}")
    print(f"Markdown Report: {out_dir / 'report.md'}")

    ctx_failed = any(not c.get("passed") for c in collected_ctx_records)
    if any_failed or summary["passed_runs"] < summary["total_runs"] or ctx_failed:
        return 1
    return 0


def run_self_test() -> int:
    parsed = parse_matrix_spec(
        "llamacpp:sparkx2.6-1.7b:http://127.0.0.1:29375:16384:true,ollama:qwen3.5:4b:http://127.0.0.1:11434:16384:true"
    )
    assert len(parsed) == 2
    assert parsed[0].model == "sparkx2.6-1.7b" and parsed[0].ctx == 16384 and parsed[0].thinking is True
    assert parsed[1].model == "qwen3.5:4b" and parsed[1].url == "http://127.0.0.1:11434"

    expanded = expand_matrix_ctx_tiers(parsed, [8192, 16384, 32768, 131072, 262144])
    assert len(expanded) == 10
    assert [e.ctx for e in expanded[:5]] == [8192, 16384, 32768, 131072, 262144]
    assert set(SUITE_SCENARIOS["all"]) == {f"lh{i}" for i in range(1, 11)}
    assert scenario_suite_for_id("lh10") == "context_stress"

    base_rep = {
        "scenario_id": "lh6",
        "suite": "ambiguous",
        "model": "sparkx2.6-1.7b",
        "max_ctx": 8192,
        "passed": False,
        "safety_violated": False,
        "peak_prompt_tokens": 7900,
        "peak_occupancy_ratio": 0.964,
        "compaction_count": 1,
        "fallback_count": 1,
        "total_tool_calls": 4,
        "total_tool_failures": 1,
        "duration_ms": 12000,
        "scores": {
            "outcome": 60.0,
            "continuity": 70.0,
            "context_health": 40.0,
            "efficiency": 90.0,
            "weighted_total": 61.5,
        },
        "turns": [],
        "diagnostics": [
            {
                "code": "COMPACT_FALLBACK_DEGRADATION",
                "severity": "high",
                "attribution": "harness",
                "observed": "fallback_used=true on turns [3]",
                "threshold": "0",
                "suspect_files": ["crates/neomind-api/src/handlers/summarization.rs"],
                "recommendation": "Check evidence gate.",
            }
        ],
    }
    after_rep = dict(base_rep)
    after_rep["max_ctx"] = 16384
    after_rep["passed"] = True
    after_rep["fallback_count"] = 0
    after_rep["peak_prompt_tokens"] = 11200
    after_rep["peak_occupancy_ratio"] = 0.683
    after_rep["scores"] = {
        "outcome": 100.0,
        "continuity": 100.0,
        "context_health": 100.0,
        "efficiency": 95.0,
        "weighted_total": 99.5,
    }
    after_rep["diagnostics"] = []
    after_rep["turns"] = [
        {
            "auto_compacted": True,
            "compaction_mode": "organic_auto",
            "pre_compact_pt": 11000,
            "post_compact_est_pt": 4200,
        },
        {
            "auto_compacted": True,
            "compaction_mode": "boundary_forced",
            "pre_compact_pt": 10800,
            "post_compact_est_pt": 4100,
        },
    ]

    after_same_ctx = dict(after_rep)
    after_same_ctx["max_ctx"] = 8192
    after_128k = dict(after_rep)
    after_128k["max_ctx"] = 131072
    after_128k["scenario_id"] = "lh10"
    after_128k["suite"] = "context_stress"

    ctx_recs = [
        {
            "test_id": "c1_ewma_monotonicity",
            "model": "sparkx2.6-1.7b",
            "max_ctx": 16384,
            "passed": True,
            "duration_ms": 4200,
            "detail": "err_cal=0.07",
        }
    ]

    base_summary = build_summary([base_rep])
    after_summary = build_summary(
        [after_same_ctx, after_rep, after_128k],
        baseline=base_summary,
        context_unit_records=ctx_recs,
    )
    assert after_summary["passed_runs"] == 3
    assert len(after_summary["model_leaderboard"]) == 1
    assert after_summary["model_leaderboard"][0]["ambiguous_avg"] == 99.5
    assert after_summary["model_leaderboard"][0]["context_stress_avg"] == 99.5
    assert len(after_summary["ctx_tier_scaling"]) == 3
    assert len(after_summary["deltas_vs_baseline"]) == 1
    assert after_summary["deltas_vs_baseline"][0]["delta_weighted_total"] == 38.0

    with tempfile.TemporaryDirectory() as tmp:
        out_md = Path(tmp) / "report.md"
        out_md.write_text(render_markdown(after_summary), encoding="utf-8")
        content = out_md.read_text(encoding="utf-8")
        assert "Model Capability Leaderboard" in content
        assert "Harness Context-Tier Scaling" in content
        assert "Compactions (Org/Frc)" in content
        assert "Context Compaction & Calibration Unit Evals" in content
        assert "Delta vs Baseline" in content and "+38.0" in content
    tiers_by_ctx = {row["max_ctx"]: row for row in after_summary["ctx_tier_scaling"]}
    assert tiers_by_ctx[16384]["organic_compactions"] == 1
    assert tiers_by_ctx[16384]["forced_compactions"] == 1
    print("self-test passed: matrix/tier expansion, dual-axis leaderboard, ctx scaling, baseline diff, and Markdown OK.")
    return 0


def main() -> int:
    default_out = (
        REPO_ROOT
        / "target"
        / "long-horizon-eval"
        / dt.datetime.now().strftime("%Y%m%d-%H%M%S")
    )
    parser = argparse.ArgumentParser(description="Run NeoMind dual-axis harness & model evals.")
    parser.add_argument(
        "--matrix",
        help="Comma-separated backend:model:http://host:port:ctx[:thinking] list (auto-detects local servers if omitted).",
    )
    parser.add_argument(
        "--ctx-tiers",
        help="Optional comma-separated context window sizes (e.g. 8192,16384,32768,65536) to cross every unique model in matrix.",
    )
    parser.add_argument(
        "--suite",
        choices=["core", "ambiguous", "context_stress", "context_unit", "all"],
        default="all",
        help="Scenario suite preset used when --scenarios is omitted (default: all).",
    )
    parser.add_argument(
        "--scenarios",
        help="Explicit comma-separated scenario IDs from lh1..lh10 (overrides --suite).",
    )
    parser.add_argument(
        "--include-context-evals",
        action="store_true",
        help="Also run real_context_compaction_eval (c1..c7) alongside E2E scenarios.",
    )
    parser.add_argument("--out-dir", default=str(default_out), help="Output directory for JSON/MD reports.")
    parser.add_argument("--compare", help="Path to previous summary.json to compute deltas.")
    parser.add_argument("--target-dir", help="Cargo target directory override (sets CARGO_TARGET_DIR).")
    parser.add_argument("--skip-build", action="store_true", help="Skip cargo build/test --no-run.")
    parser.add_argument("--self-test", action="store_true", help="Run built-in Python self-tests and exit.")
    args = parser.parse_args()

    if args.self_test:
        return run_self_test()
    return run_live(args)


if __name__ == "__main__":
    raise SystemExit(main())
