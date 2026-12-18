//! MQTT push target (publish to external broker).

use anyhow::{Result, anyhow};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, broadcast, watch};

use super::PushDestination;

/// MQTT target configuration.
#[derive(Clone, Serialize, Deserialize)]
pub struct MqttConfig {
    pub broker: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub topic: String,
    pub username: Option<String>,
    pub password: Option<String>,
    #[serde(default = "default_qos")]
    pub qos: u8,
    /// Client ID prefix (random suffix appended).
    #[serde(default = "default_client_id")]
    pub client_id: String,
}

impl std::fmt::Debug for MqttConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MqttConfig")
            .field("broker", &self.broker)
            .field("port", &self.port)
            .field("topic", &self.topic)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .field("qos", &self.qos)
            .field("client_id", &self.client_id)
            .finish()
    }
}

fn default_port() -> u16 {
    1883
}

fn default_qos() -> u8 {
    1
}

fn default_client_id() -> String {
    "neomind-push".to_string()
}

/// Events surfaced from the background rumqttc EventLoop task to `send()`.
#[derive(Debug, Clone)]
enum MqttLoopEvent {
    /// Outgoing publish frame written to the broker connection (QoS 0 confirmation).
    Published,
    /// Broker acknowledged QoS 1 publish (`PUBACK`).
    PubAck,
    /// Broker completed QoS 2 publish (`PUBCOMP`).
    PubComp,
    /// Broker / network error observed by the eventloop.
    Error(String),
}

/// Number of consecutive eventloop connection errors on a hostname broker
/// before dropping the cached connection so the next delivery re-resolves DNS
/// and re-runs SSRF validation cleanly.
const MAX_HOSTNAME_CONSECUTIVE_ERRORS: u32 = 3;

/// Active MQTT client + continuously driven background EventLoop task.
/// Dropping `MqttConnection` cancels and aborts the background task cleanly.
struct MqttConnection {
    token: Arc<()>,
    client: rumqttc::AsyncClient,
    event_tx: broadcast::Sender<MqttLoopEvent>,
    shutdown_tx: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MqttConnection {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        self.task.abort();
    }
}

/// MQTT push destination with lazy connection and a continuously driven
/// background eventloop (handles `PINGREQ`, reconnects, and publish ACKs).
pub struct MqttTarget {
    config: MqttConfig,
    conn: Arc<Mutex<Option<MqttConnection>>>,
    /// Serializes concurrent `send()` calls so each publish observes its own ACK.
    send_lock: Arc<Mutex<()>>,
}

impl MqttTarget {
    pub fn from_config(config: &serde_json::Value) -> Result<Self> {
        let mc: MqttConfig = serde_json::from_value(config.clone())
            .map_err(|e| anyhow!("Invalid MQTT config: {}", e))?;
        if mc.broker.trim().is_empty() {
            return Err(anyhow!("MQTT broker is required"));
        }
        if is_cloud_metadata_host(&mc.broker) {
            return Err(anyhow!(
                "MQTT broker host '{}' points to a blocked cloud metadata endpoint",
                mc.broker
            ));
        }
        if mc.topic.is_empty() {
            return Err(anyhow!("MQTT topic is required"));
        }
        Ok(Self {
            config: mc,
            conn: Arc::new(Mutex::new(None)),
            send_lock: Arc::new(Mutex::new(())),
        })
    }

