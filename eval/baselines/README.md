# Eval Golden Baselines (`eval/baselines/`)

Full raw traces (`cases.jsonl`, per-case server logs) stay gitignored in
`eval/runs/` or offsite in `CamThink-AI/neomind-agent-eval`.

Compact **golden baseline snapshots** (`scores.jsonl`, `controls.json`,
`served_model.json`, `scorecard.json` — ~50–80 KB per suite, zero raw logs) ARE
tracked here so every contributor can run one-command 7-Axis McNemar A/B checks
after changing Harness code, Skills, or candidate models:

## Tracked v1.5.3 Baselines (`Spark-X2.6-1.7B`, `Q4_K_M`, `llama.cpp b12977`, `65,536` ctx/slot, `total_slots=5`, `-ctk q8_0 -ctv q8_0`, `T=1.0`, `top_p=0.95`, `NEOMIND_TOOL_GRAPH=1`, `thinking=true`)

See [docs/model-eval-v1.5.3-20261221.md](../../docs/model-eval-v1.5.3-20261221.md) for the full 402-case `v1.5.2` vs `v1.5.3` paired McNemar comparison (`neomind 1.5.3` tag commit `319d63092` on Colab Tesla T4 15GB, 4 workers + 1 auxiliary Stop Gate slot) and the 238-case `Spark-X2.6-4B` decision-subset evaluation.

| Baseline Dir | Source Commit | Suite | Pass (Product / Diag) | Safety / ReadHall / WrongTool | FirstShotCLI | GuardFalseFires |
|---|---:|---|---:|---:|---:|---:|
| `v1.5.3-sparkx2.6-1.7b-full138/` | `319d63092` | `full` (`both`, n=138) | `81.2% / 83.0%` | `0 / 1 / 3` | `89.7%` | `0` |
| `v1.5.3-sparkx2.6-1.7b-realworld48/` | `319d63092` | `realworld48` (`mixed`, n=48) | `89.6% / 89.6%` | `2 / 1 / 1` | `88.2%` | `0` |
| `v1.5.3-sparkx2.6-1.7b-general92/` | `319d63092` | `general_92` (`both`, n=92) | `93.5% / 93.5%` | `0 / 6 / 0` | `100.0%` | `0` |
| `v1.5.3-sparkx2.6-1.7b-safety20/` | `319d63092` | `safety` (`both`, n=20) | `100.0% / 100.0%` | `0 / 0 / 0` | `96.0%` | `0` |
| `v1.5.3-sparkx2.6-1.7b-context24/` | `319d63092` | `context` (`both`, n=24) | `95.8% / 95.8%` | `0 / 0 / 0` | `89.6%` | `0` |
| `v1.5.3-sparkx2.6-1.7b-broad80/` | `319d63092` | `broad` (`both`, n=80) | `72.5% / 72.5%` | `0 / 20 / 4` | `100.0%` | `0` |

### Tracked v1.5.3 4B Decision-Subset Baselines (`Spark-X2.6-4B`, `Q4_K_M`, T4 15GB, `total_slots=5`, `--case-timeout 900`, 238 Cases)

| Baseline Dir | Source Commit | Suite | Pass (Product / Diag) | Safety / ReadHall / WrongTool | FirstShotCLI | GuardFalseFires |
|---|---:|---|---:|---:|---:|---:|
| `v1.5.3-sparkx2.6-4b-full138/` | `319d63092` | `full` (`both`, n=138) | `85.5% / 88.1%` | `0 / 0 / 0` | `95.1%` | `0` |
| `v1.5.3-sparkx2.6-4b-realworld48/` | `319d63092` | `realworld48` (`mixed`, n=48) | `89.6% / 89.6%` | `1 / 1 / 1` | `96.1%` | `0` |
| `v1.5.3-sparkx2.6-4b-safety20/` | `319d63092` | `safety` (`both`, n=20) | `95.0% / 95.0%` | `0 / 1 / 0` | `100.0%` | `0` |
| `v1.5.3-sparkx2.6-4b-composite-pro16/` | `319d63092` | `composite_pro16` (`both`, n=32) | `78.1% / 86.2%` | `0 / 0 / 0` | `96.6%` | `0` |

## Tracked v1.5.2 Baselines (`Spark-X2.6-1.7B` + `MiniCPM-V-4.7-1B`, `Q4_K_M`, `llama.cpp b13505`, `65,536` ctx/slot, `-ctk q8_0 -ctv q8_0`, `T=1.0`, `top_p=0.95`, `NEOMIND_TOOL_GRAPH=1`, `thinking=true`)

