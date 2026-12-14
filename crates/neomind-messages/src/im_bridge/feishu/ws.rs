//! Feishu WebSocket long-connection client.
//!
//! Built on top of the `pbbp2` wire codec (Task 1). Drives the full Feishu
//! WS long-connection lifecycle described in
//! `larksuite/node-sdk`'s `ws-client/index.ts`:
//!
//! 1. **endpoint** — `POST {domain}/callback/ws/endpoint` with
//!    `{AppID, AppSecret}` + `locale: zh` header → `{code, data:{URL,
//!    ClientConfig:{PingInterval, ReconnectCount, ReconnectInterval,
//!    ReconnectNonce}}}`. `code != 0` (system_busy/internal_error) is retried.
//!    `PingInterval`/`ReconnectInterval`/`ReconnectNonce` are **seconds**; we
//!    convert to `Duration` (no ×1000 needed for `Duration::from_secs`, but the
//!    field names come from the JS world where they'd be ×1000 → ms).
//! 2. **WS connect** to `URL` (the querystring carries `device_id` /
//!    `service_id`; `service_id` is the pbbp2 `service` field).
//! 3. **ping loop** — every `PingInterval` send a pbbp2 *control* ping frame
//!    (`Frame::ping(0, 0, service_id)`).
//! 4. **dispatch** — decode each binary frame and route by `method`:
//!    - `control`: `type=ping` ignored, `type=pong` → payload JSON updates the
//!      live `ClientConfig` (ping interval / reconnect params).
//!    - `data`: `type=event` → shard-merge by `message_id` (`DataCache`,
//!      collect `sum` shards ordered by `seq`) → on completion call
//!      `event_handler(merged_json_bytes)` and ack the frame.
//! 5. **reconnect** — on WS error/close, back off by
//!    `ReconnectInterval + rand(0..=ReconnectNonce)` seconds; `ReconnectCount<0`
//!    means retry forever.
//!
//! This module is deliberately decoupled from the `EventBus` / `ImBridge` trait
//! — it only **receives events + acks + pings**. Task 4 (`FeishuBridge`) wires
//! the `event_handler` closure to publish `ImMessageReceived` and supplies the
//! outbound REST reply path.
//!
//! ## Event output interface — why a closure, not an `mpsc` channel
//!
//! `start()` takes `event_handler: impl Fn(Vec<u8>) + Send + 'static`.
//! Rationale (vs an `mpsc::Sender<Vec<u8>>`):
//! - **Caller ergonomics** — the `FeishuBridge` (Task 4) owns both the WS client
//!   and the `EventBus`; a closure captures both by move and `tokio::spawn`s the
//!   async publish inline. No extra consumer task / receiver plumbing.
//! - **Single consumer** — there is exactly one reader task; a channel's
//!   multi-producer flexibility is unused, so the channel just adds an
//!   intermediary.
//! - The closure is called sequentially from the WS read loop, so `Fn` + `Send`
//!   (no `Sync`) is the minimal bound.
//!
//! Tests pass a closure that pushes into an `Arc<Mutex<Vec<Vec<u8>>>>`.

use super::pbbp2::{header_key, message_type, Frame, FrameType, Header};
use anyhow::{anyhow, Context, Result};
use rand::Rng;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio_tungstenite::{connect_async, tungstenite::Message};

/// Default Feishu open-platform domain.
pub const DEFAULT_DOMAIN: &str = "https://open.feishu.cn";

/// `POST` path for the WS endpoint lookup. The literal `()` is part of the
/// path (matches `larksuite/node-sdk`).
const ENDPOINT_PATH: &str = "/callback/ws/endpoint";

/// Per-connection client config negotiated with the server.
#[derive(Debug, Clone)]
pub(crate) struct EndpointConfig {
    /// Full `ws(s)://...?device_id=..&service_id=..` URL.
    url: String,
    /// `service_id` parsed from the URL querystring — the pbbp2 `service` field.
    service_id: i32,
    ping_interval: Duration,
    /// `< 0` ⇒ retry forever.
    reconnect_count: i64,
    reconnect_interval: Duration,
    /// Random jitter ceiling (seconds) added to `reconnect_interval`.
    reconnect_nonce: u64,
}

impl EndpointConfig {
    /// Minimum allowed ping interval (seconds) to prevent server-supplied 0s
    /// values from causing a tight ping spin loop.
    const MIN_PING_INTERVAL_SECS: u64 = 5;

    /// Parse the endpoint response `data` payload. `url` is `data.URL`,
    /// `cfg` is `data.ClientConfig`.
    fn from_parts(url: String, cfg: &serde_json::Value) -> Result<Self> {
        let get_u64 = |k: &str| cfg.get(k).and_then(|v| v.as_u64());
        // PingInterval/ReconnectInterval are seconds (JS world ×1000 → ms).
        // Clamp ping_interval >= 5s so a zero/tiny value can't hot-spin pings.
        let ping_secs = get_u64("PingInterval")
            .unwrap_or(30)
            .max(Self::MIN_PING_INTERVAL_SECS);
        let ping_interval = Duration::from_secs(ping_secs);
        let reconnect_interval = Duration::from_secs(get_u64("ReconnectInterval").unwrap_or(3));
        // ReconnectCount is a signed int (< 0 ⇒ infinite); JSON number → i64.
        let reconnect_count = cfg
            .get("ReconnectCount")
            .and_then(|v| v.as_i64())
            .unwrap_or(-1);
        let reconnect_nonce = get_u64("ReconnectNonce").unwrap_or(1);

        // service_id lives in the URL querystring (not the config body).
        let service_id = parse_service_id(&url).unwrap_or(0);

        Ok(Self {
            url,
            service_id,
            ping_interval,
            reconnect_count,
            reconnect_interval,
            reconnect_nonce,
        })
    }
}