    /// Ensure a connection and its background eventloop task exist.
    async fn ensure_connected(
        &self,
    ) -> Result<(rumqttc::AsyncClient, broadcast::Receiver<MqttLoopEvent>)> {
        let mut conn_guard = self.conn.lock().await;
        if conn_guard.is_none() {
            if is_cloud_metadata_host(&self.config.broker) {
                return Err(anyhow!(
                    "MQTT broker host '{}' points to a blocked cloud metadata endpoint",
                    self.config.broker
                ));
            }
            let normalized_broker = normalize_broker_host(&self.config.broker);
            let (is_hostname, connect_host) =
                if let Ok(ip) = normalized_broker.parse::<std::net::IpAddr>() {
                    (false, format_connect_ip(ip))
                } else {
                    let addrs: Vec<std::net::SocketAddr> =
                        tokio::net::lookup_host((normalized_broker.as_str(), self.config.port))
                            .await
                            .map_err(|e| {
                                anyhow!(
                                    "Failed to resolve MQTT broker '{}': {}",
                                    self.config.broker,
                                    e
                                )
                            })?
                            .collect();
                    if addrs.is_empty() {
                        return Err(anyhow!(
                            "MQTT broker '{}' resolved to no addresses",
                            self.config.broker
                        ));
                    }
                    for addr in &addrs {
                        if is_blocked_metadata_ip(addr.ip()) {
                            return Err(anyhow!(
                                "MQTT broker host '{}' resolves to blocked address {}",
                                self.config.broker,
                                addr.ip()
                            ));
                        }
                    }
                    // Pin connections to the first reachable validated IP (fixing IPv4-only
                    // dual-stack brokers like localhost when ::1 refuses) to close DNS rebinding.
                    let chosen = select_reachable_addr(&addrs).await;
                    (true, format_connect_ip(chosen.ip()))
                };

            let client_id = format!(
                "{}-{}",
                self.config.client_id,
                uuid::Uuid::new_v4().as_simple()
            );

            let mut mqtt_opts =
                rumqttc::MqttOptions::new(client_id, &connect_host, self.config.port);
            mqtt_opts.set_keep_alive(Duration::from_secs(30));
            mqtt_opts.set_max_packet_size(10 * 1024 * 1024, 10 * 1024 * 1024);

            if let (Some(user), Some(pass)) = (&self.config.username, &self.config.password) {
                mqtt_opts.set_credentials(user, pass);
            }

            let (client, mut eventloop) = rumqttc::AsyncClient::new(mqtt_opts, 64);
            let (event_tx, _) = broadcast::channel(64);
            let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

            let conn_token = Arc::new(());
            let conn_token_task = Arc::clone(&conn_token);
            let conn_slot = Arc::clone(&self.conn);
            let tx_clone = event_tx.clone();
            let broker_label = format!("{}:{}", self.config.broker, self.config.port);
            let task = tokio::spawn(async move {
                let mut consecutive_errors: u32 = 0;
                loop {
                    tokio::select! {
                        biased;
                        _ = shutdown_rx.changed() => {
                            if *shutdown_rx.borrow() {
                                break;
                            }
                        }
                        res = eventloop.poll() => {
                            match res {
                                Ok(rumqttc::Event::Incoming(packet)) => {
                                    consecutive_errors = 0;
                                    match packet {
                                        rumqttc::Packet::PubAck(_) => {
                                            let _ = tx_clone.send(MqttLoopEvent::PubAck);
                                        }
                                        rumqttc::Packet::PubComp(_) => {
                                            let _ = tx_clone.send(MqttLoopEvent::PubComp);
                                        }
                                        _ => {}
                                    }
                                }
                                Ok(rumqttc::Event::Outgoing(rumqttc::Outgoing::Publish(_))) => {
                                    let _ = tx_clone.send(MqttLoopEvent::Published);
                                }
                                Ok(_) => {
                                    // PingReq/PubRec/PubRel/etc.
                                    // Background loop keeps driving these continuously.
                                }
                                Err(e) => {
                                    let msg = e.to_string();
                                    tracing::debug!(
                                        broker = %broker_label,
                                        error = %msg,
                                        "MQTT push target eventloop error; backing off before reconnect"
                                    );
                                    let _ = tx_clone.send(MqttLoopEvent::Error(msg));
                                    if is_hostname {
                                        consecutive_errors = consecutive_errors.saturating_add(1);
                                        if consecutive_errors >= MAX_HOSTNAME_CONSECUTIVE_ERRORS {
                                            tracing::warn!(
                                                broker = %broker_label,
                                                consecutive_errors,
                                                "Dropping cached hostname MQTT connection so next delivery re-resolves DNS"
                                            );
                                            let mut guard = conn_slot.lock().await;
                                            if guard
                                                .as_ref()
                                                .is_some_and(|c| Arc::ptr_eq(&c.token, &conn_token_task))
                                            {
                                                *guard = None;
                                            }
                                            break;
                                        }
                                    }
                                    tokio::select! {
                                        _ = shutdown_rx.changed() => {
                                            if *shutdown_rx.borrow() {
                                                break;
                                            }
                                        }
                                        _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                                    }
                                }
                            }
                        }
                    }
                }
            });

            *conn_guard = Some(MqttConnection {
                token: conn_token,
                client,
                event_tx,
                shutdown_tx,
                task,
            });
        }

        let conn = conn_guard
            .as_ref()
            .ok_or_else(|| anyhow!("MQTT connection not initialized"))?;
        Ok((conn.client.clone(), conn.event_tx.subscribe()))
    }
}

