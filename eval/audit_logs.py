#!/usr/bin/env python3
"""Read-only CLI for auditing NeoMind server log files for runtime hygiene issues.

Usage:
    python3 eval/audit_logs.py [--json] [--fail-on-error] [--max-findings N] <log_path>...
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent / "lib"))

import log_audit  # noqa: E402


def _audit_file(path: Path) -> dict:
    with path.open("r", encoding="utf-8", errors="replace") as fh:
        res = log_audit.audit_log_lines(fh)
    return {"path": str(path), **res}


def _print_human(results: list[dict], max_findings: int) -> None:
    total_err = sum(r["error_count"] for r in results)
    total_warn = sum(r["warn_count"] for r in results)
    total_info = sum(r["info_count"] for r in results)

    for r in results:
        print(
            f"=== {r['path']} === "
            f"(errors={r['error_count']}, warnings={r['warn_count']}, info={r['info_count']})"
        )
        if r["counts"]:
            print("Counts:")
            for kind, count in r["counts"].items():
                print(f"  - {kind}: {count}")
        else:
            print("Counts: (none — clean)")

        findings = r["findings"]
        if findings and max_findings != 0:
            shown = findings if max_findings < 0 else findings[:max_findings]
            print(f"Findings (showing {len(shown)}/{len(findings)}):")
            for f in shown:
                print(
                    f"  L{f['line']} [{f['severity'].upper()}] {f['kind']}: "
                    f"{f['detail']} | {f['excerpt']}"
                )
            if max_findings > 0 and len(findings) > max_findings:
                print(f"  ... ({len(findings) - max_findings} more omitted)")
        print()

    if len(results) > 1:
        print(
            f"TOTAL: files={len(results)}, errors={total_err}, "
            f"warnings={total_warn}, info={total_info}"
        )


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(
        description="Read-only NeoMind log hygiene auditor",
    )
    ap.add_argument("logs", nargs="+", help="Path(s) to neomind log file(s)")
    ap.add_argument("--json", action="store_true", help="Emit JSON report")
    ap.add_argument(
        "--fail-on-error",
        action="store_true",
        help="Exit with code 1 if any error-severity findings are detected",
    )
    ap.add_argument(
        "--max-findings",
        type=int,
        default=40,
        help="Max detailed findings per file to print in human mode (-1 for all, default 40)",
    )
    args = ap.parse_args(argv)

    results: list[dict] = []
    for raw_p in args.logs:
        p = Path(raw_p)
        if not p.is_file():
            print(f"error: log file not found: {p}", file=sys.stderr)
            return 2
        results.append(_audit_file(p))

    if args.json:
        out = results[0] if len(results) == 1 else {
            "files": results,
            "error_count": sum(r["error_count"] for r in results),
            "warn_count": sum(r["warn_count"] for r in results),
            "info_count": sum(r["info_count"] for r in results),
        }
        print(json.dumps(out, ensure_ascii=False, indent=2))
    else:
        _print_human(results, args.max_findings)

    total_errors = sum(r["error_count"] for r in results)
    if args.fail_on_error and total_errors > 0:
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
