<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="web/public/logo-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="web/public/logo-light.png">
    <img src="web/public/logo-light.png" alt="NeoMind" width="380">
  </picture>
</p>

<h2 align="center">与设备直接对话 · 在本地边缘硬件上运行 AI 智能体</h2>

<p align="center">
  基于 Rust 打造的单二进制边缘 AI 与物联网自动化平台 —— 内嵌 MQTT Broker、<code>redb</code> 时序存储、本地 LLM/VLM 推理（Apple Silicon、CUDA、Jetson 与 Rockchip RKNN3 NPU）、规则引擎、实时仪表板与崩溃隔离扩展，完全摆脱云端绑定。
</p>

<p align="center">
  <a href="README.md">English</a> | 简体中文
</p>

<p align="center">
  <img src="https://img.shields.io/badge/License-Apache--2.0-blue.svg" alt="许可证">
  <a href="https://github.com/camthink-ai/NeoMind/releases/latest">
    <img src="https://img.shields.io/github/v/release/camthink-ai/NeoMind?color=informational&label=%E7%89%88%E6%9C%AC" alt="最新版本">
  </a>
  <a href="https://github.com/camthink-ai/NeoMind/actions/workflows/ci.yml">
    <img src="https://github.com/camthink-ai/NeoMind/actions/workflows/ci.yml/badge.svg" alt="CI 状态">
  </a>
  <a href="https://github.com/camthink-ai/NeoMind/stargazers">
    <img src="https://img.shields.io/github/stars/camthink-ai/NeoMind?style=social" alt="Stars">
  </a>
  <a href="https://discord.gg/gkM7cc8gKb">
    <img src="https://img.shields.io/badge/Discord-%E5%8A%A0%E5%85%A5%E7%A4%BE%E5%8C%BA-5865F2?logo=discord&logoColor=white" alt="Discord 社区">
  </a>
  <img src="https://img.shields.io/badge/Rust-1.92+-orange.svg" alt="Rust">
  <img src="https://img.shields.io/badge/%E5%B9%B3%E5%8F%B0-macOS%20%7C%20Windows%20%7C%20Linux%20%7C%20ARM64%20%2F%20RKNN3-informational.svg" alt="支持平台">
</p>

<p align="center">
  <a href="#%E4%B8%BA%E4%BB%80%E4%B9%88%E9%80%89%E6%8B%A9-neomind">核心亮点</a> ·
  <a href="#%E5%AE%9E%E6%99%AF%E6%BC%94%E7%A4%BA">实景演示</a> ·
  <a href="#60-%E7%A7%92%E4%B8%8A%E6%89%8B%E4%BD%93%E9%AA%8C">60 秒体验</a> ·
  <a href="#%E5%BF%AB%E9%80%9F%E5%BC%80%E5%A7%8B">快速开始</a> ·
  <a href="#%E8%BE%B9%E7%BC%98-ai-%E6%80%A7%E8%83%BD%E4%B8%8E%E7%A1%AC%E4%BB%B6%E8%BF%90%E8%A1%8C%E6%97%B6">边缘模型与 NPU</a> ·
  <a href="#%E5%BC%80%E6%94%BE%E7%94%9F%E6%80%81">开放生态</a> ·
  <a href="#%E6%9E%B6%E6%9E%84%E4%B8%8E%E4%BB%93%E5%BA%93%E7%BB%93%E6%9E%84">系统架构</a> ·
  <a href="https://wiki.camthink.ai/docs/neomind/product-overview/what-is-neomind">完整 Wiki</a>
</p>

---

## 实景演示

<div align="center">
  <img src="https://resources.camthink.ai/NeoMind/llm-image-solution/site-demo-v7.gif" alt="NeoMind 平台全流程演示" width="840" style="border-radius: 10px; box-shadow: 0 4px 16px rgba(0,0,0,0.12);" />
  <br/><sub><b>端到端边缘智能 —— 接入设备、自然语言对话、相机视觉分析与实时仪表板自动化</b></sub>