#[async_trait]
impl PushDestination for MqttTarget {
    async fn send(&self, payload: &str) -> std::result::Result<(), super::DeliveryError> {
        let _send_guard = self.send_lock.lock().await;

        let (client, mut event_rx) = self
            .ensure_connected()
            .await
            .map_err(|e| super::DeliveryError::Other(anyhow!("MQTT connect failed: {}", e)))?;

        let qos = match self.config.qos {
            0 => rumqttc::QoS::AtMostOnce,
            2 => rumqttc::QoS::ExactlyOnce,
            _ => rumqttc::QoS::AtLeastOnce,
        };

        // Enqueue the publish with a bounded timeout so a stalled queue cannot
        // block cancellation or shutdown forever.
        tokio::time::timeout(
            Duration::from_secs(10),
            client.publish(&self.config.topic, qos, false, payload.as_bytes()),
        )
        .await
        .map_err(|_| {
            super::DeliveryError::Other(anyhow!(
                "MQTT publish timed out — broker unreachable or request queue full"
            ))
        })?
        .map_err(|e| super::DeliveryError::Other(anyhow!("MQTT publish failed: {}", e)))?;

        // Wait for real dispatch/broker acknowledgement from the background
        // eventloop (not a single `poll()` that merely returned `ConnAck`).
        // Timeout MUST return Err so delivery logs and retries stay honest.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(super::DeliveryError::Other(anyhow!(
                    "MQTT publish confirmation timed out after 10s"
                )));
            }

            match tokio::time::timeout(remaining, event_rx.recv()).await {
                Err(_) => {
                    return Err(super::DeliveryError::Other(anyhow!(
                        "MQTT publish confirmation timed out after 10s"
                    )));
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(broadcast::error::RecvError::Closed)) => {
                    return Err(super::DeliveryError::Other(anyhow!(
                        "MQTT eventloop closed before publish confirmation"
                    )));
                }
                Ok(Ok(MqttLoopEvent::Error(e))) => {
                    return Err(super::DeliveryError::Other(anyhow!(
                        "MQTT broker error: {}",
                        e
                    )));
                }
                Ok(Ok(MqttLoopEvent::Published)) if matches!(qos, rumqttc::QoS::AtMostOnce) => {
                    return Ok(());
                }
                Ok(Ok(MqttLoopEvent::PubAck)) if matches!(qos, rumqttc::QoS::AtLeastOnce) => {
                    return Ok(());
                }
                Ok(Ok(MqttLoopEvent::PubComp)) if matches!(qos, rumqttc::QoS::ExactlyOnce) => {
                    return Ok(());
                }
                Ok(Ok(_)) => {
                    // Intermediate event (e.g., Outgoing::Publish while awaiting PubAck for QoS1)
                    continue;
                }
            }
        }
    }

    fn validate_config(&self, config: &serde_json::Value) -> Result<()> {
        let mc: MqttConfig = serde_json::from_value(config.clone())
            .map_err(|e| anyhow!("Invalid MQTT config: {}", e))?;
        if mc.broker.trim().is_empty() {
            return Err(anyhow!("MQTT broker is required"));
        }
        if is_cloud_metadata_host(&mc.broker) {
            return Err(anyhow!(
                "MQTT broker host '{}' points to a blocked cloud metadata endpoint",
                mc.broker
            ));
        }
        if mc.topic.is_empty() {
            return Err(anyhow!("MQTT topic is required"));
        }
        Ok(())
    }
}

fn format_connect_ip(ip: std::net::IpAddr) -> String {
    match ip {
        std::net::IpAddr::V4(v4) => v4.to_string(),
        std::net::IpAddr::V6(v6) => format!("[{v6}]"),
    }
}

async fn select_reachable_addr(addrs: &[std::net::SocketAddr]) -> std::net::SocketAddr {
    if addrs.len() <= 1 {
        return addrs[0];
    }
    let mut set = tokio::task::JoinSet::new();
    for &addr in addrs.iter().take(8) {
        set.spawn(async move {
            let ok = matches!(
                tokio::time::timeout(Duration::from_secs(2), tokio::net::TcpStream::connect(addr))
                    .await,
                Ok(Ok(_))
            );
            ok.then_some(addr)
        });
    }
    while let Some(res) = set.join_next().await {
        if let Ok(Some(addr)) = res {
            set.abort_all();
            return addr;
        }
    }
    addrs[0]
}

fn normalize_broker_host(host: &str) -> String {
    let trimmed = host.trim();
    let without_brackets = if let Some(rest) = trimmed.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else if trimmed.matches(':').count() == 1 {
        trimmed.split(':').next().unwrap_or(trimmed)
    } else {
        trimmed
    };
    let without_zone = without_brackets
        .split('%')
        .next()
        .unwrap_or(without_brackets);
    without_zone.trim_end_matches('.').to_ascii_lowercase()
}