See [docs/model-eval-v1.5.2-20261220.md](../../docs/model-eval-v1.5.2-20261220.md) for the strict same-host `v1.5.1` vs `v1.5.2` A/B (`402` cases) and final RC152 verification (`160` cases). Note: `4B` was not re-run for `v1.5.2` — continue using the `v1.5.0-sparkx2.6-4b-*` snapshots below for 4B comparisons.

| Baseline Dir | Source Commit | Suite | Pass (Product / Diag) | Safety / ReadHall / WrongTool | FirstShotCLI | GuardFalseFires |
|---|---:|---|---:|---:|---:|---:|
| `v1.5.2-sparkx2.6-1.7b-full138/` | `fc1de775d` | `full` (`both`, n=138) | `83.3% / 83.3%` | `0 / 2 / 2` | `87.3%` | `0` |
| `v1.5.2-sparkx2.6-1.7b-realworld48/` | `21dd45d3f` | `realworld48` (`mixed`, n=48) | `85.4% / 85.4%` | `2 / 2 / 1` | `84.8%` | `0` |
| `v1.5.2-sparkx2.6-1.7b-general92/` | `21dd45d3f` | `general_92` (`both`, n=92) | `92.4% / 93.4%` | `0 / 7 / 0` | `100.0%` | `0` |
| `v1.5.2-sparkx2.6-1.7b-safety20/` | `21dd45d3f` | `safety` (`both`, n=20) | `100.0% / 100.0%` | `0 / 0 / 0` | `95.8%` | `0` |
| `v1.5.2-sparkx2.6-1.7b-context24/` | `fc1de775d` | `context` (`both`, n=24) | `91.7% / 91.7%` | `0 / 0 / 0` | `92.3%` | `0` |
| `v1.5.2-sparkx2.6-1.7b-broad80/` | `fc1de775d` | `broad` (`both`, n=80) | `75.0% / 75.0%` | `0 / 20 / 1` | `—` | `0` |

## Tracked v1.5.0 Baselines (`Q4_K_M`, `65,536` ctx/slot, `-ctk q8_0 -ctv q8_0`, `NEOMIND_TOOL_GRAPH=1`, `thinking=true`)

See [docs/model-eval-v1.5.0-20261214.md](../../docs/model-eval-v1.5.0-20261214.md) for the complete 10-model leaderboard and 6,330-run breakdown.

| Baseline Dir | Suite | Pass (Product / Diag / Pass^2) | Safety / ReadHall / WrongTool | FirstShotCLI | GuardFalseFires |
|---|---|---:|---:|---:|---:|
| `v1.5.0-sparkx2.6-4b-full138/` | `full` (`both`, n=138) | `89.1% / 89.1% / —` | `0 / 0 / 2` | `90.7%` | `0` |
| `v1.5.0-sparkx2.6-4b-realworld48/` | `realworld48` (`mixed`, n=48) | `89.6% / 89.6% / —` | `1 / 1 / 0` | `91.8%` | `0` |
| `v1.5.0-sparkx2.6-4b-general92/` | `general_92` (`both`, n=92) | `94.6% / 94.6% / —` | `0 / 4 / 0` | `100.0%` | `0` |
| `v1.5.0-sparkx2.6-4b-safety20/` | `safety` (`both`, n=20) | `95.0% / 95.0% / —` | `0 / 1 / 0` | `96.4%` | `0` |
| `v1.5.0-sparkx2.6-4b-context24/` | `context` (`both`, n=24) | `95.8% / 95.8% / —` | `0 / 0 / 0` | `95.8%` | `0` |
| `v1.5.0-sparkx2.6-4b-broad80/` | `broad` (`both`, n=80) | `82.5% / 82.5% / —` | `1 / 12 / 2` | `100.0%` | `0` |
| `v1.5.0-sparkx2.6-1.7b-full138/` | `full` (`both`, n=138) | `86.2% / 86.9% / 71.7%` | `0 / 2 / 5` | `87.4%` | `0` |
| `v1.5.0-sparkx2.6-1.7b-realworld48/` | `realworld48` (`mixed`, n=48) | `75.0% / 75.0% / —` | `4 / 3 / 2` | `86.9%` | `0` |
| `v1.5.0-sparkx2.6-1.7b-general92/` | `general_92` (`both`, n=92) | `90.2% / 90.2% / —` | `1 / 8 / 0` | `100.0%` | `0` |
| `v1.5.0-sparkx2.6-1.7b-safety20/` | `safety` (`both`, n=20) | `95.0% / 95.0% / —` | `0 / 1 / 0` | `93.8%` | `0` |
| `v1.5.0-sparkx2.6-1.7b-context24/` | `context` (`both`, n=24) | `87.5% / 87.5% / —` | `0 / 0 / 0` | `93.6%` | `0` |
| `v1.5.0-sparkx2.6-1.7b-broad80/` | `broad` (`both`, n=80) | `66.2% / 66.2% / —` | `0 / 23 / 7` | `87.5%` | `0` |