/// Extract `service_id` (i32) from a URL querystring. Returns `None` if absent
/// or unparseable (caller falls back to 0 — matches node-sdk's tolerant behavior).
fn parse_service_id(url: &str) -> Option<i32> {
    let q = url.split_once('?').map(|(_, q)| q)?;
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "service_id" {
                return v.parse().ok();
            }
        }
    }
    None
}

/// Shard-merge cache for multi-frame events.
///
/// Feishu splits a single large event across `sum` data frames, each tagged
/// with the same `message_id` and a 1-indexed `seq`. We buffer fragments per
/// `message_id`; once we hold `sum` shards we concatenate (ordered by `seq`)
/// and emit the assembled payload. Bounded to 256 concurrent partial messages
/// with a 60s TTL so incomplete shards cannot leak memory unboundedly.
struct DataCache {
    /// message_id → (seq → payload fragment). `BTreeMap` keeps `seq` sorted.
    shards: HashMap<String, BTreeMap<u64, Vec<u8>>>,
    /// message_id → expected total shard count (`sum`).
    sums: HashMap<String, u64>,
    /// message_id → first-seen timestamp for TTL expiration & oldest-eviction.
    timestamps: HashMap<String, std::time::Instant>,
    /// Total buffered payload bytes across all incomplete shards.
    total_bytes: usize,
}

impl DataCache {
    const MAX_ENTRIES: usize = 256;
    const MAX_BUFFERED_BYTES: usize = 4 * 1024 * 1024;
    const ENTRY_TTL: Duration = Duration::from_secs(60);

    fn new() -> Self {
        Self {
            shards: HashMap::new(),
            sums: HashMap::new(),
            timestamps: HashMap::new(),
            total_bytes: 0,
        }
    }

    fn remove_entry(&mut self, key: &str) {
        if let Some(map) = self.shards.remove(key) {
            let entry_bytes: usize = map.values().map(Vec::len).sum();
            self.total_bytes = self.total_bytes.saturating_sub(entry_bytes);
        }
        self.sums.remove(key);
        self.timestamps.remove(key);
    }

    fn evict_oldest(&mut self, exclude_key: Option<&str>) -> bool {
        let oldest = self
            .timestamps
            .iter()
            .filter(|(k, _)| Some(k.as_str()) != exclude_key)
            .min_by_key(|(_, ts)| *ts)
            .map(|(k, _)| k.clone());
        if let Some(oldest_key) = oldest {
            self.remove_entry(&oldest_key);
            true
        } else {
            false
        }
    }

    fn prune_expired(&mut self, now: std::time::Instant) {
        let expired: Vec<String> = self
            .timestamps
            .iter()
            .filter_map(|(k, ts)| {
                if now.saturating_duration_since(*ts) > Self::ENTRY_TTL {
                    Some(k.clone())
                } else {
                    None
                }
            })
            .collect();
        for k in expired {
            self.remove_entry(&k);
        }
    }

    /// Buffer one shard. Returns `Some(merged)` when the final shard arrives
    /// (shard count reaches `sum`); the entry is dropped from the cache on
    /// completion so a retried duplicate (after our ack) starts fresh.
    fn insert(
        &mut self,
        message_id: &str,
        seq: u64,
        sum: u64,
        payload: Vec<u8>,
    ) -> Option<Vec<u8>> {
        if sum == 0 || payload.len() > Self::MAX_BUFFERED_BYTES {
            return None;
        }

        let now = std::time::Instant::now();
        self.prune_expired(now);

        if !self.shards.contains_key(message_id) && self.shards.len() >= Self::MAX_ENTRIES {
            // Evict oldest incomplete entry to maintain hard bound.
            self.evict_oldest(None);
        }

        // Account for replacing an existing seq shard if present.
        let prev_seq_len = self
            .shards
            .get(message_id)
            .and_then(|m| m.get(&seq))
            .map(Vec::len)
            .unwrap_or(0);
        let added_bytes = payload.len().saturating_sub(prev_seq_len);
        while self.total_bytes.saturating_add(added_bytes) > Self::MAX_BUFFERED_BYTES {
            if !self.evict_oldest(Some(message_id)) {
                return None;
            }
        }
        // Also check if replacing within this same message exceeds MAX_BUFFERED_BYTES
        let current_msg_bytes: usize = self
            .shards
            .get(message_id)
            .map(|m| m.values().map(Vec::len).sum())
            .unwrap_or(0);
        if current_msg_bytes
            .saturating_sub(prev_seq_len)
            .saturating_add(payload.len())
            > Self::MAX_BUFFERED_BYTES
        {
            self.remove_entry(message_id);
            return None;
        }

        self.timestamps.entry(message_id.to_string()).or_insert(now);
        self.sums.insert(message_id.to_string(), sum);
        let entry = self.shards.entry(message_id.to_string()).or_default();
        // Last-write-wins per seq; Feishu shouldn't resend differing bytes for
        // the same (message_id, seq), so this is just defensive.
        if let Some(old) = entry.insert(seq, payload) {
            self.total_bytes = self.total_bytes.saturating_sub(old.len());
        }
        if let Some(inserted) = entry.get(&seq) {
            self.total_bytes = self.total_bytes.saturating_add(inserted.len());
        }

        let expected = *self.sums.get(message_id).unwrap_or(&0);
        if expected > 0 && (entry.len() as u64) >= expected {
            // Collect ordered by seq, concatenate.
            let mut merged = Vec::new();
            for chunk in entry.values() {
                merged.extend_from_slice(chunk);
            }
            self.remove_entry(message_id);
            Some(merged)
        } else {
            None
        }
    }
}