fn is_blocked_metadata_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.octets()[0] == 0
                || v4.is_multicast()
                || v4 == std::net::Ipv4Addr::new(100, 100, 100, 200)
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_blocked_metadata_ip(std::net::IpAddr::V4(v4));
            }
            let segs = v6.segments();
            // NAT64 well-known prefix 64:ff9b::/96 (RFC 6052) and local-use 64:ff9b:1::/48 (RFC 8215)
            let is_nat64_wk = segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2..6] == [0, 0, 0, 0];
            let is_nat64_local = segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 0x0001;
            // RFC 2765 IPv4-translated ::ffff:0:a.b.c.d
            let is_v4_translated = segs[0..4] == [0, 0, 0, 0] && segs[4] == 0xffff && segs[5] == 0;
            if is_nat64_wk || is_v4_translated {
                let v4 = std::net::Ipv4Addr::new(
                    (segs[6] >> 8) as u8,
                    segs[6] as u8,
                    (segs[7] >> 8) as u8,
                    segs[7] as u8,
                );
                return is_blocked_metadata_ip(std::net::IpAddr::V4(v4));
            }
            if is_nat64_local {
                let v4_96 = std::net::Ipv4Addr::new(
                    (segs[6] >> 8) as u8,
                    segs[6] as u8,
                    (segs[7] >> 8) as u8,
                    segs[7] as u8,
                );
                let is_64_zero_padded_suffix =
                    (segs[4] >> 8) == 0 && (segs[6] & 0xff) == 0 && segs[7] == 0;
                if segs[3..6] == [0, 0, 0] {
                    // RFC 6052 /96 embedding
                    return is_blocked_metadata_ip(std::net::IpAddr::V4(v4_96));
                }
                if segs[6..8] != [0, 0]
                    && !is_64_zero_padded_suffix
                    && is_blocked_metadata_ip(std::net::IpAddr::V4(v4_96))
                {
                    return true;
                }
                // RFC 6052 /48, /56, /64 embeddings (u-octet at segs[4] high byte == 0)
                if (segs[4] >> 8) == 0 {
                    let candidates = [
                        // /48: segs[3] (16) + segs[4] low (8) + segs[5] high (8)
                        std::net::Ipv4Addr::new(
                            (segs[3] >> 8) as u8,
                            segs[3] as u8,
                            segs[4] as u8,
                            (segs[5] >> 8) as u8,
                        ),
                        // /56: segs[3] low (8) + segs[4] low (8) + segs[5] (16)
                        std::net::Ipv4Addr::new(
                            segs[3] as u8,
                            segs[4] as u8,
                            (segs[5] >> 8) as u8,
                            segs[5] as u8,
                        ),
                        // /64: segs[4] low (8) + segs[5] (16) + segs[6] high (8)
                        std::net::Ipv4Addr::new(
                            segs[4] as u8,
                            (segs[5] >> 8) as u8,
                            segs[5] as u8,
                            (segs[6] >> 8) as u8,
                        ),
                    ];
                    for v4 in candidates {
                        // Overlapping prefix slices can yield synthetic `0.x.x.x` candidates
                        // when non-empty middle octets or zero subnet bytes are zero.
                        if v4.octets()[0] == 0 {
                            continue;
                        }
                        if is_blocked_metadata_ip(std::net::IpAddr::V4(v4)) {
                            return true;
                        }
                    }
                }
                return false;
            }
            // Deprecated IPv4-compatible ::a.b.c.d (excluding :: and ::1)
            if segs[0..6] == [0; 6] && (segs[6] != 0 || segs[7] > 1) {
                let v4 = std::net::Ipv4Addr::new(
                    (segs[6] >> 8) as u8,
                    segs[6] as u8,
                    (segs[7] >> 8) as u8,
                    segs[7] as u8,
                );
                return is_blocked_metadata_ip(std::net::IpAddr::V4(v4));
            }
            let is_unicast_link_local = (segs[0] & 0xffc0) == 0xfe80;
            let is_aws_metadata_v6 =
                v6 == std::net::Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254);
            v6.is_unspecified() || v6.is_multicast() || is_unicast_link_local || is_aws_metadata_v6
        }
    }
}

fn is_numeric_ipv4_segment(part: &str) -> bool {
    if part.is_empty() {
        return false;
    }
    if let Some(hex) = part.strip_prefix("0x") {
        return !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit());
    }
    part.chars().all(|c| c.is_ascii_digit())
}

fn is_non_canonical_numeric_ipv4(normalized: &str) -> bool {
    let parts: Vec<&str> = normalized.split('.').collect();
    (1..=4).contains(&parts.len()) && parts.iter().all(|p| is_numeric_ipv4_segment(p))
}

