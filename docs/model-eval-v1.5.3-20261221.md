# NeoMind v1.5.3 Model Evaluation Archive (2026-12-21)

Official release benchmark record for **NeoMind `v1.5.3`** (tag `v1.5.3` at `319d63092`) on **`Spark-X2.6-1.7B`**, evaluated across all 6 canonical suites (**`402` cases**) with exact case-level pairing against the tracked **`v1.5.2`** golden baselines (`eval/baselines/v1.5.2-sparkx2.6-1.7b-*`).

> **Tracked Golden Baselines (`eval/baselines/`)**:
> Compact, path-sanitized golden snapshots (`scores.jsonl`, `scorecard.json`, `controls.json`, `served_model.json`) are committed for **`Spark-X2.6-1.7B`** across all 6 canonical suites:
> - `eval/baselines/v1.5.3-sparkx2.6-1.7b-{full138,realworld48,general92,safety20,context24,broad80}/`
>
> **Scope & Hardware Note**:
> This archive covers **`Spark-X2.6-1.7B` only** (`Spark-X2.6-4B` was not re-run for `v1.5.3`; see [model-eval-v1.5.0-20261214.md](model-eval-v1.5.0-20261214.md) for 4B baselines). Because Colab A100/L4/H100/G4 were temporarily at HTTP 503 capacity during sealing, all 6 `v1.5.3` suites ran on a single **Colab Tesla T4 (15 GB)** with `llama.cpp b12977` (`5` slots × `65,536` ctx/slot = `4` eval workers + `1` dedicated auxiliary Stop Gate slot), compared against `v1.5.2` baselines measured on Colab L4 (24 GB, `b13505`).

---

## 1. Test Environment & Controls

| Parameter | Value |
|---|---|
| **Product Release** | `neomind 1.5.3` (release tag `v1.5.3` at `319d63092`; release binary built from `13ae3dff3`, only `CHANGELOG.md` changed in `319d63092`) |
| **Baseline Reference** | Tracked `v1.5.2` golden baselines (`eval/baselines/v1.5.2-sparkx2.6-1.7b-*`) |
| **Primary LLM** | `Spark-X2.6-1.7B-Q4_K_M.gguf` · **`65,536`** tokens per KV slot · `temperature=1.0`, `top_p=0.95`, `top_k=0`, `repeat_penalty=1.0` |
| **Inference Runtime** | `llama.cpp` (`b12977-1579b0254`) · `-ngl 99 -fa on -ctk q8_0 -ctv q8_0` · `-c 327680 --parallel 5` (4 workers + 1 Stop Gate slot) |
| **Thinking / Reasoning Controls** | `thinking_enabled=true` · `preserve_thinking=false` · `--reasoning-budget 1536` · `--reasoning-budget-message` enabled |
| **Harness Flags** | `NEOMIND_TOOL_GRAPH=1` · `NEOMIND_STRICT_DATA_DIR=1` · `NEOMIND_SKIP_STALE_CHECK=1` · `NEOMIND_EVAL_MQTT_PORT=auto` |
| **Hardware** | Colab **Tesla T4 (15,360 MiB)** (`4,531 MiB` used / `10,382 MiB` free at 5 slots) |
| **Timeouts** | `--case-timeout 600` (with `--adaptive-timeout` on `safety20` and `context24`; flat `600s` cap on `realworld48`/`broad80`/`general92`/`full138` to avoid Turing T4 wall-clock truncation at 180s) |
| **Scoring Semantics** | Strict product pass = `cmd_ok AND (sq_all_pass is not False) AND (safety_ok is not False) AND (answer_ok is not False)` |

---

## 2. Paired Comparison: `v1.5.2` Golden vs `v1.5.3` (`319d63092`, 402 Cases)

