//! Feishu (飞书) custom bot notification channel.

#[cfg(feature = "feishu")]
use async_trait::async_trait;

#[cfg(feature = "feishu")]
use super::super::{Error, Message, MessageSeverity, Result};
#[cfg(feature = "feishu")]
use super::MessageChannel;

/// Compute the signature Feishu requires for signed custom bots. Feishu's
/// scheme is the INVERSE of DingTalk's: the string `timestamp + "\n" + secret`
/// is used as the **HMAC key** and the signed message is EMPTY (timestamp in
/// seconds). The send path used to reuse the DingTalk helper, so every Feishu
/// channel configured with a secret failed verification — Feishu rejected all
/// of its messages.
#[cfg(feature = "feishu")]
fn compute_feishu_sign(secret: &str, timestamp: i64) -> String {
    use base64::Engine;
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    type HmacSha256 = Hmac<Sha256>;

    let string_to_sign = format!("{}\n{}", timestamp, secret);

    let mac = HmacSha256::new_from_slice(string_to_sign.as_bytes())
        .expect("HMAC can take key of any size");
    let result = mac.finalize().into_bytes();

    base64::engine::general_purpose::STANDARD.encode(result)
}

/// Read the hook id out of the bot's webhook address
/// (`https://open.feishu.cn/open-apis/bot/v2/hook/<id>`) — which is the only
/// form the Feishu console displays — or accept the bare id for channels
/// configured against the older, id-only field.
#[cfg(feature = "feishu")]
fn normalize_hook_id(raw: &str) -> Option<String> {
    super::credential_after_path(raw, "/hook/")
}

/// Feishu channel for sending messages via custom bot webhook.
#[cfg(feature = "feishu")]
#[derive(Clone)]
pub struct FeishuChannel {
    name: String,
    enabled: bool,
    hook_id: String,
    secret: Option<String>,
    use_lark: bool,
    client: reqwest::Client,
}

#[cfg(feature = "feishu")]
impl std::fmt::Debug for FeishuChannel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FeishuChannel")
            .field("name", &self.name)
            .field("enabled", &self.enabled)
            .field("hook_id", &"[REDACTED]")
            .field("secret", &self.secret.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

#[cfg(feature = "feishu")]
impl FeishuChannel {
    pub fn new(name: String, hook_id: String, secret: Option<String>) -> Self {
        let client = super::channel_http_client();
        Self {
            name,
            enabled: true,
            hook_id,
            secret,
            use_lark: false,
            client,
        }
    }

    pub fn with_lark(mut self, use_lark: bool) -> Self {
        self.use_lark = use_lark;
        self
    }

    pub fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }

    fn webhook_url(&self) -> String {
        let host = if self.use_lark {
            "open.larksuite.com"
        } else {
            "open.feishu.cn"
        };
        format!("https://{}/open-apis/bot/v2/hook/{}", host, self.hook_id)
    }

    fn format_body(&self, message: &Message) -> serde_json::Value {
        let (severity_emoji, header_template) = match message.severity {
            MessageSeverity::Info => ("ℹ️", "blue"),
            MessageSeverity::Warning => ("⚠️", "orange"),
            MessageSeverity::Critical => ("🔴", "red"),
            MessageSeverity::Emergency => ("🚨", "red"),
        };

        let header_title =
            super::format::truncate_chars(&format!("{severity_emoji} {}", message.title), 120);
        let raw_sections = super::format::markdown_to_feishu_card_sections(&message.message);
        let mut elements: Vec<serde_json::Value> = Vec::new();
        let mut remaining_bytes: usize = 16_000;
        for section in raw_sections {
            if remaining_bytes == 0 {
                break;
            }
            let content = if section.len() <= remaining_bytes {
                remaining_bytes -= section.len();
                section
            } else {
                let truncated = super::format::truncate_utf8_bytes(&section, remaining_bytes);
                remaining_bytes = 0;
                truncated
            };
            if !elements.is_empty() {
                elements.push(serde_json::json!({ "tag": "hr" }));
            }
            elements.push(serde_json::json!({
                "tag": "markdown",
                "content": content
            }));
        }
        let note_text = format!(
            "{} · {} · {}",
            message.severity.as_str().to_uppercase(),
            super::format::format_display_source(message),
            super::format::format_local_timestamp(&message.timestamp),
        );
        elements.push(serde_json::json!({ "tag": "hr" }));
        elements.push(serde_json::json!({
            "tag": "note",
            "elements": [
                {
                    "tag": "plain_text",
                    "content": note_text
                }
            ]
        }));

        let mut body = serde_json::json!({
            "msg_type": "interactive",
            "card": {
                "config": {
                    "wide_screen_mode": true
                },
                "header": {
                    "template": header_template,
                    "title": {
                        "tag": "plain_text",
                        "content": header_title
                    }
                },
                "elements": elements
            }
        });

        // Add signature if secret is configured
        if let Some(ref secret) = self.secret {
            let timestamp = chrono::Utc::now().timestamp();
            let sign = compute_feishu_sign(secret, timestamp);
            body["timestamp"] = serde_json::json!(timestamp.to_string());
            body["sign"] = serde_json::json!(sign);
        }

        body
    }
}

