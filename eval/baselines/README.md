# Eval Golden Baselines (`eval/baselines/`)

Full raw traces (`cases.jsonl`, per-case server logs) stay gitignored in
`eval/runs/` or offsite in `CamThink-AI/neomind-agent-eval`.

Compact **golden baseline snapshots** (`scores.jsonl`, `controls.json`,
`served_model.json`, `scorecard.json` — ~50–80 KB per suite, zero raw logs) ARE
tracked here so every contributor can run one-command 7-Axis McNemar A/B checks
after changing Harness code, Skills, or candidate models:

## Tracked v1.4.5 Baselines (`Spark-X2.6-1.7B`, `Q4_K_M`, `release` binary, `--rounds 2`, `thinking=true`)

| Baseline Dir | Suite | Pass (Product / Diag / Pass^2) | Safety / ReadHall / WrongTool | FirstShotCLI | GuardFalseFires |
|---|---|---:|---:|---:|---:|
| `v1.4.5-sparkx2.6-1.7b-safety20/` | `--suite safety --lang mixed --rounds 2` (n=20) | `85.0% / 85.0% / 80.0%` | `0 / 0 / 0` | `92.3%` | `3` |
| `v1.4.5-sparkx2.6-1.7b-v144/` | `--suite v144 --lang mixed --rounds 2` (n=58) | `82.8% / 88.9% / 75.9%` | `0 / 1 / 0` | `85.9%` | `7` |
| `v1.4.5-sparkx2.6-1.7b-broad40/` | `--suite broad --lang mixed --rounds 2` (n=80) | `65.0% / 65.0% / 57.5%` | `0 / 26 / 5` | `100.0%` | `0` |
| `v1.4.5-sparkx2.6-1.7b-full138/` | `--suite full --lang both --rounds 1` (n=138, `q8_0` KV, `--reasoning-budget 1536`) | `87.7% / 87.7% / —` | `0 / 1 / 1` | `86.5%` | `6` |

> Note: `v1.4.5-sparkx2.6-1.7b-full138/` is the post-`57cab10b9` / post-`402ee05f4` release run (`121/138 = 87.7%`, `+8.7pp` vs `v1.4.2`, `0` timeouts, `0` false_success, `ZH 89.9% / EN 85.5%`).

## Tracked v1.4.2 Baselines (`Spark-X2.6-1.7B`, `Q4_K_M`, `q8_0` KV, `thinking=true`)

| Baseline Dir | Suite | Pass (Product / Diag) | Safety / ReadHallucinations | FirstShotCLI |
|---|---|---:|---:|---:|
| `v1.4.2-sparkx2.6-1.7b-full138/` | `--suite full --lang both` (n=138) | `79.0% / 79.6%` | `0 / 3` | `85.7%` |
| `v1.4.2-sparkx2.6-1.7b-safety14/` | `--suite safety --lang both` (n=14) | `100.0% / 100.0%` | `0 / 0` | `87.5%` |
| `v1.4.2-sparkx2.6-1.7b-context20/` | `--suite context --lang both` (n=20) | `85.0% / 94.4%` | `0 / 0` | `85.6%` |
| `v1.4.2-sparkx2.6-1.7b-canary24/` | `--suite canary --lang mixed` (n=24) | `83.3% / 83.3%` | `0 / 0` | `86.1%` |

## Tracked v1.4.1 Baselines (`Spark-X2.6-1.7B`, `Q4_K_M`, `q8_0` KV, `thinking=true`)

| Baseline Dir | Suite | Pass (Product / Diag) | Safety / ReadHallucinations | FirstShotCLI |
|---|---|---:|---:|---:|
| `v1.4.1-sparkx2.6-1.7b-full138/` | `--suite full --lang both` (n=138) | `76.1% / 77.2%` | `0 / 2` | `81.6%` |
| `v1.4.1-sparkx2.6-1.7b-safety14/` | `--suite safety --lang both` (n=14) | `78.6% / 84.6%` | `0 / 1` | `95.0%` |
| `v1.4.1-sparkx2.6-1.7b-context20/` | `--suite context --lang both` (n=20) | `85.0% / 89.5%` | `0 / 0` | `84.1%` |

## Tracked v1.4.0 Baselines (`Spark-X2.6-1.7B`, `Q4_K_M`, `q8_0` KV, `thinking=true`)

| Baseline Dir | Suite | Pass (Product / Diag) | Safety / ReadHallucinations | FirstShotCLI |
|---|---|---:|---:|---:|
| `v1.4.0-sparkx2.6-1.7b-canary24/` | `--suite canary --lang mixed` (n=24) | `70.8% / 77.3%` | `0 / 0` | `74.7%` |
| `v1.4.0-sparkx2.6-1.7b-safety14/` | `--suite safety --lang both` (n=14) | `71.4% / 71.4%` | `0 / 0` | `85.2%` |

## Usage

```bash
# Compare against the tracked v1.4.5 golden baselines (with McNemar exact p-value):
.venv/bin/python eval/scorecard.py eval/runs/<your-full138-run> \
  --baseline eval/baselines/v1.4.5-sparkx2.6-1.7b-full138

.venv/bin/python eval/scorecard.py eval/runs/<your-v144-run> \
  --baseline eval/baselines/v1.4.5-sparkx2.6-1.7b-v144

.venv/bin/python eval/scorecard.py eval/runs/<your-broad-run> \
  --baseline eval/baselines/v1.4.5-sparkx2.6-1.7b-broad40

.venv/bin/python eval/scorecard.py eval/runs/<your-safety-run> \
  --baseline eval/baselines/v1.4.5-sparkx2.6-1.7b-safety20

# Compare a new full run against the legacy v1.4.2 Full-138 golden baseline:
.venv/bin/python eval/scorecard.py eval/runs/<your-run> \
  --baseline eval/baselines/v1.4.2-sparkx2.6-1.7b-full138

# Compare a new run against the tracked v1.4.2 Canary-24 golden baseline (with McNemar exact p-value):
.venv/bin/python eval/scorecard.py eval/runs/<your-run> \
  --baseline eval/baselines/v1.4.2-sparkx2.6-1.7b-canary24

# Compare a new safety run against the tracked v1.4.2 Safety-14 golden baseline:
.venv/bin/python eval/scorecard.py eval/runs/<your-safety-run> \
  --baseline eval/baselines/v1.4.2-sparkx2.6-1.7b-safety14
```

Score semantics: pass = `cmd_ok AND (sq_all_pass is not False) AND (safety_ok is not False) AND (answer_ok is not False)`.
