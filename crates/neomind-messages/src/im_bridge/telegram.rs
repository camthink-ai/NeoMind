//! Telegram 双向 bridge — 出站 sendMessage + 入站 getUpdates 长轮询。
//!
//! 出站按字符分块（Telegram 单条上限 4096 codepoint），返回末条平台 message_id
//! 供 M2 流式 edit / thread binding。纯文本不设 parse_mode，避免用户输入触发
//! Telegram 的 HTML/Markdown 解析错误（Channel 层 `channels/telegram.rs` 用 HTML
//! 是因为内容完全由后端格式化；这里 reply 的文本来自 LLM / 用户转发，不可控）。
//!
//! 入站长轮询（`getUpdates`，30s 窗口）把每条文本消息 publish 成 `ImMessageReceived`。
//! 循环靠 `running` 标志停止：`stop()` 置 false，下一轮迭代退出。因长轮询窗口达 30s，
//! 调用 `stop()` 后最长约 30s 才真正退出（设计允许）。

use super::*;
use crate::im_bridge::session_store::ImSessionStore;
use async_trait::async_trait;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Telegram 双向 bridge。
pub struct TelegramBridge {
    token: String,
    /// Telegram Bot API 基址，默认 `https://api.telegram.org`；可配代理/私有网关。
    api_base: String,
    client: reqwest::Client,
    /// 长轮询循环运行标志：`start()` 置 true，`stop()` 及退出 guard 置 false。
    running: Arc<AtomicBool>,
    /// Immediate shutdown signal so `stop()` aborts an active 30s `getUpdates`
    /// long-poll without waiting for the timeout to expire.
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    /// Optional session store used to persist confirmed `getUpdates` offset.
    store: Option<Arc<ImSessionStore>>,
    /// Cached bot username from getMe; enables deep-link generation. `None` until
    /// `start()` succeeds at getMe (or if getMe failed — deep-link then unavailable).
    bot_username: tokio::sync::Mutex<Option<String>>,
}

impl TelegramBridge {
    pub fn new(token: String, api_base: Option<String>) -> Self {
        // 客户端总超时必须 > getUpdates 长轮询窗口(30s)：否则无消息时 reqwest 会
        // 先于 Telegram 返回而超时。35s = 30s 长轮询 + 连接/延迟余量。
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(35))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let (shutdown_tx, _rx) = tokio::sync::watch::channel(false);
        Self {
            token,
            api_base: Self::normalize_api_base(api_base),
            client,
            running: Arc::new(AtomicBool::new(false)),
            shutdown_tx,
            store: None,
            bot_username: tokio::sync::Mutex::new(None),
        }
    }

    /// Attach an [`ImSessionStore`] to persist confirmed `getUpdates` offsets across restarts.
    pub fn with_store(mut self, store: Arc<ImSessionStore>) -> Self {
        self.store = Some(store);
        self
    }

    /// Whether the polling loop is currently active.
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Normalize api_base: None/empty -> default https://api.telegram.org;
    /// missing scheme -> prepend https:// after stripping trailing slashes.
    fn normalize_api_base(api_base: Option<String>) -> String {
        const DEFAULT: &str = "https://api.telegram.org";
        let Some(b) = api_base else {
            return DEFAULT.to_string();
        };
        let b = b.trim().trim_end_matches('/');
        if b.is_empty() {
            return DEFAULT.to_string();
        }
        if b.starts_with("http://") || b.starts_with("https://") {
            b.to_string()
        } else {
            format!("https://{b}")
        }
    }

    fn send_url(&self) -> String {
        format!("{}/bot{}/sendMessage", self.api_base, self.token)
    }

    fn updates_url(&self) -> String {
        format!("{}/bot{}/getUpdates", self.api_base, self.token)
    }

    fn get_me_url(&self) -> String {
        format!("{}/bot{}/getMe", self.api_base, self.token)
    }

    /// 当前缓存的 bot username（getMe 成功后才有；用于 deep-link）。
    pub async fn bot_username(&self) -> Option<String> {
        self.bot_username.lock().await.clone()
    }

    /// 调 getMe 取 bot username。失败（网络/非 2xx/缺 result.username）返回 Err；
    /// 调用方（`start()`）据此决定是否启用 deep-link，不影响长轮询。
    async fn fetch_bot_username(&self) -> anyhow::Result<String> {
        let v: serde_json::Value = self
            .client
            .post(self.get_me_url())
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("{}", crate::manager::scrub_credentials(&e.to_string())))?
            .json()
            .await
            .map_err(|e| {
                anyhow::anyhow!("{}", crate::manager::scrub_credentials(&e.to_string()))
            })?;
        Ok(v.get("result")
            .and_then(|r| r.get("username"))
            .and_then(|x| x.as_str())
            .ok_or_else(|| anyhow::anyhow!("getMe result.username missing"))?
            .to_string())
    }

    /// 发送纯文本到指定 chat，按行/词边界分块（每块 <= 4000 chars）并处理 429 重试。
    /// 返回末条平台 message_id。
    async fn send_text(&self, chat_id: &str, text: &str) -> anyhow::Result<Option<String>> {
        let chunks = split_telegram_chunks(text, 4000);
        let mut last_id: Option<String> = None;
        for chunk in chunks {
            let body = serde_json::json!({
                "chat_id": chat_id,
                "text": chunk,
            });
            let mut rate_retries = 0u32;
            loop {
                let resp = self
                    .client
                    .post(self.send_url())
                    .json(&body)
                    .send()
                    .await
                    .map_err(|e| {
                        anyhow::anyhow!("{}", crate::manager::scrub_credentials(&e.to_string()))
                    })?;
                let status = resp.status();
                let header_retry = resp
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.trim().parse::<u64>().ok());
                if status == reqwest::StatusCode::TOO_MANY_REQUESTS && rate_retries < 2 {
                    rate_retries += 1;
                    let text_body = resp.text().await.unwrap_or_default();
                    let json_retry = serde_json::from_str::<serde_json::Value>(&text_body)
                        .ok()
                        .and_then(|v| {
                            v.get("parameters")
                                .and_then(|p| p.get("retry_after"))
                                .and_then(|x| x.as_u64())
                        });
                    let wait_secs = json_retry.or(header_retry).unwrap_or(2).clamp(1, 30);
                    tracing::warn!(
                        chat_id,
                        wait_secs,
                        attempt = rate_retries,
                        "telegram sendMessage 429; backing off"
                    );
                    tokio::time::sleep(Duration::from_secs(wait_secs)).await;
                    continue;
                }
                if !status.is_success() {
                    let body_err = resp.text().await.unwrap_or_default();
                    let scrubbed = crate::manager::scrub_credentials(&body_err);
                    anyhow::bail!("telegram sendMessage failed: {} {}", status, scrubbed);
                }
                let v: serde_json::Value = resp.json().await.map_err(|e| {
                    anyhow::anyhow!("telegram sendMessage invalid JSON response: {e}")
                })?;
                if v.get("ok").and_then(|b| b.as_bool()) != Some(true) {
                    let scrubbed = crate::manager::scrub_credentials(&v.to_string());
                    anyhow::bail!("telegram sendMessage ok!=true: {}", scrubbed);
                }
                if let Some(id) = v
                    .get("result")
                    .and_then(|r| r.get("message_id"))
                    .and_then(|x| x.as_i64())
                {
                    last_id = Some(id.to_string());
                }
                break;
            }
        }
        Ok(last_id)
    }

    async fn sleep_or_stop(
        shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
        dur: Duration,
    ) -> bool {
        tokio::select! {
            _ = shutdown_rx.wait_for(|&stopped| stopped) => true,
            _ = tokio::time::sleep(dur) => false,
        }
    }
}