</div>

<br/>

<div align="center">
  <img src="docs/img/dashboard-demo.gif" alt="可视化仪表板实时分析" width="840" style="border-radius: 10px; box-shadow: 0 4px 16px rgba(0,0,0,0.12);" />
  <br/><sub><b>可视化仪表板 —— 拖拽式组件搭建、WS/SSE 实时遥测、VLM 视觉面板与公开快照分享</b></sub>
</div>

<br/>

<div align="center">
  <table>
    <tr>
      <td align="center">
        <img src="docs/img/v1.4.6/chat.png" alt="AI 对话与实体引用" width="400" style="border-radius: 8px; box-shadow: 0 4px 16px rgba(0,0,0,0.12);" />
        <br/><sub><b>AI 对话（支持 `@` 引用与 `/` 技能）</b></sub>
      </td>
      <td align="center">
        <img src="docs/img/v1.4.6/devices.png" alt="设备管理与自动发现" width="400" style="border-radius: 8px; box-shadow: 0 4px 16px rgba(0,0,0,0.12);" />
        <br/><sub><b>设备管理与自动发现</b></sub>
      </td>
      <td align="center">
        <img src="docs/img/v1.4.6/mobile-web.png" alt="移动端自适应 Web" width="180" style="border-radius: 8px; box-shadow: 0 4px 16px rgba(0,0,0,0.12);" />
        <br/><sub><b>移动端 Web（中 / EN）</b></sub>
      </td>
    </tr>
  </table>
</div>

---

## 为什么选择 NeoMind？

传统 "AI + IoT" 方案往往需要拼接云端大模型 API、外部消息中间件、独立时序数据库以及脆弱的胶水脚本。**NeoMind 以单一原生二进制交付**，专为边缘盒子与离线高可靠场景设计：

| 核心特性 | 工程价值 |
|---|---|
| **单二进制 · 零外部依赖** | 内嵌 **MQTT Broker（支持 mTLS）**、`redb` 状态库与按周分片紧凑二进制时序存储（`telemetry_shards/`）、零外网真离线 Web 控制台，并自动引导本地 LLM/VLM 运行时（`llama.cpp b12977` + 净室 **Rockchip RKNN3 / RK1828 NPU** `v0.5.4`）。无需额外安装 Postgres、Mosquitto 或 Docker。 |
| **智能体自进化工作流** | **静态前缀 KV-Cache 架构**将 64K 长对话缓存命中率稳定在 **90.3%**；支持 `@` 实体引用、`/` 技能工作流及**会话一键蒸馏 / 在线静态校验 / 匹配测试**、**VLM 伴侣视觉工具**及自动上下文压缩恢复。 |
| **诚实可观测 · 绝不假绿** | 设备控制展示完整**送达证据阶梯**（适配器 → 扩展 → 设备 ACK → 物理生效）；规则引擎内置只读 **为何未触发（Why Not Triggered）** 诊断面板；JS 数据变换严格区分失败 / 无输出 / 部分 / 未验证。 |
| **原生进程隔离 · 崩溃不拖垮主服** | 所有扩展以独立操作系统进程运行（`neomind-extension-runner`，Rust `cdylib` ABI v3）并受能力级权限约束 —— 任意驱动或算法崩溃绝不影响核心平台。 |

---

## 60 秒上手体验

**直接用自然语言指挥你的系统：**

- *「看看 `@NE301-大门` 最新拍到的画面，装卸区卷帘门打开了吗？」* → 文本模型自动调用本地 **VLM 伴侣（`vision` 工具）** 看图并给出依据。
- *「帮我虚拟一台名为 WeatherSim、ID 为 `weather-01` 的设备，并上报温度 30°C、湿度 60%。」* → 根据数据样本自动推导并注册设备类型、绑定 Webhook，立即写入遥测并置为在线。
- *「只要 `@1号水泵` 离线（`__online == false`）或温度超过 65°C，就发飞书告警。」* → 生成经过校验的 JSON 规则，带冷却去抖与真实上下线状态追踪。
- *「昨晚 `@高温告警` 这条规则为什么没触发？」* → 调取规则只读解释器还原条件判定明细，不做任何副作用操作。