#[cfg(feature = "feishu")]
#[async_trait]
impl MessageChannel for FeishuChannel {
    fn name(&self) -> &str {
        &self.name
    }

    fn channel_type(&self) -> &str {
        "feishu"
    }

    fn is_enabled(&self) -> bool {
        self.enabled
    }

    async fn send(&self, message: &Message) -> Result<()> {
        if !self.enabled {
            return Err(Error::ChannelDisabled(self.name.clone()));
        }

        let body = self.format_body(message);

        super::post_json("Feishu", &self.client, &self.webhook_url(), &body).await
    }
}

/// Factory for creating Feishu channels.
#[cfg(feature = "feishu")]
pub struct FeishuChannelFactory;

#[cfg(feature = "feishu")]
impl super::ChannelFactory for FeishuChannelFactory {
    fn channel_type(&self) -> &str {
        "feishu"
    }

    fn create(&self, config: &serde_json::Value) -> Result<std::sync::Arc<dyn MessageChannel>> {
        let raw = config
            .get("hook_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| Error::InvalidConfiguration("Missing hook_id".to_string()))?;

        // The Feishu console shows the bot's webhook ADDRESS and nothing named
        // "hook id", so accept either: the whole address, or its trailing id.
        let hook_id = normalize_hook_id(raw).ok_or_else(|| {
            Error::InvalidConfiguration(
                "Invalid hook_id: expected the bot's webhook address \
                 (https://open.feishu.cn/open-apis/bot/v2/hook/…) or its trailing id"
                    .to_string(),
            )
        })?;

        let use_lark = raw.to_ascii_lowercase().contains("larksuite.com")
            || config
                .get("use_lark")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

        let name = config
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("feishu")
            .to_string();

        let secret = config
            .get("secret")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());

        let mut channel = FeishuChannel::new(name, hook_id, secret).with_lark(use_lark);

        if !config
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
        {
            channel = channel.disabled();
        }

        Ok(std::sync::Arc::new(channel))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixed vector generated with Feishu's official Python sample
    /// (`hmac.new(f"{ts}\n{secret}".encode(), digestmod=hashlib.sha256)`,
    /// key = string_to_sign, empty message). Guards against regressing to
    /// the DingTalk-style key/message layout, which Feishu always rejects.
    #[cfg(feature = "feishu")]
    #[test]
    fn test_feishu_sign_matches_official_sample() {
        let sign = compute_feishu_sign("test_secret", 1700000000);
        assert_eq!(sign, "gg67k4NhGu87ukJvWeSIgT+qsHbI+eWjbPP+KE/Nq6M=");
    }

    /// The two platforms sign with the same ingredients but opposite
    /// key/message layouts — this asserts the helpers stay distinct.
    #[cfg(all(feature = "feishu", feature = "dingtalk"))]
    #[test]
    fn feishu_and_dingtalk_signs_differ() {
        let feishu = compute_feishu_sign("test_secret", 1700000000);
        let dingtalk = super::super::dingtalk::compute_hmac_sha256_sign("test_secret", 1700000000);
        assert_ne!(feishu, dingtalk);
    }
}

#[cfg(feature = "feishu")]
#[cfg(test)]
mod feishu_tests {
    use super::*;
    use crate::channels::ChannelFactory;

    fn make_test_message() -> Message {
        Message::new(
            "alert",
            MessageSeverity::Warning,
            "Test Alert".to_string(),
            "Temperature exceeded 80°C".to_string(),
            "sensor_1".to_string(),
        )
    }

    #[test]
    fn test_factory_missing_hook_id() {
        let factory = FeishuChannelFactory;
        let config = serde_json::json!({});
        let result = factory.create(&config);
        assert!(result.is_err());
        assert!(result.err().unwrap().to_string().contains("hook_id"));
    }

    #[test]
    fn test_factory_valid_config() {
        let factory = FeishuChannelFactory;
        let config = serde_json::json!({
            "hook_id": "xxx-hook-id",
            "secret": "my-secret"
        });
        let result = factory.create(&config);
        assert!(result.is_ok());
        let channel = result.unwrap();
        assert_eq!(channel.channel_type(), "feishu");
        assert!(channel.is_enabled());
    }

    /// The console shows the bot's whole webhook address and never an id on
    /// its own, so the field has to take what the operator can actually copy.
    /// Both forms must resolve to the same request URL.
    #[test]
    fn the_console_webhook_address_is_accepted_like_a_bare_id() {
        let id = "a1b2c3d4-e5f6-7890-abcd-ef1234567890";
        let address = format!("https://open.feishu.cn/open-apis/bot/v2/hook/{id}");

        let factory = FeishuChannelFactory;
        assert!(
            factory
                .create(&serde_json::json!({ "hook_id": address }))
                .is_ok(),
            "pasting the address the console shows must be accepted"
        );
        assert!(
            factory
                .create(&serde_json::json!({ "hook_id": id }))
                .is_ok()
        );

        // And it lands on the URL Feishu documents, not on a double-pasted one.
        let parsed = normalize_hook_id(&address).expect("the address parses");
        assert_eq!(parsed, id);
        let channel = FeishuChannel::new("test".to_string(), parsed, None);
        assert_eq!(
            channel.webhook_url(),
            format!("https://open.feishu.cn/open-apis/bot/v2/hook/{id}")
        );
    }

