---
id: agent-management
summary: Create/operate recurring or scheduled AI agents.
not_for: [one-off immediate device actions (use device control), threshold rules (rule-management)]
name: AI Agent Management
aliases: [agent, agents]
description: Use when the user wants to create, configure, or manage AI agents — schedules (cron/interval/event/manual), triggers, invoking/executing agents, agent memory, execution history, or monitoring agents. Covers agent create/list/update/delete/control/invoke/memory/executions even if they don't say 'agent' (e.g. '让助手每天定时跑', '安排一个监控任务', 'create a job', '建个AI job', 'make an AI task', '帮我盯着' — agents are also called jobs, AI jobs, AI tasks, or 盯盘/巡检任务). Includes 创建/配置/调用代理、定时任务、代理记忆.
category: agent
origin: builtin
priority: 85
token_budget: 10000
triggers:
  keywords: [agent, 代理, AI代理, AI助手, 视觉巡检, 视觉巡检AI助手, 摄像头巡检, 视觉模型, agent create, 创建代理, agent control, schedule, cron, interval, manual, 监控, agent invoke, 调用代理, agent memory, 代理记忆, agent execution, 代理执行, 定时任务, scheduled task, agent schedule, agent update, 按需, 手动执行, job, jobs, ai job, AI job, AI任务, AI 任务, ai task, AI task, AI 任务, task, 巡检, 巡检任务, 盯盘, 盯着, 帮我盯, 帮我盯着, 定时检查, 定期检查, 例行检查, 自动检查, 每天检查, 定时跑, 跑个任务, 建个任务, 每天自动, 定期执行, keep an eye, check regularly, watch for, run daily, recurring task, set up a job, make a task, create a task, is it ok, is it okay, ok right now, okay right now, 还好吗, 还好么, 正常吗, 正常不, 怎么样了, 现在怎样, latest execution, 最新结论, query conclusion, 发给IM, 发送给IM, 简报给IM, 通知IM, 任务完成后]
  tool_target:
    - tool: agent
      actions: [list, get, plan-preview, create, update, delete, control, test, invoke, memory, executions, latest-execution, conversation, send-message]
anti_triggers:
  keywords: [rule, 规则, dashboard, 仪表盘, extension develop]
---

# agent-management