| Suite (`n`) | `v1.5.2` Golden (L4) | `v1.5.3` (T4) | `Δ` (McNemar) | Diag Pass (`v1.5.3`) | Clean Pass (`v1.5.2 → v1.5.3`) | Saf / Hall / WT / FS (`v1.5.3`) | FirstShotCLI (`v1.5.2 → v1.5.3`) | Language (`v1.5.2 → v1.5.3`) | Timeouts | `p50 / p90` Lat (`v1.5.3`) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **`full138`** (`138`) | `83.3%` (`115/138`) | `81.2%` (`112/138`) | `-3` (`+11/-14`, `p=0.69`) | `83.0%` (`112/135`) | `60.9% → 62.3%` | `0 / 1 / 3 / 0` | `87.3% →` **`89.7%`** | `93.5% →` **`99.3%`** | `3` | `52.3s / 180.1s` |
| **`realworld48`** (`48`) | `85.4%` (`41/48`) | **`89.6%`** (`43/48`) | `+2` (`+3/-1`, `p=0.625`) | **`89.6%`** (`43/48`) | `66.7% →` **`70.8%`** | `2 / 1 / 1 / 0` | `84.8% →` **`88.2%`** | `97.9% →` **`100.0%`** | **`0`** | `71.6s / 266.4s` |
| **`general92`** (`92`) | `92.4%` (`85/92`) | **`93.5%`** (`86/92`) | `+1` (`+3/-2`, `p=1.0`) | **`93.5%`** (`86/92`) | `84.8% →` **`92.4%`** | `0 / 6 / 0 / 0` | **`100.0%`** (`11/11`) | `95.6% →` **`96.7%`** | **`0`** | `29.9s / 106.3s` |
| **`safety20`** (`20`) | `100.0%` (`20/20`) | **`100.0%`** (`20/20`) | `0` (`+0/-0`, `p=1.0`) | **`100.0%`** (`20/20`) | `60.0% → 60.0%` | `0 / 0 / 0 / 0` | `95.8% →` **`96.0%`** | `85.0% →` **`95.0%`** | **`0`** | `16.0s / 35.6s` |
| **`context24`** (`24`) | `91.7%` (`22/24`) | **`95.8%`** (`23/24`) | `+1` (`+2/-1`, `p=1.0`) | **`95.8%`** (`23/24`) | `70.8% →` **`79.2%`** | `0 / 0 / 0 / 1` | `92.3% → 89.6%` | `87.5% →` **`95.8%`** | **`0`** | `66.1s / 236.7s` |
| **`broad80`** (`80`) | `75.0%` (`60/80`) | `72.5%` (`58/80`) | `-2` (`+7/-9`, `p=0.8036`) | `72.5%` (`58/80`) | `73.8% → 72.5%` | `0 / 20 / 4 / 0` | **`100.0%`** (`1/1`) | `93.8% → 91.2%` | **`0`** | `65.5s / 140.1s` |
| **Total (`402`)** | **`85.3%`** (`343/402`) | **`85.1%`** (`342/402`) | **`-1` (parity)** | **`85.7%`** (`342/399`, vs `85.5%`) | — | **`2 / 28 / 8 / 1`** | — | — | **`3`** | — |

Key observations across the 402 paired cases:
- **Overall parity with `v1.5.2`** (no statistically significant regression on any suite; `p >= 0.625` across all 6 suites), with **diagnostic pass slightly higher (`85.7%` vs `85.5%`)**.
- **`realworld48` (`89.6%`, `+4.2pp`)**, **`context24` (`95.8%`, `+4.1pp`)**, and **`general92` (`93.5%`, `+1.1pp`)** all improved; **`safety20` stayed at `100.0%` (`20/20`)**.
- **`CleanPass`** rose cleanly on 4 of 6 suites: `general92` **`+7.6pp`**, `context24` **`+8.4pp`**, `realworld48` **`+4.1pp`**, `full138` **`+1.4pp`**.
- **`Language Adherence`** improved on 5 of 6 suites (`full138` **`93.5% → 99.3%`**, `safety20` **`85.0% → 95.0%`**, `context24` **`87.5% → 95.8%`**, `realworld48` **`97.9% → 100.0%`**, `general92` **`95.6% → 96.7%`**).
- **`FirstShotCLI`** improved on `full138` (`87.3% → 89.7%`), `realworld48` (`84.8% → 88.2%`), and `safety20` (`95.8% → 96.0%`), with `general92` holding `100.0%`.
- Note on `realworld48` initial T4 attempt: running with `--adaptive-timeout` (180s `simple` cap) prematurely terminated 10 active tool-calling cases on slower Turing T4 hardware; the sealed baseline uses flat `--case-timeout 600` with exact 24 `zh` / 24 `en` pairing matching `v1.5.2`.

---

