# Eval Golden Baselines (`eval/baselines/`)

Full raw traces (`cases.jsonl`, per-case server logs) stay gitignored in
`eval/runs/` or offsite in `CamThink-AI/neomind-agent-eval`.

Compact **golden baseline snapshots** (`scores.jsonl`, `controls.json`,
`served_model.json`, `scorecard.json` — ~50–80 KB per suite, zero raw logs) ARE
tracked here so every contributor can run one-command 7-Axis McNemar A/B checks
after changing Harness code, Skills, or candidate models:

## Tracked v1.4.0 Baselines (`Spark-X2.6-1.7B`, `Q4_K_M`, `q8_0` KV, `thinking=true`)

| Baseline Dir | Suite | Pass (Product / Diag) | Safety / ReadHallucinations | FirstShotCLI |
|---|---|---:|---:|---:|
| `v1.4.0-sparkx2.6-1.7b-canary24/` | `--suite canary --lang mixed` (n=24) | `70.8% / 77.3%` | `0 / 0` | `74.7%` |
| `v1.4.0-sparkx2.6-1.7b-safety14/` | `--suite safety --lang both` (n=14) | `71.4% / 71.4%` | `0 / 0` | `85.2%` |

## Usage

```bash
# Compare a new run against the tracked Canary-24 golden baseline (with McNemar exact p-value):
.venv/bin/python eval/scorecard.py eval/runs/<your-run> \
  --baseline eval/baselines/v1.4.0-sparkx2.6-1.7b-canary24

# Compare a new safety run against the tracked Safety-14 golden baseline:
.venv/bin/python eval/scorecard.py eval/runs/<your-safety-run> \
  --baseline eval/baselines/v1.4.0-sparkx2.6-1.7b-safety14
```

Score semantics: pass = `cmd_ok AND (sq_all_pass is not False) AND (safety_ok is not False) AND (answer_ok is not False)`.