**Status / "is it OK right now" questions** about something an agent already watches: `neomind agent list` → match by name → `neomind agent latest-execution <ID>` (via shell). Do **not** invent a reading from an empty `device list` / system-info, and do **not** `agent invoke` unless the user asked for a fresh recheck.
NEVER use the `skill` tool (`skill(action="create")`) to create an AI Agent — always run `neomind agent create` via `shell`.
To create a structured AI Agent that writes computed metrics back to a device, run `neomind agent create` via `shell` with `--every <interval> --device-ids <dev_id> --execution-mode structured --no-tools --output-schema <json>` — when the user asks to write a field back to a device (`回写到设备`), you MUST include `"write_targets":[{"target":{"kind":"device","device_id":"<dev_id>"},"metric":"<target_metric>"}]` on that field inside `--output-schema` and verify `"write_targets"` appears in `neomind agent get` before claiming completion.
Read an existing conclusion with neomind agent latest-execution <ID> before starting a new run. Resolve names with agent list/get; use the intended agent, not a guessed ID.
Use `neomind agent invoke <ID> [input]` whenever the user asks to **run / execute / trigger** an existing or newly created agent (e.g. "执行一次看看结果", "触发刚建好的代理", "run the agent") — NEVER manually run `device list`/`get`/`history` yourself to imitate what the agent does. Input is optional (the agent already knows its own prompt and bindings). Executing means the existing run continues; query its result instead of invoking again.
Choose focused for one-pass analysis, free for tool-driven tasks, structured for schema-validated output. Structured agents require actual bound input (`Tool` memory mode, `--no-tools`); focused/free default to `Assistant` memory mode (carrying recent execution journal). Match the model to the task: non-tool vision/SLMs for `structured`, 1.7B–4B for `focused`, tool-capable 7B+/cloud models (`supports_tools: true`) for open `free` multi-round loops.
Choose manual for on-demand work, interval for elapsed periods, cron for local-time schedules, event for telemetry triggers. When the user asks for an event-driven agent ("事件驱动" / "监听上报" / "event"), you MUST pass `--schedule-type event` (NEVER substitute `--every 1m`). Cron must use the user's timezone; verify schedule and timezone on readback.
For conditional alerts ("超过阈值告警" / "发现异常通知") and monitor+control agents (`--commands`), ALWAYS use `--notify '{"channels":["<real-channel>"],"on":"alert"}'` (`on_alert: true, on_complete: false`) — NEVER use `"on":"always"` (which spams on normal readings and executes `--commands` on every nominal run!).
When `--notify` is configured with `on="always"` or `on="alert"`, NEVER write instructions inside `--prompt` telling the agent to send messages, save to output channels, or run `channel-test` (the platform delivers the final output automatically; manual `message send` causes duplicate IM delivery and broadcasts to other channels).
When confirming a newly created agent, always state its exact ID (`agt_...`) and tell the user they can trigger it with `neomind agent invoke <ID>`.
If a requested notification channel does NOT exist in `neomind message channel-list` OR requested flags conflict (e.g. `--no-tools` + `on=judgment`), STOP and inform the user clearly BEFORE running `neomind agent create` (never create a broken agent with empty `notify`).
Creation can activate scheduled work immediately. Preserve scope, bindings and notification intent. For schema, bindings, event filters, notification routing and examples, load the relevant reference section.
After create/update, read back the configuration. Verify run records and conclusion before claiming the requested analysis completed.
Chat create workflow: `neomind agent plan-preview --draft '{"name":"daily-brief","user_prompt":"Check devices","trigger":{"kind":"manual"},"input":{"requirements":[]},"tool_policy":"disabled"}'` (static EffectivePlan, zero reads) → `agent create` → `agent test <id>` or `agent invoke --dry-run` (authorized trial, not formal history) → `agent invoke` (formal). Prefer ID + config_version for later edits; do not paste Chat history into `--prompt`.

## Commands
| Command | Purpose |
|---|---|
| `neomind agent list` | List all agents |
| `neomind agent get <id>` | Agent details |
| `neomind agent plan-preview --draft '<json>'` | Static EffectivePlan from AgentSpecDraft JSON (no create) |
| `neomind agent create` | Create a new agent |
| `neomind agent update <id>` | Update an agent |
| `neomind agent delete <id>` | Delete an agent |
| `neomind agent control <id> <active|paused>` | Control agent status |
| `neomind agent test <id>` | Dry-run / test a saved agent |
| `neomind agent invoke <id> [input]` | Invoke / run an agent now with input (`--dry-run` for trial) |
| `neomind agent memory <id>` | Get agent memory |
| `neomind agent clear-memory <id>` | Clear agent memory |
| `neomind agent executions <id>` | Execution history |
| `neomind agent latest-execution <id>` | Latest execution |
| `neomind agent conversation <id>` | Get agent conversation / messages |
| `neomind agent send-message <id> <text>` | Send a message to an agent |

## Detailed reference
Use skill(action="load", id="agent-management", section="<exact returned title>") only for the needed detail. Section titles are returned with this overview.

<!-- SKILL_REFERENCE -->


# AI Agent Management

Agents are LLM-powered automated tasks. They can be scheduled (interval/cron) or event-driven, and have access to the shell tool to execute CLI commands. All agent operations go through `shell`. Always RUN the command yourself and report the real output.

## CRITICAL: 4-step create SOP

New agents are created **active** and may run immediately. Follow these steps — never paste Chat history into `--prompt`.

