//! Telegram Bot notification channel.

#[cfg(feature = "telegram")]
use async_trait::async_trait;

#[cfg(feature = "telegram")]
use super::super::{Error, Message, MessageSeverity, Result};
#[cfg(feature = "telegram")]
use super::MessageChannel;

/// Normalize a Telegram Bot API token: trim whitespace and strip an optional
/// leading `"bot"` prefix when followed by `<digits>:<secret>`.
#[cfg(feature = "telegram")]
fn normalize_bot_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("bot")
        && let Some((id, secret)) = rest.split_once(':')
        && !id.is_empty()
        && id.chars().all(|c| c.is_ascii_digit())
        && !secret.is_empty()
    {
        return Some(rest.to_string());
    }
    Some(trimmed.to_string())
}

/// Telegram channel for sending messages via Bot API.
#[cfg(feature = "telegram")]
#[derive(Clone)]
pub struct TelegramChannel {
    name: String,
    enabled: bool,
    token: String,
    chat_id: String,
    client: reqwest::Client,
}

#[cfg(feature = "telegram")]
impl std::fmt::Debug for TelegramChannel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelegramChannel")
            .field("name", &self.name)
            .field("enabled", &self.enabled)
            .field("token", &"[REDACTED]")
            .field("chat_id", &self.chat_id)
            .finish()
    }
}

#[cfg(feature = "telegram")]
impl TelegramChannel {
    pub fn new(name: String, token: String, chat_id: String) -> Self {
        let client = super::channel_http_client();
        let normalized_token =
            normalize_bot_token(&token).unwrap_or_else(|| token.trim().to_string());
        Self {
            name,
            enabled: true,
            token: normalized_token,
            chat_id: chat_id.trim().to_string(),
            client,
        }
    }

    pub fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }

    fn format_with_parts(&self, message: &Message, title_raw: &str, body_raw: &str) -> String {
        let severity_emoji = match message.severity {
            MessageSeverity::Info => "ℹ️",
            MessageSeverity::Warning => "⚠️",
            MessageSeverity::Critical => "🔴",
            MessageSeverity::Emergency => "🚨",
        };

        let severity_label = match message.severity {
            MessageSeverity::Info => "INFO",
            MessageSeverity::Warning => "WARNING",
            MessageSeverity::Critical => "CRITICAL",
            MessageSeverity::Emergency => "EMERGENCY",
        };

        let display_source = super::format::format_display_source(message);
        let local_time = super::format::format_local_timestamp(&message.timestamp);
        let body_html = super::format::markdown_to_telegram_html(body_raw);

        format!(
            "{emoji} <b>{title}</b>\n\n\
             <b>Severity:</b> {severity_label}\n\
             <b>Source:</b> {source}\n\
             <b>Time:</b> {time}\n\n\
             {body}\n\n\
             <i>Sent by NeoMind Edge AI Platform</i>",
            emoji = severity_emoji,
            title = html_escape(title_raw),
            severity_label = severity_label,
            source = html_escape(&display_source),
            time = html_escape(&local_time),
            body = body_html,
        )
    }

    fn format_message(&self, message: &Message) -> String {
        const TELEGRAM_MAX_CHARS: usize = 4096;

        let total_body_chars = message.message.chars().count();
        let mut body_limit = total_body_chars.min(TELEGRAM_MAX_CHARS);

        loop {
            let body_slice = if body_limit < total_body_chars {
                super::format::truncate_chars(&message.message, body_limit)
            } else {
                message.message.clone()
            };
            let rendered = self.format_with_parts(message, &message.title, &body_slice);
            let rendered_chars = rendered.chars().count();
            if rendered_chars <= TELEGRAM_MAX_CHARS {
                return rendered;
            }
            if body_limit == 0 {
                break;
            }
            let excess = rendered_chars - TELEGRAM_MAX_CHARS;
            body_limit = body_limit.saturating_sub(excess.max(32));
        }

        // Fallback when even an empty body exceeds 4096 chars due to a huge title/source.
        let total_title_chars = message.title.chars().count();
        let mut title_limit = total_title_chars.min(512);
        loop {
            let title_slice = super::format::truncate_chars(&message.title, title_limit);
            let rendered = self.format_with_parts(message, &title_slice, "");
            let rendered_chars = rendered.chars().count();
            if rendered_chars <= TELEGRAM_MAX_CHARS || title_limit == 0 {
                if rendered_chars <= TELEGRAM_MAX_CHARS {
                    return rendered;
                }
                return super::format::truncate_chars(&rendered, TELEGRAM_MAX_CHARS);
            }
            let excess = rendered_chars - TELEGRAM_MAX_CHARS;
            title_limit = title_limit.saturating_sub(excess.max(16));
        }
    }

    fn api_url(&self) -> String {
        format!("https://api.telegram.org/bot{}/sendMessage", self.token)
    }
}

/// Escape HTML special characters for Telegram HTML parse mode.
#[cfg(feature = "telegram")]
fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(feature = "telegram")]
#[async_trait]
impl MessageChannel for TelegramChannel {
    fn name(&self) -> &str {
        &self.name
    }

