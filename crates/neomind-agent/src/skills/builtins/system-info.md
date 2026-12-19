---
id: system-info
summary: Read system diagnostics (resources, network, storage).
not_for: [changing configuration (settings-management)]
name: System Information & Infrastructure
aliases: [system]
description: Use when the user asks about system/infrastructure details — broker address/port, connection info, network, server IP, how to connect devices, ESP32/ESP8266, webhook URL, TLS/auth. Covers system info even without saying 'system' (e.g. '我的设备连哪里', 'broker 地址是多少'). Includes 系统信息/broker 地址/连接信息/网络/服务器/CPU/内存/磁盘/占用/性能/运行状态.
category: system
origin: builtin
priority: 88
token_budget: 4000
triggers:
  keywords: [system, 系统, system info, 系统信息, infrastructure, 基础设施, broker address, broker 地址, broker 端口, broker port, MQTT broker, mqtt broker 地址, esp32, esp8266, webhook url, webhook 地址, network, 网络, 网络信息, 当前网络, server ip, 服务器 IP, 服务器, cpu, CPU, 内存, 磁盘, 占用, 资源, 性能, 运行状态, 连接信息, connection info, tls, 认证, 端口, port, neomind system, 系统状态, 平台信息]
  tool_target:
    - tool: shell
      actions: [info]
anti_triggers:
  keywords: [device create, 创建设备, rule create, 创建规则, dashboard, 仪表盘, timezone, 时区, retention, 数据保留, connector create, 创建连接器]
---

# system-info

Use neomind system info for live platform/service information. Host identity facts may already be provided in the system prompt.
Inspect only resources needed for the question: status, health, versions, storage or logs. Use host shell commands when no platform command covers the question.
Report measurements with their time and source. Do not infer a healthy service merely from saved configuration or a running process.
Troubleshooting should collect evidence before changes; restart/delete/cleanup only within the user's requested scope. Load detailed diagnostic reference sections as needed.

## Detailed reference
Use skill(action="load", id="system-info", section="<exact returned title>") only for the needed detail. Section titles are returned with this overview.

<!-- SKILL_REFERENCE -->


# System Information & Infrastructure

`neomind system info` now includes a `host` section (OS, kernel, arch, hostname, CPU, RAM, uptime, LAN IP) — for "what device/system is this running on" questions, read that; do not guess. For anything deeper (disk usage, process list, kernel messages, interfaces), run OS commands matching the host OS via the shell tool: on Linux use `df -h`, `free -h`, `uptime`, `ip addr`, `ps aux | head -20`, `dmesg | tail -30`, `uname -a`; on macOS use `df -h`, `vm_stat`, `uptime`, `ifconfig`, `ps aux | head -20`, `sw_vers`, `uname -a`.

`neomind system info` returns the NeoMind system/infrastructure details a user needs when connecting devices or asking for broker/network/server info.

## CRITICAL Rules

1. **RUN `neomind system info` yourself and report its actual output — do NOT just tell the user to run it, and do NOT narrate steps.** When the user wants the broker address / port / network info (e.g. to connect an ESP32/edge device via MQTT), the answer is one command: `neomind system info`. Execute it and summarize the result.
2. **`neomind system info` is the source of truth for the ACTIVE broker/network — NOT `neomind connector list`.** `connector list` shows *external* broker subscriptions the user configured; it does NOT return the built-in broker address/port/network the user needs to connect a device. For "what's the broker address / how do I connect" → `neomind system info`.
3. **Use `neomind system info` — NOT raw OS commands** (`ipconfig`, `ip a`, `ifconfig`, `hostname`). OS commands do NOT know the NeoMind broker/webhook config and may be blocked by the sandbox.
4. **`neomind system info` returns**: MQTT broker address + port + protocol (`mqtt://` or `mqtts://`), TLS status, auth status + credentials, webhook URL (for HTTP devices), network info (server IP, WiFi SSID), aggregate resource counts (`resources.devices`), and device connection details (topics, payload formats).
5. **Ground device health in exact IDs**: when answering system or device health/status checks (*"is everything normal?"*, *"check device status"*), also run `neomind device list` to cite each device's exact `id` and online/offline status — `system info` returns aggregate counts only.
6. **The only subcommand under `neomind system` is `info`.** Application logs live at top-level `neomind logs`; timezone and data retention live under `neomind settings` (see the `settings-management` skill).

## Command Reference

### Show system info

```bash
neomind system info
```

Returns: MQTT broker (host/port/protocol), TLS status, auth status + credentials, webhook URL, network info (server IP, WiFi SSID), device connection topics/payload formats.

Use this whenever the user asks for: broker address, how to connect a device, server/network info, webhook URL, system status, or "what's the system setup".

### Query NeoMind application logs

```bash
neomind logs --level warn --tail 50
neomind logs --level error --tail 50 --since 1h
```

`neomind logs` is a top-level CLI command (not a subcommand of `system`, and not host `/var/log`).

### Query historical system & telemetry data

```bash
neomind data query --source system:host --metric cpu_usage --hours 24 --bucketed
neomind data query --source system:neomind --metric process_memory_mb --hours 24 --aggregate avg
neomind data query --source device:sensor1 --metric temperature --start 1700000000 --end 1700086400 --limit 100
```

Queries historical time-series or aggregates (`avg | min | max | sum | count`) across `system:host`, `system:neomind`, `device:<id>`, `extension:<id>`, `transform:<id>`, or `ai:<id>`.