1. **Discover real IDs & channels first**: `device list` → `device get <ID>` (metric names/types); if external notifications are requested, run `neomind message channel-list` and use the **exact** channel name returned (never invent placeholders like `feishu:main`, `telegram:main`, or `webhook:ops`). If the user names a channel that does NOT exist in `channel-list`, STOP and report the missing channel (plus available channels) before creating. Never invent `device_id` / metric fields.
2. **Pick mode / trigger / notify / tools** from the profile table below. Hard rules:
   - `--no-tools` conflicts with `--notify on=judgment`; if the user asks for both, STOP and explain the conflict instead of silently dropping `--notify`.
   - For conditional alerts and monitor+control (`--commands`), ALWAYS use `--notify '{"channels":["<real>"],"on":"alert"}'` (NEVER `"always"`, which triggers notifications & `--commands` on normal readings!).
   - Prefer `--allowed-tools shell` over unrestricted tools; never enable tools on a backend with `supports_tools: false` (check `neomind llm list` or use `--no-tools`). For camera/vision agents (`image`/`frame` input), check `neomind llm list` and pass `--llm-backend <vlm_id>` for the multimodal (`multimodal: true`) backend (if omitted while the active LLM is text-only, NeoMind auto-selects a configured VLM backend). Use `--output-schema` only for `structured`.
3. **Isolate context & match user language**: write `--prompt` in the **same language as the user** (Chinese user → Chinese `--prompt`). Distill a clean business task (target, exact read-only CLI commands to run if in `free` mode, output format, silence rules). When `--notify` is already configured with `on="always"` / `on="alert"` / `on_complete` / `on_alert`, **do NOT** tell the agent inside `--prompt` to call Feishu/webhook/message tools itself — let `--notify` deliver the final answer automatically. Do not dump chat troubleshooting into the agent.
4. **Report the effective summary**: after create/update, read back mode, schedule, bindings, `output.fields` (including `write_targets` if requested), tool_config, notify — and surface any `warnings` from the response (and fix any invalid channel/backend warning immediately).

| Profile | Mode | Trigger | Notify | Tools | Bindings | Example |
|---|---|---|---|---|---|---|
| 1a pure analysis / always report | focused | event / interval / cron | `"always"` | `--no-tools` | required metrics/device-ids | status digest, daily brief |
| 1b conditional alert | focused | event / interval | `"alert"` | `--no-tools` or `--allowed-tools shell` | required metrics/device-ids | temp > 8°C alert, vision fire/smoke→notify |
| 2 structured label + write-back | structured | event / interval | `"failure"` or `"alert"` | `--no-tools` (L0) | metrics + `--output-schema` (preserve `"type":"enum","values":[...]` / `"type":"boolean"` + `write_targets` when requested — pure enum/boolean accelerates via System One when installed) | risk level / breach flag / people count |
| 3 monitor + limited control | focused | event / interval | `"alert"` | `--no-tools` or `--allowed-tools shell` | metrics + `--commands` | overload > 120kW → shed_load + notify |
| 4 cross-device inspect | free | cron / interval | `"always"` or `"alert"` | default (optional whitelist) | optional | daily patrol |

```bash
# 1b — focused + event + conditional alert (bind real IDs from device get & channel-list)
neomind agent create --name 'Temp Alert' --prompt 'Alert only when temp_cal > 8C' \
  --schedule-type event --execution-mode focused \
  --metrics '[{"device_id":"<real-id>","metric_name":"temp_cal","display_name":"Temp"}]' \
  --no-tools --notify '{"channels":["<real-channel>"],"on":"alert"}'

# 3 — monitor + limited control (ALWAYS pair --commands with "on":"alert" so normal ticks never actuate!)
neomind agent create --name 'Overload Guard' --prompt 'Alert and shed load only when power_kw > 120kW' \
  --schedule-type event --execution-mode focused \
  --metrics '[{"device_id":"<meter-id>","metric_name":"power_kw","display_name":"Power"}]' \
  --commands '[{"device_id":"<breaker-id>","command_name":"shed_load"}]' \
  --no-tools --notify '{"channels":["<real-channel>"],"on":"alert"}'

# Pause / resume later
neomind agent control <id> paused
neomind agent control <id> active
```