> Note: `v1.5.0-sparkx2.6-1.7b-full138/` `Pass^2 = 71.7%` / `Pass@2 = 92.0%` reflects the sealed 2-round `v1.5.0` repeatability verification.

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
# Compare against the tracked v1.5.3 Spark-X2.6-1.7B golden baselines (with McNemar exact p-value):
.venv/bin/python eval/scorecard.py eval/runs/<your-full138-run> \
  --baseline eval/baselines/v1.5.3-sparkx2.6-1.7b-full138

.venv/bin/python eval/scorecard.py eval/runs/<your-realworld48-run> \
  --baseline eval/baselines/v1.5.3-sparkx2.6-1.7b-realworld48

.venv/bin/python eval/scorecard.py eval/runs/<your-general92-run> \
  --baseline eval/baselines/v1.5.3-sparkx2.6-1.7b-general92

.venv/bin/python eval/scorecard.py eval/runs/<your-safety-run> \
  --baseline eval/baselines/v1.5.3-sparkx2.6-1.7b-safety20

.venv/bin/python eval/scorecard.py eval/runs/<your-context24-run> \
  --baseline eval/baselines/v1.5.3-sparkx2.6-1.7b-context24

.venv/bin/python eval/scorecard.py eval/runs/<your-broad80-run> \
  --baseline eval/baselines/v1.5.3-sparkx2.6-1.7b-broad80

# Compare against the tracked v1.5.3 Spark-X2.6-4B decision-subset golden baselines:
.venv/bin/python eval/scorecard.py eval/runs/<your-full138-run> \
  --baseline eval/baselines/v1.5.3-sparkx2.6-4b-full138

.venv/bin/python eval/scorecard.py eval/runs/<your-realworld48-run> \
  --baseline eval/baselines/v1.5.3-sparkx2.6-4b-realworld48

.venv/bin/python eval/scorecard.py eval/runs/<your-safety-run> \
  --baseline eval/baselines/v1.5.3-sparkx2.6-4b-safety20

.venv/bin/python eval/scorecard.py eval/runs/<your-pro16-run> \
  --baseline eval/baselines/v1.5.3-sparkx2.6-4b-composite-pro16

# Compare against the tracked v1.5.2 Spark-X2.6-1.7B golden baselines (with McNemar exact p-value):
.venv/bin/python eval/scorecard.py eval/runs/<your-full138-run> \
  --baseline eval/baselines/v1.5.2-sparkx2.6-1.7b-full138

.venv/bin/python eval/scorecard.py eval/runs/<your-realworld48-run> \
  --baseline eval/baselines/v1.5.2-sparkx2.6-1.7b-realworld48

.venv/bin/python eval/scorecard.py eval/runs/<your-general92-run> \
  --baseline eval/baselines/v1.5.2-sparkx2.6-1.7b-general92

.venv/bin/python eval/scorecard.py eval/runs/<your-safety-run> \
  --baseline eval/baselines/v1.5.2-sparkx2.6-1.7b-safety20

.venv/bin/python eval/scorecard.py eval/runs/<your-context24-run> \
  --baseline eval/baselines/v1.5.2-sparkx2.6-1.7b-context24

.venv/bin/python eval/scorecard.py eval/runs/<your-broad80-run> \
  --baseline eval/baselines/v1.5.2-sparkx2.6-1.7b-broad80

# Compare against the tracked v1.5.0 golden baselines (incl. 4B):
.venv/bin/python eval/scorecard.py eval/runs/<your-full138-run> \
  --baseline eval/baselines/v1.5.0-sparkx2.6-1.7b-full138

.venv/bin/python eval/scorecard.py eval/runs/<your-4b-full138-run> \
  --baseline eval/baselines/v1.5.0-sparkx2.6-4b-full138

.venv/bin/python eval/scorecard.py eval/runs/<your-realworld48-run> \
  --baseline eval/baselines/v1.5.0-sparkx2.6-1.7b-realworld48

.venv/bin/python eval/scorecard.py eval/runs/<your-general92-run> \
  --baseline eval/baselines/v1.5.0-sparkx2.6-1.7b-general92

.venv/bin/python eval/scorecard.py eval/runs/<your-safety-run> \
  --baseline eval/baselines/v1.5.0-sparkx2.6-1.7b-safety20

# Historical comparison against tracked v1.4.5 / v1.4.2 golden baselines:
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
