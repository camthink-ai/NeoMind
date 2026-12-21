# NeoMind Internal Docs Index

User-facing documentation, guides, and tutorials live at https://wiki.camthink.ai (NeoMind section).

## Reference
- [configuration.md](configuration.md) — Environment variables and `NEOMIND_DATA_DIR` layout.

## Development
- [development/agent-eval-method.md](development/agent-eval-method.md) — Agent improvement and evaluation loop guidelines.
- [development/on-demand-chat-memory-2026-11-05.md](development/on-demand-chat-memory-2026-11-05.md) — Design decision on explicit tool-based chat memory retrieval.

## Benchmarks
- [model-eval-v1.5.3-20261221.md](model-eval-v1.5.3-20261221.md) — **Release `v1.5.3` evaluation archive** (`Spark-X2.6-1.7B` 6-suite 402-case baseline vs `v1.5.2`; tracked golden baselines in `eval/baselines/v1.5.3-*`).
- [model-eval-v1.5.2-20261220.md](model-eval-v1.5.2-20261220.md) — **Release `v1.5.2` evaluation archive** (`Spark-X2.6-1.7B` strict same-host A/B vs `v1.5.1` across 402 cases + 160-case RC verification; tracked golden baselines in `eval/baselines/v1.5.2-*`).
- [model-eval-v1.5.0-20261214.md](model-eval-v1.5.0-20261214.md) — **Official `v1.5.0` release benchmark** (10 4B-class models, 6,330 state-verified runs; linked from README).
- [model-eval-v1.4.2-20261130.md](model-eval-v1.4.2-20261130.md) — Archived `v1.4.2` benchmark report (linked from CHANGELOG).
- [model-leaderboard-20261029-official.md](model-leaderboard-20261029-official.md) — Historical `NeoMind 1.2.3` (2026-10-29) 138-case bilingual baseline.
- [edge-models.md](edge-models.md) — *(Historical pre-v1.4.6)* Dual-model edge deployment recipe.

## Assets
- `img/` — README screenshots and animated dashboard demo (`dashboard-demo.gif`, `v1.4.6/*.png`).
