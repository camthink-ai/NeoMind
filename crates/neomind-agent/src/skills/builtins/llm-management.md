---
id: llm-management
summary: Add and configure LLM backends.
not_for: [API keys or system settings (settings-management / system-info)]
name: LLM Backend Management
aliases: [llm, model]
description: Use when the user wants to manage LLM backends — adding/removing/activating model backends (Ollama/OpenAI/Qwen/DeepSeek), testing connections, switching default model, multimodal/vision models, API keys. Covers llm create/list/activate/test even without saying 'LLM' (e.g. '换个大模型', '配置一下模型'). Includes 大模型/模型后端/切换模型.
category: llm
origin: builtin
priority: 80
token_budget: 8000
triggers:
  keywords: [llm, LLM, 大模型, 语言模型, model, 模型, backend, 后端, ollama, openai, qwen, gpt, deepseek, llama, multimodal, 多模态, vision model, 视觉模型, llm create, llm list, llm activate, llm test, default backend, activate backend, switch backend, change model, api key, 端点, endpoint]
  tool_target:
    - tool: llm
      actions: [list, get, models, create, update, delete, activate, test]
anti_triggers:
  keywords: [device, 设备, rule, 规则, dashboard, 仪表盘, widget develop, extension develop]
---

# llm-management

Inspect configured model backends and active runtime before changing them. Separate download/install, backend configuration, activation and live readiness.
Use the user's chosen model and hardware constraints. Preserve sampling/context settings unless a change is requested.
Verify the active backend and readiness after changes. A configured or downloaded model is not necessarily running.
Stopping a model is intentional state; do not silently restart it. Load provider, runtime, or troubleshooting reference sections when needed.

## Commands
| Command | Purpose |
|---|---|
| `neomind llm list` | List configured LLM backends |
| `neomind llm get <id>` | LLM backend details |
| `neomind llm models` | List available models (from Ollama) |
| `neomind llm create` | Create a new LLM backend |
| `neomind llm update <id>` | Update LLM backend configuration |
| `neomind llm delete <id>` | Delete an LLM backend |
| `neomind llm activate <id>` | Activate a backend (set as default) |
| `neomind llm test <id>` | Test LLM backend connection |

## Detailed reference
Use skill(action="load", id="llm-management", section="<exact returned title>") only for the needed detail. Section titles are returned with this overview.

<!-- SKILL_REFERENCE -->


# LLM Backend Management

## Command Cheat-Sheet (run these via `shell`)

Always RUN the command yourself and report the real output.

| Command | Purpose |
|---|---|
| `neomind llm list` | List configured LLM backends |
| `neomind llm get <id>` | LLM backend details |
| `neomind llm models` | List available models (from Ollama) |
| `neomind llm create` | Create a new LLM backend |
| `neomind llm update <id>` | Update LLM backend configuration |
| `neomind llm delete <id>` | Delete an LLM backend |
| `neomind llm activate <id>` | Activate a backend (set as default) |
| `neomind llm test <id>` | Test LLM backend connection |

LLM backends are the model providers that power all agents. Each agent is bound to one backend (via `--llm-backend <ID>`, or the system default if unset). Backends are **multi-instance** — you can register several and switch between them.

## CRITICAL: Create → Test → Activate Workflow

```bash
# Step 1: See what's already configured
neomind llm list

# Step 2: For Ollama, find available model names
neomind llm models                                # queries http://localhost:11434
neomind llm models --endpoint http://gpu-host:11434   # remote Ollama

# Step 3: Create the backend
neomind llm create --name local-qwen --type ollama \
  --endpoint http://localhost:11434 --model qwen3.5:4b

# Step 4: VERIFY connectivity before relying on it
neomind llm test <ID>            # returns latency + sample response

# Step 5: Set as system default (new agents will use it)
neomind llm activate <ID>
```

> **Never skip `llm test`** — a misconfigured endpoint or wrong API key will fail silently until an agent tries to execute.

## Backend Types

