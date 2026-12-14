<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="web/public/logo-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="web/public/logo-light.png">
    <img src="web/public/logo-light.png" alt="NeoMind" width="380">
  </picture>
</p>

<h2 align="center">Talk to Your Devices. Run AI Agents on Your Own Edge Hardware.</h2>

<p align="center">
  A single-binary Rust Edge AI &amp; IoT platform — embedded MQTT broker, <code>redb</code> time-series store, local LLM/VLM inference (Apple Silicon, CUDA, Jetson &amp; Rockchip RKNN3 NPU), rule engine, real-time dashboards, and crash-isolated extensions. Zero cloud lock-in.
</p>

<p align="center">
  English | <a href="README.zh.md">简体中文</a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/License-Apache--2.0-blue.svg" alt="License">
  <a href="https://github.com/camthink-ai/NeoMind/releases/latest">
    <img src="https://img.shields.io/github/v/release/camthink-ai/NeoMind?color=informational&label=release" alt="Release">
  </a>
  <a href="https://github.com/camthink-ai/NeoMind/actions/workflows/ci.yml">
    <img src="https://github.com/camthink-ai/NeoMind/actions/workflows/ci.yml/badge.svg" alt="CI Status">
  </a>
  <a href="https://github.com/camthink-ai/NeoMind/stargazers">
    <img src="https://img.shields.io/github/stars/camthink-ai/NeoMind?style=social" alt="Stars">
  </a>
  <a href="https://discord.gg/gkM7cc8gKb">
    <img src="https://img.shields.io/badge/Discord-Join%20Community-5865F2?logo=discord&logoColor=white" alt="Discord Community">
  </a>
  <img src="https://img.shields.io/badge/Rust-1.92+-orange.svg" alt="Rust">
  <img src="https://img.shields.io/badge/Platform-macOS%20%7C%20Windows%20%7C%20Linux%20%7C%20ARM64%20%2F%20RKNN3-informational.svg" alt="Platform">
</p>

<p align="center">
  <a href="#why-neomind">Highlights</a> ·
  <a href="#see-it-in-action">Demos</a> ·
  <a href="#try-it-in-60-seconds">60s Taste</a> ·
  <a href="#quick-start">Quick Start</a> ·
  <a href="#edge-ai-performance--hardware-runtimes">Edge Models &amp; NPU</a> ·
  <a href="#ecosystem">Ecosystem</a> ·
  <a href="#architecture--repo-layout">Architecture</a> ·
  <a href="https://wiki.camthink.ai/docs/neomind/product-overview/what-is-neomind">Wiki</a>
</p>

---

## See It in Action

<div align="center">
  <img src="https://resources.camthink.ai/NeoMind/llm-image-solution/site-demo-v7.gif" alt="NeoMind Platform Walkthrough" width="840" style="border-radius: 10px; box-shadow: 0 4px 16px rgba(0,0,0,0.12);" />
  <br/><sub><b>End-to-End Edge Intelligence — connect devices, ask AI, inspect cameras, and automate on live dashboards</b></sub>
</div>

<br/>

<div align="center">
  <img src="docs/img/dashboard-demo.gif" alt="Visual Dashboard Real-Time Analytics" width="840" style="border-radius: 10px; box-shadow: 0 4px 16px rgba(0,0,0,0.12);" />
  <br/><sub><b>Visual Dashboard — drag-and-drop widgets, real-time WS/SSE telemetry, VLM vision panels, and shareable snapshots</b></sub>
</div>

<br/>

<div align="center">
  <table>
    <tr>
      <td align="center">
        <img src="docs/img/v1.4.6/chat.png" alt="AI Chat with Mentions and Skills" width="400" style="border-radius: 8px; box-shadow: 0 4px 16px rgba(0,0,0,0.12);" />
        <br/><sub><b>AI Chat (`@` mentions &amp; `/` skills)</b></sub>
      </td>
      <td align="center">
        <img src="docs/img/v1.4.6/devices.png" alt="Device Management & Evidence Ladder" width="400" style="border-radius: 8px; box-shadow: 0 4px 16px rgba(0,0,0,0.12);" />
        <br/><sub><b>Device Management &amp; Discovery</b></sub>
      </td>
      <td align="center">
        <img src="docs/img/v1.4.6/mobile-web.png" alt="Mobile-Ready Web UI" width="180" style="border-radius: 8px; box-shadow: 0 4px 16px rgba(0,0,0,0.12);" />
        <br/><sub><b>Mobile Web (EN / 中文)</b></sub>
      </td>
    </tr>
  </table>
