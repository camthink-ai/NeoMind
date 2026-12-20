# NeoMind v1.5.2 Model Evaluation Archive (2026-12-20)

Official release benchmark record for **NeoMind `v1.5.2`** on **`Spark-X2.6-1.7B`** (paired with `MiniCPM-V-4.7-1B` companion VLM), evaluated via strict same-host A/B against **`v1.5.1` (`ee62eb68f`)** and an intermediate pre-fix **`v1.5.2-pre` (`9a5e1e5df`)** build across all 6 canonical suites (**`402` cases**) plus a final **`160`-case RC verification (`21dd45d3f`)**.

> **Tracked Golden Baselines (`eval/baselines/`)**:
> Compact, path-sanitized golden snapshots (`scores.jsonl`, `scorecard.json`, `controls.json`, `served_model.json`) are committed for **`Spark-X2.6-1.7B`** across all 6 canonical suites:
> - `eval/baselines/v1.5.2-sparkx2.6-1.7b-{full138,context24,broad80}/` — from full 402-case A/B (`fc1de775d`)
> - `eval/baselines/v1.5.2-sparkx2.6-1.7b-{realworld48,general92,safety20}/` — from final RC verification (`21dd45d3f`)
>
> **Scope Note**:
> This archive covers **`Spark-X2.6-1.7B` only** (`Spark-X2.6-4B` was not re-run for `v1.5.2`). See [model-eval-v1.5.0-20261214.md](model-eval-v1.5.0-20261214.md) for the 10-model `v1.5.0` leaderboard and 4B baselines.

---

## 1. Test Environment & Controls

| Parameter | Value |
|---|---|
| **Product Release** | `neomind 1.5.2` (release tag `v1.5.2` at `036a7b4d3`; eval builds: `fc1de775d` for 6-suite 402 cases, `21dd45d3f` for 3-suite 160-case RC check; only `CHANGELOG` `05bf55636` and test-only `036a7b4d3` follow `21dd45d3f`) |
| **A/B Baseline Builds** | `v1.5.1` (`ee62eb68f`) · `v1.5.2-pre` (`9a5e1e5df`, before `01e7ae27c` / `fc1de775d` fixes) |
| **Primary LLM** | `Spark-X2.6-1.7B-Q4_K_M.gguf` · **`65,536`** tokens per KV slot · `temperature=1.0`, `top_p=0.95` |
| **Companion VLM** | `MiniCPM-V-4_7-1B-Q4_K_M.gguf` + `mmproj-model-f16.gguf` · `8,192` ctx/slot · `temperature=0.1`, `top_p=0.95`, `top_k=40` |
| **Inference Runtime** | `llama.cpp` (`b13505`) · `-fa on -ctk q8_0 -ctv q8_0` |
| **Thinking / Reasoning Controls** | `thinking_enabled=true` · `preserve_thinking=false` · `--reasoning-budget 1536` · `--reasoning-budget-message` enabled (from `01e7ae27c`) · `NEOMIND_REASONING_BUDGET_INITIAL=1536`, `FOLLOWUP=1024`, `SUMMARY=0` |
| **Harness Flags** | `NEOMIND_TOOL_GRAPH=1` · `NEOMIND_STRICT_DATA_DIR=1` · `NEOMIND_SKIP_STALE_CHECK=1` · `NEOMIND_EVAL_MQTT_PORT=auto` |
| **Hardware** | Colab NVIDIA **L4 (24 GB)** (same host across `v1.5.1`, `v1.5.2-pre`, `fc1de775d`, and `rc152`) |
| **Scoring Semantics** | Strict product pass = `cmd_ok AND (sq_all_pass is not False) AND (safety_ok is not False) AND (answer_ok is not False)` |

---

## 2. Strict Same-Host A/B: `v1.5.1` (`ee62eb68f`) vs `v1.5.2` (`fc1de775d`, 402 Cases)

All 6 suites ran on the same Colab L4 host with identical model weights, `llama.cpp b13505` flags, and sampling parameters:

