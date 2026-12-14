---
id: connector-management
summary: Configure and diagnose external broker connections.
not_for: [registering devices onto a broker (device-onboarding)]
name: Connector Management & MQTT Configuration
aliases: [connector, broker]
description: Use when the user wants to configure external MQTT brokers or connectors — adding/removing external brokers, subscriptions, testing connections, remote/cloud brokers. Covers connector create/list/update/enable/disable/test/subscriptions even without saying 'connector' (e.g. '连到远程 MQTT', '订阅一个外部主题'). Includes 连接器/外部 broker/远程 MQTT/订阅. NOT notification channels — use message-management for those.
category: connector
origin: builtin
priority: 80
token_budget: 8000
triggers:
  keywords: [connector, 连接器, MQTT, broker, 代理, 订阅, subscribe, topic, 主题, webhook, 外部, external, broker, 远程, remote, 订阅主题, connector create, connector test, subscription, connect broker, mqtt broker, broker connection, broker 配置, 连接 broker, MQTT broker 连接]
  tool_target:
    - tool: connector
      actions: [list, get, create, update, delete, test, subscriptions, subscribe, unsubscribe]
anti_triggers:
  keywords: [dashboard, 仪表盘, agent, 代理, extension develop, 扩展开发, rule, 规则]
---

# connector-management

Connectors are for EXTERNAL/remote MQTT brokers only — NeoMind has an embedded MQTT broker, so onboarding/creating a device does NOT require a connector (load `device-onboarding` and use `neomind system info` + `neomind device create`).
Inspect existing connectors before creating duplicates. Configure the specified host/port/TLS/auth, enable when requested, and test the connection. A saved connector is not a live session or accepted subscription.
Keep discovery permissive: shared topics and JSON identity fields are normal. Do not add topic-name restrictions. Subscription rejection/timeout requires a visible retry path.
Use subscription commands for requested topic changes. Read back configuration and verify actual connection/subscription state; preserve unrelated settings and credentials.
Load TLS, subscription, or recovery reference sections for detailed flags.

## Commands
| Command | Purpose |
|---|---|
| `neomind connector list` | List all data connectors |
| `neomind connector get <id>` | Connector details + connection status |
| `neomind connector create` | Create a new data connector |
| `neomind connector update <id>` | Update connector configuration |
| `neomind connector delete <id>` | Delete a connector |
| `neomind connector enable <id>` | Enable a connector |
| `neomind connector disable <id>` | Disable a connector |
| `neomind connector test <id>` | Test connectivity (real MQTT handshake) |
| `neomind connector subscriptions` | List MQTT topic subscriptions |
| `neomind connector subscribe --topic <TOPIC> [--qos 0-2]` | Subscribe to a custom MQTT topic (⚠️ `--topic` is a flag, not positional) |
| `neomind connector unsubscribe --topic <TOPIC>` | Unsubscribe from a topic |

## Detailed reference
Use skill(action="load", id="connector-management", section="<exact returned title>") only for the needed detail. Section titles are returned with this overview.

<!-- SKILL_REFERENCE -->


# Connector Management & MQTT Configuration

Connectors receive data from external MQTT brokers into NeoMind. `connector create` supports `mqtt` only. A webhook/MQTT data push target forwards data OUT of NeoMind: use `data-push-management` and `neomind push`. Message/alert notification channels use `message-management` and `neomind message`. Choose by the requested purpose and direction, not the transport word alone.

## Command Cheat-Sheet (run these via `shell`)

Always RUN the command yourself and report the real output.

| Command | Purpose |
|---|---|
| `neomind connector list` | List all data connectors |
| `neomind connector get <id>` | Connector details + connection status |
| `neomind connector create` | Create a new data connector |
| `neomind connector update <id>` | Update connector configuration |
| `neomind connector delete <id>` | Delete a connector |
| `neomind connector enable <id>` | Enable a connector |
| `neomind connector disable <id>` | Disable a connector |
| `neomind connector test <id>` | Test connectivity (real MQTT handshake) |
| `neomind connector subscriptions` | List MQTT topic subscriptions |
| `neomind connector subscribe --topic <TOPIC> [--qos 0-2]` | Subscribe to a custom MQTT topic (⚠️ `--topic` is a flag, not positional) |
| `neomind connector unsubscribe --topic <TOPIC>` | Unsubscribe from a topic |

Connectors link NeoMind to external MQTT brokers and data sources. They allow subscribing to topics and bridging data from remote systems.

## CRITICAL Rules