</div>

---

## Why NeoMind?

Most "AI + IoT" stacks glue together cloud LLM APIs, an external broker, a separate time-series database, and brittle Python scripts. **NeoMind ships as a single native binary** engineered for real edge boxes and offline reliability:

| Pillar | What It Means in Practice |
|---|---|
| **One Binary, Zero Infrastructure** | Built-in **MQTT broker (mTLS)**, embedded **`redb`** state &amp; weekly sharded time-series storage (`telemetry_shards/`), zero-CDN offline Web UI, and self-bootstrapping local LLM/VLM runtimes (`llama.cpp b12977` + clean-room **Rockchip RKNN3 / RK1828 NPU** `v0.5.4`). No Postgres, no Mosquitto, no Docker required. |
| **Self-Evolving Agents** | **Static-prefix KV-cache architecture** hits **90.3%** cache reuse; supports `@` entity mentions, `/` slash skills with **post-session skill distillation &amp; live static linter**, text-only → **VLM companion** `vision`, and automatic compaction recovery. |
| **Honest by Design — No Fake Greens** | Device control shows an **evidence ladder** (`adapter → extension → device ACK → physical effect`); rule debugging provides a read-only **Why Not Triggered** explainer; JS transforms distinguish failure / no-output / partial / unverified states. |
| **Crash-Proof Native Modularity** | Extensions run as isolated OS processes (`neomind-extension-runner`, Rust `cdylib` ABI v3) with capability-scoped permissions — a misbehaving camera/protocol driver never brings down your core server. |

---

## Try It in 60 Seconds

**With Natural Language (Chat / Autonomous Agents):**

- *"Look at `@NE301-Gate`'s latest snapshot and tell me if the loading bay door is open."* → Text agent delegates to the local **VLM companion** (`vision` tool) and returns grounded findings.
- *"Create a virtual weather sensor `weather-01` and report 30°C and 60% humidity."* → Infers a custom device type from your payload, binds a webhook endpoint, ingests metrics, and marks the device online immediately.
- *"Alert Feishu whenever `@Pump-A` goes offline (`__online == false`) or temperature exceeds 65°C."* → Compiles a validated JSON rule with cooldown, debouncing, and offline event tracking.
- *"Why didn't rule `@HighTempAlert` fire last night?"* → Inspects live evaluations and condition traces via the rule explainer without mutating state.

**Or With One-Step Virtual Device CLI (No Hardware Needed):**

```bash
# 1. Infer custom type + create a webhook virtual device in one step (returns webhook_url & curl_example)
neomind device create --name "WeatherSim" --id weather-01 --adapter-type webhook \
  --sample '{"temperature":30,"humidity":60}'

# 2. Push multi-field telemetry directly in-process (syncs TSDB, rules, dashboards, and online status)
neomind device write-metric weather-01 --data '{"temperature":30,"humidity":60}'
```

---

## Core Capabilities

| Domain | Highlights |
|---|---|
| **AI Agents &amp; Multimodal Chat** | Natural-language device control, image upload &amp; camera analysis, typed `@` entity mentions, `/` skill composer &amp; attachment cards, scheduled/event-driven autonomous agents with memory, local (`llama.cpp` / Ollama / RKNN3) or cloud (OpenAI, Anthropic, Google Gemini, Qwen, DeepSeek, GLM, MiniMax, xAI). |
| **Device Onboarding &amp; Control** | Embedded MQTT broker (mTLS) + External MQTT connectors, HTTP/Webhook (tolerant JSON / multipart image ingest), CamThink CT-Prov/1 BLE provisioning, auto-discovery drafts, zero-code JSON device types, one-step `--sample` virtual devices &amp; `--data` batch ingestion. |
| **Automation &amp; Data Pipelines** | Recursive JSON v2 rule engine with device `__online` / `__transport_connected`, extension `__online`, `system`, and `ai` virtual metrics; JS data transforms (`boa_engine`); decoupled EventBus; DataPush with connectivity events, retry &amp; dedup. |
| **Dashboards &amp; Alerts** | Drag-and-drop builder (cards, time-series, gauges, 3D viewer, VLM vision panels), real-time WS/SSE updates, public share links &amp; headless e-ink snapshots, custom React widgets, and **7 notification channels** (Webhook, Email, Telegram, WeCom, DingTalk, Slack, Feishu). |
| **Desktop, Web &amp; Full CLI** | Native **Tauri 2.x** desktop app (macOS / Windows / Linux), responsive **EN / 中文** Web UI, complete in-process CLI (`neomind`), and interactive OpenAPI docs at `/api/docs`. |