## Schedule Types

| Type | `--schedule-type` | Shortcut / `--schedule-config` | Example |
|------|-------------------|-------------------------------|---------|
| Event | `event` (default) | optional `--event-filter` | Device uplink matching filter (no field = whole device) |
| Interval | `interval` | `--every 5m` or `--schedule-config '300'` | every 5 min |
| Cron | `cron` | `--schedule-config` + `--timezone` | `'0 9 * * *' --timezone 'Asia/Shanghai'` |
| Manual | `manual` | — | only via `agent invoke` |

Cron timezone is separate from the expression — pass `--timezone` (e.g. `Asia/Shanghai`) and verify on `agent get`. Manual agents show `Completed` between invokes (ready to run again). `--every 30s|5m|1h|2d` replaces interval+seconds.

## Execution Modes

| Mode | Default Memory | Tool Policy | What happens | When to Use & Suitable Models |
|------|----------------|-------------|--------------|-------------------------------|
| `focused` (default) | `Assistant` (recent journal) | `Disabled` (default) or `Scoped` (`--allowed-tools shell`) | Single-pass on bound data | Summaries / anomaly checks (`--device-ids`/`--metrics`/`--commands`, or concrete `--event-filter` sources which auto-bind inputs). Fits **1.7B–4B edge models** or vision models. |
| `free` | `Assistant` (recent journal) | `Unrestricted` (or `Scoped`) | Multi-round ReAct tools | ONLY for genuinely unbound cross-device / external-web tasks (e.g. weather, news, all-device patrol). Never use `free` for single-device or camera analysis — bind the device in `focused`/`structured` instead. |
| `structured` | `Tool` (stateless per-input) | `Disabled` (`--no-tools`) | One constrained JSON inference → `ai:{id}:{field}` | High-frequency schema labels / counts / risk enums (`--output-schema` + bound inputs; auto-inferred when `--output-schema` is paired with bound device/`--event-filter`). Ideal for **small non-thinking models & VLMs (`supports_tools: false` OK)**. |

Default focused without bindings → `FOCUSED_REQUIRES_RESOURCES` (bind real `--device-ids`/`--metrics` or concrete `--event-filter` sources first; use `--execution-mode free` only for genuinely unbound global tasks). Override memory explicitly via `memory_mode` (`tool` vs `assistant`) only if needed.

### Output Contract (structured)

`--output-schema` declares the fields the agent must produce. Every field is
published as a live data source `ai:{agent_id}:{field}` — dashboards, rules
and data-push bind to it like any device metric.

```bash
neomind agent create --name '冷库巡检' --prompt '判断冷库状态' \
  --execution-mode structured --every 15m \
  --device-ids cold_room_01 \
  --output-schema '[{"name":"status","field_type":{"type":"enum","values":["正常","异常"]},"description":"整体状态"},{"name":"score","field_type":{"type":"number"},"unit":"分"}]'
```

Field types: `number`, `text`, `boolean`, `{"type":"enum","values":[...]}`, `{"type":"score","values":["1: normal","2: minor","3: severe"]}` (ordered rubric levels, lowest first), `{"type":"bounded_int","values":[0,20]}` (discrete integer `[min, max]`; spans `max - min <= 127` on non-OCR tasks accelerate via System One).
On structured agents the fields come from the single inference. On free/
focused agents the contract rides along: after the run, one extra step
renders the conclusion into the schema. Field NAMES become data-source keys
(ASCII recommended); descriptions localize.

#### Writing newly defined metrics back to devices

Two ways to write AI-processed results as new metrics on target devices (free metric names, shown with an **AI** source badge):