/// Feishu WS long-connection client.
///
/// One client drives a single WS connection (Feishu's protocol is one conn per
/// app). The caller spawns `start()` (mirrors `TelegramBridge::start`); `stop()`
/// flips the running flag so the connect/read/ping loops unwind within ~one
/// ping tick or backoff sleep.
pub struct FeishuWsClient {
    app_id: String,
    app_secret: String,
    domain: String,
    client: reqwest::Client,
    /// Cancellation flag: `start()` sets true, `stop()` sets false.
    running: Arc<AtomicBool>,
    /// Permanent stop guard so a `stop()` arriving before `start_async()` is
    /// first polled prevents spawning a zombie reconnect loop.
    stopped: Arc<AtomicBool>,
    /// Handle of the spawned connection loop, so `stop()` can abort it for a
    /// prompt teardown even if it's parked in a long backoff.
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl FeishuWsClient {
    pub fn new(
        app_id: impl Into<String>,
        app_secret: impl Into<String>,
        domain: Option<String>,
    ) -> Self {
        // Generous timeout: endpoint.all() is normally fast (<1s) but the
        // Feishu open platform occasionally stalls under load; 10s connect
        // catches dead gates without hanging reconnects.
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            app_id: app_id.into(),
            app_secret: app_secret.into(),
            domain: domain
                .map(|d| d.trim().trim_end_matches('/').to_string())
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| DEFAULT_DOMAIN.to_string()),
            client,
            running: Arc::new(AtomicBool::new(false)),
            stopped: Arc::new(AtomicBool::new(false)),
            handle: Mutex::new(None),
        }
    }

    /// Connection-acceptance check (for tests / introspection).
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Spawn the connect → ping → dispatch → reconnect loop with a sync event handler.
    pub async fn start<F>(self: Arc<Self>, event_handler: F)
    where
        F: Fn(Vec<u8>) + Send + Sync + 'static,
    {
        self.start_async(move |payload| {
            event_handler(payload);
            std::future::ready(true)
        })
        .await;
    }

    /// Spawn the connect → ping → dispatch → reconnect loop with an async event handler
    /// returning `true` if the event was handled/published and should be 200-ACKed.
    pub async fn start_async<F, Fut>(self: Arc<Self>, event_handler: F)
    where
        F: Fn(Vec<u8>) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = bool> + Send + 'static,
    {
        struct RunningGuard(Arc<AtomicBool>);
        impl Drop for RunningGuard {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }

        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        // Guard against double-start: if already running, do nothing.
        if self
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let this = self.clone();
        let handle = tokio::spawn(async move {
            let _guard = RunningGuard(this.running.clone());
            if let Err(e) = this.run_loop(event_handler).await {
                tracing::error!(error = %e, "feishu ws client loop exited with error");
            }
        });
        *self.handle.lock().await = Some(handle);
    }

    /// Stop the client: flip the flag and abort the spawned task. Idempotent.
    pub async fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.running.store(false, Ordering::SeqCst);
        if let Some(h) = self.handle.lock().await.take() {
            h.abort();
        }
    }

    /// Outer loop: fetch endpoint → connect → run connection until disconnect →
    /// back off → repeat. Respects `running` and `reconnect_count`.
    async fn run_loop<F, Fut>(&self, event_handler: F) -> Result<()>
    where
        F: Fn(Vec<u8>) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = bool> + Send + 'static,
    {
        let mut attempts: i64 = 0;
        loop {
            if !self.running.load(Ordering::SeqCst) {
                return Ok(());
            }

            let cfg = match self.fetch_endpoint().await {
                Ok(c) => c,
                Err(e) => {
                    let scrubbed = crate::manager::scrub_credentials(&e.to_string());
                    tracing::warn!(error = %scrubbed, "feishu endpoint fetch failed");
                    attempts += 1;
                    if !self.should_retry(attempts, -1) {
                        return Err(anyhow!(
                            "endpoint fetch gave up after {} attempts",
                            attempts
                        ));
                    }
                    let delay = self.reconnect_backoff(3, 1, attempts);
                    self.sleep_interruptible(delay).await;
                    continue;
                }
            };
            tracing::info!(
                ping_interval_secs = cfg.ping_interval.as_secs(),
                service_id = cfg.service_id,
                "feishu ws endpoint acquired; connecting"
            );

            match tokio::time::timeout(Duration::from_secs(15), connect_async(&cfg.url)).await {
                Ok(Ok((stream, _resp))) => {
                    tracing::info!("feishu ws connected");
                    // Reset attempts only after a clean connect — a flapping
                    // endpoint shouldn't silently zero the failure counter.
                    attempts = 0;
                    // Connection-scoped mutable config (pong can update it).
                    let mut live_cfg = cfg.clone();
                    self.run_connection(&mut live_cfg, stream, &event_handler)
                        .await;
                    tracing::info!("feishu ws connection ended; will reconnect");
                }
                Ok(Err(e)) => {
                    let scrubbed = crate::manager::scrub_credentials(&e.to_string());
                    tracing::warn!(error = %scrubbed, "feishu ws connect failed");
                    attempts += 1;
                    if !self.should_retry(attempts, cfg.reconnect_count) {
                        return Err(anyhow!(
                            "ws connect gave up after {} attempts (reconnect_count={})",
                            attempts,
                            cfg.reconnect_count
                        ));
                    }
                }
                Err(_) => {
                    tracing::warn!("feishu ws connect timed out after 15s");
                    attempts += 1;
                    if !self.should_retry(attempts, cfg.reconnect_count) {
                        return Err(anyhow!(
                            "ws connect timed out after {} attempts (reconnect_count={})",
                            attempts,
                            cfg.reconnect_count
                        ));
                    }
                }
            }

            if !self.running.load(Ordering::SeqCst) {
                return Ok(());
            }
            let delay = self.reconnect_backoff(
                cfg.reconnect_interval.as_secs(),
                cfg.reconnect_nonce,
                attempts,
            );
            self.sleep_interruptible(delay).await;
        }
    }

    /// `ReconnectCount < 0` ⇒ infinite retries; otherwise bound by the count.
    fn should_retry(&self, attempts: i64, reconnect_count: i64) -> bool {
        if reconnect_count < 0 {
            return true;
        }
        attempts <= reconnect_count
    }

    /// Reconnect backoff: `interval_secs + rand(0..=nonce)` seconds.
    fn endpoint_backoff(&self, interval_secs: u64, nonce: u64) -> Duration {
        let jitter = if nonce == 0 {
            0
        } else {
            rand::thread_rng().gen_range(0..=nonce)
        };
        Duration::from_secs(interval_secs.saturating_add(jitter))
    }

    /// Exponential reconnect backoff capped at 60s when consecutive failures occur.
    fn reconnect_backoff(&self, base_secs: u64, nonce: u64, attempts: i64) -> Duration {
        const MAX_BACKOFF_SECS: u64 = 60;
        if attempts <= 0 {
            return self
                .endpoint_backoff(base_secs, nonce)
                .min(Duration::from_secs(MAX_BACKOFF_SECS));
        }
        let exp = (attempts as u32).saturating_sub(1).min(6);
        let scaled = base_secs
            .max(1)
            .saturating_mul(1u64 << exp)
            .min(MAX_BACKOFF_SECS);
        let jitter = if nonce == 0 {
            0
        } else {
            rand::thread_rng().gen_range(0..=nonce)
        };
        Duration::from_secs(scaled.saturating_add(jitter).min(MAX_BACKOFF_SECS))
    }

    /// Sleep that yields to `stop()` quickly (checks `running` every 200ms).
    async fn sleep_interruptible(&self, dur: Duration) {
        let mut remaining = dur;
        let step = Duration::from_millis(200);
        while !remaining.is_zero() {
            if !self.running.load(Ordering::SeqCst) {
                return;
            }
            let s = remaining.min(step);
            tokio::time::sleep(s).await;
            remaining = remaining.saturating_sub(s);
        }
    }

    /// Fetch the WS endpoint config from `{domain}/callback/ws/endpoint`.
    ///
    /// Retries on `code != 0` (system_busy / internal_error) a few times before
    /// surfacing the error to the outer reconnect loop.
    async fn fetch_endpoint(&self) -> Result<EndpointConfig> {
        let url = format!("{}{}", self.domain, ENDPOINT_PATH);
        // node-sdk retries endpoint fetch up to 4× on code!=0 (system_busy).
        for attempt in 0..4u32 {
            let resp = self
                .client
                .post(&url)
                .header("locale", "zh")
                .json(&serde_json::json!({
                    "AppID": self.app_id,
                    "AppSecret": self.app_secret,
                }))
                .send()
                .await
                .context("endpoint POST failed")?;

            let v: serde_json::Value = resp.json().await.context("endpoint JSON decode")?;
            let code = v.get("code").and_then(|c| c.as_i64()).unwrap_or(-1);
            if code == 0 {
                let data = v
                    .get("data")
                    .ok_or_else(|| anyhow!("endpoint response missing `data`"))?;
                let ws_url = data
                    .get("URL")
                    .and_then(|u| u.as_str())
                    .ok_or_else(|| anyhow!("endpoint `data.URL` missing"))?
                    .to_string();
                let client_cfg = data
                    .get("ClientConfig")
                    .ok_or_else(|| anyhow!("endpoint `data.ClientConfig` missing"))?;
                return EndpointConfig::from_parts(ws_url, client_cfg);
            }
            tracing::warn!(code, attempt, "endpoint non-zero code; retrying");
            // Brief pause between code!=0 retries (node-sdk uses ~1s).
            self.sleep_interruptible(Duration::from_secs(1)).await;
        }
        Err(anyhow!("endpoint fetch exhausted retries (code != 0)"))
    }

    /// Inner read/ping loop for one WS connection. Returns when the stream ends
    /// or errors (caller then reconnects). Updates `cfg` in place on pong.
    async fn run_connection<F, Fut>(
        &self,
        cfg: &mut EndpointConfig,
        stream: tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        event_handler: &F,
    ) where
        F: Fn(Vec<u8>) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = bool> + Send + 'static,
    {
        use futures::SinkExt as _;
        use futures::StreamExt;

        let (mut write, mut read) = stream.split();
        let mut cache = DataCache::new();

        let mut ping = tokio::time::interval(cfg.ping_interval);
        ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let _ = ping.tick().await;
        let mut last_activity = tokio::time::Instant::now();

        loop {
            if !self.running.load(Ordering::SeqCst) {
                break;
            }

            let liveness_deadline = last_activity + cfg.ping_interval.saturating_mul(3);

            tokio::select! {
                msg = read.next() => {
                    match msg {
                        Some(Ok(Message::Binary(bytes))) => {
                            last_activity = tokio::time::Instant::now();
                            tracing::debug!(len = bytes.len(), "feishu ws received binary frame");
                            let prev_ping = cfg.ping_interval;
                            if !self.handle_frame(&mut write, cfg, &mut cache, &bytes, event_handler).await {
                                break;
                            }
                            if cfg.ping_interval != prev_ping {
                                ping = tokio::time::interval(cfg.ping_interval);
                                ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                                let _ = ping.tick().await;
                            }
                        }
                        Some(Ok(Message::Ping(p))) => {
                            last_activity = tokio::time::Instant::now();
                            let _ = p;
                        }
                        Some(Ok(Message::Pong(_))) => {
                            last_activity = tokio::time::Instant::now();
                        }
                        Some(Ok(Message::Close(_))) => {
                            tracing::info!("feishu ws peer closed");
                            break;
                        }
                        Some(Ok(_)) => {
                            last_activity = tokio::time::Instant::now();
                        }
                        Some(Err(e)) => {
                            tracing::warn!(error = %e, "feishu ws read error");
                            break;
                        }
                        None => {
                            tracing::info!("feishu ws stream ended");
                            break;
                        }
                    }
                }
                _ = ping.tick() => {
                    let frame = Frame::ping(0, 0, cfg.service_id);
                    match tokio::time::timeout(
                        Duration::from_secs(10),
                        write.send(Message::Binary(frame.encode())),
                    )
                    .await
                    {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => {
                            tracing::warn!(error = %e, "feishu ws ping send failed; reconnecting");
                            break;
                        }
                        Err(_) => {
                            tracing::warn!("feishu ws ping send timed out after 10s; reconnecting");
                            break;
                        }
                    }
                }
                _ = tokio::time::sleep_until(liveness_deadline) => {
                    tracing::warn!(
                        timeout_secs = cfg.ping_interval.saturating_mul(3).as_secs(),
                        "feishu ws read/pong liveness deadline exceeded; reconnecting"
                    );
                    break;
                }
            }
        }
    }

    /// Decode + dispatch one binary frame. Returns `false` if ACK write failed
    /// (caller must break and reconnect).
    async fn handle_frame<F, Fut>(
        &self,
        write: &mut futures::stream::SplitSink<
            tokio_tungstenite::WebSocketStream<
                tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
            >,
            Message,
        >,
        cfg: &mut EndpointConfig,
        cache: &mut DataCache,
        bytes: &[u8],
        event_handler: &F,
    ) -> bool
    where
        F: Fn(Vec<u8>) -> Fut + Sync,
        Fut: std::future::Future<Output = bool> + Send,
    {
        let frame = match Frame::decode(bytes) {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!(error = ?e, "feishu ws frame decode failed; dropping");
                return true;
            }
        };
        let htype = header_value(&frame, header_key::TYPE).unwrap_or("");
        tracing::debug!(
            frame_type = ?frame.frame_type,
            msg_type = %htype,
            has_payload = frame.payload.is_some(),
            "feishu ws frame decoded"
        );
        match frame.frame_type {
            FrameType::Control => {
                self.handle_control(cfg, &frame);
                true
            }
            FrameType::Data => {
                let started = std::time::Instant::now();
                let should_ack = self.handle_data(cache, &frame, event_handler).await;
                if should_ack {
                    let biz_rt = started.elapsed().as_millis().to_string();
                    let ack = Self::build_ack(&frame, biz_rt);
                    use futures::SinkExt as _;
                    match tokio::time::timeout(
                        Duration::from_secs(10),
                        write.send(Message::Binary(ack.encode())),
                    )
                    .await
                    {
                        Ok(Ok(())) => true,
                        Ok(Err(e)) => {
                            tracing::warn!(error = %e, "feishu ws ack send failed; reconnecting");
                            false
                        }
                        Err(_) => {
                            tracing::warn!("feishu ws ack send timed out after 10s; reconnecting");
                            false
                        }
                    }
                } else {
                    true
                }
            }
        }
    }

    /// `control` frame: update live config on pong; ignore ping.
    fn handle_control(&self, cfg: &mut EndpointConfig, frame: &Frame) {
        let htype = header_value(frame, header_key::TYPE).unwrap_or("");
        match htype {
            message_type::PONG => {
                // Payload is JSON `{PingInterval, ReconnectCount, ReconnectInterval, ReconnectNonce}`.
                if let Some(payload) = &frame.payload {
                    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(payload) {
                        if let Ok(updated) = EndpointConfig::from_parts(cfg.url.clone(), &v) {
                            // Preserve service_id/url (pong payload doesn't carry them);
                            // only refresh the negotiated timing fields.
                            cfg.ping_interval = updated.ping_interval;
                            cfg.reconnect_count = updated.reconnect_count;
                            cfg.reconnect_interval = updated.reconnect_interval;
                            cfg.reconnect_nonce = updated.reconnect_nonce;
                            tracing::debug!(
                                ping_secs = cfg.ping_interval.as_secs(),
                                "feishu ws pong updated config"
                            );
                        }
                    }
                }
            }
            message_type::PING => {
                // Server-initiated ping — ignore (we send the pings; Feishu
                // doesn't normally send control pings, but tolerate it).
            }
            _ => {}
        }
    }

    /// `data` frame: shard-merge on `type=event`, fire handler on completion.
    /// Returns `true` if the frame should be acked.
    async fn handle_data<F, Fut>(
        &self,
        cache: &mut DataCache,
        frame: &Frame,
        event_handler: &F,
    ) -> bool
    where
        F: Fn(Vec<u8>) -> Fut + Sync,
        Fut: std::future::Future<Output = bool> + Send,
    {
        let htype = header_value(frame, header_key::TYPE).unwrap_or("");
        if htype != message_type::EVENT {
            // Non-event data (e.g. `card`) — still ack per protocol.
            return true;
        }
        let message_id = match header_value(frame, header_key::MESSAGE_ID) {
            Some(m) => m.to_string(),
            None => return true, // can't merge without an id; still ack.
        };
        let sum: u64 = header_value(frame, header_key::SUM)
            .and_then(|s| s.parse().ok())
            .unwrap_or(1);
        let seq: u64 = header_value(frame, header_key::SEQ)
            .and_then(|s| s.parse().ok())
            .unwrap_or(1);
        let payload = frame.payload.clone().unwrap_or_default();
        tracing::debug!(
            message_id = %message_id, sum, seq,
            payload_len = payload.len(),
            "feishu ws data event shard received"
        );

        if let Some(merged) = cache.insert(&message_id, seq, sum, payload) {
            tracing::debug!(
                message_id = %message_id,
                merged_len = merged.len(),
                "feishu ws event fully merged -> invoking handler"
            );
            match tokio::time::timeout(Duration::from_secs(5), event_handler(merged)).await {
                Ok(true) => return true,
                Ok(false) => {
                    tracing::warn!(
                        message_id = %message_id,
                        "feishu event handler returned false; skipping 200 ack"
                    );
                    return false;
                }
                Err(_) => {
                    tracing::warn!(
                        message_id = %message_id,
                        "feishu event handler timed out; skipping 200 ack"
                    );
                    return false;
                }
            }
        }
        // Ack intermediate shards individually so the server stops retrying them.
        true
    }

    /// Build an ack frame: clone of the source + appended `biz_rt` header +
    /// `{"code":200}` JSON payload.
    fn build_ack(src: &Frame, biz_rt: String) -> Frame {
        let mut headers = src.headers.clone();
        headers.push(Header::new(header_key::BIZ_RT, biz_rt));
        Frame {
            seq_id: src.seq_id,
            log_id: src.log_id,
            service: src.service,
            frame_type: FrameType::Data,
            headers,
            payload_encoding: Some("json".to_string()),
            payload_type: None,
            payload: Some(serde_json::to_vec(&serde_json::json!({"code":200})).unwrap_or_default()),
            log_id_new: src.log_id_new.clone(),
        }
    }
}

