---
id: host-ops
summary: AI Box / Linux host & network shell ops.
not_for: [registering or onboarding sensors/devices (use device-onboarding), pure MQTT broker URL lookup when no fault is reported (use system-info), rule/dashboard CLI CRUD]
name: Edge Host & AI Box Operations
aliases: [aibox, host, netops, linux]
description: Use proactively whenever the customer reports AI Box / edge gateway network faults, drops offline, or unreachable links, asks for host OS / hardware / NIC / IP / USB / serial details when CLI inventory is empty, or needs OS network/DNS/service edits via shell (e.g. '网络有问题', '连不上网', '掉线了', '查硬件/串口/网口信息', '改静态 IP / DNS', 'host network troubleshoot'). Extend cleanly from CLI checks to OS shell diagnostics (Linux: `ip addr`/`nmcli`/`ss`/`systemctl`/`journalctl`/`lsusb`/`/dev/video*`; macOS: `ifconfig`/`netstat`/`scutil`/`lsof`/`vm_stat`/`system_profiler`) instead of giving up on empty queries. Follow inspect -> backup -> apply -> verify hygiene, requiring confirmation before high-risk remote-lockout or destructive resets (`reboot`, `shutdown`, `iptables -F`, `ufw reset`, dropping the active default route or `sshd`).
category: general
origin: builtin
priority: 75
token_budget: 4000
triggers:
  keywords: [ai box, aibox, 边缘盒子, 网关运维, 主机运维, 宿主机, host ops, linux, 网络有问题, 连不上网, 无法连接, 主机离线, 盒子离线, 盒子掉线, offline troubleshoot, host offline, gateway offline, 离线排查, 收不到数据, 拉不到流, 没网, 断网, 排查网络, 网络故障, 硬件信息, 串口, /dev/video, v4l2, lsusb, usb camera, usb 串口, 盒子 ip, 网口, eth0, wlan0, wwan0, nmcli, netplan, ip addr, ip route, 静态ip, 静态 ip, 改网络, 改 dns, ss -tulpn, ping -c, network ping, traceroute, dns, resolvectl, iptables, ufw, nft, systemctl, journalctl, dmesg, docker, 端口占用, 磁盘满, 内存泄漏, 服务挂了, unreachable, hardware info, serial port, static ip, change dns, host troubleshoot, network troubleshoot]
anti_triggers:
  keywords: [device create, 创建设备, onboard, 接入传感器, connect my sensor, register device, rule create, 创建规则, dashboard, 仪表盘]
---

# host-ops

Maintain **proactive operational awareness** whenever a user reports network trouble, missing host/hardware info, or asks to change box/network settings:
1. **Check Host OS & LAN Discovery**: before running Linux-only tools (`ip`, `ss`, `nmcli`), verify host OS (`uname -s` or check `Darwin` vs `Linux` in environment). When the user refers to a registered IoT/edge device (displays, cameras, sensors, actuators), run standalone `neomind device list` FIRST instead of probing host filesystems (`ls /`, `find /`); use host OS network tools (`ifconfig`/`ip addr`, `arp -a`, `netstat -rn`/`ip route`, `ping`) only for LAN host/network scanning.
2. **Network & Fault Triage (Cross-Layer)**: if an AI Box or upstream link fails or drops offline, combine system listener checks (`neomind system info`) with live OS shell inspection (`ip -br link`, `ip -br addr`, `ip route`, `resolvectl status` / `cat /etc/resolv.conf`, `ping -c 2`, `ss -tulpn`, `systemctl status`, `journalctl -n 50 --no-pager`, `docker ps`; on macOS use `ifconfig`, `netstat -rn`, `scutil --dns`, `dig`/`dscacheutil`, `lsof`, `ping -c 2 -t 3` since BSD `-W` is ms).
3. **Host & Hardware Discovery Fallback**: if CLI inventory is empty or lacks low-level OS/hardware details (e.g., local IP, NIC speed, attached USB/camera/serial interfaces `/dev/video*`, `/dev/ttyUSB*`), **do not stop at "not found"** — proactively inspect the host OS (`uname -a`, `ip -br addr` or `ifconfig`, `nmcli dev status`, `lsusb` or `system_profiler SPUSBDataType`, `ls /dev/video* /dev/ttyUSB* /dev/ttyACM* 2>/dev/null`, `df -h`, `free -h` or `vm_stat`, `ps aux`).
4. **Safe Configuration Changes (Inspect -> Backup -> Apply -> Verify)**: carry out safe DNS/service adjustments directly when clear — inspect active config/state first, create a backup copy (e.g. `cp file file.bak`) or use reversible rollout (`netplan try` / targeted `nmcli`), apply the change, and immediately verify connectivity/service health. Confirm with the user before high-risk remote-lockout or destructive actions (`reboot`, `shutdown`, `poweroff`, `iptables -F`, `ufw reset`, removing the active default route/management IP, or stopping `sshd`/`NetworkManager`).
5. If the user asks for conceptual design/architecture or explicitly requests answering without running commands, answer directly without calling tools.