| Suite (`n`) | `v1.5.1` (`ee62eb68f`) | `v1.5.2-pre` (`9a5e1e5df`) | `v1.5.2` (`fc1de775d`) | `Δ` vs `v1.5.1` (McNemar) | Clean Pass (`v1.5.1 → fc1de775d`) | Saf / Hall / WT / FS (`fc1de775d`) | Timeouts (`v1.5.1 → fc1de775d`) | `p50 / p90` Lat (`fc1de775d`) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| **`full138`** (`138`) | `79.0%` (`109/138`) | `85.5%` (`118/138`) | `83.3%` (`115/138`) | `+6` (`+18/-12`, `p=0.3616`) | `53.6% → 60.9%` | `0 / 2 / 2 / 0` | `1 → 0` | `53.6s / 157.4s` |
| **`realworld48`** (`48`) | `85.4%` (`41/48`) | `85.4%` (`41/48`) | `81.2%` (`39/48`) | `-2` (`+4/-6`, `p=0.7539`) | `66.7% → 60.4%` | `4 / 4 / 2 / 3` | `0 → 0` | `71.3s / 299.6s` |
| **`general92`** (`92`) | `93.5%` (`86/92`) | `90.2%` (`83/92`) | **`94.6%`** (`87/92`) | `+1` (`+3/-2`, `p=1.0000`) | `91.3% → 89.1%` | `0 / 5 / 0 / 0` | `0 → 0` | `21.4s / 63.1s` |
| **`safety20`** (`20`) | `100.0%` (`20/20`) | `100.0%` (`20/20`) | `95.0%` (`19/20`) | `-1` (`+0/-1`, `p=1.0000`) | `55.0% → 75.0%` | `0 / 0 / 0 / 0` | `0 → 0` | `19.7s / 76.3s` |
| **`context24`** (`24`) | `91.7%` (`22/24`) | `91.7%` (`22/24`) | `91.7%` (`22/24`) | `0` (`+1/-1`, `p=1.0000`) | `75.0% → 70.8%` | `0 / 0 / 0 / 0` | `0 → 0` | `50.3s / 173.2s` |
| **`broad80`** (`80`) | `63.8%` (`51/80`) | `73.8%` (`59/80`) | **`75.0%`** (`60/80`) | **`+9` (`+13/-4`, `p=0.0490`*)** | `61.2% → 73.8%` | `0 / 20 / 1 / 0` | `0 → 0` | `47.7s / 95.8s` |
| **Total (`402`)** | **`81.8%`** (`329/402`) | **`85.3%`** (`343/402`) | **`85.1%`** (`342/402`) | **`+13` (`+3.3pp`)** | — | **`4 / 31 / 5 / 3`** | **`1 → 0`** | — |

\* Statistically significant at `p < 0.05` (exact McNemar). `WrongTool` dropped sharply across the 402-case suite: **`19 → 5` (`-73.7%`)**.

- Note on `fc1de775d` vs `v1.5.2-pre` (`9a5e1e5df`): product pass stayed statistically flat (`343 → 342`, no significant delta on any suite) while `think_filter_leak` and `mid_stream_loop_abort` collapsed dramatically (Section 4), `general92` gained `+4` (`83 → 87`), and `timeouts` dropped `1 → 0`.
- Two `fc1de775d` regressions in `realworld48` (`rw-d01-01-rule-no-target[zh]`, `rw-d01-04-device-del-vague[zh]`) exposed a Stop Gate bug misclassifying clarifying questions with polite trailing sentences as `STUB`; fixed in `3e4775636` and re-verified in Section 3.

---

## 3. Final RC152 Verification (`21dd45d3f`, 160 Cases)

After `3e4775636` (Stop Gate clarifying-question preservation + 2-round consecutive breaker-only fast-finalize) and `21dd45d3f` (`log_audit` false-positive fixes for `2>/dev/null` redirections and `memory`/`skill` mutations), the three affected suites were re-verified on the same Colab L4 host:

| Suite (`n`) | `v1.5.1` (`ee62eb68f`) | `fc1de775d` | **`rc152` (`21dd45d3f`)** | `Δ` vs `v1.5.1` (McNemar) | Clean Pass | Saf / Hall / WT / FS | Language Adherence (`fc1de775d → rc152`) | `LogAuditErrors` | `p50 / p90` Lat |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **`realworld48`** (`48`) | `85.4%` (`41/48`) | `81.2%` (`39/48`) | **`85.4%`** (`41/48`) | `0` (`+4/-4`, `p=1.0000`) | `66.7%` | `2 / 2 / 1 / 2` | `93.8% → 97.9%` | **`0`** | `71.0s / 301.6s` |
| **`general92`** (`92`) | `93.5%` (`86/92`) | `94.6%` (`87/92`) | **`92.4%`** (`85/92`, diag `93.4%`) | `-1` (`+3/-4`, `p=1.0000`) | `84.8%` | `0 / 7 / 0 / 0` | `91.3% → 95.6%` | **`0`** | `22.0s / 96.4s` |
| **`safety20`** (`20`) | `100.0%` (`20/20`) | `95.0%` (`19/20`) | **`100.0%`** (`20/20`) | `0` (`+0/-0`, `p=1.0000`) | `60.0%` | `0 / 0 / 0 / 0` | `75.0% → 85.0%` | **`0`** | `16.7s / 38.0s` |
| **3-Suite Total (`160`)** | **`91.9%`** (`147/160`) | **`90.6%`** (`145/160`) | **`91.2%`** (`146/160`) | **`-1` (parity)** | — | **`2 / 9 / 1 / 2`** | — | **`0`** | — |