1. **Declarative (`write_targets` in `--output-schema`, RECOMMENDED — works with small/vision models & `--no-tools`)**:
   Each output field can write to one or more devices (`{"kind":"device","device_id":"cam-1"}` or `{"kind":"trigger_device"}`) with an optional custom `metric` name and `unit`. In `--execution-mode structured`, tools default to disabled (`--no-tools`), so models with `supports_tools: false` (such as MiniCPM-V) read bound device/image inputs directly and emit JSON without tool loops:
   ```bash
   neomind agent create --name 'Zone Counter' --prompt 'Count people in zone A and zone B from the camera images' \
     --execution-mode structured --no-tools --llm-backend <vlm-backend-id> --every 5m --device-ids cam-a,cam-b \
     --output-schema '[{"name":"zone_a_people","description":"People in zone A","write_targets":[{"target":{"kind":"device","device_id":"cam-a"},"metric":"person_count","unit":"人"}]},{"name":"zone_b_people","description":"People in zone B","write_targets":[{"target":{"kind":"device","device_id":"cam-b"},"metric":"person_count","unit":"人"}]}]'
   ```
2. **Tool / CLI write (for multi-round `free` tool-loop agents on `supports_tools: true` backends)**:
   ```bash
   neomind device write-metric <DEVICE_ID> --metric <METRIC_NAME> --value <VALUE> --source ai --unit <UNIT>
   ```
   Using `--source ai` records AI provenance without changing device online heartbeat or re-triggering event agents.

### Memory behavior

Memory is managed automatically from the agent's journal and knowledge files:
structured/tool-style agents focus on the current bound inputs, while
analytical/assistant agents carry recent execution journal context across runs.
Use `neomind agent memory <ID>` to inspect and `neomind agent clear-memory <ID>`
to reset.

### Notification routing

`--notify` picks WHERE and WHEN notifications are delivered. It accepts either
the compact shorthand (`on`) or the explicit three-way `NotifyPolicy` fields
(`on_complete`, `on_alert`, `on_failure`, `pending_confirmation`):

```bash
# Always run `neomind message channel-list` first and pass exact channel names (e.g. "IM", "ops-webhook").
neomind agent update 冷库巡检 --notify '{"channels":["IM","<exact-channel-name>"],"on":"alert"}'
neomind agent update 冷库巡检 --notify '{"channels":["IM"],"on":"always"}'
```

Compact `on` shorthand:

| `on` | Equivalent policy | Sends |
|---|---|---|
| `"failure"` (default) | `on_failure: true` | only when the run fails — silence is health |
| `"alert"` (RECOMMENDED for alerts & `--commands`) | `on_alert: true, on_failure: true` | only when anomaly/alert criteria are met (and gates `--commands` + enables System One `patrol_gate` fast-pass) |
| `"always"` | `on_complete: true, on_failure: true` | every run, success or failure (for daily briefs / digests only — NEVER for conditional alerts or `--commands`!) |
| `"judgment"` | `on_alert: true` (when `channels` non-empty) or `pending_confirmation: true` | conditional alert / agent-decided delivery; conflicts with `--no-tools` |

Channel names come from `neomind message channel-list`. Notification delivery is
strictly policy-driven (there is no keyword-sniffing fallback on conclusion
text). Reach for `"alert"` whenever the user asks for conditional alerting
("超过阈值告警", "发现异常通知", "别每次都发") or monitor+control (`--commands`).
Do **not** combine conditional alerting with `"always"` — pick `"alert"` instead.

`IM` is a built-in channel — no setup, and always available. Reach for it
whenever the user asks to be told where they are already talking to you
("在 Telegram 告诉我", "给我发消息"), because it is the only channel that
reaches their chat: it delivers to every IM chat bound under Settings → IM
Bridges (the `/start` handshake).

