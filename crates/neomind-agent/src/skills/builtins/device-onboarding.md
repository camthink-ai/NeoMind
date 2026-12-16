---
id: device-onboarding
summary: Register devices, simulate/verify telemetry, send commands.
not_for: [reading current values (use the CLI directly), dashboard display (dashboard-management), threshold alerts (rule-management), external brokers (connector-management)]
name: Device Onboarding Guide
aliases: [device, onboarding]
description: Use when the user wants to onboard or configure an IoT device, simulate/backfill device telemetry into NeoMind, OR send a control command to a device (stop, start, set speed, alarm, reboot). Covers device provisioning, MQTT/Webhook/BLE adapters, endpoint/topic setup, and controlling devices — even if they don't explicitly say "device" or "control" (e.g. "shut down the pump", "把泵停掉", "set the fan speed", "停下来"). Also covers virtual/simulated devices — create a virtual device + custom type via `neomind device create --name <N> --adapter-type webhook --sample '<JSON>'`, backfill multi-point historical curves in ONE call with `neomind device write-metric <ID> --data '[{"timestamp":"-2h","temperature":21.5},{"timestamp":"-1h","temperature":22.5}]'` (timestamps accept `-6h`/`-30m`, ISO-8601, or Unix ms/s; device goes online immediately), or report through real transport via HTTP POST to `webhook_url` or MQTT publish to `telemetry_topic` ('建个虚拟设备', '模拟数据上报', '回填历史数据', '测试仪表板数据'). Includes 设备接入/连接/配置/控制/停机/调速/命令下发.
category: device
origin: builtin
priority: 90
token_budget: 12000
triggers:
  keywords: [设备接入, 接入, onboarding, 连接设备, connect device, MQTT, mqtt, webhook, http, HTTP, HTTP 推送, HTTP POST, push data over HTTP, 传感器, sensor, 设备配置, device setup, device connect, provision, 配置设备, device provisioning, 网关, gateway, 接入方式, 订阅, subscribe, auto-discovery, 自动发现, 控制, 命令, 停机, 停止, control, command, stop, shutdown, reboot, set speed, device control, 虚拟设备, virtual device, 模拟设备, simulated device, 模拟数据, simulated data, 模拟数据上报, 模拟上报, 数据上报, 上报数据, 历史数据, 回填历史数据, backfill telemetry, simulate telemetry, report data, mock device, 测试设备, test device, simulate]
  tool_target:
    - tool: system
      actions: [info]
    - tool: device
      actions: [create, list, get, types, control, drafts, webhook-url, update, delete, history, write-metric]
anti_triggers:
  keywords: [rule, 规则, agent, 代理, transform, 转换, external broker, remote broker, mqtt broker, connect broker, 外部 broker, 远程 mqtt]
---

# device-onboarding