fn is_cloud_metadata_host(host: &str) -> bool {
    let normalized = normalize_broker_host(host);
    if matches!(
        normalized.as_str(),
        "metadata.google.internal"
            | "metadata.goog"
            | "instance-data"
            | "instance-data.ec2.internal"
    ) {
        return true;
    }
    if let Ok(ip) = normalized.parse::<std::net::IpAddr>() {
        return is_blocked_metadata_ip(ip);
    }
    is_non_canonical_numeric_ipv4(&normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_host_blocked_while_lan_broker_allowed() {
        assert!(is_cloud_metadata_host("169.254.169.254"));
        assert!(is_cloud_metadata_host("169.254.170.2"));
        assert!(is_cloud_metadata_host("::ffff:169.254.169.254"));
        assert!(is_cloud_metadata_host("[::ffff:169.254.169.254]"));
        assert!(is_cloud_metadata_host("[fd00:0ec2::254]:1883"));
        assert!(is_cloud_metadata_host("fe80::1"));
        assert!(is_cloud_metadata_host("[fe80::1%eth0]:1883"));
        assert!(is_cloud_metadata_host("fe80::1%en0"));
        assert!(is_cloud_metadata_host("0.0.0.0"));
        assert!(is_cloud_metadata_host("0.1.2.3"));
        assert!(is_cloud_metadata_host("255.255.255.255"));
        assert!(is_cloud_metadata_host("64:ff9b::169.254.169.254"));
        assert!(is_cloud_metadata_host("64:ff9b::a9fe:a9fe"));
        assert!(is_cloud_metadata_host("64:ff9b:1::169.254.169.254"));
        assert!(is_cloud_metadata_host("::ffff:0:169.254.169.254"));
        assert!(is_cloud_metadata_host("::169.254.169.254"));
        assert!(is_cloud_metadata_host("2852039166"));
        assert!(is_cloud_metadata_host("0xa9fea9fe"));
        assert!(is_cloud_metadata_host("0251.0376.0251.0376"));
        assert!(is_cloud_metadata_host("169.254.43518"));
        assert!(is_cloud_metadata_host("100.100.100.200"));
        assert!(is_cloud_metadata_host("metadata.google.internal."));
        assert!(is_cloud_metadata_host("metadata.goog."));
        assert!(!is_cloud_metadata_host("192.168.1.10"));
        assert!(!is_cloud_metadata_host("10.0.0.5"));
        assert!(!is_cloud_metadata_host("localhost"));
        assert!(!is_cloud_metadata_host("::1"));
        assert!(!is_cloud_metadata_host("mqtt1.example.com"));

        assert!(
            MqttTarget::from_config(&serde_json::json!({
                "broker": "169.254.169.254",
                "port": 1883,
                "topic": "telemetry"
            }))
            .is_err()
        );
    }

    #[tokio::test]
    async fn select_reachable_addr_falls_back_from_unlistening_to_listening() {
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_addr = closed.local_addr().unwrap();
        drop(closed);

        let open = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let open_addr = open.local_addr().unwrap();

        let chosen = select_reachable_addr(&[closed_addr, open_addr]).await;
        assert_eq!(chosen, open_addr);
    }

    #[test]
    fn format_connect_ip_brackets_ipv6() {
        assert_eq!(format_connect_ip("127.0.0.1".parse().unwrap()), "127.0.0.1");
        assert_eq!(format_connect_ip("::1".parse().unwrap()), "[::1]");
    }

    #[test]
    fn rfc8215_nat64_local_prefix_handles_48_56_64_and_96_embeddings() {
        assert!(is_blocked_metadata_ip(
            "64:ff9b:1:a9fe:00a9:fe00:0101:0101".parse().unwrap()
        ));
        assert!(is_blocked_metadata_ip(
            "64:ff9b:1::169.254.169.254".parse().unwrap()
        ));
        assert!(!is_blocked_metadata_ip(
            "64:ff9b:1:c0a8:0001:0a00::".parse().unwrap()
        ));
        assert!(!is_blocked_metadata_ip(
            "64:ff9b:1::10.0.0.5".parse().unwrap()
        ));
        assert!(!is_blocked_metadata_ip(
            "64:ff9b:1:0001::10.0.0.5".parse().unwrap()
        ));
        assert!(!is_blocked_metadata_ip(
            "64:ff9b:1:c0a8:0000:0a00::".parse().unwrap()
        ));
        assert!(!is_blocked_metadata_ip(
            "64:ff9b:1:1:00c0:a801:e000::".parse().unwrap()
        ));
        assert!(is_blocked_metadata_ip("64:ff9b:1::".parse().unwrap()));
    }
}