**Default when `--notify` is omitted:** new agents default to `channels: []`
with `on_failure: true` (failures are recorded in-app without pushing to
external channels). Whenever the user explicitly wants external alerts or IM
messages, pass `--notify '{"channels":["IM"],"on":...}'` (or explicit channel
IDs from `neomind message channel-list`).

### Binding Resources

**Never invent these IDs.** The examples below are shapes, not values — a real
`sensor-001` may not exist, and an agent bound to a device that does not exist
collects nothing. Find them first:

- `neomind device list` — the real device IDs. It lists devices only; it does
  **not** carry metric names.
- `neomind device get <ID>` — one device's actual metric fields.
- `neomind device types list` — a type's `metric_fields`, for what a device of
  that type can report.

A Structured agent with no bound source **refuses to run** rather than publish
a guess, so binding the wrong (or no) source is an agent that never succeeds.
Confirm the IDs exist before creating.

**`--device-ids`** (simple): comma-separated device IDs.
```bash
--device-ids 'sensor-001,sensor-002'
```

**`--resources`** (unified, preferred): JSON array with rich metadata.
```json
[
  {"resource_id": "sensor-001", "resource_type": "device", "name": "Living Room Sensor"},
  {"resource_id": "weather", "resource_type": "extension", "name": "Weather Service"}
]
```

**`--metrics`**: Bind specific metrics for the agent to monitor.
```json
[
  {"device_id": "sensor-001", "metric_name": "temperature", "display_name": "Temperature"},
  {"device_id": "sensor-001", "metric_name": "humidity", "display_name": "Humidity"}
]
```

**`--commands`**: Bind specific device commands the agent can execute.
```json
[
  {"device_id": "ac-unit", "command_name": "turn_on", "display_name": "Turn On AC"},
  {"device_id": "ac-unit", "command_name": "set_temp", "display_name": "Set Temperature", "parameters": {"target": 25}}
]
```

## LLM backend & vision

`neomind llm list` → match `capabilities.supports_multimodal` / `supports_tools` / `max_context`. Omit `--llm-backend` to use the active default. Vision agents need a multimodal backend (`supports_multimodal: true`):
- **Recommended (`structured` / `focused` + `--device-ids` or `--metrics`)**: bound camera images (URL or base64) are extracted automatically and sent directly to the multimodal backend — pass `--no-tools` (the default for `structured`) so `supports_tools: false` vision models like MiniCPM-V run cleanly without tool-calling prompts.
- **Open-ended (`free` + `supports_tools: true`)**: use a tool-capable multimodal backend when the agent needs shell/tool loops.
Overrides: **llm-management** skill.


## Command Reference

### Create Agent

```bash
neomind agent create \
  --name '<name>' --prompt '<task_description>' \
  [--schedule-type <event|interval|cron|manual>] [--schedule-config '<config>'] \
  [--event-filter '<json>'] [--timezone '<IANA>'] [--every <dur>] \
  [--execution-mode <focused|free|structured>] [--output-schema '<json>'] \
  [--notify '{"channels":["name"],"on":"failure|always|alert|judgment"}'] \
  [--no-tools] [--allowed-tools <list|all>] \
  [--llm-backend '<backend_id>'] \
  [--device-ids 'id1,id2'] [--metrics '<json>'] [--commands '<json>'] [--resources '<json>']
```

**Required**: `--name`, `--prompt`. Tools: `--no-tools` XOR `--allowed-tools` (`all` restores full set). Never `--no-tools` + judgment notify. Match `--llm-backend` via `llm list` capabilities.

### Control Agent

```bash
neomind agent control <ID> active    # Start (positional status)
neomind agent control <ID> paused    # Stop
```

### Invoke (One-shot Execution)

```bash
neomind agent invoke <ID> 'Analyze current temperature sensors'    # Positional input
```

### Get Details & Status

```bash
neomind agent get <ID>          # Full config + status
neomind agent list              # All agents
```

### Update Agent