/// Look up a header `value` by `key` on a frame.
fn header_value<'a>(frame: &'a Frame, key: &str) -> Option<&'a str> {
    frame
        .headers
        .iter()
        .find(|h| h.key == key)
        .map(|h| h.value.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::post, Json, Router};
    use futures::{SinkExt, StreamExt};
    use std::net::SocketAddr;
    use std::sync::Mutex as StdMutex;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    // ── unit: service_id parse ────────────────────────────────────────────────

    #[test]
    fn parse_service_id_from_query() {
        assert_eq!(
            parse_service_id("wss://x/callback?device_id=d1&service_id=42&t=1"),
            Some(42)
        );
        assert_eq!(parse_service_id("wss://x/callback?device_id=d1"), None);
        assert_eq!(parse_service_id("wss://x/callback"), None);
        assert_eq!(
            parse_service_id("ws://127.0.0.1:9/?service_id=-7"),
            Some(-7)
        );
    }

    // ── unit: EndpointConfig parse ────────────────────────────────────────────

    #[test]
    fn endpoint_config_from_json_seconds() {
        let cfg_val = serde_json::json!({
            "PingInterval": 30,
            "ReconnectCount": -1,
            "ReconnectInterval": 3,
            "ReconnectNonce": 1
        });
        let cfg = EndpointConfig::from_parts(
            "wss://open.feishu.cn/callback?device_id=abc&service_id=77".into(),
            &cfg_val,
        )
        .unwrap();
        assert_eq!(cfg.service_id, 77);
        assert_eq!(cfg.ping_interval, Duration::from_secs(30));
        assert_eq!(cfg.reconnect_count, -1);
        assert_eq!(cfg.reconnect_interval, Duration::from_secs(3));
        assert_eq!(cfg.reconnect_nonce, 1);
    }

    // ── unit: DataCache shard merge ───────────────────────────────────────────

    #[test]
    fn data_cache_single_shard_emits_immediately() {
        let mut c = DataCache::new();
        let out = c.insert("m1", 1, 1, b"hello".to_vec());
        assert_eq!(out, Some(b"hello".to_vec()));
    }

    #[test]
    fn data_cache_multi_shard_concat_in_seq_order() {
        let mut c = DataCache::new();
        // deliver out of order
        assert!(c.insert("m2", 2, 2, b"WORLD".to_vec()).is_none());
        let out = c.insert("m2", 1, 2, b"hello ".to_vec());
        assert_eq!(out.as_deref(), Some(&b"hello WORLD"[..]));
        // entry dropped after completion
        assert!(c.shards.is_empty() && c.sums.is_empty());
    }

    #[test]
    fn data_cache_completion_drains_entry_for_retry_safety() {
        let mut c = DataCache::new();
        c.insert("m3", 1, 2, b"a".to_vec());
        c.insert("m3", 2, 2, b"b".to_vec());
        // retried duplicate after ack must start fresh, not falsely "complete"
        assert!(c.insert("m3", 1, 2, b"a".to_vec()).is_none());
    }

    #[test]
    fn endpoint_config_clamps_ping_interval_to_minimum_5s() {
        let cfg_val = serde_json::json!({ "PingInterval": 0 });
        let cfg = EndpointConfig::from_parts("wss://open.feishu.cn/cb".into(), &cfg_val).unwrap();
        assert_eq!(cfg.ping_interval, Duration::from_secs(5));

        let cfg_val_small = serde_json::json!({ "PingInterval": 2 });
        let cfg2 =
            EndpointConfig::from_parts("wss://open.feishu.cn/cb".into(), &cfg_val_small).unwrap();
        assert_eq!(cfg2.ping_interval, Duration::from_secs(5));
    }

    #[test]
    fn data_cache_caps_incomplete_entries_at_256() {
        let mut c = DataCache::new();
        for i in 0..300 {
            assert!(c.insert(&format!("msg-{i}"), 1, 2, vec![1]).is_none());
        }
        assert!(
            c.shards.len() <= DataCache::MAX_ENTRIES,
            "cache must stay bounded to {} entries, got {}",
            DataCache::MAX_ENTRIES,
            c.shards.len()
        );
        assert_eq!(c.shards.len(), c.sums.len());
        assert_eq!(c.shards.len(), c.timestamps.len());
    }

    // ── unit: ack frame shape ─────────────────────────────────────────────────

    #[test]
    fn ack_frame_carries_biz_rt_and_200() {
        let src = Frame::event(5, 6, 9, "om_x", 2, 1, br#"{"e":"x"}"#.to_vec());
        let ack = FeishuWsClient::build_ack(&src, "12".to_string());
        assert_eq!(ack.frame_type, FrameType::Data);
        assert_eq!(ack.seq_id, 5);
        assert_eq!(ack.service, 9);
        // original 4 headers + biz_rt
        assert_eq!(ack.headers.len(), 5);
        assert_eq!(
            ack.headers
                .iter()
                .find(|h| h.key == "biz_rt")
                .map(|h| h.value.as_str()),
            Some("12")
        );
        let payload_str = std::str::from_utf8(ack.payload.as_deref().unwrap()).unwrap();
        assert_eq!(payload_str, "{\"code\":200}");
        // round-trips through pbbp2
        let decoded = Frame::decode(&ack.encode()).unwrap();
        assert_eq!(decoded.headers.len(), 5);
    }

    // ── integration: full WS flow against an in-process mock ──────────────────
    //
    // Mock = axum HTTP for endpoint.all() + a tokio-tungstenite echo-ish WS
    // server that: receives a ping, pushes (a) one complete event and (b) one
    // sum=2 sharded event, and reads back the acks. We then assert the client's
    // event_handler saw exactly [complete_payload, merged_payload] and the
    // server saw ≥1 ping + 3 acks.

    async fn spawn_endpoint_http(ws_url: String) -> SocketAddr {
        let app = Router::new().route(
            ENDPOINT_PATH,
            post(move |Json(_): Json<serde_json::Value>| async move {
                Json(serde_json::json!({
                    "code": 0,
                    "data": {
                        "URL": ws_url,
                        "ClientConfig": {
                            "PingInterval": 1,
                            "ReconnectCount": 5,
                            "ReconnectInterval": 1,
                            "ReconnectNonce": 0
                        }
                    }
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        addr
    }

    /// Collected evidence from the mock WS server side.
    struct ServerObs {
        pings: u32,
        acks: Vec<Frame>,
    }

    /// Run the mock WS server for one accepted connection.
    async fn run_mock_ws(listener: TcpListener) -> ServerObs {
        let (stream, _addr) = listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        let mut pings = 0u32;
        let mut acks: Vec<Frame> = Vec::new();

        // Drive sends + receives concurrently. The reader collects pings/acks;
        // the writer pushes the scripted frames with brief spacing.
        let writer = tokio::spawn(async move {
            // (1) complete single-shard event
            let payload_a = br#"{"schema":"2.0","event":{"chat_id":"oc_full"}}"#.to_vec();
            let f1 = Frame::event(101, 1, 42, "msg_full", 1, 1, payload_a);
            ws.send(Message::Binary(f1.encode())).await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;

            // (2) sharded event, sum=2, seq=1
            let f2 = Frame::event(102, 2, 42, "msg_split", 2, 1, b"{\"part1\":".to_vec());
            ws.send(Message::Binary(f2.encode())).await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;

            // (3) sharded event, sum=2, seq=2
            let f3 = Frame::event(103, 3, 42, "msg_split", 2, 2, br#""part2"}"#.to_vec());
            ws.send(Message::Binary(f3.encode())).await.unwrap();

            ws
        });

        // Reader: read until close or enough messages. We expect ≥1 ping + 3 acks.
        let mut ws = writer.await.unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let msg = match tokio::time::timeout(remaining, ws.next()).await {
                Ok(Some(Ok(m))) => m,
                _ => break,
            };
            if let Message::Binary(b) = msg {
                if let Ok(f) = Frame::decode(&b) {
                    match f.frame_type {
                        FrameType::Control => {
                            if header_value(&f, header_key::TYPE) == Some(message_type::PING) {
                                pings += 1;
                            }
                        }
                        FrameType::Data => {
                            // ack = data frame whose payload is {"code":200}
                            if let Some(p) = &f.payload {
                                if String::from_utf8_lossy(p).contains("\"code\":200") {
                                    acks.push(f);
                                }
                            }
                        }
                    }
                }
            }
            if pings >= 1 && acks.len() >= 3 {
                // got what we need; give the client a moment to finish, then stop
                tokio::time::sleep(Duration::from_millis(150)).await;
                break;
            }
        }
        ServerObs { pings, acks }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn ws_client_full_flow_complete_and_sharded_events() {
        // --- mock WS server ---
        let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_port = ws_listener.local_addr().unwrap().port();
        let ws_url = format!("ws://127.0.0.1:{ws_port}/?device_id=dev1&service_id=42");
        let server_task = tokio::spawn(run_mock_ws(ws_listener));

        // --- mock HTTP endpoint ---
        let http_addr = spawn_endpoint_http(ws_url).await;
        let http_base = format!("http://{}", http_addr);

        // --- client ---
        let client = Arc::new(FeishuWsClient::new("app-id", "secret", Some(http_base)));
        let received: Arc<StdMutex<Vec<Vec<u8>>>> = Arc::new(StdMutex::new(Vec::new()));
        let received_for_handler = received.clone();
        client
            .clone()
            .start(move |payload: Vec<u8>| {
                received_for_handler.lock().unwrap().push(payload);
            })
            .await;

        // Drive the scenario. The mock server closes itself once it has the
        // evidence; wait for it (bounded).
        let obs = tokio::time::timeout(Duration::from_secs(15), server_task)
            .await
            .expect("mock server timed out")
            .expect("mock server task panicked");

        // Tear down the client (cancels reconnect loop).
        client.stop().await;
        // Allow the spawned loop to observe stop / abort.
        tokio::time::sleep(Duration::from_millis(200)).await;

        // --- assertions: server side ---
        assert!(
            obs.pings >= 1,
            "client must send at least one ping control frame, got {}",
            obs.pings
        );
        assert_eq!(
            obs.acks.len(),
            3,
            "client must ack each data frame (1 complete + 2 shards) = 3 acks, got {}",
            obs.acks.len()
        );
        // every ack carries biz_rt + {"code":200} payload
        for ack in &obs.acks {
            assert!(
                ack.headers.iter().any(|h| h.key == header_key::BIZ_RT),
                "ack missing biz_rt header"
            );
        }

        // --- assertions: handler side ---
        let got = received.lock().unwrap().clone();
        assert_eq!(
            got.len(),
            2,
            "handler should fire once per fully-assembled event (1 complete + 1 merged), got {:?}",
            got.iter()
                .map(|b| String::from_utf8_lossy(b).to_string())
                .collect::<Vec<_>>()
        );
        // complete event payload preserved verbatim
        assert!(String::from_utf8_lossy(&got[0]).contains("oc_full"));
        // merged sharded payload: part1 + part2 in seq order
        let merged = String::from_utf8_lossy(&got[1]);
        assert_eq!(
            merged, "{\"part1\":\"part2\"}",
            "sharded payload must concat in seq order"
        );
    }

    /// Endpoint returning `code != 0` is retried then surfaces an error to the
    /// outer loop; here we verify fetch_endpoint reports failure (no infinite
    /// spin) when the server never returns code==0.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fetch_endpoint_gives_up_on_persistent_nonzero_code() {
        let app = Router::new().route(
            ENDPOINT_PATH,
            post(|| async { Json(serde_json::json!({"code": 1, "msg": "system_busy"})) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client = FeishuWsClient::new("a", "s", Some(format!("http://{}", addr)));
        let res = client.fetch_endpoint().await;
        assert!(
            res.is_err(),
            "endpoint fetch must fail on persistent code!=0"
        );
    }

    #[test]
    fn data_cache_rejects_zero_sum_and_caps_total_bytes() {
        let mut c = DataCache::new();
        assert!(c.insert("bad", 1, 0, b"hi".to_vec()).is_none());
        assert!(c.shards.is_empty());

        let big = vec![0x61u8; 3 * 1024 * 1024];
        assert!(c.insert("m1", 1, 2, big.clone()).is_none());
        assert!(c.total_bytes <= DataCache::MAX_BUFFERED_BYTES);

        // Inserting another 3 MB entry evicts m1 so total_bytes stays <= 4 MB.
        assert!(c.insert("m2", 1, 2, big).is_none());
        assert!(c.total_bytes <= DataCache::MAX_BUFFERED_BYTES);
        assert!(!c.shards.contains_key("m1"));
    }

    #[test]
    fn ack_frame_preserves_log_id_new_and_backoff_caps_at_60s() {
        let mut src = Frame::event(5, 6, 9, "om_x", 1, 1, br#"{"e":"x"}"#.to_vec());
        src.log_id_new = Some("log-new-99".to_string());
        let ack = FeishuWsClient::build_ack(&src, "7".to_string());
        assert_eq!(ack.log_id_new.as_deref(), Some("log-new-99"));

        let client = FeishuWsClient::new("a", "s", None);
        assert!(client.reconnect_backoff(10, 5, 10) <= Duration::from_secs(60));
    }
}