**Conversational end-to-end onboarding chain** (prefer creating ad-hoc custom device types directly from the user's conversation or sample payload — built-in/cloud templates are only a subset; NEVER force an unrelated template like a camera onto a weather/sensor virtual device):
1. **Model the device type on the fly (or one-step with `device create --sample`)**: inspect `neomind device types list`; if no exact match exists, either run `neomind device create --name "<N>" --id <id> --adapter-type webhook --sample '<raw_json>'` to infer the custom type + register the device + get `webhook_url` in **one call**, or create the type explicitly via `neomind device types create --id <type_id> --name "<N>" --metric name:type:unit [--command cmd[:params]]` (or `--sample '<raw_json>'`). Refine anytime with `neomind device types update <type_id> --add-metric ... --add-command ...`.
2. **Bind transport & register device**:
   - **Virtual / HTTP Webhook** (inbound simulated/HTTP device → NeoMind): `neomind device create --name "<N>" --id <id> --adapter-type webhook --sample '<raw_json>'` (or `--device-type <type_id>` if the template exists; auto-returns `webhook_url` + `curl_example`; or `neomind device webhook-url <id>`). Never use `neomind push` (that is outbound) and never use `neomind device control` to push telemetry.
   - **Embedded MQTT**: `neomind system info` (broker URL/auth) → `neomind device create --name "<N>" --device-type <type_id> --adapter-type mqtt [--id <id>] [--topic <uplink_topic>] [--command-topic <downlink_topic>]`
   - **External MQTT Broker**: `neomind connector create ...` + `neomind connector test <conn_id>` → `neomind device create --name "<N>" --device-type <type_id> --adapter-type mqtt --connector <conn_id> --topic <uplink_topic>`
   - **Auto-discovered drafts**: `neomind device drafts list` → `neomind device drafts get <id>` / `analyze <id>` / `suggest-types <id>` → create/update custom type if needed → `neomind device drafts approve <id> --name "<N>" --type <type_id>`.
   - **Payload decoding / unit conversion**: if raw payloads need decoding or derived metrics, chain directly into `neomind transform create` + `neomind transform test-code`.
3. **Simulate / push & verify telemetry**: inspect `neomind device get <id>` first to reuse existing device IDs and metric field names. Backfill multi-point history curves directly into NeoMind in **one call** using `neomind device write-metric <id> --data '[{"timestamp":"-2h","temperature":21.5,"humidity":52},{"timestamp":"-1h","temperature":22.5,"humidity":55}]'` (timestamps accept `-6h`/`-30m`/`-2d`, ISO-8601, or Unix ms/s; pass one scalar value per metric at each point), or push a single reading `neomind device write-metric <id> --data '<raw_json>' [--timestamp -1h]`. To exercise real adapter ingestion instead of `write-metric`, HTTP POST to `neomind device webhook-url <id>` (webhook devices) or publish JSON to `telemetry_topic` from `neomind device get <id>` on the MQTT broker from `neomind system info` (MQTT devices). Verify arrival with `neomind device get <id>` / `neomind device history <id> --metric <m> --time-range 24h`. Note: `neomind push` exports data out of NeoMind, and `neomind transform` only computes passive derived metrics when telemetry arrives. If offline, report configuration and missing telemetry separately.
For control, inspect supported commands and parameters first (`neomind device get <id> --commands`). If a command takes NO parameters (e.g. `stop`, `reboot`, `calibrate`), run `neomind device control <ID> <CMD>` with NO `--param`/`--params` flags at all (never pass dummy `--param key=value`). Only when parameters are required, pass `{ "command": "neomind device control <ID> <CMD>", "params": {…} }` or `--param key=value`. Read delivery evidence: accepted is not physical completion.

## Commands
| Command | Purpose |
|---|---|
| `neomind device list` | List all devices (grouped by type) |
| `neomind device get <id> [--commands] [--metric <f>]` | Details: metadata + commands + metrics (`--commands` omits metrics for fast command discovery) |
| `neomind device create --name <N> [--device-type <TYPE>] [--sample '<JSON>'] [--id <id>] [--adapter-type <a>] [--topic <T>] [--connector <CID>]` | Create a device (pass `--sample '<JSON>'` to infer/auto-create missing custom type and populate `curl_example`; `--adapter-type webhook` for HTTP push) |
| `neomind device update <id> [--name <N>] [--topic <T>] [--connector <CID>]` | Update a device |
| `neomind device delete <id>` | Delete a device |
| `neomind device history <id>` | Telemetry history |
| `neomind device control <id> <COMMAND>` | Send a control command to a device |
| `neomind device types list [--full]` | List existing device-type templates (compact summary with `metric_fields` & `command_names` by default; `--full` for complete schema) |
| `neomind device types create --name <N> [--id <T>] [--metric name:type:unit] [--command cmd] [--sample '<JSON>']` | Create an ad-hoc custom device type from flags or raw JSON sample |
| `neomind device types update <type_id> [--add-metric ...] [--remove-metric ...] [--add-command ...]` | Incrementally evolve a custom device type |
| `neomind device write-metric <ID> --data '<JSON>' [--timestamp -1h]` / `--metric <METRIC> --value <VALUE> [--timestamp -1h]` | Push multi-point historical JSON array (`'[{"timestamp":"-2h","temp":21},{"timestamp":"-1h","temp":22}]'`) or single snapshot (`'{"temp":25,"humidity":60}'`) in one call; `--timestamp` accepts `-6h`/`-30m`, ISO-8601, or Unix ms/s and brings devices online immediately |
| `neomind device webhook-url <id>` | Get the webhook URL for a device |
| `neomind device drafts list` | List auto-discovered device drafts (`get` / `analyze` / `suggest-types` / `approve` / `reject`) |

## Detailed reference
Use skill(action="load", id="device-onboarding", section="<exact returned title>") only for the needed detail. Section titles are returned with this overview.

<!-- SKILL_REFERENCE -->


# Device Onboarding & Connection Guide

## Command Cheat-Sheet (run these via `shell`)

| Command | Purpose |
|---|---|
| `neomind device list` | List all devices (grouped by type) |
| `neomind device get <id> [--commands] [--metric <f>]` | Details: metadata + commands + metrics (`--commands` omits metrics for fast command discovery) |
| `neomind device create --name <N> [--device-type <TYPE>] [--sample '<JSON>'] [--id <id>] [--adapter-type <a>] [--topic <T>] [--connector <CID>]` | Create a device (pass `--sample '<JSON>'` to auto-register missing custom type and return `curl_example`) |
| `neomind device update <id>` | Update a device |
| `neomind device delete <id>` | Delete a device |
| `neomind device history <id>` | Telemetry history |
| `neomind device control <id> <COMMAND>` | Send a control command to a device |
| `neomind device types list [--full]` | List device-type templates (compact summary by default; `--full` for complete schema) |
| `neomind device write-metric <ID> --data '<JSON>' [--timestamp -1h]` / `--metric <METRIC> --value <VALUE> [--timestamp -1h]` | Push multi-point historical JSON array (`'[{"timestamp":"-2h","temp":21},{"timestamp":"-1h","temp":22}]'`) or single snapshot (`'{"temp":25,"humidity":60}'`) in one call; `--timestamp` accepts `-6h`/`-30m`, ISO-8601, or Unix ms/s and brings devices online immediately |
| `neomind device webhook-url <id>` | Get the webhook URL for a device |
| `neomind device drafts` | Manage auto-discovery drafts |

**When the user gives a device ID in their request (e.g. "create cam-office"), you MUST pass `--id <that-id>`** — never silently swap it for an auto-generated one. If you omit `--id`, the CLI auto-generates a random ID and the user's requested identifier is lost.

## Sending Control Commands

To send a command to a device (stop, set speed, alarm, reboot, ...):

1. **Always inspect first**: `neomind device get <id> --commands` (compact, omits metrics) or `neomind device get <id>` — its output lists the device's supported commands with `params_example` and `shell_example`. Do NOT guess a command name.
2. **Send with the correct argument order**: `neomind device control <id> <COMMAND>` — the device ID comes FIRST, the command name SECOND. (Common mistake: writing the command before the ID, or `device <command> <id>`. The subcommand is `control`, not the command name.)
3. Optional params — prefer shell `params: {…}` (or repeatable `--param key=value` / quoted `--params JSON` in terminal CLI). Numbers/booleans are auto-detected (`--param state=true --param speed=2`).
4. **Do NOT retry or call `clear` after `sent: true`**: MQTT broker dispatch returns `sent: true` with `device acknowledgment: none; physical effect unverified` — that is normal dispatched status, NOT a failure. Report dispatched once and stop unless the user explicitly asks to verify or resend.

Example:
```bash
neomind device get pump-A            # → shows stop / set_speed / calibrate
neomind device control pump-A stop   # → sends stop (ID first, command second)
neomind device control pump-A set_speed --param speed=2
```

If `device get` shows the command is NOT defined for the device's template, tell the user it isn't available — do not fabricate a success.

## Overview

NeoMind supports multiple ways to connect IoT devices. Before helping users, **always check current infrastructure**:

```bash
neomind system info
```

This returns:
- **MQTT broker address**, protocol (`mqtt://` or `mqtts://`), and connection status
- **TLS status** (`tls_enabled`), **auth status** (`auth_enabled`), and **credentials** if auth is enabled
- **Webhook URL** for HTTP-based devices
- **Network info** (server IP, WiFi SSID)
- **Device connection details** (topics, payload formats)

To see all configured external brokers and their connection status:

```bash
neomind connector list
```

To see all active MQTT topic subscriptions:

```bash
neomind connector subscriptions
```

---

## Connection Methods

### Method 1: MQTT (Recommended)

MQTT is the primary device connection protocol. NeoMind includes an **embedded MQTT broker** — no external broker needed.

**Broker Info** (from `neomind system info`):
- Address: `mqtt://<SERVER_IP>:1883` (or `mqtts://` if TLS enabled)
- Protocol: MQTT 3.1.1
- Authentication: check `auth_enabled` in system info output
- TLS: check `tls_enabled` in system info output
- Credentials: listed in `credentials` array if auth is enabled
- Auto-discovery enabled

> **IMPORTANT**: Always run `neomind system info` first to get the actual broker URL, TLS, auth status, and credentials. The values above are defaults and may differ on the user's system.

**How devices connect:**

1. Device connects to MQTT broker at `<SERVER_IP>:1883`
2. Device publishes data to **any topic**
3. NeoMind auto-discovers the device and creates a draft entry
4. User approves the device in "Pending Devices"

**MQTT Topic Format:**

Devices can publish to any topic. Common patterns:
```
devices/{device_id}/temperature
devices/{device_id}/humidity
sensors/{sensor_id}/{metric_name}
```

**MQTT Payload Format:**

Simple JSON:
```json
{"value": 23.5}
```

Or with metadata:
```json
{
  "temperature": 23.5,
  "humidity": 65.0,
  "timestamp": 1716200000
}
```

**Auto-Discovery:**

When a device publishes to any MQTT topic, NeoMind:
1. Detects the new data source
2. Analyzes the payload structure
3. Creates a **draft device** in "Pending Devices" tab
4. User can approve, rename, and configure the device

---

### Method 2: HTTP Webhook

For devices that support HTTP but not MQTT.

**Webhook URL** (from `neomind system info`):
```
POST http://<SERVER_IP>:9375/api/devices/{device_id}/webhook
```

**Payload Format:**
```json
{
  "timestamp": 1716200000,
  "quality": 1.0,
  "data": {
    "temperature": 23.5,
    "humidity": 65
  }
}
```

**Steps:**
1. Create a device first: `neomind device create --name <NAME> --device-type <TYPE> --adapter-type <ADAPTER>`
2. Use the returned device ID in the webhook URL
3. Device sends HTTP POST with data payload

---

### Method 3: Manual Registration

For devices that need manual setup:

```bash
# Step 1: Check available device types
neomind device types list

# Step 2: Create device with specific type and adapter
neomind device create --name <NAME> --device-type <TYPE> --adapter-type <ADAPTER>

# adapter_type options:
#   mqtt        - MQTT protocol (default, bidirectional: telemetry + commands)
#   webhook     - HTTP webhook (receive-only: devices push data via POST)

# If no matching device type exists, create one first:
neomind device types create --name 'My Sensor' --metrics '[{"name":"temperature","display_name":"Temperature","data_type":"Float","unit":"°C"}]'

# Step 3: Verify device was created
neomind device get <DEVICE_ID>
```

---

## Step-by-Step Onboarding Guide

### Scenario A: ESP32/Arduino with MQTT

**User wants to connect an ESP32 temperature sensor.**

1. **Check infrastructure:**
```bash
neomind system info
```
→ Note the MQTT broker URL (e.g., `mqtt://192.168.1.100:1883` or `mqtts://...`), TLS status, auth status, and credentials.

2. **Give the user the connection info:**
   - Broker: from `mqtt.broker_address` (e.g., `192.168.1.100:1883`)
   - Protocol: from `mqtt.broker_url` scheme (`mqtt://` or `mqtts://`)
   - Topic: any (e.g., `sensors/esp32-01/temperature`)
   - Auth: if `auth_enabled` is true, provide credentials from `mqtt.credentials` array
   - TLS: if `tls_enabled` is true, inform user that device needs to trust the CA cert

3. **Example Arduino code (plain MQTT, no TLS):**
```cpp
#include <WiFi.h>
#include <PubSubClient.h>

const char* ssid = "YOUR_WIFI";
const char* password = "YOUR_PASSWORD";
const char* mqtt_server = "192.168.1.100";  // from neomind system info
const int mqtt_port = 1883;

WiFiClient espClient;
PubSubClient client(espClient);

void setup() {
  WiFi.begin(ssid, password);
  client.setServer(mqtt_server, mqtt_port);
  // If auth is enabled, use: client.connect("esp32-sensor-01", "username", "password");
  client.connect("esp32-sensor-01");
}

void loop() {
  float temp = readTemperature();  // your sensor reading
  char msg[32];
  snprintf(msg, 32, "{\"value\": %.1f}", temp);
  client.publish("sensors/esp32-01/temperature", msg);
  delay(5000);
}
```

4. **Example Python code (with TLS + auth):**
```python
import ssl
import paho.mqtt.client as mqtt
import json, time

client = mqtt.Client("python-sensor-01")

# If TLS is enabled
# client.tls_set(ca_certs="ca-cert.pem")  # Download from system info → CA cert
# client.tls_insecure_set(False)

# If auth is enabled
# client.username_pw_set("username", "password")

client.connect("192.168.1.100", 1883)

while True:
    data = {"temperature": 25.3, "humidity": 60.5}
    client.publish("sensors/python-01/data", json.dumps(data))
    time.sleep(10)
```

4. **After device sends data, it appears as a draft.** Help user find and approve it:
```bash
# Check pending device drafts
neomind device drafts list

# View draft details (sample data, detected metrics)
neomind device drafts get <DRAFT_ID>

# Approve and register the device
neomind device drafts approve <DRAFT_ID> --name "ESP32 Sensor" --type temp_sensor

# Or reject if unrecognized
neomind device drafts reject <DRAFT_ID>
```

**Auto-discovery configuration:**
```bash
# View current settings
neomind device drafts config

# Turn auto-discovery on, keeping 5 sample readings per draft
neomind device drafts config --enabled true --max-samples 5

# Disable auto-discovery
neomind device drafts config --enabled false
```

---

### Scenario B: Python Script with MQTT

**User wants to send data from a Python application.**

Use the same connection info from `neomind system info`. See the Python example in Scenario A above for TLS + auth configuration.

---

### Scenario C: HTTP Webhook Device

**User has a system that can only send HTTP requests.**

1. Create the device in one step (pass `--sample '<JSON>'` to infer and register any missing custom type and get both `webhook_url` and a ready-to-run `curl_example`; or pass an existing `--device-type`):
```bash
neomind device create --name "Weather Station" --id weather-01 --adapter-type webhook --sample '{"temperature":23.5,"humidity":65}'
```

2. Need the URL again later? Run:
```bash
neomind device webhook-url weather-01
```

3. Push data to `POST http://<SERVER_IP>:9375/api/devices/{DEVICE_ID}/webhook` (or use `neomind device write-metric weather-01 --data '{"temperature":23.5,"humidity":65}'` to ingest in-process without needing `curl`):
```
Content-Type: application/json

{
  "data": {
    "temperature": 23.5,
    "humidity": 65
  }
}
```

4. External system POSTs to this URL (or NeoMind injects test readings directly via `device write-metric`).

---

### Scenario D: Existing / External MQTT Broker (EMQX, Mosquitto, Cloud MQTT)

**User already has an external MQTT broker and wants NeoMind to subscribe and onboard devices from it.**

```bash
# Step 1: Create external connector WITH comma-separated topic subscriptions
# (External broker subscriptions use --topics on connector create/update — NOT connector subscribe, which is embedded-broker only)
neomind connector create --name "Factory EMQX" --host 192.168.1.100 --port 1883 --topics "factory/#"
# For TLS + auth: add --tls=true --port 8883 --username <U> --password <P>

# Step 2: Verify real MQTT handshake (record <CONN_ID> from Step 1)
neomind connector test <CONN_ID>

# Step 3a (known schema): Create ad-hoc device type and bind device directly to this connector + uplink topic
neomind device types create --id custom_pump --name "Pump" --metric temp_c:float:°C --command stop
neomind device create --name "Pump 1" --device-type custom_pump --adapter-type mqtt --connector <CONN_ID> --topic "factory/pump-1/up"

# Step 3b (unknown payload): Let auto-discovery capture drafts, analyze payload, then approve
neomind device drafts list
neomind device drafts analyze <DRAFT_ID>
neomind device drafts approve <DRAFT_ID> --name "Pump 1" --type custom_pump
```

---

### Scenario F: Non-MQTT & Non-Webhook Protocols (Modbus, OPC-UA, BACnet, Serial/RS485, HTTP Polling, BLE, RTSP, Custom TCP/UDP)

`device create --adapter-type` natively supports `mqtt` and `webhook` ONLY — NEVER invent unsupported values like `--adapter-type modbus` or `--adapter-type serial`. Follow this **4-tier decision ladder** from lowest to highest effort:

1. **Tier 1 — Reuse an Extension (zero code)**:
   First check installed & marketplace protocol/integration extensions (Home Assistant, RTSP/ONVIF cameras, cloud APIs, industrial adapters):
   ```bash
   neomind extension list
   neomind extension market-list <protocol-or-vendor-keyword>
   ```
   If a matching extension exists, install (`neomind extension market-install <id>`) and configure (`neomind extension config <id> --set '...'`). Its metrics flow natively into rules, dashboards, and agents.
2. **Tier 2 — Edge Gateway + Transform (standard industrial path)**:
   If the site has a gateway (ChirpStack/TTN LoRaWAN, Zigbee2MQTT, Node-RED, Modbus-to-MQTT DTU), point the gateway at NeoMind's embedded/external MQTT broker or a device Webhook URL. When raw payloads are hex-encoded or deeply nested, chain `neomind transform create` + `neomind transform test-code` to decode/scale into clean metrics on an ad-hoc custom device type.
3. **Tier 3 — Ad-hoc Local Bridge Script (fastest zero-extension path)**:
   When no extension or gateway exists but the host can reach the device over LAN/USB (Modbus TCP/RTU, HTTP REST polling, RS485 serial, BLE, custom TCP/UDP):
   - Create an ad-hoc device type (`neomind device types create ...`) and an inbound webhook device (`neomind device create --adapter-type webhook ...`, which returns the ingest URL).
   - Provide a minimal, runnable Python bridge script (e.g., `pymodbus` / `requests` / `pyserial`) that polls/reads the device and POSTs JSON into that Webhook URL (or publishes to the embedded MQTT broker).
4. **Tier 4 — Managed Native Extension (long-term production / bidirectional control)**:
   When the protocol needs long-lived process supervision, health/logs, UI configuration, multi-device reuse, or bidirectional command dispatch, switch to the `extension-development` skill:
   `neomind extension create <id> --extension-type data-source` (or `hybrid`) → implement → `neomind extension build` → `validate` → `install`.

---

### Scenario E: Virtual / Simulated Device (test data source)

**User wants a fake device that produces data** ('建个虚拟设备', '模拟数据源', 'create a virtual device', 'simulate reporting', 'curl到设备'). NEVER force an unrelated template like a camera onto a weather/sensor virtual device.

1. **Create the virtual device + custom type in ONE step** with `--adapter-type webhook --sample '<JSON>'` (automatically registers the inferred custom type when missing, binds the webhook adapter, and returns `webhook_url` + `curl_example`; or pass `--device-type <TYPE>` if an exact template already exists in `neomind device types list`):
```bash
neomind device create --name "Virtual Weather" --id virtual-weather-01 --adapter-type webhook --sample '{"temperature":23.5,"humidity":60}'
```

2. **Feed it multi-field data in ONE call with `write-metric --data` — THE tool for simulation (including historical backfill with `--timestamp <unix_ms>`).** No broker, no physical connection, no `curl`, and NO `device control` / `neomind push` / `neomind transform` needed; each batch write lands in telemetry, fires rules/dashboards/data-push, and marks the device online immediately:
```bash
neomind device write-metric virtual-weather-01 --data '{"temperature":23.5,"humidity":60}'
# Backfill historical points for 24h dashboard curves (timestamp in Unix milliseconds):
neomind device write-metric virtual-weather-01 --data '{"temperature":22.8,"humidity":62}' --timestamp 1700000000000
# Or single metric:
neomind device write-metric virtual-weather-01 --metric temperature --value 23.5
```
`write-metric` accepts ANY metric name (not limited to the type's template). Verify: `neomind device get virtual-weather-01` (`status`/`last_seen` + latest values) and `neomind device history virtual-weather-01 --metric temperature --time-range 24h`.

> ⚠️ Never use `neomind device control`, `neomind push` (outbound export), `neomind transform` (passive derived metrics), or bridge downlink tools to simulate or backfill device telemetry — `device write-metric` is the direct ingestion tool. For `webhook`-adapter devices, an external HTTP `curl -X POST .../api/devices/<ID>/webhook -d '{"data":{...}}'` works too.

---

## Common Questions & Answers

### "What's the MQTT broker address?"
Run `neomind system info` and check `mqtt.broker_address` and `mqtt.broker_url`. The URL includes the protocol scheme (`mqtt://` or `mqtts://`).

### "Do I need to install an MQTT broker?"
No. NeoMind includes an embedded MQTT broker. Devices can connect directly.

### "Does MQTT require authentication?"
Check `neomind system info` → `mqtt.auth_enabled`. If true, use the credentials from `mqtt.credentials` array. If false, anonymous connections are accepted.

### "Is TLS enabled?"
Check `neomind system info` → `mqtt.tls_enabled`. If true, use `mqtts://` scheme and ensure the device trusts the CA cert. If `tls_ca_available` is true, the CA cert can be downloaded from the web UI (Settings → MQTT Broker).

### "How do I know if my device is connected?"
```bash
neomind system info    # Check mqtt.connected and mqtt.devices_connected
neomind device list    # See all registered devices
neomind device get <ID>  # Check latest data from a device
```

### "My device sends data but it doesn't appear"
1. Check MQTT broker is connected: `neomind system info` → `mqtt.connected`
2. Check the device is publishing to the correct broker IP
3. Check network connectivity (same WiFi/LAN)
4. The device may appear in "Pending Devices" — check the Web UI

### "Can I use a custom MQTT topic?"
Yes! Any topic works. NeoMind auto-discovers data from any topic.

### "How do I send commands to a device?"
```bash
neomind device control <ID> <command> --param key=value
```
Commands are sent via MQTT to `{device_topic}/command` or `{device_topic}/downlink`.

### "What about Modbus/OPC-UA/BACnet/Serial/BLE/HTTP-polling/RTSP devices?"
Follow **Scenario F (4-tier protocol ladder)** above: (1) check `neomind extension list` / `extension market-list <keyword>`, (2) bridge via gateway + `neomind transform` if hex/nested, (3) create an ad-hoc device type + webhook device and run a minimal local Python bridge script, or (4) package as a managed `extension` (`extension-development` skill) for long-term/bidirectional production use. Never invent unsupported `--adapter-type` values.

---

## Quick Reference Card

| Item | Value |
|------|-------|
| MQTT Broker | `<SERVER_IP>:1883` (embedded, check `neomind system info` for actual) |
| MQTT Protocol | MQTT 3.1.1, `mqtt://` or `mqtts://` (check `tls_enabled`) |
| MQTT Auth | Check `auth_enabled` in system info, credentials in `credentials` array |
| Auto-Discovery | Enabled (`neomind/discovery/#`) |
| External Brokers | `neomind connector list` to see all |
| Webhook URL | `POST http://<SERVER_IP>:9375/api/devices/{device_id}/webhook` |
| API Base | `http://<SERVER_IP>:9375/api` |
| Check System | `neomind system info` |

## Device Management Commands

| Command | Description |
|---------|-------------|
| `neomind device list` | List all devices |
| `neomind device get <ID>` | Get device details |
| `neomind device create --name <NAME> [--device-type <T>] [--sample '<JSON>'] [--adapter-type <A>]` | Create device (auto-registers missing type with `--sample`) |
| `neomind device update <ID> [--name <N>] [--config '<JSON>']` | Update device |
| `neomind device delete <ID>` | Delete device |
| `neomind device get <ID> [--commands] [--metric <M>]` | Get device details (commands + metrics; `--commands` omits metrics) |
| `neomind device history <ID> [--metric <M>] [--time-range <R>]` | Telemetry history |
| `neomind device control <ID> <CMD> [--param k=v]... [--params '<JSON>']` | Send command |
| `neomind device write-metric <ID> --data '<JSON>'` / `--metric <M> --value <V>` | Push batch or single telemetry point (marks device online) |
| `neomind device types list [--full]` | List device types (compact summary by default; `--full` for complete schema) |
| `neomind device types create --name <N> [--metric name:type:unit] [--sample '<JSON>'] [--metrics '<JSON>']` | Create device type |
| `neomind device types get <ID>` | Get device type details |
| `neomind device webhook-url <ID>` | Get webhook push URL |
| `neomind device drafts list` | List pending device drafts |
| `neomind device drafts get <ID>` | View draft details and sample data |
| `neomind device drafts approve <ID> --name <N> --type <T>` | Approve and register draft |
| `neomind device drafts reject <ID>` | Reject and discard draft |
| `neomind device drafts config [--enabled=true\|false] [--max-samples <N>]` | View/configure auto-discovery |

## Connector Management

| Command | Description |
|---------|-------------|
| `neomind connector list` | List all MQTT connectors |
| `neomind connector create --name <N> --host <H> [--port <P>]` | Add external connector |
| `neomind connector get <ID>` | Get connector details |
| `neomind connector test <ID>` | Test connector connection |
| `neomind connector subscriptions` | List active subscriptions |

## Webhook Complete Flow

1. **Get webhook URL from system info:**
```bash
neomind system info
# Note the webhook URL: http://<SERVER_IP>:9375/api/devices/{device_id}/webhook
```

2. **Create the device in one step (returns `webhook_url` + `curl_example` directly):**
```bash
neomind device create --name 'Weather Station' --adapter-type webhook --sample '{"temperature": 23.5, "humidity": 65}'
# Or if device type already exists:
neomind device create --name 'Weather Station' --device-type weather_station --adapter-type webhook
```

3. **Send data via HTTP webhook POST or directly in-process via `write-metric --data`:**
```bash
curl -X POST http://<SERVER_IP>:9375/api/devices/<DEVICE_ID>/webhook \
  -H 'Content-Type: application/json' \
  -d '{"data": {"temperature": 23.5, "humidity": 65}}'

# Or simulate/push immediately without curl:
neomind device write-metric <DEVICE_ID> --data '{"temperature": 23.5, "humidity": 65}'
```

---

## Common Errors & Solutions

- **"MQTT broker not connected"**: The server may not be running. Check with `neomind system info`. If `mqtt.connected` is false, restart the server.
- **"Device not appearing after sending data"**: Verify the device is sending to the correct broker IP/port. Check network connectivity. Run `neomind device list` to see registered devices.
- **"Connection refused"**: Check if the server is running and the port (1883 for MQTT, 9375 for HTTP) is accessible. Firewall may be blocking the port.
- **"Auth failed / Not authorized"**: Auth is enabled on the broker. Run `neomind system info` to get valid credentials from `mqtt.credentials`, then configure the device with username/password.
- **"TLS handshake failed"**: TLS is enabled on the broker (port uses `mqtts://`). The device must be configured to use TLS and trust the CA certificate. The CA cert can be downloaded from the web UI.
- **"Received corrupt message"**: Device is connecting with plain TCP to a TLS-enabled port. Switch to `mqtts://` or configure TLS on the device side.
- **"Webhook returns 404"**: The device must be created first via `neomind device create` before sending webhook data. Use the exact device ID from the create response.
- **"Data not updating"**: Run `neomind device get <ID>` to check latest readings. If stale, verify the device is still publishing. Check `neomind system info` for MQTT connection status.
- **"Device sent data but not in device list"**: New devices appear as drafts. Run `neomind device drafts list` to find pending devices, then `neomind device drafts approve <ID>` to register.
- **"Too many unknown devices appearing"**: Adjust auto-discovery settings with `neomind device drafts config --max-samples 5` or disable with `--enabled false`.