    fn channel_type(&self) -> &str {
        "telegram"
    }

    fn is_enabled(&self) -> bool {
        self.enabled
    }

    async fn send(&self, message: &Message) -> Result<()> {
        if !self.enabled {
            return Err(Error::ChannelDisabled(self.name.clone()));
        }

        let text = self.format_message(message);

        let body = serde_json::json!({
            "chat_id": self.chat_id,
            "text": text,
            "parse_mode": "HTML"
        });

        super::post_json("Telegram", &self.client, &self.api_url(), &body).await
    }
}

/// Factory for creating Telegram channels.
#[cfg(feature = "telegram")]
pub struct TelegramChannelFactory;

#[cfg(feature = "telegram")]
impl super::ChannelFactory for TelegramChannelFactory {
    fn channel_type(&self) -> &str {
        "telegram"
    }

    fn create(&self, config: &serde_json::Value) -> Result<std::sync::Arc<dyn MessageChannel>> {
        let raw_token = config
            .get("token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| Error::InvalidConfiguration("Missing token".to_string()))?;

        let token = normalize_bot_token(raw_token).ok_or_else(|| {
            Error::InvalidConfiguration("Telegram token cannot be empty".to_string())
        })?;

        let chat_id = config
            .get("chat_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::InvalidConfiguration("Missing or empty chat_id".to_string()))?
            .to_string();

        let name = config
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("telegram")
            .to_string();

        let mut channel = TelegramChannel::new(name, token, chat_id);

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

#[cfg(feature = "telegram")]
#[cfg(test)]
mod tests {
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
    fn test_factory_missing_token() {
        let factory = TelegramChannelFactory;
        let config = serde_json::json!({"chat_id": "-100xxx"});
        let result = factory.create(&config);
        assert!(result.is_err());
        assert!(result.err().unwrap().to_string().contains("token"));
    }

    #[test]
    fn test_factory_missing_chat_id() {
        let factory = TelegramChannelFactory;
        let config = serde_json::json!({"token": "bot123:ABC"});
        let result = factory.create(&config);
        assert!(result.is_err());
        assert!(result.err().unwrap().to_string().contains("chat_id"));
    }

    #[test]
    fn test_factory_valid_config() {
        let factory = TelegramChannelFactory;
        let config = serde_json::json!({
            "token": "bot123:ABC",
            "chat_id": "-100xxx"
        });
        let result = factory.create(&config);
        assert!(result.is_ok());
        let channel = result.unwrap();
        assert_eq!(channel.channel_type(), "telegram");
        assert!(channel.is_enabled());
    }

    #[test]
    fn test_channel_disabled_send() {
        let channel = TelegramChannel::new(
            "test".to_string(),
            "bot123:ABC".to_string(),
            "-100xxx".to_string(),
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
        let channel = TelegramChannel::new(
            "test".to_string(),
            "bot123:ABC".to_string(),
            "-100xxx".to_string(),
        );
        let msg = make_test_message();
        let text = channel.format_message(&msg);

        assert!(text.contains("<b>Test Alert</b>"));
        assert!(text.contains("WARNING"));
        assert!(text.contains("Temperature exceeded 80°C"));
        assert!(text.contains("sensor_1"));
    }

    #[test]
    fn test_html_escape() {
        assert_eq!(html_escape("<script>"), "&lt;script&gt;");
        assert_eq!(html_escape("a & b"), "a &amp; b");
    }

    #[test]
    fn telegram_normalizes_bot_prefix_and_rejects_empty() {
        let ch = TelegramChannel::new(
            "tg".into(),
            "  bot123456:ABC_xyz  ".into(),
            " -1001 ".into(),
        );
        assert_eq!(
            ch.api_url(),
            "https://api.telegram.org/bot123456:ABC_xyz/sendMessage"
        );
        assert_eq!(ch.chat_id, "-1001");

        let factory = TelegramChannelFactory;
        assert!(
            factory
                .create(&serde_json::json!({"token": "   ", "chat_id": "123"}))
                .is_err()
        );
        assert!(
            factory
                .create(&serde_json::json!({"token": "123:ABC", "chat_id": "   "}))
                .is_err()
        );
    }

    #[test]
    fn telegram_truncates_before_html_without_breaking_tags() {
        let ch = TelegramChannel::new("tg".into(), "123:ABC".into(), "-100".into());
        let mut msg = make_test_message();
        // Heavy '&' and '<' expansion: 2500 chars expand well past 4096 in HTML.
        msg.message = "**传感器**: a < b & c > d\n".repeat(300);
        let html = ch.format_message(&msg);
        assert!(
            html.chars().count() <= 4096,
            "exceeded 4096 chars: {}",
            html.chars().count()
        );
        assert!(html.ends_with("<i>Sent by NeoMind Edge AI Platform</i>"));
        assert_eq!(html.matches("<b>").count(), html.matches("</b>").count());
    }
}