## Detailed reference
Use skill(action="load", id="host-ops", section="<exact returned title>") only for the needed detail.

<!-- SKILL_REFERENCE -->

# Edge Host & AI Box Operations

## Scenario 1: Network & Offline Triage (Platform + Host)

When a user says *"the network has issues"*, *"a node dropped offline"*, or *"telemetry stopped arriving"*:
- Check NeoMind listeners & state first if relevant (`neomind system info`, `neomind device list`, `neomind connector list`).
- Immediately inspect host networking & services via `shell` so you isolate whether the fault is physical link, IP/route, DNS, firewall, port conflict, or service crash:

| Layer | Purpose | Linux (AI Box) Commands | Portable / macOS Safe Read-Only |
|---|---|---|---|
| L1 Link | NIC up/carrier/duplex | `ip -br link`, `ethtool eth0` | `ifconfig`, `networksetup -listallhardwareports` |
| L2 IP & Route | Addresses, default gateway, metric | `ip -br addr`, `ip route show`, `nmcli dev status` | `ifconfig`, `netstat -rn` |
| L3 DNS & Reach | Nameservers, gateway/internet ping, HTTP | `resolvectl status` / `cat /etc/resolv.conf`, `ping -c 2 <gw>`, `curl -I --max-time 5 <url>` | `scutil --dns`, `dig <host>`, `ping -c 2 -t 3 <gw>` (BSD `-W` is ms) |
| L4 Ports & FW | Listening ports & firewall rules | `ss -tulpn`, `iptables -S` / `ufw status` | `lsof -i -P -n` |
| L5 Services & Sys | Service state, recent logs, disk/RAM/containers | `systemctl status <svc> --no-pager`, `journalctl -u <svc> -n 50 --no-pager`, `df -h`, `free -h`, `ps aux`, `docker ps -a` | `df -h`, `vm_stat`, `ps aux`, `uptime` |

## Scenario 2: Host / Hardware Discovery Fallback (When Inventory Lookup Returns Empty)

If `neomind device list` returns `0` entries or lacks low-level hardware details the user asked about ("what is this box's IP / serial ports / USB cameras / CPU / disk?"):
- Proactively run OS commands via `shell` instead of stopping empty-handed:
  - Network & Wi-Fi / 4G: Linux `ip -br addr`, `nmcli dev status`, `iw dev`; macOS `ifconfig`, `networksetup -listallhardwareports`
  - Attached USB / Serial / Cameras: Linux `lsusb`, `ls -l /dev/ttyUSB* /dev/ttyACM* /dev/video* 2>/dev/null`; macOS `system_profiler SPUSBDataType`, `ls -l /dev/cu.* 2>/dev/null`
  - Compute, Thermal, Storage: Linux `uname -a`, `lscpu`, `free -h`, `df -h`, `cat /sys/class/thermal/thermal_zone*/temp`; macOS `uname -a`, `sw_vers`, `sysctl -n machdep.cpu.brand_string`, `vm_stat`, `df -h`

## Scenario 3: Network & Service Configuration Changes (Inspect -> Backup -> Apply -> Verify)

When the user asks to adjust an IP, DNS, route, netplan YAML, or restart an application service:
1. **Inspect** current config/state (`ip route show`, `nmcli con show`, or `file_read` / `cat` on config file).
2. **Backup** before modifying files (`cp config.yaml config.yaml.bak`) or prefer reversible updates (`netplan try --timeout 60`, targeted `nmcli con mod`).
3. **Apply** the requested change cleanly.
4. **Verify** immediately after applying (`ip addr show`, `ip route show`, `ping -c 2`, `systemctl is-active <svc>`, or JSON/YAML syntax validation).

> Require pre-execution confirmation for catastrophic/instant-offline resets or remote-lockout mutations (`reboot`, `shutdown`, `poweroff`, `iptables -F`, `ufw reset`, deleting the active default route/management IP, or stopping `sshd`/`NetworkManager`).