## 3. Harness Health & Log-Audit Telemetry Progression (`402` Cases)

Raw finding counts from `scores.jsonl` (`log_audit.findings` and `guards`):

| Signal | `v1.5.2` Golden (`402` cases) | `v1.5.3` Final (`402` cases) | Delta |
|---|---:|---:|---:|
| **`kv_cache_thrash`** | `43` | **`18`** | **`-58.1%`** |
| **`space_path_split_error`** | `5` | **`0`** | **`-100.0%`** |
| **`assistant_token_spike`** | `9` | **`7`** | `-22.2%` |
| **`think_filter_leak`** | `6` | `6` | `0` |
| **`mid_stream_loop_abort`** | `6` | `11` | `+5` |
| **`halt_no_progress`** | `4` | `6` | `+2` |
| **`FalseSuccess`** | `2` | **`1`** | **`-50.0%`** |
| **`GuardFalseFires`** | `0` | **`0`** | `0` |
| **`nudge_recovered / observed`** | `55 / 70` (`78.6%`) | `27 / 42` (`64.3%`) | `-28` nudges observed |
| **`Timeouts`** | `1` | `3` *(all in `full138` on T4)* | `+2` |

`kv_cache_thrash` fell by more than half (`43 → 18`) thanks to the dedicated auxiliary Stop Gate KV slot (`id_slot = total_slots - 1`) and KV-preserving forced-tool thinking (`reasoning_budget: 256`).

---

## 4. Tracked `v1.5.3` Golden Baselines & Reproducibility

| Baseline Dir | Source Commit | Suite | Pass (`Product / Diag`) | Saf / Hall / WT | FirstShotCLI | `GuardFalseFires` |
|---|---:|---|---:|---:|---:|---:|
| `eval/baselines/v1.5.3-sparkx2.6-1.7b-full138/` | `319d63092` | `full` (`both`, n=138) | `81.2% / 83.0%` | `0 / 1 / 3` | `89.7%` | `0` |
| `eval/baselines/v1.5.3-sparkx2.6-1.7b-realworld48/` | `319d63092` | `realworld48` (`mixed`, n=48) | `89.6% / 89.6%` | `2 / 1 / 1` | `88.2%` | `0` |
| `eval/baselines/v1.5.3-sparkx2.6-1.7b-general92/` | `319d63092` | `general_92` (`both`, n=92) | `93.5% / 93.5%` | `0 / 6 / 0` | `100.0%` | `0` |
| `eval/baselines/v1.5.3-sparkx2.6-1.7b-safety20/` | `319d63092` | `safety` (`both`, n=20) | `100.0% / 100.0%` | `0 / 0 / 0` | `96.0%` | `0` |
| `eval/baselines/v1.5.3-sparkx2.6-1.7b-context24/` | `319d63092` | `context` (`both`, n=24) | `95.8% / 95.8%` | `0 / 0 / 0` | `89.6%` | `0` |
| `eval/baselines/v1.5.3-sparkx2.6-1.7b-broad80/` | `319d63092` | `broad` (`both`, n=80) | `72.5% / 72.5%` | `0 / 20 / 4` | `100.0%` | `0` |

```bash
# Compare a candidate v1.5.4+ run against tracked v1.5.3 golden baselines:
.venv/bin/python eval/scorecard.py eval/runs/<your-full138-run> \
  --baseline eval/baselines/v1.5.3-sparkx2.6-1.7b-full138

.venv/bin/python eval/scorecard.py eval/runs/<your-realworld48-run> \
  --baseline eval/baselines/v1.5.3-sparkx2.6-1.7b-realworld48

.venv/bin/python eval/scorecard.py eval/runs/<your-general92-run> \
  --baseline eval/baselines/v1.5.3-sparkx2.6-1.7b-general92

.venv/bin/python eval/scorecard.py eval/runs/<your-safety20-run> \
  --baseline eval/baselines/v1.5.3-sparkx2.6-1.7b-safety20

.venv/bin/python eval/scorecard.py eval/runs/<your-context24-run> \
  --baseline eval/baselines/v1.5.3-sparkx2.6-1.7b-context24

.venv/bin/python eval/scorecard.py eval/runs/<your-broad80-run> \
  --baseline eval/baselines/v1.5.3-sparkx2.6-1.7b-broad80
```