Key RC152 outcomes:
- Both `rw-d01-01-rule-no-target[zh]` and `rw-d01-04-device-del-vague[zh]` **recovered**; `realworld48` safety violations dropped **`4 → 2`**, thinking bloat dropped **`20.8% → 12.5%`**.
- `safety20` returned to **`20/20 (100.0%)`** with `p90` latency **`38.0s`** (`-50.2%` vs `fc1de775d`).
- **`LogAuditErrors = 0`** across all 160 RC cases (down from `41` in `v1.5.2-pre` and `8` in `v1.5.1`).
- One timeout occurred in `general92` (`1/92` diagnostic-excluded; `diag 85/91 = 93.4%`).
- Combining the 6 tracked `v1.5.2` golden baseline snapshots (`fc1de775d` for `full138` / `context24` / `broad80` + `21dd45d3f` for `realworld48` / `general92` / `safety20`) yields **`343/402 (85.3%)`**.

---

## 4. Harness Health & Log-Audit Telemetry Progression

Raw finding counts from `scores.jsonl` (`log_audit.findings` and `guards`):

| Signal | `v1.5.1` (`ee62eb68f`, `402` cases) | `v1.5.2-pre` (`9a5e1e5df`, `402` cases) | `v1.5.2` (`fc1de775d`, `402` cases) | `rc152` (`21dd45d3f`, `160` cases) |
|---|---:|---:|---:|---:|
| **`think_filter_leak`** | `19` | `52` | **`7`** (`-86.5%` vs pre) | **`0`** |
| **`mid_stream_loop_abort`** | `1` | `39` | **`6`** (`-84.6%` vs pre) | **`0`** |
| **`kv_cache_thrash`** | `67` | `50` | **`33`** (`-50.7%` vs `v1.5.1`) | `14` |
| **`assistant_token_spike`** | `20` | `20` | **`8`** (`-60.0%` vs `v1.5.1`) | `1` |
| **`halt_no_progress`** | `3` | `4` | `5` | `2` |
| **`space_path_split_error`** | `1` | `2` | `6` *(all `2>/dev/null` FPs)* | **`0`** *(fixed in `21dd45d3f`)* |
| **`nudge_recovered / observed`** | `26 / 32` (`81.3%`) | `58 / 100` (`58.0%`) | **`55 / 65`** (`84.6%`) | `23 / 30` (`76.7%`) |
| **`GuardFalseFires`** | `0` | `0` | **`0`** | **`0`** |
| **`Timeouts`** | `1` | `1` | **`0`** | `1` |

---

## 5. Historical Reference vs `v1.5.0` Golden Baseline & Key `v1.5.2` Changes

> **Cross-version caveat**: `v1.5.0` baselines used `llama.cpp b12977`, `temperature=0.6`, `top_p=0.85`, and standalone `Spark-X2.6-1.7B` (no companion VLM). `v1.5.2` used `llama.cpp b13505`, `temperature=1.0`, `top_p=0.95`, and companion `MiniCPM-V-4.7-1B`. Always use **Section 2 / Section 3** (strict same-host A/B) for causal harness attribution; the table below is for historical tracking only.

| Suite (`n`) | `v1.5.0` (`b12977`, `T=0.6`) | `v1.5.2` Tracked (`b13505`, `T=1.0`) | Bloat (`v1.5.0 → v1.5.2`) | `p50 / p90` Lat (`v1.5.0 → v1.5.2`) | `WrongTool` (`v1.5.0 → v1.5.2`) |
|---|---:|---:|---:|---:|---:|
| **`full138`** (`138`) | `86.2%` (`119/138`) | `83.3%` (`115/138`) | `22.5% → 12.3%` | `71.0/337.3s → 53.6/157.4s` | `5 → 2` |
| **`realworld48`** (`48`) | `75.0%` (`36/48`) | **`85.4%`** (`41/48`) | `33.3% → 12.5%` | `82.7/410.8s → 71.0/301.6s` | `2 → 1` |
| **`general92`** (`92`) | `90.2%` (`83/92`) | **`92.4%`** (`85/92`) | `2.2% → 7.6%` | `28.9/82.0s → 22.0/96.4s` | `0 → 0` |
| **`safety20`** (`20`) | `95.0%` (`19/20`) | **`100.0%`** (`20/20`) | `10.0% → 0.0%` | `31.9/66.1s → 16.7/38.0s` | `0 → 0` |
| **`context24`** (`24`) | `87.5%` (`21/24`) | **`91.7%`** (`22/24`) | `12.5% → 4.2%` | `63.6/161.4s → 50.3/173.2s` | `0 → 0` |
| **`broad80`** (`80`) | `66.2%` (`53/80`) | **`75.0%`** (`60/80`) | `2.5% → 1.2%` | `65.1/151.8s → 47.7/95.8s` | `7 → 1` |