| `--type` | Endpoint | Auth | When to Use |
|----------|----------|------|-------------|
| `ollama` | `http://host:11434` | None (local) | Local/private deployment, GPU host, air-gapped environments |
| `llamacpp` | `http://host:8080` (NO `/v1` — client appends its own path) | None (local) | llama.cpp / llama-server, bundled model servers |
| `openai` | `https://api.openai.com/v1` **with `/v1`** — or ANY OpenAI-compatible endpoint: DashScope, DeepSeek, GLM, xAI, vLLM, OpenRouter, LM Studio... | `--api-key` (required) | ALL cloud providers except the Anthropic protocol |
| `anthropic` | `https://api.anthropic.com` (`/v1` auto-appended when missing) | `--api-key` (required) | Claude models / Anthropic-compatible endpoints (e.g. GLM's `/api/anthropic`) |

> **Two cloud protocols only** (same as the Settings → Cloud AI card). Vendor-specific request params are applied automatically by sniffing the endpoint — e.g. DashScope gets `enable_thinking`, DeepSeek gets its thinking toggle — so Qwen/DeepSeek/GLM backends are created with `--type openai` + the vendor endpoint. Legacy vendor type values (`qwen` `deepseek` `glm` `xai` `google` `minimax`) still parse for back-compat with older backends; don't use them for new ones.

### Cloud Examples

```bash
# DashScope (Alibaba Qwen) — openai protocol + vendor endpoint
neomind llm create --name qwen-plus --type openai \
  --endpoint https://dashscope.aliyuncs.com/compatible-mode/v1 \
  --model qwen-plus --api-key sk-xxx

# DeepSeek
neomind llm create --name deepseek --type openai \
  --endpoint https://api.deepseek.com/v1 \
  --model deepseek-chat --api-key sk-xxx

# OpenAI
neomind llm create --name gpt41 --type openai \
  --endpoint https://api.openai.com/v1 \
  --model gpt-4.1-mini --api-key sk-xxx

# Anthropic (/v1 optional — auto-appended)
neomind llm create --name claude --type anthropic \
  --endpoint https://api.anthropic.com \
  --model claude-sonnet-4-5 --api-key sk-xxx

# Any other OpenAI-compatible endpoint (vLLM / OpenRouter / LM Studio)
neomind llm create --name my-vllm --type openai \
  --endpoint http://gpu-host:8000/v1 \
  --model my-model --api-key xxx
```

## Multimodal (Vision) Capability

A backend can process images only if its `capabilities.multimodal` is `true`. Capability is resolved via a priority chain — **never assume** a model is vision-capable from its name alone:

| Priority | Source | Description |
|----------|--------|-------------|
| 1 (highest) | User override | `PATCH /api/llm-backends/:id/capabilities` with `{"multimodal": true/false}` — sacred, never auto-corrected |
| 2 | Runtime API | Ollama `/api/show` detection (hourly refresh) |
| 3 | LiteLLM registry | Embedded model registry (2748+ entries) |
| 4 | Heuristic | Conservative suffix match (`-vl`, `vision`, `qwen3.5-3.7`, `gpt-4o`, etc.) |
| 5 (lowest) | `false` | Fallback if nothing matches |

### Checking Multimodal Before Creating Vision Agents

```bash
neomind llm list
# Look at each backend's capabilities object:
#   "multimodal": true|false
#   "multimodal_source": "user_override" | "runtime_api" | "registry" | "heuristic"
#   "multimodal_user_override": true|false|null
```

If a vision-capable model reports `multimodal: false`, set an override:
```bash
# Via REST (CLI doesn't expose PATCH yet, use shell + curl)
curl -X PATCH http://localhost:9375/api/llm-backends/<ID>/capabilities \
  -H "Content-Type: application/json" \
  -d '{"multimodal": true}'
```

### Known Vision Model Families (Heuristic Covers These)
- **Qwen**: `qwen3-vl`, `qwen3.5-plus`, `qwen3.6-plus`, `qwen3.7-plus` (hybrid thinking), `qwen-vl-plus`
- **OpenAI**: `gpt-4o`, `gpt-4o-mini`, `gpt-4-turbo`, `o1` (except `o1-mini`)
- **Anthropic**: `claude-3-*`, `claude-4-*`
- **Google**: `gemini-1.5-*`, `gemini-2-*`
- **Open source**: `llava`, `moondream`, `minicpm-v`, `pixtral`, `cogvlm`, `internvl`, `yi-vl`, `glm-4v`, `glm-5v`
- **Suffix markers**: `-vl`, `:vl`, `_vl`, `-vision`, `_vision`, `vision`

> **DashScope note**: Qwen `qwen3.5-plus` / `qwen3.6-plus` / `qwen3.7-plus` ARE multimodal despite being listed in the text-gen doc. Always cross-check the 视觉推理 doc; Alibaba model categories overlap.

## Binding Backends to Agents

```bash
# Use system default backend (set via `llm activate`)
neomind agent create --name 'Temp Monitor' --prompt 'Check temperatures' --every 5m --device-ids sensor-001

# Bind a specific backend (e.g., a vision model for a camera agent)
neomind agent create --name 'Camera Watch' \
  --prompt 'Analyze camera frames for anomalies' \
  --schedule-type event \
  --device-ids cam-001 \
  --llm-backend <VISION_BACKEND_ID>
```

Find the backend ID with `neomind llm list` before creating the agent.

## Model Selection by Agent Mode & Workload

Check `capabilities` (`multimodal`, `supports_tools`, `thinking`) in `neomind llm list` before binding `--llm-backend`:

| Agent Execution Mode | Recommended Model Class | Key Capabilities Needed | Avoid |
|---|---|---|---|
| `structured` (`--no-tools`, `--output-schema`) | Compact edge LLM / non-tool VLM (e.g. MiniCPM-V, 1.7B–4B) | `multimodal: true` if camera bound; `supports_tools` NOT needed | Slow heavy reasoning/thinking models on high-frequency triggers |
| `focused` (bound single-pass digest/judgment) | Edge 1.7B–7B or lightweight cloud | Reliable instruction following; `multimodal: true` for vision; `shell` whitelist only if `--notify on=judgment` | Unbound resources (`focused` requires `--device-ids`/`--metrics`/`--commands`) |
| `free` (multi-round tool/ops/cross-device patrol) | Strong tool-calling 7B+ or cloud OpenAI/Anthropic/Qwen | **`supports_tools: true`** (mandatory); larger context window | Binding a model with `supports_tools: false` or heavy unthrottled thinking loops |

## Updating Without Breaking Agents

`llm update` changes the endpoint/model in place — agents referencing the backend pick up the new config on next execution. To safely swap:

```bash
# 1. Create the new backend
neomind llm create --name qwen-new --type ollama --endpoint http://localhost:11434 --model qwen3.5:8b
# 2. Test it
neomind llm test <NEW_ID>
# 3. Activate as default (optional — or migrate agents individually)
neomind llm activate <NEW_ID>
# 4. Update specific agents if needed
neomind agent update <AGENT_ID> --llm-backend <NEW_ID>
# 5. Retire old backend only after confirming agents work
neomind llm delete <OLD_ID>
```

> **Deleting a backend in use** causes those agents to fail on next execution. Always run `neomind agent list` and check `llm_backend_id` first.

## Thinking Models (qwen3.x, deepseek-r1)

Models that support thinking/reasoning consume extra tokens. For non-chat LLM calls (memory extraction, context compression), the platform auto-sets `thinking_enabled: false`. To force-disable thinking on a cloud OpenAI-compatible backend (DashScope), the request includes `enable_thinking: false`. This is handled automatically — no CLI flag needed.

If a thinking model causes gateway timeouts on long responses, consider:
1. Using `focused` mode with pre-bound `--device-ids` / `--metrics` instead of multi-round tool loops
2. Switching to a non-thinking variant for that workload

## CLI Command Reference

| Command | Purpose |
|---------|---------|
| `neomind llm list` | List all backends with capabilities |
| `neomind llm get <ID>` | Full backend config details |
| `neomind llm models [--endpoint URL]` | List models from Ollama server |
| `neomind llm create --name N --type T --endpoint URL --model M [--api-key K] [--temperature 0.7]` | Register backend |
| `neomind llm update <ID> [--name N] [--model M] [--endpoint URL] [--api-key K] [--temperature F]` | Modify config |
| `neomind llm delete <ID>` | Remove backend (check agent usage first!) |
| `neomind llm activate <ID>` | Set as system default |
| `neomind llm test <ID>` | Verify connectivity + sample response |

## Common Errors & Solutions

| Symptom | Cause | Fix |
|---------|-------|-----|
| `llm test` returns connection refused | Ollama server not running | Start Ollama, check `--endpoint` URL |
| `llm test` returns 401 Unauthorized | Wrong/missing API key | `llm update <ID> --api-key sk-xxx` |
| `llm test` returns model not found | Model name typo or not pulled | Ollama: `ollama pull <model>`. Cloud: verify model name in provider docs |
| Agent fails with "multimodal not supported" | Bound backend is text-only | Check `llm list` capabilities, switch agent to a vision backend |
| Image input causes API 400 `unknown variant image_url` | Backend reports multimodal but model is text-only | Set user override: `PATCH .../capabilities {"multimodal": false}` |
| `llm create` says invalid type | Wrong `--type` value | Use `ollama` \| `llamacpp` \| `openai` \| `anthropic` (legacy vendor values still accepted; there is no `custom` — any compatible endpoint uses `openai`) |
| Agent execution hangs / times out on thinking model | Long thinking chains on cloud backend | Reduce `max_rounds`, switch model, or set `thinking_enabled: false` via backend config |
| No backend is auto-used by new agents | No active default | Run `neomind llm activate <ID>` |

## Related Skills

- **agent-management** — how to bind backends to agents via `--llm-backend`
- **transform-management** — transforms run on the platform, not LLM backends (separate concern)
- **extension-development** — extensions are process-isolated and don't use LLM backends directly