---

## Quick Start

> 📚 Full step-by-step guides live on the **[NeoMind Wiki](https://wiki.camthink.ai/docs/neomind/product-overview/what-is-neomind)**: [Five-Minute Guide](https://wiki.camthink.ai/docs/neomind/quick-start/five-minute-guide) · [Install &amp; Setup](https://wiki.camthink.ai/docs/neomind/user-guide/install-setup) · [Developer Guide](https://wiki.camthink.ai/docs/neomind/developer-guide/overview).

### Desktop App (Recommended)

Download the installer from **[GitHub Releases](https://github.com/camthink-ai/NeoMind/releases/latest)**:

| Platform | Package | Notes |
|---|---|---|
| **macOS** (Apple Silicon) | `.dmg` | Signed desktop app + auto-bootstrapped local LLM |
| **Windows** (`x86_64`) | `.msi` / `.exe` | Native Tauri desktop installer |
| **Linux** (`x86_64` &amp; `ARM64`) | `.AppImage` / `.deb` | Desktop app with local runtime management |

First launch opens a 4-step wizard (*Welcome → LLM Backend → Devices → Ready*) after creating your admin account.

### Server / Edge One-Line Install (Linux &amp; macOS)

```bash
curl -fsSL https://raw.githubusercontent.com/camthink-ai/NeoMind/main/scripts/install.sh | sh
```

Then open `http://your-server:9375` in any browser.

<details>
<summary><b>Docker &amp; Source Build Options</b></summary>

**Docker (official multi-arch image):**

```bash
docker run -d --name neomind \
  -p 9375:9375 -p 1883:1883 \
  -v neomind-data:/app/data \
  camthink/neomind:latest
```

**Build &amp; Run from Source** (requires Rust `1.92+` via `rust-toolchain.toml` and Node.js `20+`):

```bash
git clone https://github.com/camthink-ai/NeoMind.git
cd NeoMind

# Backend API & CLI server (:9375, Swagger at /api/docs)
cargo run -p neomind-cli -- serve

# Frontend dev server (:5173)
cd web && npm install && npm run dev

# Native desktop build
cd web && npm run tauri:build
```

More deployment options (Docker Compose, systemd, nginx, custom data dirs) are documented in [Install &amp; Setup](https://wiki.camthink.ai/docs/neomind/user-guide/install-setup).

</details>

---

## Edge AI Performance &amp; Hardware Runtimes

Pick a model in **Settings → LLM Backends** (or during onboarding) — NeoMind auto-detects your accelerator, caps context safely to available RAM, downloads &amp; SHA-256-verifies the runtime, and ships model-specific sampler presets automatically.

### `v1.4.6` Verified Edge Highlights (`Spark-X2.6-1.7B`)

- **Tool-Calling &amp; Safety (`llama.cpp b12977`, `Spark-X2.6-1.7B` Q4_K_M @ 128K ctx)**: **86.2%** on Full-138 bilingual suite (`119/138`, `0` wrong tool), **85.0%** on Safety-20 (`0` timeouts, `0` false success), **83.3%** on Context-24 (`92.7%` first-shot CLI accuracy).
- **Long-Horizon KV-Cache Stability**: Static-prefix `messages[0]` + trailing `[Turn Context]` lifted 64K `lh4` aggregate KV cache hit rate from **56.9% → 90.3%** (warm median **90.6%**).
- **Supported Local Acceleration**:

| Hardware / OS | Runtime Backend | Pinned Release | Highlights |
|---|---|---|---|
| **macOS / Linux / Windows (CPU / Metal / Vulkan)** | `llama.cpp` | `b12977` (v1.1.1) | Apple Silicon Metal, ggml v1.2.0, shared SWA cell reuse, Qwen/Spark/MiniCPM5 |
| **NVIDIA CUDA (x86_64)** &amp; **Jetson Orin (`sm_87`)** | Self-hosted CUDA builds | `b12977` (`runtime-b12977`) | Verified on Orin (`234.7 tok/s` LFM2.5-230M) &amp; Tesla T4 CUDA 12.4 |
| **Rockchip RK3572 / RK1828 NPU** | Clean-room **`neomind-rkllm-server`** | **`v0.5.4`** (`rknn3-v0.5.4`) | Up to **102.7 tok/s** device sampling, forced `<tool_call>` prefill, long-period `rep_guard`, native `/dev/rknpu3` VLM companion (`MiniCPM-V-4.7-1B`), zero proprietary `.so` bundled |

<details>
<summary><b>Multi-Model Edge Leaderboard &amp; Sampler Notes (138 Bilingual Cases)</b></summary>

Scores below are from the **2026-10-29 official-params baseline** (138 bilingual cases — 69 zh + 69 en — at 32K context using vendor-recommended samplers; pass requires both expected CLI mutations and final state assertions). In `v1.4.6`, static-prefix KV-cache reuse and agent harness improvements lifted **Spark-X2.6-1.7B** to **86.2%** on the same 138-case suite. Full methodology and baseline breakdowns: [docs/model-leaderboard-20261029-official.md](docs/model-leaderboard-20261029-official.md).

| Model | Size (Min RAM) | Thinking OFF | Thinking ON | Notes |
|---|---|---|---|---|
| **Spark-X2.6-1.7B** ⭐ | 1.8 GB (3 GB) | 43.5% | **63.8%** | Default edge pick — best score/GB, short thinking chains, 50% multi-step |
| **Qwen 3.5 4B** | 2.7 GB (4 GB) | 41.3% / 51.4% (@1.0-0.95) | **55.1%** | Strongest 4B with thinking ON (shipped with sampler overrides) |
| **Spark-X2.6-4B** | 3.5 GB (5 GB) | 50.0% | 59.4% | Good 4B alternative when VRAM allows |
| **Nanbeige4.2-3B** | 2.6 GB (6 GB) | 60.2%\* | n/a† | Strong single-step precision; dense KV needs ~11 GB @32K |
| **LFM 3 1.7B** | 1.2 GB (3 GB) | 42.8% | 47.1% | Requires `llama.cpp >= b11946`; lighter multi-step capability |
| **MiniCPM5-2B** | 1.5 GB (3 GB) | 33.3% | 45.7% | Ships with thinking ON by default |
| **Gemma 4 E2B** | 3.1 GB (4.5 GB) | 26.1% | 27.5% | Not recommended for agent tool-calling workloads |
| *Cloud reference* — DeepSeek-flash / GLM-5.3 | — | 81.2% / 76.8% | — | Best edge pick sits ~13–18pp below cloud |

\*Nanbeige partial sample (`108/138`). †Think-mode run invalidated by `16K` ctx truncations. Earlier suites live in [docs/edge-models.md](docs/edge-models.md). Model catalog &amp; downloads: [NeoMind-Runtimes](https://github.com/camthink-ai/NeoMind-Runtimes).

</details>

---

## Ecosystem

NeoMind is organized into five clean, interoperable repositories:

| Repository | Role | Highlights |
|---|---|---|
| **[NeoMind](https://github.com/camthink-ai/NeoMind)** *(this repo)* | Core platform | Rust workspace backend, React Web UI, Tauri 2 desktop app, in-process CLI |
| **[NeoMind-Extensions](https://github.com/camthink-ai/NeoMind-Extensions)** | Extension marketplace | 27 official native Rust `.nep` extensions: Vision (YOLO / Face / OCR / VLM), Voice (SenseVoice ASR / CosyVoice / Edge TTS), Bridges (Home Assistant, Modbus, BACnet, ONVIF, OPC UA, LoRaWAN) &amp; Weather |
| **[NeoMind-DeviceTypes](https://github.com/camthink-ai/NeoMind-DeviceTypes)** | Hardware schemas | 130 JSON device definitions (metrics, commands, uplink samples) — add hardware with zero Rust code |
| **[NeoMind-Dashboard-Components](https://github.com/camthink-ai/NeoMind-Dashboard-Components)** | Widget marketplace | 6 community React UMD dashboard widgets (charts, gauges, 3D viewer, camera &amp; weather panels) |
| **[NeoMind-Runtimes](https://github.com/camthink-ai/NeoMind-Runtimes)** | Runtimes &amp; model catalog | Verified `llama.cpp` builds (`b12977`), clean-room Rockchip **RKNN3** runtime (`v0.5.4`), and model download manifest |

### Supported Hardware

First-class support for **CamThink** edge hardware — **NE301 / NE302** (Edge AI Cameras), **NE101** (Sensing Camera), **EK410** (E-Ink Display), **CT-Prov/1 BLE** provisioning, and **RK3572 / RK1828** edge AI appliances — alongside standard MQTT, HTTP Webhook, and bridged industrial sensors (Modbus, BACnet, OPC UA, ONVIF, LoRaWAN, Home Assistant).

---

## Architecture &amp; Repo Layout

<details>
<summary><b>Explore Architecture Diagram, Crates &amp; Tech Stack</b></summary>

```mermaid
flowchart TB
  UI["Desktop App (Tauri 2.x) / Web UI (React 18 + TS) / CLI"] -->|REST · WebSocket · SSE| API["API Gateway (Axum · OpenAPI)"]
  API --> BUS["Async EventBus (neomind-core)"]
  BUS --> DEV["Devices (MQTT mTLS · BLE · Webhook)"]
  BUS --> AUTO["Automation (Rules v2 · JS Transforms · DataPush)"]
  BUS --> AGENT["AI Agents & Multimodal Chat (llama.cpp · RKNN3 · Cloud)"]
  BUS --> EXT["Isolated Extensions (neomind-extension-runner · ABI v3)"]
  DEV & AUTO & AGENT & EXT --> STORE["Embedded Storage (redb time-series & state)"]
```

```
NeoMind/
├── crates/
│   ├── neomind-core/             # EventBus, domain traits, LLM/runtime registry, command contracts
│   ├── neomind-api/              # Axum REST/WS/SSE server, OpenAPI docs, builtin LLM supervisor
│   ├── neomind-agent/            # Chat loop, KV-prefix assembly, tools, skills, VLM & LLM backends
│   ├── neomind-llm-loop/         # Shared streaming parser, repetition & narration guards
│   ├── neomind-ai-agent/         # Autonomous scheduled/event-driven agent runtime
│   ├── neomind-devices/          # Embedded MQTT broker, BLE CT-Prov, Webhook, template registry
│   ├── neomind-storage/          # redb state & time-series B-tree stores
│   ├── neomind-rules/            # Pure-JSON rule engine, validator & explainer
│   ├── neomind-messages/         # 7 notification channels
│   ├── neomind-data-push/        # Outbound telemetry & connectivity forwarding
│   ├── neomind-cli-ops/          # Shared in-process CLI command operations & contracts
│   ├── neomind-cli/              # `neomind` unified server & CLI binary
│   ├── neomind-extension-sdk/    # Public Rust SDK for `.nep` extension authors
│   └── neomind-extension-runner/ # Crash-isolated extension subprocess host
├── web/
│   ├── src/                      # React 18 + TypeScript + Tailwind + Zustand + Radix UI
│   └── src-tauri/                # Tauri 2.x desktop wrapper
├── eval/                         # Real-model bilingual & long-horizon evaluation suites
├── scripts/                      # Install, sync, drift, and release automation scripts
└── docs/                         # Benchmarks, design plans & architecture guides
```

</details>

---

## Community &amp; Contributing

- **[Discord](https://discord.gg/gkM7cc8gKb)** — Real-time support, showcases, and `#announcements`
- **[NeoMind Wiki](https://wiki.camthink.ai/docs/neomind/product-overview/what-is-neomind)** — Complete user &amp; developer documentation
- **[GitHub Issues](https://github.com/camthink-ai/NeoMind/issues)** &amp; **[Releases](https://github.com/camthink-ai/NeoMind/releases)** — Bug reports, feature requests, and binaries

Contributions are welcome! Before opening a PR, check [CLAUDE.md](CLAUDE.md), [CHANGELOG.md](CHANGELOG.md), and [web/DESIGN_SPEC.md](web/DESIGN_SPEC.md).

## License

[Apache-2.0](LICENSE)
