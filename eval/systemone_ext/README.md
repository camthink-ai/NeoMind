# System One Extended-Primitives Eval-First Suite (`eval/systemone_ext/`)

Zero-code-intrusion benchmark designed to test `d1-2B` (or any `/v1/systemone` multimodal decision companion) **before** wiring new primitives into NeoMind's production Rust paths.

## Tracks (320 Total Cases)

| Track | File | Cases | Target NeoMind Integration | Key Metrics & Go/No-Go Gates |
|---|---|---:|---|---|
| **Track 1 (`locate`)** | `track1_locate_boxes.json` | **80** | `vision` tool `locate` via `box`/`boxes` + ROI crop | `IoU@0.5 >= 0.65`, `Absent FP <= 0.15`, `Format Valid >= 0.99`, `Speedup vs VLM >= 3.0x` |
| **Track 1B (`visual_qa`)** | `track1b_visual_qa.json` | **60** | Unified structured visual QA (`noul` / `choice` / `multiple:true` / 1-shot batched bundle + RK3572 zero-VLM mode) | `Single-Choice Acc >= 0.85` (24), `Multi-Label Micro-F1 >= 0.80` (20, incl. 5 empty scenes), `1-Shot Bundle Sub-Q Acc >= 0.85` (16, incl. `VQA-B15` prompt-injection trap), `Format Valid >= 0.99`, `Speedup vs VLM >= 3.0x` |
| **Track 2 (`number_score`)** | `track2_number_score.json` | **100** | `structured_sysone.rs` `Number`/`Score` + OCR boundary | `B1 Visual Count MAE <= 0.50`, `B2 Score Spearman >= 0.80` & `Monotonicity >= 90% (9 pairs)`, `B3 Telemetry >= 85%`, `B4 OCR Boundary` (4 tiers: `simple_digital`, `analog_dial`, `multi_field_hmi`, `multi_digit_meter`) |
| **Track 3 (`rule_verify`)** | `track3_rule_shortcircuit.json` | **80** | `RuleCondition::Decision` short-circuit verification | `C1 Short-Circuit = 0/20 calls (0ms)`, `C2 True Hazard FN <= 5%`, `C3 False-Alarm Suppression >= 60%`, 2 prompt-injection traps |

## Quick Start (macOS Apple Silicon / RK3572 / Linux)

```bash
# 1. Offline schema & image fixture validation
python3 eval/systemone_ext_eval.py --dry-run

# 2. Offline scoring-engine & VLM A/B self-test (no GPU required)
python3 eval/systemone_ext_eval.py --mock-self-test

# 3. Run against NeoMind's built-in d1-2b decision companion (port 29395)
python3 eval/systemone_ext_eval.py \
  --sysone-endpoint http://127.0.0.1:29395 \
  --sysone-model d1-2b \
  --markdown /tmp/sysone_ext_d1.md \
  --output /tmp/sysone_ext_d1.json

# 4. Run full A/B comparison: d1-2b (:29395) vs VLM companion (e.g. lfm3-vl-2b on :29385)
python3 eval/systemone_ext_eval.py \
  --sysone-endpoint http://127.0.0.1:29395 --sysone-model d1-2b \
  --vlm-endpoint http://127.0.0.1:29385 --vlm-model lfm3-vl-2b \
  --markdown /tmp/sysone_vs_vlm.md \
  --output /tmp/sysone_vs_vlm.json
```

> **Note for external `llama-server`**: launch `d1-2B` with `-c 8192 -b 8192 -ub 8192 -np 1 --mmproj mmproj-d1-2B-Q8_0.gguf` on `llama.cpp >= b13377` (or use NeoMind's built-in `b13683` runtime / RKNN3 `v0.5.8` on RK3572).