**或者用两条 CLI 命令体验虚拟设备全链路（无需真实硬件）：**

```bash
# 1. 传入样例 JSON 一步推导自定义类型、创建 Webhook 虚拟设备并返回推送地址
neomind device create --name "WeatherSim" --id weather-01 --adapter-type webhook \
  --sample '{"temperature":30,"humidity":60}'

# 2. 进程内单次批量上报多字段数据（实时同步时序库、规则引擎、仪表板与在线状态）
neomind device write-metric weather-01 --data '{"temperature":30,"humidity":60}'
```

---

## 核心能力矩阵

| 模块 | 核心功能 |
|---|---|
| **AI 智能体与多模态对话** | 自然语言设备控制、图片上传与相机视觉理解、句内 `@` 实体引用、`/` 技能工作流与卡片挂载、定时/事件驱动自主智能体（含记忆与证据链路）、支持本地（`llama.cpp` / Ollama / RKNN3）及云端（OpenAI / Anthropic / Google Gemini / Qwen / DeepSeek / GLM / MiniMax / xAI）。 |
| **设备接入与控制** | 内嵌 MQTT Broker（mTLS）+ 外部 MQTT 连接器、宽容型 HTTP Webhook（支持原始 JSON 与 multipart 图像）、CamThink CT-Prov/1 BLE 配网、自动发现草稿、零代码 JSON 设备模板、一步 `--sample` 虚拟设备与 `--data` 批量写入。 |
| **自动化与数据管道** | 递归 JSON v2 规则引擎（原生支持设备 `__online` / `__transport_connected`、扩展 `__online`、`system` 与 `ai` 虚拟指标）、JS 数据变换（`boa_engine`）、事件总线（EventBus）、支持设备上下线连接事件的 DataPush（含重试与去重）。 |
| **仪表板与告警通知** | 拖拽式看板搭建（指标卡、折线图、仪表、3D 模型、VLM 视觉面板）、WS/SSE 毫秒级刷新、公开分享链接与墨水屏无头快照、自定义 React 组件市场、**7 大通知渠道**（Webhook、邮件、Telegram、企业微信、钉钉、Slack、飞书）。 |
| **桌面端、Web 与完整 CLI** | 原生 **Tauri 2.x** 桌面端（macOS / Windows / Linux）、移动端友好的 **中文 / EN** Web UI、完整进程内 CLI（`neomind`）以及 `/api/docs` 在线 OpenAPI 文档。 |

---

## 快速开始

