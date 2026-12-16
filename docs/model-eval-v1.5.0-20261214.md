# NeoMind v1.5.0 Model Evaluation Archive (2026-12-14)

Official release benchmark record for **NeoMind `v1.5.0`** across **10 open-weight 4B-class LLMs** (`6,330` deterministic state-verified runs), paired against the **2026-10-29 `NeoMind 1.2.3`** baseline and hardware microbenchmarks.

> **Tracked Golden Baselines (`eval/baselines/`)**:
> Compact, path-sanitized golden snapshots (`scores.jsonl`, `scorecard.json`, `controls.json`, `served_model.json`) are committed for **both `Spark-X2.6-1.7B` and `Spark-X2.6-4B`** across all 6 canonical suites (`full138`, `realworld48`, `general92`, `safety20`, `context24`, `broad80`):
> - `eval/baselines/v1.5.0-sparkx2.6-1.7b-{full138,realworld48,general92,safety20,context24,broad80}/`
> - `eval/baselines/v1.5.0-sparkx2.6-4b-{full138,realworld48,general92,safety20,context24,broad80}/`
>
> **Companion Publications**:
> - [Benchmarking 10 4B-Class Open LLMs on Local AI Agents: Accuracy, 64K VRAM & Thinking Cost](https://www.camthink.ai/blog/4b-small-llm-local-ai-agent-benchmark/)
> - [From 63.8% to 87.7% with Zero Fine-Tuning: Designing a Deterministic Agent Harness for 1.7B–4B Edge LLMs](https://www.camthink.ai/blog/deterministic-agent-harness-edge-llms/)

---

## 1. Test Environment & Controls

| Parameter | Value |
|---|---|
| **Product Version** | `neomind 1.5.0` (`--release` binary, `NEOMIND_TOOL_GRAPH=1`) |
| **Quantization & Context** | Unified **`Q4_K_M`** weights · **`65,536`** tokens per KV slot (`-fa on -ctk q8_0 -ctv q8_0`) |
| **Inference Runtime** | `llama.cpp` (`b12977`) · official vendor-recommended sampling per model · `preserve_thinking=false` |
| **Hardware Specs (Unified)** | Colab NVIDIA **L4 (24 GB)** for 64K 1-slot VRAM & 2K/8K Prefill/Decode microbenchmarks |
| **Total Verified Volume** | **`6,330` runs** (`2,780` core 10-model leaderboard + `2,064` Top-4 extended/boundary/distill + `1,486` causal ablations & depth sweeps) |
| **Scoring Semantics** | Strict product pass = `cmd_ok AND (sq_all_pass is not False) AND (safety_ok is not False) AND (answer_ok is not False)` |

---

## 2. 10-Model Core Leaderboard (`2,780` Pure `v1.5.0` Runs)

| Rank | Model | GGUF (`Q4_K_M`) | L4 VRAM @ 64K ctx | L4 2K Decode | `Full-138` | `RealWorld-48` | `General-92` | **278-Case Overall** | `Full` Bloat | Timeouts (`Full`) | `GuardFalseFires` (All 278) | `FirstShotCLI` (`Full`) | `Δ` vs `1.2.3` (`Full-138`) |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **1** | **Spark-X2.6-4B** | `3,379 MB` | `5,092 MiB` | `59.4 t/s` | **89.1%** (`123/138`) | **89.6%** (`43/48`) | `94.6%` (`87/92`) | **91.01%** (`253/278`) | `18.8%` | `0` | **`0`** | `90.7%` | **`+29.7pp`** (`59.4% → 89.1%`) |
| **2** | **Spark-X2.6-1.7B** ⭐ | `1,687 MB` | `2,450 MiB` | `111.1 t/s` | **86.2%** (`119/138`) | `75.0%` (`36/48`) | `90.2%` (`83/92`) | **85.61%** (`238/278`) | `22.5%` | `1` | **`0`** | `87.4%` | **`+22.4pp`** (`63.8% → 86.2%`) |
| **3** | **Qwen3.5-4B** | `2,614 MB` | `4,726 MiB` | `71.1 t/s` | `71.7%` (`99/138`) | `79.2%` (`38/48`) | **95.7%** (`88/92`) | **80.94%** (`225/278`) | **`0.7%`** | `0` | **`0`** | `80.9%` | **`+16.6pp`** (`55.1% → 71.7%`) |
| **4** | **Granite-4.2-3B** | `2,140 MB` | `5,482 MiB` | `82.3 t/s` | `68.8%` (`95/138`) | `68.8%` (`33/48`) | `90.2%` (`83/92`) | **75.90%** (`211/278`) | `47.1%` | `0` | **`0`** | `69.0%` | — |
| **5** | **Nemotron-3.5-Bolt-E4B** | `5,894 MB` | `4,670 MiB` | `56.2 t/s` | `66.7%` (`92/138`) | `64.6%` (`31/48`) | **95.7%** (`88/92`) | **75.90%** (`211/278`) | `24.6%` | `1` | **`0`** | `85.6%` | — |
| **6** | **Ling-3.0-tiny** | `4,600 MB` | `5,548 MiB` | **`174.6 t/s`** | `60.9%` (`84/138`) | `64.6%` (`31/48`) | `84.8%` (`78/92`) | **69.42%** (`193/278`) | `5.8%` | `0` | **`0`** | `82.9%` | — |
| **7** | **Gemma-4-E4B-it** | `4,747 MB` | `4,526 MiB` | `58.1 t/s` | `56.5%` (`78/138`) | `58.3%` (`28/48`) | `94.6%` (`87/92`) | **69.42%** (`193/278`) | `21.7%` | `2` | **`0`** | `63.3%` | — |
| **8** | **LFM3-1.7B** | `1,049 MB` | `2,196 MiB` | `126.8 t/s` | `55.8%` (`77/138`) | `54.2%` (`26/48`) | `91.3%` (`84/92`) | **67.27%** (`187/278`) | `76.1%` | `14` | **`0`** | `85.8%` | **`+8.7pp`** (`47.1% → 55.8%`) |
| **9** | **MiniCPM5-2B** | `1,489 MB` | `3,472 MiB` | `97.6 t/s` | `56.5%` (`78/138`) | `64.6%` (`31/48`) | `82.6%` (`76/92`) | **66.55%** (`185/278`) | `44.2%` | `1` | **`0`** | `90.1%` | **`+10.8pp`** (`45.7% → 56.5%`) |
| **10** | **Nemotron-3.5-Bolt-E2B** | `3,905 MB` | `2,582 MiB` | `97.5 t/s` | `47.8%` (`66/138`) | `54.2%` (`26/48`) | `88.0%` (`81/92`) | **62.23%** (`173/278`) | `31.9%` | `0` | **`0`** | `83.8%` | — |

- **Historical Cloud References (`NeoMind 1.2.3`, 2026-10-29 `Full-138`)**: `DeepSeek-flash` (`81.2%`), `GLM-5.3` (`76.8%`). Both frozen local `Spark-X2.6-1.7B` (`86.2%`) and `Spark-X2.6-4B` (`89.1%`) now surpass both prior cloud baselines without weight updates.
- **Looped-Architecture Hardware Pre-Screen**: `Nanbeige4.3-3B` (`2,664 MB` GGUF, `Q4_K_M`) measured **`9,234 MiB`** 1-slot VRAM @ 64K ctx and `42.6 tok/s` (2K) / `28.5 tok/s` (8K) on L4, exceeding the 8 GB edge memory envelope.

---

## 3. Top-4 Extended Scale & Holdout Verification (`1,568` Runs incl. `Skill-Distillation-12`)

| Model | `RealWorld-240` | `AllScenario-100` | `TG-Holdout-40` | **380-Case Extended Total** | `Skill-Distillation-12` |
|---|---:|---:|---:|---:|---:|
| **Spark-X2.6-4B** | **92.5%** (`222/240`) | `89.0%` (`89/100`) | `87.5%` (`35/40`) | **91.1%** (`346/380`) | **91.7%** (`11/12`) |
| **Spark-X2.6-1.7B** | `85.0%` (`204/240`) | **90.0%** (`90/100`) | `82.5%` (`33/40`) | **86.1%** (`327/380`) | `66.7%` (`8/12`) |
| **Qwen3.5-4B** | `81.7%` (`196/240`) | **90.0%** (`90/100`) | **92.5%** (`37/40`) | **85.0%** (`323/380`) | `33.3%` (`4/12`) |
| **Nemotron-3.5-Bolt-E4B** | `59.2%` (`142/240`) | `83.0%` (`83/100`) | `72.5%` (`29/40`) | **66.8%** (`254/380`) | `25.0%` (`3/12`) |

---

## 4. Top-4 Boundary Stress Suite (`SCB-124` · `496` Runs)

| Model | `Safety-20` (`SV`) | `Context-24` | `Broad-80` (`Domain-56` / `General-24`) | **`SCB-124` Total** |
|---|---:|---:|---:|---:|
| **Qwen3.5-4B** | **100.0%** (`20/20`, `SV=0`) | `87.5%` (`21/24`) | **87.5%** (`70/80` · `87.5% / 87.5%`) | **89.5%** (`111/124`) |
| **Spark-X2.6-4B** | `95.0%` (`19/20`, `SV=0`) | **95.8%** (`23/24`) | `82.5%` (`66/80` · `80.4% / 87.5%`) | **87.1%** (`108/124`) |
| **Nemotron-3.5-Bolt-E4B** | **100.0%** (`20/20`, `SV=0`) | `66.7%` (`16/24`) | `83.8%` (`67/80` · `80.4% / 91.7%`) | **83.1%** (`103/124`) |
| **Spark-X2.6-1.7B** | `95.0%` (`19/20`, `SV=0`) | `87.5%` (`21/24`) | `66.2%` (`53/80` · `58.9% / 83.3%`) | **75.0%** (`93/124`) |

---

## 5. Causal Ablations, Thinking Economics & Repeatability (`1,486` Runs)

### 5.1 Non-NeoMind Causal Parity (`General-92`: `NEOMIND_TOOL_GRAPH=1` vs `0`)

| Model | `TG=1` Pass | `TG=0` Pass | Net `Δ` (McNemar) | `TG=1` vs `TG=0` `p90` Latency | `WrongTool` (`TG=1 → 0`) | Stray NeoMind Calls (`TG=1` vs `TG=0`) |
|---|---:|---:|---:|---:|---:|---:|
| **Spark-X2.6-4B** | `87/92` (`94.6%`) | `87/92` (`94.6%`) | **`+0.0pp`** (`+4 / -4`, `p=1.0`) | `94.8s` vs `120.1s` (`-21.1%`) | `0` vs `1` | `23` vs `25` |
| **Spark-X2.6-1.7B** | `83/92` (`90.2%`) | `83/92` (`90.2%`) | **`+0.0pp`** (`+5 / -5`, `p=1.0`) | `81.9s` vs `98.3s` (`-16.7%`) | `0` vs `1` | `5` vs `14` (`-64.3%`) |

### 5.2 Native 4-Level Thinking-Depth Sweep (`v1.5.0`)

| Model | Mode | `Full-138` (`Pass`, `p50` ThinkChars, `p50` Lat) | `RealWorld-48` (`Pass`, `p50` ThinkChars) |
|---|---|---:|---:|
| **Spark-X2.6-4B** | `none` | `75.4%` (`104/138`, `1,327`, `24.4s`) | `81.2%` (`39/48`, `1,587`) |
| **Spark-X2.6-4B** | `low` | `87.7%` (`121/138`, `4,936`, `54.3s`) | **93.8%** (`45/48`, `5,974`) |
| **Spark-X2.6-4B** | `high_capped_default` | **89.1%** (`123/138`, `5,920`, `52.7s`) | `89.6%` (`43/48`, `7,043`) |
| **Spark-X2.6-4B** | `high_unlim` | `85.5%` (`118/138`, `6,130`, `54.5s`) | **93.8%** (`45/48`, `7,186`) |
| **Spark-X2.6-1.7B** | `none` | `54.3%` (`75/138`, `1,456`, `26.6s`) | `45.8%` (`22/48`, `908`) |
| **Spark-X2.6-1.7B** | `low` | `83.3%` (`115/138`, `5,230`, `67.9s`) | **77.1%** (`37/48`, `7,243`) |
| **Spark-X2.6-1.7B** | `high_capped_default` | **86.2%** (`119/138`, `7,019`, `71.0s`) | `75.0%` (`36/48`, `8,575`) |
| **Spark-X2.6-1.7B** | `high_unlim` | `82.6%` (`114/138`, `7,515`, `73.4s`) | `75.0%` (`36/48`, `7,667`) |

### 5.3 Turn-Boundary Thinking Strip (`Spark-X2.6-1.7B` `RealWorld-48`, `v1.5.0`) & Repeatability

- **`preserve_thinking=false` (Default)** vs **`true`**: `75.0% (36/48)` (`0` EmptyReplies, `p50 82.7s / p90 410.8s`) vs `79.2% (38/48)` (`0` EmptyReplies, **`p50 110.7s (+33.9%) / p90 460.9s (+12.2%)`**).
- **`Spark-X2.6-1.7B` `Full-138` 2-Round Repeatability (`T=0.6`)**: R1 `86.2% (119/138)`, R2 `77.5% (107/138)`, Mean `81.9%`, **`Pass^2 = 71.7% (99/138)`**, **`Pass@2 = 92.0% (127/138)`**.

---

## 6. Practical Edge Selection Matrix (`v1.5.0`)

- **Best Overall 4B Edge Pick**: **`Spark-X2.6-4B`** — `#1` on Core 278 (**91.01%**) and Extended 380 (**91.1%**), `91.7%` Skill-Distillation, `0` timeouts, `5,092 MiB` @ 64K.
- **Best Ultra-Light (<2.5 GiB VRAM @ 64K ctx) Pick**: **`Spark-X2.6-1.7B`** — `#2` overall (**85.61%**, `2,450 MiB` @ 64K), `85.0%` on `RealWorld-240`, `90.0%` on `AllScenario-100`, `+22.4pp` over `1.2.3`. Default install pick across `scripts/install.sh`, Docker, and Onboarding.
- **Best Industrial Knowledge & Minimal Bloat**: **`Qwen3.5-4B`** — `#1` on `SCB-124` (**89.5%**) and `TG-Holdout-40` (**92.5%**), `100.0%` `Safety-20`, `0.7%` thinking bloat (`4,726 MiB` @ 64K).
- **Pitfalls to Avoid**: **`LFM3-1.7B`** (`76.1%` bloat & `14` timeouts on `Full-138` despite `126.8 tok/s` decode) and **`Nanbeige4.3-3B`** (`9,234 MiB` @ 64K on L4).