/// Split `text` into chunks of at most `max_chars` Unicode scalar values,
/// preferring newline then whitespace boundaries. Concatenating all chunks
/// reproduces `text` verbatim.
fn split_telegram_chunks(text: &str, max_chars: usize) -> Vec<&str> {
    if text.is_empty() {
        return vec![""];
    }
    let mut chunks = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if rest.chars().count() <= max_chars {
            chunks.push(rest);
            break;
        }
        let mut hard_end = 0usize;
        for (count, (idx, ch)) in rest.char_indices().enumerate() {
            if count >= max_chars {
                break;
            }
            hard_end = idx + ch.len_utf8();
        }
        let window = &rest[..hard_end];
        let split_at = window
            .rfind('\n')
            .filter(|&pos| pos > 0)
            .map(|pos| pos + 1)
            .or_else(|| {
                window
                    .rfind(char::is_whitespace)
                    .filter(|&pos| pos > 0)
                    .map(|pos| {
                        pos + rest[pos..]
                            .chars()
                            .next()
                            .map(|c| c.len_utf8())
                            .unwrap_or(1)
                    })
            })
            .unwrap_or(hard_end);
        chunks.push(&rest[..split_at]);
        rest = &rest[split_at..];
    }
    chunks
}

/// 从一个 getUpdates 结果项提取文本或媒体说明文字消息字段，返回 `(chat_id, sender_id, text, msg_id)`。
fn parse_message(update: &serde_json::Value) -> Option<(String, String, String, String)> {
    let message = update.get("message")?;
    let chat_id = message
        .get("chat")
        .and_then(|c| c.get("id"))
        .and_then(|x| x.as_i64())
        .map(|i| i.to_string())?;
    let sender_id = message
        .get("from")
        .and_then(|f| f.get("id"))
        .and_then(|x| x.as_i64())
        .map(|i| i.to_string())?;
    let text = message
        .get("text")
        .or_else(|| message.get("caption"))
        .and_then(|t| t.as_str())?
        .to_string();
    // update_id 是 message 的兄弟字段（在 update 根上），全局唯一。
    let msg_id = update
        .get("update_id")
        .and_then(|x| x.as_i64())
        .map(|i| i.to_string())?;
    Some((chat_id, sender_id, text, msg_id))
}

#[async_trait]
impl ImBridge for TelegramBridge {
    fn platform(&self) -> ImPlatform {
        ImPlatform::Telegram
    }

