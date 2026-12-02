//! Cross-platform OS/hardware-layer connectivity probing (LAN, Wi-Fi, Bluetooth, Cellular).
//!
//! Probes real OS interfaces (sysfs on Linux, `networksetup`/`ifconfig`/`system_profiler`
//! on macOS, `netsh`/PnP on Windows) with a short in-memory TTL cache so repeated polls
//! do not spawn child processes on every request.

use serde::Serialize;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const CONNECTIVITY_CACHE_TTL: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ChannelConnectivity {
    pub available: bool,
    pub connected: bool,
    pub status: &'static str,
    pub interface: Option<String>,
}

impl Default for ChannelConnectivity {
    fn default() -> Self {
        Self {
            available: false,
            connected: false,
            status: "unavailable",
            interface: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct WifiConnectivity {
    pub available: bool,
    pub connected: bool,
    pub status: &'static str,
    pub interface: Option<String>,
    pub ssid: Option<String>,
}

impl Default for WifiConnectivity {
    fn default() -> Self {
        Self {
            available: false,
            connected: false,
            status: "unavailable",
            interface: None,
            ssid: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BluetoothConnectivity {
    pub available: bool,
    pub enabled: bool,
    pub connected: bool,
    pub status: &'static str,
    pub controller: Option<String>,
}

impl Default for BluetoothConnectivity {
    fn default() -> Self {
        Self {
            available: false,
            enabled: false,
            connected: false,
            status: "unavailable",
            controller: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
pub struct HardwareConnectivity {
    pub lan: ChannelConnectivity,
    pub wifi: WifiConnectivity,
    pub bluetooth: BluetoothConnectivity,
    pub cellular: ChannelConnectivity,
}

static CONNECTIVITY_CACHE: OnceLock<Mutex<Option<(Instant, HardwareConnectivity)>>> =
    OnceLock::new();
static CONNECTIVITY_PROBE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

/// Probe host LAN, Wi-Fi, Bluetooth, and Cellular hardware availability/state with a 15s TTL cache.
pub fn get_cached_hardware_connectivity() -> HardwareConnectivity {
    let cache = CONNECTIVITY_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((cached_at, snapshot)) = guard.as_ref() {
            if cached_at.elapsed() < CONNECTIVITY_CACHE_TTL {
                return snapshot.clone();
            }
        }
    }

    // Serialize cold/expired probes across concurrent requests to avoid spawning duplicate OS subprocesses.
    let probe_lock = CONNECTIVITY_PROBE_LOCK.get_or_init(|| Mutex::new(()));
    let _probe_guard = probe_lock.lock().ok();
    if let Ok(guard) = cache.lock() {
        if let Some((cached_at, snapshot)) = guard.as_ref() {
            if cached_at.elapsed() < CONNECTIVITY_CACHE_TTL {
                return snapshot.clone();
            }
        }
    }

    let snapshot = probe_hardware_connectivity();
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), snapshot.clone()));
    }
    snapshot
}

fn channel_status(available: bool, connected: bool) -> &'static str {
    if connected {
        "connected"
    } else if available {
        "available"
    } else {
        "unavailable"
    }
}

fn bluetooth_status(available: bool, enabled: bool, connected: bool) -> &'static str {
    if !available {
        "unavailable"
    } else if !enabled {
        "disabled"
    } else if connected {
        "connected"
    } else {
        "available"
    }
}

pub(crate) fn sanitize_ssid(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("not associated")
        || lower.contains("redacted")
        || lower == "<none>"
        || lower == "none"
    {
        return None;
    }
    Some(trimmed.to_string())
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn parse_macos_hardware_ports(output: &str) -> Vec<(String, String)> {
    let mut ports = Vec::new();
    let mut current_port: Option<String> = None;
    let mut current_device: Option<String> = None;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            if let (Some(port), Some(dev)) = (current_port.take(), current_device.take()) {
                ports.push((port, dev));
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("Hardware Port:") {
            if let (Some(port), Some(dev)) = (current_port.take(), current_device.take()) {
                ports.push((port, dev));
            }
            current_port = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("Device:") {
            current_device = Some(rest.trim().to_string());
        }
    }
    if let (Some(port), Some(dev)) = (current_port, current_device) {
        ports.push((port, dev));
    }
    ports
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn parse_ifconfig_active(output: &str) -> bool {
    output.lines().any(|line| {
        let lower = line.trim().to_ascii_lowercase();
        lower.starts_with("status:") && lower.contains("active") && !lower.contains("inactive")
    })
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn parse_macos_bluetooth_json(output: &str) -> BluetoothConnectivity {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(output) else {
        return BluetoothConnectivity::default();
    };
    let Some(entries) = val.get("SPBluetoothDataType").and_then(|v| v.as_array()) else {
        return BluetoothConnectivity::default();
    };
    let Some(first) = entries.first() else {
        return BluetoothConnectivity::default();
    };

    let props = first.get("controller_properties");
    let available = props.is_some();
    if !available {
        return BluetoothConnectivity::default();
    }

    let state_str = props
        .and_then(|p| p.get("controller_state"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let enabled = state_str == "attrib_on" || state_str.eq_ignore_ascii_case("on");
    let controller = props
        .and_then(|p| p.get("controller_chipset"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let connected = first
        .get("device_connected")
        .and_then(|v| v.as_array())
        .map(|arr| !arr.is_empty())
        .unwrap_or(false);

    BluetoothConnectivity {
        available,
        enabled,
        connected,
        status: bluetooth_status(available, enabled, connected),
        controller,
    }
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn parse_windows_wlan_output(output: &str) -> WifiConnectivity {
    let mut first_iface: Option<String> = None;
    let mut curr_iface: Option<String> = None;
    let mut curr_connected = false;
    let mut curr_ssid: Option<String> = None;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        let Some((key, val)) = line.split_once(':') else {
            continue;
        };
        let key_lower = key.trim().to_ascii_lowercase();
        let val_trimmed = val.trim();

        if (key_lower == "name" || key_lower == "名称") && !val_trimmed.is_empty() {
            // Evaluate the previous interface block before switching to the next interface.
            if curr_iface.is_some() && curr_connected {
                return WifiConnectivity {
                    available: true,
                    connected: true,
                    status: "connected",
                    interface: curr_iface.or(first_iface),
                    ssid: curr_ssid,
                };
            }
            if first_iface.is_none() {
                first_iface = Some(val_trimmed.to_string());
            }
            curr_iface = Some(val_trimmed.to_string());
            curr_connected = false;
            curr_ssid = None;
        } else if key_lower == "state" || key_lower == "状态" {
            let v_lower = val_trimmed.to_ascii_lowercase();
            let is_conn = (v_lower.contains("connected")
                && !v_lower.contains("disconnected")
                && !v_lower.contains("not connected"))
                || (val_trimmed.contains("已连接")
                    && !val_trimmed.contains("未连接")
                    && !val_trimmed.contains("已断开"));
            if is_conn {
                curr_connected = true;
            }
        } else if key_lower == "ssid" && curr_ssid.is_none() {
            curr_ssid = sanitize_ssid(val_trimmed);
        }
    }

    if curr_connected {
        let iface = curr_iface.or(first_iface);
        return WifiConnectivity {
            available: true,
            connected: true,
            status: "connected",
            interface: iface,
            ssid: curr_ssid,
        };
    }

    let iface = curr_iface.or(first_iface);
    let available = iface.is_some();
    WifiConnectivity {
        available,
        connected: false,
        status: channel_status(available, false),
        interface: iface,
        ssid: None,
    }
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn parse_windows_lan_output(output: &str) -> ChannelConnectivity {
    let mut available = false;
    let mut connected = false;
    let mut active_iface: Option<String> = None;
    let mut first_iface: Option<String> = None;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty()
            || line.starts_with("Admin State")
            || line.starts_with("---")
            || line.starts_with("管理状态")
        {
            continue;
        }
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }
        let name = cols[3..].join(" ");
        let name_lower = name.to_ascii_lowercase();
        if name_lower.contains("wi-fi")
            || name_lower.contains("wlan")
            || name_lower.contains("wireless")
            || name_lower.contains("loopback")
            || name_lower.contains("bluetooth")
            || name_lower.contains("cellular")
            || name_lower.contains("wwan")
            || name_lower.contains("vethernet")
            || name_lower.contains("hyper-v")
            || name_lower.contains("wsl")
            || name_lower.contains("vmware")
            || name_lower.contains("virtualbox")
            || name_lower.contains("vpn")
            || name_lower.contains("docker")
            || name_lower.contains("tailscale")
            || name_lower.contains("wireguard")
            || name_lower.contains("zerotier")
            || name.contains("无线")
        {
            continue;
        }
        available = true;
        if first_iface.is_none() {
            first_iface = Some(name.clone());
        }
        let state_lower = cols[1].to_ascii_lowercase();
        if (state_lower == "connected" || cols[1] == "已连接") && !connected {
            connected = true;
            active_iface = Some(name);
        }
    }

    ChannelConnectivity {
        available,
        connected,
        status: channel_status(available, connected),
        interface: active_iface.or(first_iface),
    }
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn parse_windows_mbn_output(stdout: &str) -> ChannelConnectivity {
    let lower = stdout.to_ascii_lowercase();
    let available = lower.contains("interface name") || stdout.contains("接口名称");
    if !available {
        return ChannelConnectivity::default();
    }

    let mut connected = false;
    let mut iface: Option<String> = None;
    for raw_line in stdout.lines() {
        let Some((key, val)) = raw_line.trim().split_once(':') else {
            continue;
        };
        let key_lower = key.trim().to_ascii_lowercase();
        let val_trimmed = val.trim();
        if (key_lower == "name"
            || key_lower == "interface name"
            || key.trim() == "接口名称"
            || key.trim() == "名称")
            && iface.is_none()
            && !val_trimmed.is_empty()
        {
            iface = Some(val_trimmed.to_string());
        } else if key_lower == "state" || key_lower == "状态" {
            let v_lower = val_trimmed.to_ascii_lowercase();
            let is_conn = (v_lower.contains("connected")
                && !v_lower.contains("disconnected")
                && !v_lower.contains("not connected"))
                || (val_trimmed.contains("已连接")
                    && !val_trimmed.contains("未连接")
                    && !val_trimmed.contains("已断开"));
            if is_conn {
                connected = true;
                break;
            }
        }
    }

    ChannelConnectivity {
        available,
        connected,
        status: channel_status(available, connected),
        interface: iface,
    }
}

fn probe_hardware_connectivity() -> HardwareConnectivity {
    #[cfg(target_os = "macos")]
    {
        probe_macos_connectivity()
    }
    #[cfg(target_os = "linux")]
    {
        probe_linux_connectivity()
    }
    #[cfg(target_os = "windows")]
    {
        probe_windows_connectivity()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        HardwareConnectivity::default()
    }
}

#[cfg(target_os = "macos")]
fn probe_macos_ifconfig(dev: &str) -> bool {
    std::process::Command::new("ifconfig")
        .arg(dev)
        .output()
        .map(|out| parse_ifconfig_active(&String::from_utf8_lossy(&out.stdout)))
        .unwrap_or(false)
}

#[cfg(target_os = "macos")]
fn probe_macos_wifi_summary(dev: &str) -> (bool, Option<String>) {
    let mut link_active = false;
    let mut ssid = None;

    if let Ok(out) = std::process::Command::new("networksetup")
        .args(["-getairportnetwork", dev])
        .output()
    {
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            if let Some(pos) = stdout.find(": ") {
                if let Some(clean) = sanitize_ssid(&stdout[pos + 2..]) {
                    ssid = Some(clean);
                    link_active = true;
                }
            }
        }
    }

    if let Ok(out) = std::process::Command::new("ipconfig")
        .args(["getsummary", dev])
        .output()
    {
        let stdout = String::from_utf8_lossy(&out.stdout);
        for line in stdout.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("LinkStatusActive")
                && trimmed.to_ascii_uppercase().contains("TRUE")
            {
                link_active = true;
            } else if ssid.is_none() {
                if let Some((k, v)) = trimmed.split_once(':') {
                    if k.trim().eq_ignore_ascii_case("SSID") {
                        if let Some(clean) = sanitize_ssid(v) {
                            ssid = Some(clean);
                            link_active = true;
                        }
                    }
                }
            }
        }
    }

    if !link_active {
        link_active = probe_macos_ifconfig(dev);
    }

    (link_active, ssid)
}

#[cfg(target_os = "macos")]
fn probe_macos_connectivity() -> HardwareConnectivity {
    let ports_out = std::process::Command::new("networksetup")
        .arg("-listallhardwareports")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let ports = parse_macos_hardware_ports(&ports_out);

    let mut lan = ChannelConnectivity::default();
    let mut wifi = WifiConnectivity::default();
    let mut cellular = ChannelConnectivity::default();

    for (port, dev) in &ports {
        let lower = port.to_ascii_lowercase();
        if lower.contains("wi-fi") || lower.contains("airport") {
            wifi.available = true;
            let (active, ssid) = probe_macos_wifi_summary(dev);
            if active || wifi.interface.is_none() {
                wifi.interface = Some(dev.clone());
            }
            if active {
                wifi.connected = true;
                if ssid.is_some() {
                    wifi.ssid = ssid;
                }
            }
        } else if lower.contains("wwan")
            || lower.contains("cellular")
            || lower.contains("modem")
            || lower.contains("lte")
            || lower.contains("5g")
        {
            cellular.available = true;
            let active = probe_macos_ifconfig(dev);
            if active || cellular.interface.is_none() {
                cellular.interface = Some(dev.clone());
            }
            if active {
                cellular.connected = true;
            }
        } else if (lower.contains("ethernet")
            || lower.contains("thunderbolt")
            || lower.contains("usb 10/100")
            || lower.contains("ax88")
            || lower.contains("r815")
            || (lower.contains("lan") && !lower.contains("wlan") && !lower.contains("vlan")))
            && !lower.contains("bridge")
        {
            lan.available = true;
            let active = probe_macos_ifconfig(dev);
            if active && !lan.connected {
                lan.connected = true;
                lan.interface = Some(dev.clone());
            } else if lan.interface.is_none() {
                lan.interface = Some(dev.clone());
            }
        }
    }

    // Fallback: if Wi-Fi already holds the primary LAN IP on this host, LAN reachability is connected too.
    if !lan.connected && wifi.connected {
        lan.connected = true;
        if wifi.interface.is_some() {
            lan.interface = wifi.interface.clone();
        }
        lan.available = true;
    }

    wifi.status = channel_status(wifi.available, wifi.connected);
    lan.status = channel_status(lan.available, lan.connected);
    cellular.status = channel_status(cellular.available, cellular.connected);

    let bt_out = std::process::Command::new("system_profiler")
        .args(["SPBluetoothDataType", "-json"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let bluetooth = parse_macos_bluetooth_json(&bt_out);

    HardwareConnectivity {
        lan,
        wifi,
        bluetooth,
        cellular,
    }
}

#[cfg(target_os = "linux")]
fn is_virtual_linux_iface(name: &str) -> bool {
    name == "lo"
        || name.starts_with("docker")
        || name.starts_with("veth")
        || name.starts_with("br-")
        || name.starts_with("virbr")
        || name.starts_with("tun")
        || name.starts_with("tap")
        || name.starts_with("utun")
        || name.starts_with("tailscale")
        || name.starts_with("wg")
}

#[cfg(target_os = "linux")]
fn is_linux_iface_up(iface_dir: &std::path::Path) -> bool {
    let oper = std::fs::read_to_string(iface_dir.join("operstate"))
        .map(|s| s.trim().eq_ignore_ascii_case("up"))
        .unwrap_or(false);
    let carrier = std::fs::read_to_string(iface_dir.join("carrier"))
        .map(|s| s.trim() == "1")
        .unwrap_or(false);
    oper || carrier
}

#[cfg(target_os = "linux")]
fn probe_linux_wifi_ssid() -> Option<String> {
    if let Ok(out) = std::process::Command::new("iwgetid").arg("-r").output() {
        if let Some(clean) = sanitize_ssid(&String::from_utf8_lossy(&out.stdout)) {
            return Some(clean);
        }
    }
    if let Ok(out) = std::process::Command::new("nmcli")
        .args([
            "-t",
            "-f",
            "active,ssid",
            "dev",
            "wifi",
            "list",
            "--rescan",
            "no",
        ])
        .output()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if let Some(rest) = line.strip_prefix("yes:") {
                if let Some(clean) = sanitize_ssid(rest) {
                    return Some(clean);
                }
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn probe_linux_connectivity() -> HardwareConnectivity {
    let mut lan = ChannelConnectivity::default();
    let mut wifi = WifiConnectivity::default();
    let mut cellular = ChannelConnectivity::default();

    if let Ok(entries) = std::fs::read_dir("/sys/class/net") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if is_virtual_linux_iface(&name) {
                continue;
            }
            let path = entry.path();
            let uevent = std::fs::read_to_string(path.join("uevent")).unwrap_or_default();
            let is_wlan = path.join("wireless").exists()
                || path.join("phy80211").exists()
                || uevent.contains("DEVTYPE=wlan");
            let name_lower = name.to_ascii_lowercase();
            let is_wwan = uevent.contains("DEVTYPE=wwan")
                || name_lower.starts_with("wwan")
                || name_lower.starts_with("rmnet")
                || name_lower.starts_with("ppp")
                || name_lower.starts_with("lte")
                || name_lower.starts_with("cdc-wdm");
            let has_device = path.join("device").exists();
            let up = is_linux_iface_up(&path);

            if is_wlan {
                wifi.available = true;
                if up && !wifi.connected {
                    wifi.connected = true;
                    wifi.interface = Some(name);
                } else if wifi.interface.is_none() {
                    wifi.interface = Some(name);
                }
            } else if is_wwan {
                cellular.available = true;
                if up && !cellular.connected {
                    cellular.connected = true;
                    cellular.interface = Some(name);
                } else if cellular.interface.is_none() {
                    cellular.interface = Some(name);
                }
            } else if has_device {
                lan.available = true;
                if up && !lan.connected {
                    lan.connected = true;
                    lan.interface = Some(name);
                } else if lan.interface.is_none() {
                    lan.interface = Some(name);
                }
            }
        }
    }

    // Check Linux QMI/MBIM cellular control nodes even if no wwan netdev is up yet.
    if !cellular.available {
        if let Ok(usbmisc) = std::fs::read_dir("/sys/class/usbmisc") {
            for entry in usbmisc.flatten() {
                if entry.file_name().to_string_lossy().starts_with("cdc-wdm") {
                    cellular.available = true;
                    break;
                }
            }
        }
    }

    if wifi.connected {
        wifi.ssid = probe_linux_wifi_ssid();
    }
    if !lan.connected && wifi.connected {
        lan.available = true;
        lan.connected = true;
        if wifi.interface.is_some() {
            lan.interface = wifi.interface.clone();
        }
    }

    lan.status = channel_status(lan.available, lan.connected);
    wifi.status = channel_status(wifi.available, wifi.connected);
    cellular.status = channel_status(cellular.available, cellular.connected);

    // Bluetooth hardware probe via sysfs /sys/class/bluetooth & /sys/class/rfkill
    let mut bt = BluetoothConnectivity::default();
    if let Ok(entries) = std::fs::read_dir("/sys/class/bluetooth") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("hci") && !name.contains(':') {
                bt.available = true;
                if bt.controller.is_none() {
                    bt.controller = Some(name);
                }
            } else if name.contains(':') {
                bt.connected = true;
            }
        }
    }
    if bt.available {
        let mut blocked = false;
        if let Ok(rfkills) = std::fs::read_dir("/sys/class/rfkill") {
            for entry in rfkills.flatten() {
                let p = entry.path();
                let kind = std::fs::read_to_string(p.join("type")).unwrap_or_default();
                if kind.trim() == "bluetooth" {
                    let state = std::fs::read_to_string(p.join("state")).unwrap_or_default();
                    if state.trim() != "1" {
                        blocked = true;
                    }
                }
            }
        }
        bt.enabled = !blocked;
        bt.status = bluetooth_status(bt.available, bt.enabled, bt.connected);
    }

    HardwareConnectivity {
        lan,
        wifi,
        bluetooth: bt,
        cellular,
    }
}

#[cfg(target_os = "windows")]
fn run_windows_hidden(program: &str, args: &[&str]) -> String {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    std::process::Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default()
}

#[cfg(target_os = "windows")]
fn probe_windows_connectivity() -> HardwareConnectivity {
    let wifi_out = run_windows_hidden("netsh", &["wlan", "show", "interfaces"]);
    let wifi = parse_windows_wlan_output(&wifi_out);

    let lan_out = run_windows_hidden("netsh", &["interface", "show", "interface"]);
    let mut lan = parse_windows_lan_output(&lan_out);
    if !lan.connected && wifi.connected {
        lan.available = true;
        lan.connected = true;
        lan.status = "connected";
        if wifi.interface.is_some() {
            lan.interface = wifi.interface.clone();
        }
    }

    let mbn_out = run_windows_hidden("netsh", &["mbn", "show", "interfaces"]);
    let cellular = parse_windows_mbn_output(&mbn_out);

    let bt_out = run_windows_hidden(
        "powershell",
        &[
            "-NoProfile",
            "-Command",
            "(Get-PnpDevice -Class Bluetooth -Status OK -ErrorAction SilentlyContinue | Measure-Object).Count",
        ],
    );
    let bt_count: usize = bt_out.trim().parse().unwrap_or(0);
    let bt_available = bt_count > 0;
    let bluetooth = BluetoothConnectivity {
        available: bt_available,
        enabled: bt_available,
        connected: false,
        status: bluetooth_status(bt_available, bt_available, false),
        controller: None,
    };

    HardwareConnectivity {
        lan,
        wifi,
        bluetooth,
        cellular,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_macos_hardware_ports() {
        let sample = r#"
Hardware Port: Ethernet Adapter (en4)
Device: en4
Ethernet Address: 6a:e9:4f:61:ac:0c

Hardware Port: Wi-Fi
Device: en0
Ethernet Address: 84:2f:57:2a:5c:95

Hardware Port: Thunderbolt Bridge
Device: bridge0
Ethernet Address: 36:09:43:4a:62:80
"#;
        let ports = parse_macos_hardware_ports(sample);
        assert_eq!(ports.len(), 3);
        assert_eq!(
            ports[0],
            ("Ethernet Adapter (en4)".to_string(), "en4".to_string())
        );
        assert_eq!(ports[1], ("Wi-Fi".to_string(), "en0".to_string()));
        assert_eq!(
            ports[2],
            ("Thunderbolt Bridge".to_string(), "bridge0".to_string())
        );
    }

    #[test]
    fn test_parse_macos_bluetooth_json() {
        let sample_on_idle = r#"{
          "SPBluetoothDataType": [{
            "controller_properties": {
              "controller_chipset": "BCM_4388C2",
              "controller_state": "attrib_on"
            }
          }]
        }"#;
        let bt = parse_macos_bluetooth_json(sample_on_idle);
        assert!(bt.available);
        assert!(bt.enabled);
        assert!(!bt.connected);
        assert_eq!(bt.status, "available");
        assert_eq!(bt.controller.as_deref(), Some("BCM_4388C2"));

        let sample_connected = r#"{
          "SPBluetoothDataType": [{
            "controller_properties": {
              "controller_chipset": "BCM_4388C2",
              "controller_state": "attrib_on"
            },
            "device_connected": [{ "Keyboard": {} }]
          }]
        }"#;
        let bt_conn = parse_macos_bluetooth_json(sample_connected);
        assert_eq!(bt_conn.status, "connected");
        assert!(bt_conn.connected);

        let sample_off = r#"{
          "SPBluetoothDataType": [{
            "controller_properties": {
              "controller_state": "attrib_off"
            }
          }]
        }"#;
        let bt_off = parse_macos_bluetooth_json(sample_off);
        assert!(bt_off.available);
        assert!(!bt_off.enabled);
        assert_eq!(bt_off.status, "disabled");

        assert_eq!(parse_macos_bluetooth_json("{}").status, "unavailable");
    }

    #[test]
    fn test_parse_ifconfig_active_and_sanitize_ssid() {
        assert!(parse_ifconfig_active(
            "\tmedia: autoselect\n\tstatus: active\n"
        ));
        assert!(!parse_ifconfig_active("\tstatus: inactive\n"));
        assert_eq!(sanitize_ssid(" <redacted> "), None);
        assert_eq!(
            sanitize_ssid("You are not associated with an AirPort network."),
            None
        );
        assert_eq!(
            sanitize_ssid("  CamThink-Lab  "),
            Some("CamThink-Lab".to_string())
        );
    }

    #[test]
    fn test_parse_windows_wlan_and_lan_outputs() {
        let wlan = r#"
    Name                   : Wi-Fi
    State                  : connected
    SSID                   : CamThink-5G
"#;
        let wifi = parse_windows_wlan_output(wlan);
        assert!(wifi.available);
        assert!(wifi.connected);
        assert_eq!(wifi.status, "connected");
        assert_eq!(wifi.ssid.as_deref(), Some("CamThink-5G"));

        let lan_raw = r#"
Admin State    State          Type             Interface Name
-------------------------------------------------------------------------
Enabled        Connected      Dedicated        Ethernet
Enabled        Disconnected   Dedicated        Wi-Fi
Enabled        Connected      Dedicated        vEthernet (WSL)
"#;
        let lan = parse_windows_lan_output(lan_raw);
        assert!(lan.available);
        assert!(lan.connected);
        assert_eq!(lan.status, "connected");
        assert_eq!(lan.interface.as_deref(), Some("Ethernet"));

        // Ensure a virtual adapter alone does not count as physical LAN connectivity
        let lan_virtual_only = r#"
Admin State    State          Type             Interface Name
-------------------------------------------------------------------------
Enabled        Connected      Dedicated        vEthernet (Default Switch)
Enabled        Connected      Dedicated        Tailscale
"#;
        let lan_virt = parse_windows_lan_output(lan_virtual_only);
        assert!(!lan_virt.available);
        assert!(!lan_virt.connected);
        assert_eq!(lan_virt.status, "unavailable");

        // Ensure multi-adapter WLAN parsing does not mix State/SSID across blocks
        let wlan_multi = r#"
    Name                   : Wi-Fi 1
    State                  : disconnected

    Name                   : Wi-Fi 2
    State                  : connected
    SSID                   : Lab-Mesh
"#;
        let wifi2 = parse_windows_wlan_output(wlan_multi);
        assert!(wifi2.connected);
        assert_eq!(wifi2.interface.as_deref(), Some("Wi-Fi 2"));
        assert_eq!(wifi2.ssid.as_deref(), Some("Lab-Mesh"));
    }

    #[test]
    fn test_parse_windows_mbn_output_excludes_disconnected_substring() {
        let mbn_disconnected = r#"
There is 1 interface on the system:
    Name               : Cellular
    Interface name     : Mobile Broadband
    State              : Disconnected
"#;
        let cell_off = parse_windows_mbn_output(mbn_disconnected);
        assert!(cell_off.available);
        assert!(!cell_off.connected);
        assert_eq!(cell_off.status, "available");

        let mbn_not_connected = r#"
    Name               : Cellular
    Interface name     : Mobile Broadband
    State              : Not connected
"#;
        let cell_nc = parse_windows_mbn_output(mbn_not_connected);
        assert!(cell_nc.available);
        assert!(!cell_nc.connected);
        assert_eq!(cell_nc.status, "available");

        let mbn_connected = r#"
    Name               : Cellular
    Interface name     : Mobile Broadband
    State              : Connected
"#;
        let cell_on = parse_windows_mbn_output(mbn_connected);
        assert!(cell_on.available);
        assert!(cell_on.connected);
        assert_eq!(cell_on.status, "connected");

        let mbn_none = "There is no Mobile Broadband interface";
        let cell_none = parse_windows_mbn_output(mbn_none);
        assert!(!cell_none.available);
        assert_eq!(cell_none.status, "unavailable");
    }

    #[test]
    fn test_cached_hardware_connectivity_smoke() {
        let info = get_cached_hardware_connectivity();
        assert!(["connected", "available", "unavailable"].contains(&info.lan.status));
        assert!(["connected", "available", "unavailable"].contains(&info.wifi.status));
        assert!(
            ["connected", "available", "disabled", "unavailable"].contains(&info.bluetooth.status)
        );
        assert!(["connected", "available", "unavailable"].contains(&info.cellular.status));
    }
}
