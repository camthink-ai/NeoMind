---
id: settings-management
summary: Read and change system settings.
not_for: [LLM backend configuration (llm-management)]
name: System Settings (Timezone & Data Retention)
aliases: [settings]
description: Use when the user wants to change system settings — timezone, data retention, cleanup policies. Covers settings timezone/retention/cleanup even without saying 'settings' (e.g. '把时区改成上海', '数据保留30天'). Includes 设置/时区/数据保留/清理.
category: settings
origin: builtin
priority: 75
token_budget: 5000
triggers:
  keywords: [settings, 设置, timezone, 时区, set-timezone, 设置时区, timezones, 时区列表, retention, 数据保留, 保留期, set-retention, cleanup, 清理, data cleanup, 数据清理, neomind settings]
  tool_target:
    - tool: shell
      actions: [timezone, set-timezone, timezones, retention, set-retention, cleanup]
anti_triggers:
  keywords: [device create, 创建设备, rule create, 创建规则, dashboard, 仪表盘, system info, broker 地址]
---

# settings-management

Read the relevant current settings before changing them. Update only requested fields; preserve unrelated settings and secrets.
Validate units, ranges and timezone requirements using CLI help/schema. Read back the persisted value and distinguish settings requiring restart from immediately effective ones.
Do not expose credentials in replies or generated files. Load the relevant settings reference section for exact flags.

## Detailed reference
Use skill(action="load", id="settings-management", section="<exact returned title>") only for the needed detail. Section titles are returned with this overview.

<!-- SKILL_REFERENCE -->


# System Settings: Timezone & Data Retention

`neomind settings` manages the global timezone and telemetry data retention.

## CRITICAL Rules

1. **Timezone + retention live under `neomind settings`, NOT `neomind system`.** `neomind system set-timezone` / `neomind system retention` do NOT exist — use `neomind settings set-timezone` / `neomind settings retention`.
2. **Timezone values are IANA format** — e.g. `Asia/Shanghai`, `America/New_York`, `Europe/London`. List valid ones with `neomind settings timezones`.
3. **Retention is configured in hours** controlling how long telemetry data is kept (`--system-metrics-retention 0` disables TSDB writes for `system:*` while keeping real-time EventBus/system rules active).

## Command Reference

| Command | Purpose |
|---|---|
| `neomind settings timezone` | Get the current global timezone |
| `neomind settings set-timezone <IANA>` | Set the timezone, e.g. `neomind settings set-timezone Asia/Shanghai` |
| `neomind settings timezones` | List available timezones |
| `neomind settings retention` | Get data retention configuration |
| `neomind settings set-retention --enabled --interval-hours <h> --default-retention <hours> [--system-metrics-retention <hours>]` | Update retention (0 disables `system:*` historical writes only; real-time system rules stay active) |
| `neomind settings cleanup` | Trigger a manual data cleanup now |

### Examples

```bash
neomind settings set-timezone Asia/Shanghai
neomind settings timezones
neomind settings retention
neomind settings set-retention --enabled --interval-hours 1 --default-retention 30
neomind settings set-retention --enabled --interval-hours 1 --system-metrics-retention 0
neomind settings cleanup
```