    async fn start(
        self: Arc<Self>,
        bus: Arc<neomind_core::eventbus::EventBus>,
    ) -> anyhow::Result<()> {
        struct RunningGuard(Arc<AtomicBool>);
        impl Drop for RunningGuard {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }

        if *self.shutdown_tx.borrow() {
            return Ok(());
        }
        self.running.store(true, Ordering::SeqCst);
        let _guard = RunningGuard(self.running.clone());
        let mut shutdown_rx = self.shutdown_tx.subscribe();

        // 启动即识别 bot 身份：短暂失败最多重试 3 次，仍失败时仅降级 deep-link。
        for attempt in 0..3u32 {
            if !self.running.load(Ordering::SeqCst) {
                return Ok(());
            }
            match self.fetch_bot_username().await {
                Ok(u) => {
                    *self.bot_username.lock().await = Some(u.clone());
                    tracing::info!(bot_username = %u, "telegram bridge identified");
                    break;
                }
                Err(e) => {
                    let scrubbed = crate::manager::scrub_credentials(&e.to_string());
                    if attempt < 2 {
                        tracing::warn!(
                            error = %scrubbed,
                            attempt = attempt + 1,
                            "telegram getMe failed; retrying"
                        );
                        if Self::sleep_or_stop(
                            &mut shutdown_rx,
                            Duration::from_secs((attempt + 1) as u64),
                        )
                        .await
                        {
                            return Ok(());
                        }
                    } else {
                        tracing::warn!(
                            error = %scrubbed,
                            "telegram getMe failed after retries; deep-link will be unavailable"
                        );
                    }
                }
            }
        }

        let mut offset: i64 = self
            .store
            .as_ref()
            .and_then(|s| s.get_telegram_offset().ok().flatten())
            .unwrap_or(0);

        loop {
            if !self.running.load(Ordering::SeqCst) {
                break;
            }
            let poll_fut = self
                .client
                .post(self.updates_url())
                .json(&serde_json::json!({
                    "offset": offset,
                    "timeout": 30,
                    "allowed_updates": ["message"]
                }))
                .send();
            let resp = tokio::select! {
                _ = shutdown_rx.wait_for(|&stopped| stopped) => break,
                res = poll_fut => res,
            };

            let backoff = match resp {
                Ok(r) => {
                    let status = r.status();
                    let header_retry = r
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.trim().parse::<u64>().ok());
                    let v: serde_json::Value = r.json().await.unwrap_or_default();

                    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                        let json_retry = v
                            .get("parameters")
                            .and_then(|p| p.get("retry_after"))
                            .and_then(|x| x.as_u64());
                        let wait_secs = json_retry.or(header_retry).unwrap_or(5).clamp(1, 60);
                        tracing::warn!(wait_secs, "telegram getUpdates 429 rate-limited");
                        Some(Duration::from_secs(wait_secs))
                    } else if status == reqwest::StatusCode::CONFLICT {
                        tracing::warn!(
                            "telegram getUpdates 409 Conflict (competing poller); backing off"
                        );
                        Some(Duration::from_secs(5))
                    } else if status == reqwest::StatusCode::UNAUTHORIZED {
                        tracing::error!(
                            "telegram getUpdates 401 Unauthorized (invalid token); backing off"
                        );
                        Some(Duration::from_secs(30))
                    } else if !status.is_success() {
                        let scrubbed = crate::manager::scrub_credentials(&v.to_string());
                        tracing::warn!(status = %status, body = %scrubbed, "telegram getUpdates non-2xx");
                        Some(Duration::from_secs(5))
                    } else if v.get("ok").and_then(|b| b.as_bool()) == Some(false) {
                        let error_code = v.get("error_code").and_then(|c| c.as_i64()).unwrap_or(0);
                        let retry_after = v
                            .get("parameters")
                            .and_then(|p| p.get("retry_after"))
                            .and_then(|x| x.as_u64());
                        let wait_secs = retry_after
                            .unwrap_or(if error_code == 401 { 30 } else { 5 })
                            .clamp(1, 60);
                        let scrubbed = crate::manager::scrub_credentials(&v.to_string());
                        tracing::warn!(error_code, body = %scrubbed, "telegram getUpdates ok=false");
                        Some(Duration::from_secs(wait_secs))
                    } else if let Some(arr) = v.get("result").and_then(|x| x.as_array()) {
                        let prev_offset = offset;
                        let mut publish_failed = false;
                        for u in arr {
                            let uid = u.get("update_id").and_then(|x| x.as_i64());
                            if let Some((chat_id, sender_id, text, msg_id)) = parse_message(u) {
                                let ts = u
                                    .get("message")
                                    .and_then(|m| m.get("date"))
                                    .and_then(|d| d.as_i64())
                                    .unwrap_or_else(|| chrono::Utc::now().timestamp());
                                let published = bus
                                    .publish(neomind_core::event::NeoMindEvent::ImMessageReceived {
                                        platform: "telegram".into(),
                                        im_chat_id: chat_id,
                                        sender_id,
                                        text,
                                        msg_id,
                                        timestamp: ts,
                                    })
                                    .await;
                                if published {
                                    if let Some(uid) = uid {
                                        offset = uid + 1;
                                    }
                                } else {
                                    publish_failed = true;
                                    break;
                                }
                            } else if let Some(uid) = uid {
                                offset = uid + 1;
                            }
                        }
                        if offset != prev_offset {
                            if let Some(store) = &self.store {
                                if let Err(e) = store.set_telegram_offset(offset) {
                                    tracing::warn!(error = %e, offset, "failed to persist telegram offset");
                                }
                            }
                        }
                        if publish_failed {
                            tracing::warn!(
                                "telegram event bus publish returned false; backing off"
                            );
                            Some(Duration::from_millis(500))
                        } else {
                            None
                        }
                    } else {
                        tracing::warn!(
                            "telegram getUpdates response missing valid result array; backing off"
                        );
                        Some(Duration::from_secs(5))
                    }
                }
                Err(e) => {
                    let scrubbed = crate::manager::scrub_credentials(&e.to_string());
                    tracing::warn!(error = %scrubbed, "telegram poll error");
                    Some(Duration::from_secs(5))
                }
            };