> 📚 详细教程请访问 **[NeoMind Wiki](https://wiki.camthink.ai/docs/neomind/product-overview/what-is-neomind)**：[五分钟快速开始](https://wiki.camthink.ai/docs/neomind/quick-start/five-minute-guide) · [安装与配置](https://wiki.camthink.ai/docs/neomind/user-guide/install-setup) · [开发者指南](https://wiki.camthink.ai/docs/neomind/developer-guide/overview)。

### 桌面应用（推荐）

前往 **[GitHub Releases](https://github.com/camthink-ai/NeoMind/releases/latest)** 下载对应安装包：

| 平台 | 安装包 | 说明 |
|---|---|---|
| **macOS**（Apple Silicon） | `.dmg` | 原生桌面端，内置模型开箱即用 |
| **Windows**（`x86_64`） | `.msi` / `.exe` | 原生 Tauri 桌面安装包 |
| **Linux**（`x86_64` / `ARM64`） | `.AppImage` / `.deb` | 桌面端与本地运行时管理 |

首次启动创建管理员账户后，四步向导（*欢迎 → LLM 后端 → 设备接入 → 就绪*）即可完成初始化。

### 服务端 / 边缘盒子一行安装（Linux &amp; macOS）

```bash
curl -fsSL https://raw.githubusercontent.com/camthink-ai/NeoMind/main/scripts/install.sh | sh
```

安装完成后访问 `http://your-server:9375`。

<details>
<summary><b>Docker 与源码构建方式</b></summary>

**Docker（官方多架构镜像）：**

```bash
docker run -d --name neomind \
  -p 9375:9375 -p 1883:1883 \
  -v neomind-data:/app/data \
  camthink/neomind:latest
```

**从源码构建运行**（需 Rust `1.92+` 见 `rust-toolchain.toml` 及 Node.js `20+`）：

```bash
git clone https://github.com/camthink-ai/NeoMind.git
cd NeoMind

# 启动后端与 API 服务（端口 9375，Swagger 文档位于 /api/docs）
cargo run -p neomind-cli -- serve

# 启动前端开发服务器（端口 5173）
cd web && npm install && npm run dev

# 构建原生桌面应用
cd web && npm run tauri:build
```

更多配置（Docker Compose、systemd、nginx 反向代理、自定义数据目录）见 [安装与配置文档](https://wiki.camthink.ai/docs/neomind/user-guide/install-setup)。

</details>

---

## 边缘 AI 性能与硬件运行时

在 **设置 → LLM 后端**（或首次向导）中任选目录模型即可下载运行：平台自动识别芯片加速器、按可用内存安全封顶上下文长度、SHA-256 校验运行时包，并自动随模型下发厂商推荐采样参数。

### `v1.4.6` 实测边缘性能（`Spark-X2.6-1.7B`）

- **工具调用与安全门禁（`llama.cpp b12977`，`Spark-X2.6-1.7B` Q4_K_M @ 128K）**：Full-138 双语全量套件 **86.2%**（`119/138`，`0` 次选错工具）、Safety-20 **85.0%**（`0` 超时 / `0` 假成功）、Context-24 **83.3%**（首轮 CLI 准确率提升至 `92.7%`）。
- **长程多轮 KV-Cache 命中率**：静态前缀 `messages[0]` + 尾部 `[Turn Context]` 注入将 64K `lh4` 总 KV 缓存命中率从 **56.9% 提升至 90.3%**（热态中位 **90.6%**）。
- **支持的本地硬件加速矩阵**：

| 硬件 / 平台 | 推理后端 | 锁定版本 | 特性亮点 |
|---|---|---|---|
| **macOS / Linux / Windows（CPU / Metal / Vulkan）** | `llama.cpp` | `b12977`（v1.1.1） | Apple Silicon Metal 加速、ggml v1.2.0、SWA 共享复用、支持 Qwen / Spark / MiniCPM5 |
| **NVIDIA CUDA（x86_64）** 与 **Jetson Orin（`sm_87`）** | 自托管 CUDA 构建 | `b12977`（`runtime-b12977`） | Orin（LFM2.5-230M `234.7 tok/s`）与 Tesla T4 CUDA 12.4 真机冒烟通过 |
| **Rockchip RK3572 / RK1828 NPU** | 净室 **`neomind-rkllm-server`** | **`v0.5.4`**（`rknn3-v0.5.4`） | 设备端高速采样最高 **102.7 tok/s**、强制工具调用 `<tool_call>` 预填、长周期复读熔断、`/dev/rknpu3` 原生 VLM 伴侣（`MiniCPM-V-4.7-1B`），零 Rockchip 闭源库打包 |

<details>
<summary><b>多模型边缘横向评测榜单与采样参数说明（138 双语场景）</b></summary>

以下数据来自 **2026-10-29 官方参数基线**（138 个双语用例：69 中文 + 69 英文，32K 上下文，各模型使用厂商推荐采样参数；通过标准 = 既发出期望命令且终态断言成立）。在 `v1.4.6` 中，静态前缀 KV-Cache 复用与智能体框架升级已在同一 138 题双语套件上将 **Spark-X2.6-1.7B** 提升至 **86.2%**。完整方法论与基线明细见 [docs/model-leaderboard-20261029-official.md](docs/model-leaderboard-20261029-official.md)。

| 模型 | 体积（最低内存） | 关思考 | 开思考 | 选型建议 |
|---|---|---|---|---|
| **Spark-X2.6-1.7B** ⭐ | 1.8 GB（3 GB） | 43.5% | **63.8%** | 默认边缘首选 —— 单位显存得分最高，思考链精炼，多步任务 50% |
| **Qwen 3.5 4B** | 2.7 GB（4 GB） | 41.3% / 51.4%（@1.0-0.95） | **55.1%** | 4B 档开思考最强（已随模型下发采样参数覆盖） |
| **Spark-X2.6-4B** | 3.5 GB（5 GB） | 50.0% | 59.4% | 显存充足时可选的 4B 方案 |
| **Nanbeige4.2-3B** | 2.6 GB（6 GB） | 60.2%\* | n/a† | 单步精度出色；稠密 KV @32K 需 ~11 GB 显存 |
| **LFM 3 1.7B** | 1.2 GB（3 GB） | 42.8% | 47.1% | 需 `llama.cpp >= b11946`；偏轻量化单步任务 |
| **MiniCPM5-2B** | 1.5 GB（3 GB） | 33.3% | 45.7% | 官方默认开启思考 |
| **Gemma 4 E2B** | 3.1 GB（4.5 GB） | 26.1% | 27.5% | 不建议用于复杂工具调用智能体 |
| *云端参考* — DeepSeek-flash / GLM-5.3 | — | 81.2% / 76.8% | — | 边缘最佳配置距云端约 13–18pp |

\*Nanbeige 为部分样本（`108/138`）。†思考模式因 `16K` 截断作废。更早历史评分见 [docs/edge-models.md](docs/edge-models.md)，模型目录与下载见 [NeoMind-Runtimes](https://github.com/camthink-ai/NeoMind-Runtimes)。

</details>

---

## 开放生态

NeoMind 采用职责清晰的五仓协同架构：

| 仓库 | 定位 | 内容说明 |
|---|---|---|
| **[NeoMind](https://github.com/camthink-ai/NeoMind)** *（本仓库）* | 核心平台 | Rust 工作区后端、React Web UI、Tauri 2 桌面端、进程内 CLI |
| **[NeoMind-Extensions](https://github.com/camthink-ai/NeoMind-Extensions)** | 官方扩展市场 | 27 个官方原生 `.nep` 扩展：视觉（YOLO / 人脸 / OCR / VLM）、语音（SenseVoice ASR / CosyVoice / Edge TTS）、协议桥接（HA / Modbus / BACnet / ONVIF / OPC UA / LoRaWAN）及天气等 |
| **[NeoMind-DeviceTypes](https://github.com/camthink-ai/NeoMind-DeviceTypes)** | 设备类型库 | 130 个标准化 JSON 设备定义（指标、命令、上行样例）—— 新增硬件零代码 |
| **[NeoMind-Dashboard-Components](https://github.com/camthink-ai/NeoMind-Dashboard-Components)** | 仪表板组件市场 | 6 个社区共享的 React UMD 组件（图表、仪表、3D 视图、相机与天气面板） |
| **[NeoMind-Runtimes](https://github.com/camthink-ai/NeoMind-Runtimes)** | 运行时与模型目录 | 全平台 `llama.cpp` 构建（`b12977`）、净室 Rockchip **RKNN3** 运行时（`v0.5.4`）及模型清单 |

### 支持硬件

深度适配 **CamThink** 边缘硬件矩阵 —— **NE301 / NE302**（边缘 AI 相机）、**NE101**（感知相机）、**EK410**（电子墨水屏）、**CT-Prov/1 BLE** 配网及 **RK3572 / RK1828** 边缘算力盒，并兼容标准 MQTT、HTTP Webhook 及各类工业/家居协议桥接设备。

---

## 架构与仓库结构

<details>
<summary><b>展开查看架构图与 Crate 目录说明</b></summary>

```mermaid
flowchart TB
  UI["桌面端 (Tauri 2.x) / Web UI (React 18 + TS) / CLI"] -->|REST · WebSocket · SSE| API["API 网关 (Axum · OpenAPI)"]
  API --> BUS["异步事件总线 (neomind-core)"]
  BUS --> DEV["设备子系统 (MQTT mTLS · BLE · Webhook)"]
  BUS --> AUTO["自动化 (规则引擎 v2 · JS 变换 · 数据推送)"]
  BUS --> AGENT["AI 智能体与多模态对话 (llama.cpp · RKNN3 · 云端)"]
  BUS --> EXT["进程隔离扩展 (neomind-extension-runner · ABI v3)"]
  DEV & AUTO & AGENT & EXT --> STORE["内嵌存储层 (redb 时序与状态库)"]
```

```
NeoMind/
├── crates/
│   ├── neomind-core/             # 事件总线、领域 Trait、LLM/运行时注册表、命令契约
│   ├── neomind-api/              # Axum REST/WS/SSE 服务、OpenAPI 文档、内置 LLM 托管
│   ├── neomind-agent/            # 对话循环、KV 前缀组装、工具调用、技能与多模态后端
│   ├── neomind-llm-loop/         # 流式工具解析、复读熔断与叙事守卫
│   ├── neomind-ai-agent/         # 定时/事件驱动自主智能体运行时
│   ├── neomind-devices/          # 内嵌 MQTT Broker、CT-Prov BLE、Webhook 与模板注册表
│   ├── neomind-storage/          # redb 状态与 B-Tree 时序存储
│   ├── neomind-rules/            # 纯 JSON 规则引擎、校验器与解释器
│   ├── neomind-messages/         # 7 大消息通知渠道
│   ├── neomind-data-push/        # 遥测与连接事件外推引擎
│   ├── neomind-cli-ops/          # 进程内 CLI 操作与 API 契约测试
│   ├── neomind-cli/              # `neomind` 统一服务端与命令行入口
│   ├── neomind-extension-sdk/    # `.nep` 扩展开发公共 SDK
│   └── neomind-extension-runner/ # 崩溃隔离扩展子进程宿主
├── web/
│   ├── src/                      # React 18 + TypeScript + Tailwind + Zustand + Radix UI
│   └── src-tauri/                # Tauri 2.x 桌面壳后端
├── eval/                         # 真实模型双语与长程上下文评测套件
├── scripts/                      # 安装、版本同步、漂移校验与发布脚本
└── docs/                         # 评测报告、设计方案与开发文档
```

</details>

---

## 社区与贡献

- **[Discord](https://discord.gg/gkM7cc8gKb)** — 技术交流、问题排查与版本公告（`#announcements`）
- **[NeoMind Wiki](https://wiki.camthink.ai/docs/neomind/product-overview/what-is-neomind)** — 完整用户手册与开发文档
- **[GitHub Issues](https://github.com/camthink-ai/NeoMind/issues)** 与 **[GitHub Releases](https://github.com/camthink-ai/NeoMind/releases)** — 问题反馈、需求建议与安装包下载

欢迎提交 PR！贡献前请先阅读 [CLAUDE.md](CLAUDE.md)、[CHANGELOG.md](CHANGELOG.md) 与 [web/DESIGN_SPEC.md](web/DESIGN_SPEC.md)。

## 许可证

[Apache-2.0](LICENSE)