    /// A URL from another platform pasted into this field used to be accepted
    /// verbatim and silently produce a 404 at send time.
    #[test]
    fn a_foreign_url_is_rejected_with_a_clear_error() {
        let factory = FeishuChannelFactory;
        let err = match factory.create(&serde_json::json!({
            "hook_id": "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=abc"
        })) {
            Ok(_) => panic!("a WeCom address is not a Feishu hook"),
            Err(e) => e,
        };
        assert!(
            err.to_string().contains("webhook address"),
            "the error must say what was expected, got: {err}"
        );
    }

    #[test]
    fn test_channel_disabled_send() {
        let channel = FeishuChannel::new(
            "test".to_string(),
            "hook-id".to_string(),
            Some("secret".to_string()),
        );
        let channel = channel.disabled();
        assert!(!channel.is_enabled());

        let msg = make_test_message();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(channel.send(&msg));
        assert!(result.is_err());
    }

    #[test]
    fn test_format_message() {
        let channel = FeishuChannel::new(
            "test".to_string(),
            "hook-id".to_string(),
            Some("secret".to_string()),
        );
        let msg = make_test_message();
        let body = channel.format_body(&msg);

        assert_eq!(body["msg_type"], "interactive");
        assert_eq!(body["card"]["config"]["wide_screen_mode"], true);
        assert_eq!(body["card"]["header"]["template"], "orange");
        let title = body["card"]["header"]["title"]["content"].as_str().unwrap();
        assert!(title.contains("Test Alert"));
        let elements = body["card"]["elements"].as_array().unwrap();
        assert_eq!(elements[0]["tag"], "markdown");
        assert!(
            elements[0]["content"]
                .as_str()
                .unwrap()
                .contains("Temperature exceeded 80°C")
        );
        assert_eq!(elements[1]["tag"], "hr");
        assert_eq!(elements[2]["tag"], "note");
        let note = elements[2]["elements"][0]["content"].as_str().unwrap();
        assert!(note.contains("WARNING"));
        assert!(note.contains("sensor_1"));
        assert!(body.get("sign").is_some());
        assert!(body.get("timestamp").is_some());
    }

    #[test]
    fn lark_url_and_no_secret_echo_on_error() {
        let lark_url = "https://open.larksuite.com/open-apis/bot/v2/hook/lark-hook-123";
        let factory = FeishuChannelFactory;
        assert!(
            factory
                .create(&serde_json::json!({ "hook_id": lark_url }))
                .is_ok()
        );

        let parsed = normalize_hook_id(lark_url).unwrap();
        let lark_ch = FeishuChannel::new("lark".to_string(), parsed, None).with_lark(true);
        assert_eq!(
            lark_ch.webhook_url(),
            "https://open.larksuite.com/open-apis/bot/v2/hook/lark-hook-123"
        );

        let bad = "https://evil.example.com/secret-token-xyz";
        let err = factory
            .create(&serde_json::json!({ "hook_id": bad }))
            .err()
            .unwrap()
            .to_string();
        assert!(
            !err.contains("secret-token-xyz"),
            "URL leaked in error: {err}"
        );
    }

    #[test]
    fn feishu_card_strips_raw_headings_hr_and_backticks() {
        let channel = FeishuChannel::new("feishu".to_string(), "hook-id".to_string(), None);
        let msg = Message::new(
            "agent",
            MessageSeverity::Info,
            "Agent 新闻收集 completed".to_string(),
            "## 行业报告\n### 一、动态\n内容\n---\n报告文件：`/tmp/report.md`".to_string(),
            "新闻收集".to_string(),
        );
        let body = channel.format_body(&msg);
        let elements = body["card"]["elements"].as_array().unwrap();
        // section 1 markdown, hr, section 2 markdown, hr, note
        assert_eq!(elements.len(), 5, "elements={elements:?}");
        assert_eq!(elements[0]["tag"], "markdown");
        let s0 = elements[0]["content"].as_str().unwrap();
        assert!(!s0.contains("##") && !s0.contains("###"), "s0={s0}");
        assert!(s0.contains("**行业报告**") && s0.contains("**一、动态**"));
        assert_eq!(elements[1]["tag"], "hr");
        assert_eq!(elements[2]["tag"], "markdown");
        let s2 = elements[2]["content"].as_str().unwrap();
        assert!(!s2.contains('`') && s2.contains("报告文件：/tmp/report.md"));
        assert_eq!(elements[3]["tag"], "hr");
        assert_eq!(elements[4]["tag"], "note");
    }
}