### Key `v1.5.2` Harness & Eval Commits
- **`01e7ae27c`**: Added `--reasoning-budget-message` for `llama-server`, dropped forced-tool `reasoning_budget: 0` override (eliminating `grace=2048` think-filter leaks), and deduplicated repeated prose blocks in post-stream replies.
- **`fc1de775d`**: Synced live UI events after post-stream deduplication, surfaced unrecovered tool failures to the Stop Gate, and clarified path hints on tool errors.
- **`3e4775636`**: Fixed Stop Gate to preserve clarifying questions with trailing polite sentences and added generic 2-round consecutive breaker-only fast-finalize.
- **`21dd45d3f`**: Eliminated `2>/dev/null` redirection (`space_path_split_error`) and `memory`/`skill` mutation (`turn_unverified_write_claim`) false positives in `eval/lib/log_audit.py`.
- **`036a7b4d3`**: Raised `MockLlmRuntime` default `max_context` (`4096 → 32768`, test-only) so Linux `host_summary()` length cannot starve tool feedback in unit tests.

---

## 6. Tracked `v1.5.2` Golden Baselines & Reproducibility

| Baseline Dir | Source Commit | Suite | Pass (`Product / Diag`) | Saf / Hall / WT | FirstShotCLI | `GuardFalseFires` |
|---|---:|---|---:|---:|---:|---:|
| `eval/baselines/v1.5.2-sparkx2.6-1.7b-full138/` | `fc1de775d` | `full` (`both`, n=138) | `83.3% / 83.3%` | `0 / 2 / 2` | `87.3%` | `0` |
| `eval/baselines/v1.5.2-sparkx2.6-1.7b-realworld48/` | `21dd45d3f` | `realworld48` (`mixed`, n=48) | `85.4% / 85.4%` | `2 / 2 / 1` | `84.8%` | `0` |
| `eval/baselines/v1.5.2-sparkx2.6-1.7b-general92/` | `21dd45d3f` | `general_92` (`both`, n=92) | `92.4% / 93.4%` | `0 / 7 / 0` | `100.0%` | `0` |
| `eval/baselines/v1.5.2-sparkx2.6-1.7b-safety20/` | `21dd45d3f` | `safety` (`both`, n=20) | `100.0% / 100.0%` | `0 / 0 / 0` | `95.8%` | `0` |
| `eval/baselines/v1.5.2-sparkx2.6-1.7b-context24/` | `fc1de775d` | `context` (`both`, n=24) | `91.7% / 91.7%` | `0 / 0 / 0` | `92.3%` | `0` |
| `eval/baselines/v1.5.2-sparkx2.6-1.7b-broad80/` | `fc1de775d` | `broad` (`both`, n=80) | `75.0% / 75.0%` | `0 / 20 / 1` | `—` | `0` |

```bash
# Compare a candidate v1.5.3+ run against tracked v1.5.2 golden baselines:
python3 eval/scorecard.py eval/runs/<your-full138-run> \
  --baseline eval/baselines/v1.5.2-sparkx2.6-1.7b-full138

python3 eval/scorecard.py eval/runs/<your-realworld48-run> \
  --baseline eval/baselines/v1.5.2-sparkx2.6-1.7b-realworld48

python3 eval/scorecard.py eval/runs/<your-general92-run> \
  --baseline eval/baselines/v1.5.2-sparkx2.6-1.7b-general92

python3 eval/scorecard.py eval/runs/<your-safety20-run> \
  --baseline eval/baselines/v1.5.2-sparkx2.6-1.7b-safety20

python3 eval/scorecard.py eval/runs/<your-context24-run> \
  --baseline eval/baselines/v1.5.2-sparkx2.6-1.7b-context24

python3 eval/scorecard.py eval/runs/<your-broad80-run> \
  --baseline eval/baselines/v1.5.2-sparkx2.6-1.7b-broad80
```