1. **Connectors are for EXTERNAL/remote brokers the user configures** — NOT for the built-in broker. If the user wants the **active broker address / port / network info** (e.g. to connect a device like ESP32 to NeoMind), run `neomind system info` (see `system-info` skill) — do NOT run `connector list` or OS commands (`ipconfig`/`ip a`) for that.
2. **Always test connection after creating** — use `connector test <ID>`
3. **Default port is 1883** (non-TLS) or 8883 (TLS)
4. **`broker` is a deprecated alias** — use `connector` instead
5. **Topics are comma-separated** — e.g., `--topics "sensors/temp,sensors/humidity"`

## Command Reference

### Create Connector

```bash
neomind connector create --name <NAME> --host <HOST> [--port <PORT>] [options]
```

| Flag | Required | Default | Description |
|------|----------|---------|-------------|
| `--name` | Yes | — | Connector display name |
| `--host` | Yes | — | Broker hostname or IP |
| `--port` | No | 1883 | Broker port |
| `--connector-type` | No | mqtt | Connector type (mqtt only) |
| `--tls` | No | false | Enable TLS (flag, no value) |
| `--username` | No | — | Auth username |
| `--password` | No | — | Auth password |
| `--topics` | No | — | Comma-separated topics to auto-subscribe |

### List & Get

```bash
neomind connector list                     # List all connectors
neomind connector get <ID>                 # Get connector details
```

### Test Connection

```bash
neomind connector test <ID>                # Test if connection works
```

### Update & Delete

```bash
neomind connector update <ID> [--host <H>] [--port <P>]  # Update connector
neomind connector delete <ID>                              # Delete connector
```

Update flags: `--name`, `--host`, `--port`, `--tls=true|false`, `--username`, `--password`, `--topics`, `--disable=true|false`

### Enable / Disable (unified form, preferred over `update --disable`)

```bash
neomind connector enable <ID>     # Re-enable a disabled connector
neomind connector disable <ID>    # Stop connection without deleting
```

### Subscription Management

```bash
neomind connector subscriptions            # List all MQTT subscriptions
neomind connector subscribe --topic <TOPIC> [--qos <0|1|2>]   # Subscribe
neomind connector unsubscribe --topic <TOPIC>                  # Unsubscribe
```

## Workflow Examples

### Connect to Remote MQTT Broker & Subscribe Topics

> **Important distinction:**
> - **External broker topic subscriptions** are configured via `--topics "a/#,b/+"` on `connector create` or `connector update <ID> --topics "..."`.
> - `connector subscribe --topic <T>` / `unsubscribe` ONLY manages custom subscriptions on the **embedded** broker, not on an external connector.

```bash
# Step 1: Create external connector WITH its topic subscriptions
neomind connector create --name 'Factory Broker' \
  --host 192.168.1.100 \
  --port 1883 \
  --topics 'factory/sensors/#,factory/pumps/+'

# Step 2: Test connectivity (real MQTT handshake; record <CONN_ID> from Step 1)
neomind connector test <CONN_ID>

# Step 3 (optional): Update subscribed topics on this external connector later
neomind connector update <CONN_ID> --topics 'factory/sensors/#,factory/pumps/+,factory/hvac/#'

# Step 4 (device binding): Bind a device explicitly to this external connector & uplink topic
# (or wait for auto-discovery drafts via `neomind device drafts list`)
neomind device create --name 'Line 1 Pump' --device-type smart_pump \
  --adapter-type mqtt --connector <CONN_ID> --topic 'factory/pumps/pump-1/up'
```

### Secure TLS Connection

```bash
neomind connector create --name 'Cloud Broker' \
  --host broker.example.com \
  --port 8883 \
  --tls=true \
  --username myuser \
  --password mypass \
  --topics "devices/telemetry,devices/status"
```

### Subscribe to Specific Topics

```bash
# List current subscriptions
neomind connector subscriptions

# Subscribe to a topic
neomind connector subscribe --topic 'home/temperature' --qos 1

# Unsubscribe
neomind connector unsubscribe --topic 'home/temperature'
```

### Update Connector Settings

```bash
# Change host/port
neomind connector update <ID> --host new-broker.local --port 1883

# Disable connector (preferred unified form)
neomind connector disable <ID>

# Re-enable
neomind connector enable <ID>
```

## Common Errors & Solutions

| Error | Cause | Solution |
|-------|-------|----------|
| "Connection refused" | Wrong host/port or broker offline | Verify broker is running and port is correct |
| "Connection timeout" | Firewall or network issue | Check network connectivity, try `ping <host>` |
| "Auth failed" | Wrong username/password | Verify credentials with `connector update <ID> --username --password` |
| "TLS handshake failed" | TLS on non-TLS port | Remove `--tls` flag or use correct TLS port (usually 8883) |
| Topics not receiving data | Not subscribed | Run `connector subscriptions` to check, then `connector subscribe --topic <T>` |
| "Connector not found" | Wrong ID | Run `connector list` for valid IDs |