```bash
neomind agent update <ID> --prompt 'New task'
neomind agent update <ID> --event-filter '{"sources":[{"type":"device","id":"<id>"}]}' --timezone 'Asia/Shanghai'
neomind agent update <ID> --llm-backend <available_backend>
neomind agent update <ID> --allowed-tools all   # reverse a prior --no-tools
neomind agent update <ID> --no-tools
```

### Monitor Executions

```bash
neomind agent executions <ID> --limit 10      # Execution history
neomind agent latest-execution <ID>           # Most recent execution
neomind agent conversation <ID> --limit 20    # Full message log
neomind agent memory <ID>                     # Execution journal + knowledge files
```

### Send Message

```bash
neomind agent send-message <ID> 'Focus on building A sensors'    # Positional message
neomind agent send-message <ID> 'Directive' --message-type instruction
```

## Workflows

### Interval-Based Device Monitoring Agent (Recommended: bound `focused`)

```bash
# 1. Bind real device IDs from `neomind device list` (single-pass, tools disabled by default)
neomind agent create \
  --name 'Battery Monitor' \
  --prompt 'Check bound device battery levels. Alert if battery drops below 20%.' \
  --every 5m \
  --device-ids '<real-device-id>' \
  --notify '{"channels":["IM"],"on":"alert"}'

# 2. Check results after a few minutes
neomind agent latest-execution <AGENT_ID>
```

### Cron-Based Global Report (Unbound cross-device / external-web only)

```bash
# Daily at 9:00 AM (use --execution-mode free ONLY when no specific device can be bound)
neomind agent create \
  --name 'Morning Report' \
  --prompt 'Summarize all device statuses. Count online/offline. Report anomalies from last 24 hours.' \
  --schedule-type cron \
  --schedule-config '0 9 * * *' \
  --timezone 'Asia/Shanghai' \
  --execution-mode free \
  --allowed-tools shell \
  --notify '{"channels":["IM"],"on":"always"}'
```

### On-Demand Analysis Agent

```bash
# Manual trigger — runs only when invoked
neomind agent create \
  --name 'Device Analyzer' \
  --prompt 'Analyze the bound device data and generate a detailed report.' \
  --schedule-type manual \
  --device-ids '<real-device-id>'

# Run whenever needed
neomind agent invoke <AGENT_ID> 'Analyze temperature trends'
```

### Event-Driven Agent (Triggered by Device Data)

Event agents execute automatically when device data arrives. Concrete devices in `--event-filter` automatically bind as inputs (still prefer passing `--device-ids` explicitly when combining multiple devices or metrics).

```bash
# Runs when bound device data arrives (single-pass, zero tool hallucination)
neomind agent create \
  --name 'Camera Safety Inspector' \
  --prompt 'Describe the image and flag fire or suspicious people.' \
  --schedule-type event \
  --device-ids '<camera-id>' \
  --event-filter '{"sources":[{"type":"device","id":"<camera-id>"}]}' \
  --output-schema '[{"name":"image_text","type":"text","description":"Image description","write_targets":[{"target":{"kind":"device","device_id":"<camera-id>"},"metric":"ai_image_text"}]},{"name":"risk_flag","type":"boolean","description":"True if fire or hazard detected","write_targets":[{"target":{"kind":"device","device_id":"<camera-id>"},"metric":"ai_alert_flag"}]}]' \
  --notify '{"channels":["IM"],"on":"alert"}'

# Runs only when specific devices report (with filter)
neomind agent create \
  --name 'Temp Guardian' \
  --prompt 'Analyze temperature readings. Alert if any sensor reports above 40°C.' \
  --schedule-type event \
  --device-ids sensor-001,sensor-002 \
  --event-filter '{"sources":[{"type":"device","id":"sensor-001"},{"type":"device","id":"sensor-002"}]}'

# Trigger on ANY device of a type (use "all" for id)
--event-filter '{"sources":[{"type":"device","id":"all"}]}'

# Trigger on a specific metric field
--event-filter '{"sources":[{"type":"device","id":"sensor-001","field":"temperature"}]}'

# Trigger on extension data
--event-filter '{"sources":[{"type":"extension","id":"weather"}]}'
```