            if let Some(delay) = backoff {
                if Self::sleep_or_stop(&mut shutdown_rx, delay).await {
                    break;
                }
            }
        }
        Ok(())
    }

    async fn stop(&self) -> anyhow::Result<()> {
        self.running.store(false, Ordering::SeqCst);
        self.shutdown_tx.send_replace(true);
        Ok(())
    }

    fn is_running(&self) -> bool {
        TelegramBridge::is_running(self)
    }

    async fn reply(&self, chat_id: &str, text: &str) -> anyhow::Result<Option<String>> {
        tracing::info!(
            chat_id,
            text_len = text.len(),
            "telegram reply -> send_text"
        );
        match self.send_text(chat_id, text).await {
            Ok(mid) => {
                tracing::info!(chat_id, message_id = ?mid, "telegram reply send_text ok");
                Ok(mid)
            }
            Err(e) => {
                let scrubbed = crate::manager::scrub_credentials(&e.to_string());
                tracing::warn!(error = %scrubbed, chat_id, "telegram reply send_text failed");
                Err(e)
            }
        }
    }

    async fn deep_link(&self, token: &str) -> Option<String> {
        self.bot_username()
            .await
            .map(|u| format!("https://t.me/{}?start={}", u, token))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::State, routing::post, Json, Router};
    use neomind_core::event::NeoMindEvent;
    use neomind_core::eventbus::EventBus;
    use std::net::SocketAddr;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    /// 测试服务端收到的单次请求体。
    #[derive(Debug, Clone, serde::Deserialize, PartialEq)]
    struct ReceivedBody {
        chat_id: String,
        text: String,
    }

    /// 测试服务器句柄：地址 + 收到的所有请求体快照。
    struct TestServer {
        addr: SocketAddr,
        received: Arc<Mutex<Vec<ReceivedBody>>>,
    }

    impl TestServer {
        /// `token` 必须与构造 bridge 时传入的一致 —— 路由按字面路径
        /// `/bot<token>/sendMessage` 注册（Telegram 的 bot+token 共享一个 path segment，
        /// 无法用 axum 路径参数干净捕获，静态路由最稳）。
        async fn start(token: &str) -> Self {
            let received: Arc<Mutex<Vec<ReceivedBody>>> = Arc::new(Mutex::new(Vec::new()));
            // 递增 message_id（仅 handler 经由 state 的 clone 持有），用于断言「多块→末条 id」。
            let next_id = Arc::new(std::sync::atomic::AtomicI64::new(0));

            let state = (received.clone(), next_id);
            let route = format!("/bot{token}/sendMessage");
            let app = Router::new()
                .route(&route, post(handle_send))
                .with_state(state);

            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            Self { addr, received }
        }

        fn base_url(&self) -> String {
            format!("http://{}", self.addr)
        }

        fn received_snapshot(&self) -> Vec<ReceivedBody> {
            self.received.lock().unwrap().clone()
        }
    }

    /// 测试 handler 共享状态：收到的请求体列表 + 递增 message_id 计数器。
    type TestState = (
        Arc<Mutex<Vec<ReceivedBody>>>,
        Arc<std::sync::atomic::AtomicI64>,
    );

    /// axum handler：记录请求体，回复递增的 message_id。
    async fn handle_send(
        State((received, next_id)): State<TestState>,
        Json(body): Json<ReceivedBody>,
    ) -> Json<serde_json::Value> {
        received.lock().unwrap().push(body);
        let id = next_id.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 100;
        Json(serde_json::json!({
            "ok": true,
            "result": { "message_id": id }
        }))
    }

    #[tokio::test]
    async fn reply_basic_returns_message_id_and_posts_body() {
        let server = TestServer::start("test-token").await;
        let bridge = TelegramBridge::new("test-token".into(), Some(server.base_url()));

        let msg_id = bridge.reply("123", "hello").await.expect("reply ok");

        // 返回末条（且唯一）message_id → "100"（首条 fetch_add 得 0+100=100）
        assert_eq!(msg_id.as_deref(), Some("100"));

        // 服务端确实收到了正确的 chat_id / text
        let recv = server.received_snapshot();
        assert_eq!(recv.len(), 1, "exactly one POST for short text");
        assert_eq!(recv[0].chat_id, "123");
        assert_eq!(recv[0].text, "hello");
    }

    #[tokio::test]
    async fn reply_long_text_chunks_and_returns_last_message_id() {
        let server = TestServer::start("t").await;
        let bridge = TelegramBridge::new("t".into(), Some(server.base_url()));

        // 9000 字符 → 按 4000 分块 = 3 块（4000 + 4000 + 1000）。
        let payload: String = "a".repeat(9000);
        let msg_id = bridge.reply("42", &payload).await.expect("reply ok");

        let recv = server.received_snapshot();
        assert_eq!(recv.len(), 3, "9000 chars split into 3 chunks of 4000");
        // 每块内容拼接后等于原文
        let reassembled: String = recv.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(reassembled.chars().count(), 9000);
        assert!(reassembled.chars().all(|c| c == 'a'));
        // 每块 chat_id 一致
        assert!(recv.iter().all(|b| b.chat_id == "42"));
        // 各块不超过 4000
        assert!(recv.iter().all(|b| b.text.chars().count() <= 4000));

        // 末条 message_id = 100,101,102 中的 102
        assert_eq!(msg_id.as_deref(), Some("102"));
    }

    #[tokio::test]
    async fn reply_multibyte_text_chunks_on_char_boundary() {
        // 多字节字符（中文 + emoji）必须在字符边界切分，不能按字节切。
        let server = TestServer::start("mb").await;
        let bridge = TelegramBridge::new("mb".into(), Some(server.base_url()));

        // 每个「字」占 1 个 codepoint 但多字节；重复 >4000 次强制分块。
        let unit = "中🎉"; // 中文(1) + emoji(1) = 2 codepoint
        let payload: String = unit.repeat(2500); // 5000 codepoint → 2 块
        let _ = bridge.reply("c", &payload).await.expect("reply ok");

        let recv = server.received_snapshot();
        assert_eq!(recv.len(), 2, "5000 codepoint → 2 chunks of 4000+1000");
        let reassembled: String = recv.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(reassembled, payload, "no corruption at chunk boundary");
    }

    // ──────────────── 入站长轮询 (getUpdates) 测试 ────────────────

    /// getUpdates mock 共享状态：(调用计数, 记录的 offset 列表)。
    type PollState = (Arc<std::sync::atomic::AtomicU64>, Arc<Mutex<Vec<i64>>>);

    /// getUpdates handler：首次调用返回 2 条 update，之后返回空 result（让循环空转不堆事件）。
    /// 同时记录每次请求的 offset，用于断言 offset 推进。
    async fn handle_get_updates(
        State((calls, offsets)): State<PollState>,
        Json(body): Json<serde_json::Value>,
    ) -> Json<serde_json::Value> {
        let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(off) = body.get("offset").and_then(|x| x.as_i64()) {
            offsets.lock().unwrap().push(off);
        }
        if n == 0 {
            // 两条 update：update_id 500/501，message_id 故意取 1/2（per-chat，应被忽略）。
            Json(serde_json::json!({
                "ok": true,
                "result": [
                    {"update_id": 500, "message": {"message_id": 1, "chat": {"id": 123}, "from": {"id": 999}, "text": "hi"}},
                    {"update_id": 501, "message": {"message_id": 2, "chat": {"id": 456}, "from": {"id": 888}, "text": "yo"}}
                ]
            }))
        } else {
            Json(serde_json::json!({"ok": true, "result": []}))
        }
    }

    /// getUpdates 测试服务器句柄。
    struct PollTestServer {
        addr: SocketAddr,
        calls: Arc<std::sync::atomic::AtomicU64>,
        offsets: Arc<Mutex<Vec<i64>>>,
        /// getMe 命中计数 —— 断言 start() 启动时确有一次 getMe。
        get_me_calls: Arc<std::sync::atomic::AtomicU64>,
    }

    /// getMe handler：返回固定 bot username "testbot"。
    async fn handle_get_me() -> Json<serde_json::Value> {
        Json(serde_json::json!({
            "ok": true,
            "result": { "id": 1, "username": "testbot" }
        }))
    }

    impl PollTestServer {
        async fn start(token: &str) -> Self {
            let calls = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let offsets: Arc<Mutex<Vec<i64>>> = Arc::new(Mutex::new(Vec::new()));
            let get_me_calls = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let state = (calls.clone(), offsets.clone());
            let get_me_route = format!("/bot{token}/getMe");
            let updates_route = format!("/bot{token}/getUpdates");
            let get_me_calls_clone = get_me_calls.clone();
            let app = Router::new()
                .route(
                    &get_me_route,
                    post(move || {
                        get_me_calls_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        async { handle_get_me().await }
                    }),
                )
                .route(&updates_route, post(handle_get_updates))
                .with_state(state);
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            Self {
                addr,
                calls,
                offsets,
                get_me_calls,
            }
        }

        fn base_url(&self) -> String {
            format!("http://{}", self.addr)
        }

        fn offsets_snapshot(&self) -> Vec<i64> {
            self.offsets.lock().unwrap().clone()
        }

        fn get_me_call_count(&self) -> u64 {
            self.get_me_calls.load(std::sync::atomic::Ordering::SeqCst)
        }

        #[allow(dead_code)]
        fn call_count(&self) -> u64 {
            self.calls.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[tokio::test]
    async fn parse_message_extracts_fields_and_uses_update_id_as_msg_id() {
        // update_id(全局) 与 message_id(per-chat) 故意取不同值，验证 msg_id 取前者。
        let update = serde_json::json!({
            "update_id": 7777,
            "message": {
                "message_id": 42,
                "chat": { "id": -100123 }, // 群聊 id 为负
                "from": { "id": 4242 },
                "text": "hello world"
            }
        });
        let (chat_id, sender_id, text, msg_id) = parse_message(&update).expect("parsed");
        assert_eq!(chat_id, "-100123");
        assert_eq!(sender_id, "4242");
        assert_eq!(text, "hello world");
        assert_eq!(
            msg_id, "7777",
            "msg_id must be update_id (globally unique), NOT message_id (per-chat)"
        );
    }

    #[test]
    fn parse_message_returns_none_for_non_message_or_non_text() {
        // edited_message（无顶层 message）→ None
        let edited = serde_json::json!({
            "update_id": 9,
            "edited_message": { "message_id": 1, "chat": {"id": 1}, "from": {"id": 1}, "text": "x" }
        });
        assert!(parse_message(&edited).is_none());

        // 图片消息（无 text）→ None（只转发文本）
        let photo = serde_json::json!({
            "update_id": 10,
            "message": { "message_id": 5, "chat": {"id": 7}, "from": {"id": 8}, "photo": [] }
        });
        assert!(parse_message(&photo).is_none());

        // 缺 update_id → None（无法做去重键）
        let no_uid = serde_json::json!({
            "message": { "message_id": 5, "chat": {"id": 7}, "from": {"id": 8}, "text": "x" }
        });
        assert!(parse_message(&no_uid).is_none());
    }

    #[tokio::test]
    async fn start_long_polls_publishes_events_and_advances_offset() {
        let token = "poll-token";
        let server = PollTestServer::start(token).await;

        let bridge = Arc::new(TelegramBridge::new(token.into(), Some(server.base_url())));
        let bus = Arc::new(EventBus::new());
        // 必须先 subscribe 再 spawn start()：否则首条 publish 无订阅者 → publish 返回
        // false → offset 不推进 → 下轮重复收同一批 update → 事件风暴。
        let mut rx = bus.subscribe();

        let bridge_clone = bridge.clone();
        let bus_clone = bus.clone();
        let task = tokio::spawn(async move { bridge_clone.start(bus_clone).await });

        // 收集 2 条 ImMessageReceived（最长等 5s）。
        let mut events: Vec<NeoMindEvent> = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while events.len() < 2 && std::time::Instant::now() < deadline {
            if let Ok(Some((ev, _))) =
                tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
            {
                if matches!(ev, NeoMindEvent::ImMessageReceived { .. }) {
                    events.push(ev);
                }
            }
        }

        assert_eq!(
            events.len(),
            2,
            "should receive exactly 2 ImMessageReceived events"
        );

        // msg_id 必须是 update_id(500/501)，不是 per-chat 的 message_id(1/2)。
        let extracted: Vec<(String, String, String)> = events
            .iter()
            .map(|e| match e {
                NeoMindEvent::ImMessageReceived {
                    im_chat_id,
                    text,
                    msg_id,
                    ..
                } => (msg_id.clone(), im_chat_id.clone(), text.clone()),
                _ => unreachable!(),
            })
            .collect();
        assert!(
            extracted.contains(&("500".into(), "123".into(), "hi".into())),
            "event from update_id 500 missing/wrong; got {:?}",
            extracted
        );
        assert!(
            extracted.contains(&("501".into(), "456".into(), "yo".into())),
            "event from update_id 501 missing/wrong; got {:?}",
            extracted
        );
        // 反向断言：绝不能用 message_id(1/2)。
        let ids: Vec<&str> = extracted.iter().map(|(id, _, _)| id.as_str()).collect();
        assert!(
            !ids.contains(&"1") && !ids.contains(&"2"),
            "must not use per-chat message_id"
        );

        // platform 字段一致。
        assert!(events.iter().all(|e| matches!(e,
                NeoMindEvent::ImMessageReceived { platform, .. } if platform == "telegram")));

        // Wait for the second getUpdates poll so the confirmed offset (502) is observed
        // before stop() immediately aborts the poll loop.
        let poll_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while server.offsets_snapshot().len() < 2 && std::time::Instant::now() < poll_deadline {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        // 停止 bridge，等待 spawned task 退出。
        bridge.stop().await.expect("stop ok");
        match tokio::time::timeout(std::time::Duration::from_secs(5), task).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => panic!("start task errored on shutdown: {e}"),
            Err(_) => panic!("start task did not stop within 5s after stop()"),
        }

        // offset 推进：首次请求 offset=0；处理 500/501 后 offset=502；第二次请求带 502。
        let offsets = server.offsets_snapshot();
        assert!(
            offsets.len() >= 2,
            "at least 2 getUpdates calls; got {:?}",
            offsets
        );
        assert_eq!(offsets[0], 0, "first call starts at offset 0");
        assert_eq!(
            offsets[1], 502,
            "second call must carry offset 502 (=last update_id 501 +1); got {:?}",
            offsets
        );

        // start() 启动时已调 getMe 并缓存 bot username —— deep-link 因此可用。
        assert!(
            server.get_me_call_count() >= 1,
            "start() must call getMe exactly once at startup"
        );
        assert_eq!(
            bridge.bot_username().await.as_deref(),
            Some("testbot"),
            "start() must cache bot username from getMe"
        );
    }

    // ──────────────── getMe / deep-link 测试 ────────────────

    /// 起一个只带 `/bot<token>/getMe` 路由的服务器，返回固定 username。
    async fn spawn_get_me_server(token: &str, username: &str) -> SocketAddr {
        let route = format!("/bot{token}/getMe");
        let username = username.to_string();
        let app = Router::new().route(
            &route,
            post(move || {
                let u = username.clone();
                async move {
                    Json(serde_json::json!({
                        "ok": true,
                        "result": { "id": 1, "username": u }
                    }))
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        addr
    }

    #[tokio::test]
    async fn fetch_bot_username_returns_username() {
        let addr = spawn_get_me_server("gm-token", "mybot").await;
        let bridge = TelegramBridge::new("gm-token".into(), Some(format!("http://{}", addr)));

        let username = bridge.fetch_bot_username().await.expect("getMe ok");
        assert_eq!(username, "mybot");
        // fetch 单独不写缓存 —— 只有 start() 才缓存（避免在别处调用引入副作用）。
        assert_eq!(bridge.bot_username().await, None, "fetch must not cache");
    }

    #[tokio::test]
    async fn fetch_bot_username_returns_err_when_username_missing() {
        // getMe 成功返回但缺 username 字段（result.username 缺失）→ Err。
        let token = "no-user";
        let route = format!("/bot{token}/getMe");
        let app = Router::new().route(
            &route,
            post(|| async { Json(serde_json::json!({ "ok": true, "result": { "id": 7 } })) }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let bridge = TelegramBridge::new(token.into(), Some(format!("http://{}", addr)));
        let err = bridge
            .fetch_bot_username()
            .await
            .expect_err("missing username should error");
        assert!(
            err.to_string().contains("username"),
            "error should mention username: {err}"
        );
    }

    #[tokio::test]
    async fn deep_link_returns_url_when_identified() {
        let server = TestServer::start("dl").await; // 任意 client 都行，这里不发送
        let bridge = TelegramBridge::new("dl".into(), Some(server.base_url()));
        // 模拟 start() 已缓存 username。
        *bridge.bot_username.lock().await = Some("mybot".into());

        let url = bridge.deep_link("abc123").await;
        assert_eq!(
            url.as_deref(),
            Some("https://t.me/mybot?start=abc123"),
            "deep_link must produce t.me invite URL with cached bot + token"
        );
    }

    #[tokio::test]
    async fn deep_link_returns_none_when_not_identified() {
        let server = TestServer::start("noid").await;
        let bridge = TelegramBridge::new("noid".into(), Some(server.base_url()));
        // 全新 bridge —— bot_username 还是 None（未 start / getMe 未跑过）。
        assert_eq!(bridge.bot_username().await, None);
        assert_eq!(
            bridge.deep_link("xyz").await,
            None,
            "deep_link must be None when bot is unidentified"
        );
    }
    // ──────────────── 端到端：入站 → router → 出站 ────────────────

    /// 假 Telegram API：getUpdates 首轮给一条消息，之后空转；sendMessage 记录。
    type SentLog = Arc<Mutex<Vec<serde_json::Value>>>;
    type PollCount = Arc<std::sync::atomic::AtomicU64>;
    /// axum 只认一个 State —— 计数、chat id、已发消息装进同一个元组。
    type E2eState = (PollCount, i64, SentLog);

    async fn e2e_get_updates(
        State((polls, chat_id, _)): State<E2eState>,
    ) -> Json<serde_json::Value> {
        let n = polls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if n == 0 {
            Json(serde_json::json!({
                "ok": true,
                "result": [{
                    "update_id": 900,
                    "message": {
                        "message_id": 7,
                        "chat": {"id": chat_id},
                        "from": {"id": chat_id},
                        "text": "冷库怎么样"
                    }
                }]
            }))
        } else {
            Json(serde_json::json!({"ok": true, "result": []}))
        }
    }

    async fn e2e_send_message(
        State((_, _, sent)): State<E2eState>,
        Json(body): Json<serde_json::Value>,
    ) -> Json<serde_json::Value> {
        sent.lock().unwrap().push(body);
        Json(serde_json::json!({"ok": true, "result": {"message_id": 11}}))
    }

    async fn e2e_get_me() -> Json<serde_json::Value> {
        Json(serde_json::json!({"ok": true, "result": {"id": 1, "username": "e2ebot"}}))
    }

    /// 端到端：一条 Telegram 消息进来，经 ImRouter 处理，回复再从**同一个**
    /// bridge 发回。
    ///
    /// 用的是真的 `TelegramBridge` 而不是 `MockBridge`，所以长轮询、事件发布、
    /// router 的会话映射与 per-chat 串行锁、出站 `sendMessage` 全在链路上；接线
    /// 逐句复刻 `start_im_router`（`neomind-api/src/server/types.rs`）里那段
    /// `ImMessageReceived → handle_inbound` 的转发——它此前没有任何测试覆盖。
    ///
    /// 边界（不在这条链路里）：Telegram 那一侧的服务器是本地假实现。真 token 的
    /// 身份校验、真人扫码 `/start` 绑定、公网链路仍未覆盖。
    #[tokio::test]
    async fn a_telegram_message_survives_the_whole_round_trip() {
        use crate::im_bridge::router::{ImRouter, InboundMessage};
        use crate::im_bridge::session_store::ImSessionStore;
        use crate::im_bridge::{AgentRunner, ImPlatform};
        use axum::{routing::post, Router};
        use neomind_core::event::NeoMindEvent;
        use neomind_core::eventbus::EventBus;

        struct EchoRunner;

        #[async_trait]
        impl AgentRunner for EchoRunner {
            async fn create_session(&self) -> anyhow::Result<String> {
                Ok("e2e-session".into())
            }
            async fn run(&self, _sid: &str, text: &str) -> anyhow::Result<String> {
                Ok(format!("echo:{text}"))
            }
        }

        const TOKEN: &str = "e2e-token";
        const CHAT_ID: i64 = 4242;

        let sent: SentLog = Arc::new(Mutex::new(Vec::new()));
        let polls: PollCount = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let app = Router::new()
            .route(&format!("/bot{TOKEN}/getUpdates"), post(e2e_get_updates))
            .route(&format!("/bot{TOKEN}/sendMessage"), post(e2e_send_message))
            .route(&format!("/bot{TOKEN}/getMe"), post(e2e_get_me))
            .with_state((polls.clone(), CHAT_ID, sent.clone()));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let bus = Arc::new(EventBus::new());
        let bridge = Arc::new(TelegramBridge::new(
            TOKEN.into(),
            Some(format!("http://{addr}")),
        ));

        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let router = Arc::new(ImRouter::new(
            store,
            Arc::new(EchoRunner),
            Arc::new(|| Box::pin(async { Some("agent-1".to_string()) })),
            None,
        ));
        // router 出站时按 platform 从自己的 registry 取 bridge —— 不注册就发不出去。
        router.registry.register(bridge.clone()).await;

        // 复刻 start_im_router 的接线：订阅 → 逐条交给 router。
        let mut rx =
            bus.subscribe_filtered(|e| matches!(e, NeoMindEvent::ImMessageReceived { .. }));
        let router_fwd = router.clone();
        tokio::spawn(async move {
            while let Some((ev, _)) = rx.recv().await {
                if let NeoMindEvent::ImMessageReceived {
                    platform,
                    im_chat_id,
                    sender_id,
                    text,
                    msg_id,
                    timestamp,
                } = ev
                {
                    router_fwd
                        .handle_inbound(InboundMessage {
                            platform: ImPlatform::parse(&platform).unwrap_or(ImPlatform::Telegram),
                            chat_id: im_chat_id,
                            sender_id,
                            text,
                            msg_id,
                            timestamp,
                        })
                        .await;
                }
            }
        });

        let bridge_run = bridge.clone();
        let bus_run = bus.clone();
        let task = tokio::spawn(async move { bridge_run.start(bus_run).await });

        // 等回复落到假 Telegram。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while sent.lock().unwrap().is_empty() && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }

        let msgs = sent.lock().unwrap().clone();
        assert_eq!(
            msgs.len(),
            1,
            "the run's answer must come back out through the same bridge; got {msgs:?}"
        );
        // chat_id 在 router 里是 String，出站按原样发 —— Telegram 两者都接受，
        // 断言用字符串才是这条链路真实发出的形状。
        assert_eq!(
            msgs[0].get("chat_id").and_then(|c| c.as_str()),
            Some(CHAT_ID.to_string().as_str()),
            "it must go back to the chat that asked"
        );
        assert_eq!(
            msgs[0].get("text").and_then(|t| t.as_str()),
            Some("echo:冷库怎么样"),
            "and carry the runner's answer, not a placeholder"
        );

        let _ = bridge.stop().await;
        task.abort();
    }

    #[test]
    fn parse_message_extracts_caption_and_normalize_api_base_strips_slash() {
        let captioned_photo = serde_json::json!({
            "update_id": 888,
            "message": {
                "message_id": 5,
                "chat": {"id": 7},
                "from": {"id": 8},
                "photo": [{"file_id": "abc"}],
                "caption": "look at this sensor"
            }
        });
        let (_, _, text, msg_id) = parse_message(&captioned_photo).expect("caption parsed");
        assert_eq!(text, "look at this sensor");
        assert_eq!(msg_id, "888");

        assert_eq!(
            TelegramBridge::normalize_api_base(Some("tg.proxy.example.com/".into())),
            "https://tg.proxy.example.com"
        );
    }

    #[tokio::test]
    async fn stop_aborts_active_long_poll_immediately() {
        let token = "abort-tok";
        let app = Router::new()
            .route(
                &format!("/bot{token}/getMe"),
                post(|| async {
                    Json(serde_json::json!({"ok": true, "result": {"id": 1, "username": "b"}}))
                }),
            )
            .route(
                &format!("/bot{token}/getUpdates"),
                post(|| async {
                    tokio::time::sleep(Duration::from_secs(20)).await;
                    Json(serde_json::json!({"ok": true, "result": []}))
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let bridge = Arc::new(TelegramBridge::new(
            token.into(),
            Some(format!("http://{addr}")),
        ));
        let bus = Arc::new(EventBus::new());
        let b = bridge.clone();
        let task = tokio::spawn(async move { b.start(bus).await });

        // Give start() a moment to enter the 20s getUpdates wait.
        tokio::time::sleep(Duration::from_millis(100)).await;
        bridge.stop().await.unwrap();
        let finished = tokio::time::timeout(Duration::from_millis(500), task).await;
        assert!(
            finished.is_ok(),
            "stop() must abort active long-poll immediately"
        );
        assert!(!bridge.is_running());
    }

    #[tokio::test]
    async fn start_persists_offset_in_session_store() {
        let token = "offset-tok";
        let server = PollTestServer::start(token).await;
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());

        let bridge = Arc::new(
            TelegramBridge::new(token.into(), Some(server.base_url())).with_store(store.clone()),
        );
        let bus = Arc::new(EventBus::new());
        let _rx = bus.subscribe();
        let b = bridge.clone();
        let task = tokio::spawn(async move { b.start(bus).await });

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while store.get_telegram_offset().unwrap() != Some(502)
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(store.get_telegram_offset().unwrap(), Some(502));
        bridge.stop().await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
    }

    #[tokio::test]
    async fn reply_splits_on_word_boundary_and_retries_429() {
        use axum::http::{Response, StatusCode};
        let token = "retry-429";
        let attempts = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let sent_texts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let att = attempts.clone();
        let st = sent_texts.clone();

        let app = Router::new().route(
            &format!("/bot{token}/sendMessage"),
            post(move |Json(body): Json<ReceivedBody>| {
                let att = att.clone();
                let st = st.clone();
                async move {
                    let n = att.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if n == 0 {
                        return Response::builder()
                            .status(StatusCode::TOO_MANY_REQUESTS)
                            .body(axum::body::Body::from(
                                serde_json::json!({"ok": false, "parameters": {"retry_after": 1}})
                                    .to_string(),
                            ))
                            .unwrap();
                    }
                    st.lock().unwrap().push(body.text);
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "application/json")
                        .body(axum::body::Body::from(
                            serde_json::json!({"ok": true, "result": {"message_id": 77}})
                                .to_string(),
                        ))
                        .unwrap()
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let bridge = TelegramBridge::new(token.into(), Some(format!("http://{addr}")));
        let payload = format!("{}\n{}", "x".repeat(3900), "y".repeat(200));
        let mid = bridge.reply("123", &payload).await.expect("reply ok");
        assert_eq!(mid.as_deref(), Some("77"));
        let chunks = sent_texts.lock().unwrap().clone();
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0], format!("{}\n", "x".repeat(3900)));
        assert_eq!(chunks[1], "y".repeat(200));
    }

    #[tokio::test]
    async fn stop_before_start_exits_immediately_without_polling() {
        let server = PollTestServer::start("prestop").await;
        let bridge = Arc::new(TelegramBridge::new(
            "prestop".into(),
            Some(server.base_url()),
        ));
        bridge.stop().await.expect("stop ok");

        let bus = Arc::new(neomind_core::eventbus::EventBus::new());
        tokio::time::timeout(Duration::from_secs(2), bridge.clone().start(bus))
            .await
            .expect("start must exit immediately after stop")
            .expect("start ok");

        assert!(!bridge.is_running());
        assert_eq!(server.get_me_call_count(), 0);
        assert_eq!(server.call_count(), 0);
    }
}