**Whole device or one field:**
- **No `field`** = the agent listens to the WHOLE device. It runs once per uplink and receives that uplink as a whole: every metric the device reported in it, with images attached as images (not as text). Use this for camera and vision tasks ("watch this camera") and whenever the prompt needs more than one reading. You do not need to bind the device's metrics yourself.
- **With `field`** = the agent runs only when that metric is reported, and receives that metric's value plus whatever is bound with `--metrics` / `--resources`. Use it when the prompt is about one specific reading.
- After a run, `neomind agent latest-execution <AGENT_ID>` shows what the run was given (`input_summary`: metric count, attached image field, vision path, and skip reason). Check it when a new event agent's conclusions look unfounded.

**When to use event vs interval:**
- **Event**: React immediately when data arrives (real-time anomaly detection)
- **Interval**: Check periodically regardless of data flow (periodic reports, summaries)
- **Without `--event-filter`**: Event agents without a filter trigger on data from their bound resources (focused mode). Free-mode event agents without a filter will NOT trigger automatically.

### Focused Mode Agent (Bound to Specific Devices)

```bash
# Create agent that only has access to specific devices
neomind agent create \
  --name 'Sensor Monitor' \
  --prompt 'Monitor temperature and humidity sensors. Alert if any reading is abnormal.' \
  --every 5m \
  --execution-mode focused \
  --device-ids 'sensor-001,sensor-002,sensor-003'
```

### Debug Agent Issues

```bash
# 1. Check status, config warnings, and notification channel readiness
neomind agent get <ID>

# 2. Dry-run safely without side effects (verifies input_summary, tool calls, notify_preview & channel_readiness)
neomind agent test <ID>

# 3. See recent formal execution results (check status, duration, input_summary, error)
neomind agent latest-execution <ID>

# 4. If latest execution failed, check full conversation to see what happened
neomind agent conversation <ID> --limit 20

# 5. Check if LLM backend is available
neomind llm list
# If the configured model is not available, update:
neomind agent update <ID> --llm-backend <available_backend>

# 6. Check agent memory (execution journal + knowledge files)
neomind agent memory <ID>

# 7. If agent is stuck in a loop, pause and review
neomind agent control <ID> paused
neomind agent conversation <ID> --limit 50

# 8. After fixing, re-activate
neomind agent control <ID> active
```

### Full Lifecycle

```bash
neomind agent create --name 'Health Check' --prompt 'Check all devices' \
  --every 10m --execution-mode free
# ... agent starts immediately, check results ...
neomind agent invoke <ID> "run once now"
neomind agent latest-execution <ID>
neomind agent delete <ID>   # required when the user asked to remove it — do not leave leftovers
```

## Common Errors & Solutions

| Error | Cause | Solution |
|-------|-------|----------|
| "Agent not found" | Wrong ID | Run `neomind agent list` for valid IDs |
| Create fails | Missing `--name` or `--prompt` | Both are required flags |
| Agent not running on schedule | Status is `paused` or wrong schedule config | Run `agent get <ID>` to check status and schedule, then `agent control <ID> active` if paused |
| Control fails | Invalid status value | Only `active` and `paused` are valid |
| Focused mode error | No resources bound (default mode) | Add `--device-ids` / `--resources`, **or** `--execution-mode free` |
| `unexpected argument '--prompt'` on invoke | `--prompt` is create/update only | Pass run-local text positionally (`neomind agent invoke <ID> "your prompt"`) or via `--input` (`--data` for JSON) |
| Execution shows error | LLM or tool failure | Check `agent conversation <ID>` for details |
| Bad LLM responses | Wrong model/backend | Run `neomind llm list` for available backends, update with `agent update <ID> --llm-backend <backend>` |
