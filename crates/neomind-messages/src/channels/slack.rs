//! Slack Incoming Webhook notification channel.

#[cfg(feature = "slack")]
use async_trait::async_trait;

#[cfg(feature = "slack")]
use super::super::{Error, Message, MessageSeverity, Result};
#[cfg(feature = "slack")]
use super::MessageChannel;

/// Validate Slack Incoming Webhook URL.
///
/// In production builds, requires `https://hooks.slack.com/` so the Slack
/// channel cannot be abused as an SSRF vector against internal/metadata hosts.
/// Under `#[cfg(test)]`, local `127.0.0.1` / `localhost` mock servers are also
/// permitted while metadata and non-http(s) URLs remain blocked.
#[cfg(feature = "slack")]
fn validate_slack_webhook_url(url: &str) -> Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|e| Error::InvalidConfiguration(format!("Invalid Slack webhook_url: {}", e)))?;

    let host = parsed
        .host_str()
        .ok_or_else(|| Error::InvalidConfiguration("Slack webhook_url missing host".to_string()))?;

    let is_slack_host = parsed.scheme() == "https" && host.eq_ignore_ascii_case("hooks.slack.com");
    if is_slack_host {
        return Ok(parsed);
    }

    #[cfg(test)]
    if matches!(parsed.scheme(), "http" | "https") && matches!(host, "127.0.0.1" | "localhost") {
        return Ok(parsed);
    }

    Err(Error::InvalidConfiguration(
        "Slack webhook_url must start with https://hooks.slack.com/".to_string(),
    ))
}

/// Slack channel for sending messages via Incoming Webhook.
#[cfg(feature = "slack")]
#[derive(Clone)]
pub struct SlackChannel {
    name: String,
    enabled: bool,
    webhook_url: String,
    client: reqwest::Client,
}

#[cfg(feature = "slack")]
impl std::fmt::Debug for SlackChannel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlackChannel")
            .field("name", &self.name)
            .field("enabled", &self.enabled)
            .field("webhook_url", &"[REDACTED]")
            .finish()
    }
}

#[cfg(feature = "slack")]
impl SlackChannel {
    pub fn new(name: String, webhook_url: String) -> Self {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .connect_timeout(std::time::Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| super::channel_http_client());
        Self {
            name,
            enabled: true,
            webhook_url,
            client,
        }
    }

    pub fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }

    fn format_severity_emoji(severity: &MessageSeverity) -> &'static str {
        match severity {
            MessageSeverity::Info => "ℹ️",
            MessageSeverity::Warning => "⚠️",
            MessageSeverity::Critical => "🔴",
            MessageSeverity::Emergency => "🚨",
        }
    }

    fn format_message(&self, message: &Message) -> serde_json::Value {
        let emoji = Self::format_severity_emoji(&message.severity);
        let severity_upper = message.severity.as_str().to_uppercase();
        let severity_text = format!("{} *{}*", emoji, severity_upper);
        let header_text =
            super::format::truncate_chars(&format!("{} {}", emoji, message.title), 150);
        let display_source = super::format::format_display_source(message)
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let local_time = super::format::format_local_timestamp(&message.timestamp);

        let converted = super::format::markdown_to_slack_mrkdwn(&message.message);
        let body_mrkdwn = if converted.trim().is_empty() {
            "(no details)".to_string()
        } else {
            converted
        };
        let chunks = split_mrkdwn_blocks(&body_mrkdwn, 2900, 8);

        let mut blocks = vec![
            serde_json::json!({
                "type": "header",
                "text": { "type": "plain_text", "text": header_text }
            }),
            serde_json::json!({
                "type": "section",
                "fields": [
                    { "type": "mrkdwn", "text": format!("*Severity:* {}", severity_text) },
                    { "type": "mrkdwn", "text": format!("*Source:* {}", display_source) },
                    { "type": "mrkdwn", "text": format!("*Time:* {}", local_time) }
                ]
            }),
        ];

        for chunk in chunks {
            blocks.push(serde_json::json!({
                "type": "section",
                "text": { "type": "mrkdwn", "text": chunk }
            }));
        }

        blocks.push(serde_json::json!({
            "type": "context",
            "elements": [
                { "type": "mrkdwn", "text": format!("Sent by NeoMind Edge AI Platform · {} · {}", display_source, local_time) }
            ]
        }));

        serde_json::json!({
            "text": super::format::truncate_chars(&format!("[{}] {}", severity_upper, message.title), 300),
            "blocks": blocks
        })
    }
}

/// Split a `mrkdwn` body into section chunks of at most `max_chars` characters
/// on line boundaries, capped at `max_blocks` with a truncation notice if exceeded.
#[cfg(feature = "slack")]
fn split_mrkdwn_blocks(text: &str, max_chars: usize, max_blocks: usize) -> Vec<String> {
    let mut chunks: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_chars = 0usize;

    for line in text.split('\n') {
        let line_chars = line.chars().count();
        if line_chars > max_chars {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
                current_chars = 0;
            }
            let mut buf = String::new();
            let mut buf_chars = 0usize;
            for ch in line.chars() {
                if buf_chars >= max_chars {
                    chunks.push(std::mem::take(&mut buf));
                    buf_chars = 0;
                }
                buf.push(ch);
                buf_chars += 1;
            }
            if !buf.is_empty() {
                current = buf;
                current_chars = buf_chars;
            }
            continue;
        }

        let added = if current.is_empty() {
            line_chars
        } else {
            line_chars + 1
        };
        if current_chars + added > max_chars && !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
            current = line.to_string();
            current_chars = line_chars;
        } else {
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(line);
            current_chars += added;
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }

    if chunks.len() > max_blocks && max_blocks > 0 {
        let notice = "… _(message truncated due to Slack block limit)_";
        let notice_chars = notice.chars().count();
        chunks.truncate(max_blocks);
        let last_idx = max_blocks - 1;
        let allowed = max_chars.saturating_sub(notice_chars + 2);
        let trimmed_last = super::format::truncate_chars(&chunks[last_idx], allowed);
        chunks[last_idx] = if trimmed_last.is_empty() {
            super::format::truncate_chars(notice, max_chars)
        } else {
            format!("{trimmed_last}\n\n{notice}")
        };
    }

    chunks
}

#[cfg(feature = "slack")]
#[async_trait]
impl MessageChannel for SlackChannel {
    fn name(&self) -> &str {
        &self.name
    }

    fn channel_type(&self) -> &str {
        "slack"
    }

    fn is_enabled(&self) -> bool {
        self.enabled
    }

    async fn send(&self, message: &Message) -> Result<()> {
        if !self.enabled {
            return Err(Error::ChannelDisabled(self.name.clone()));
        }

        validate_slack_webhook_url(&self.webhook_url)?;

        let body = self.format_message(message);

        let response = self
            .client
            .post(&self.webhook_url)
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                let scrubbed = crate::manager::scrub_credentials(&e.to_string());
                Error::SendFailed(format!("Slack request failed: {scrubbed}"))
            })?;

        let status = response.status();
        let raw_text = response.text().await.map_err(|e| {
            let scrubbed = crate::manager::scrub_credentials(&e.to_string());
            Error::SendFailed(format!("Slack failed to read response body: {scrubbed}"))
        })?;
        let trimmed = raw_text.trim();

        if !status.is_success() {
            let snippet = super::format::truncate_chars(trimmed, 512);
            return Err(Error::SendFailed(format!(
                "Slack error {status}: {snippet}"
            )));
        }

        if trimmed.eq_ignore_ascii_case("ok") {
            return Ok(());
        }

        if let Some(err) = super::detect_error_body(trimmed) {
            return Err(Error::SendFailed(format!("Slack reported error: {err}")));
        }

        if let Ok(json) = serde_json::from_str::<serde_json::Value>(trimmed)
            && json.get("ok").and_then(|v| v.as_bool()) == Some(true)
        {
            return Ok(());
        }

        let snippet = super::format::truncate_chars(trimmed, 200);
        Err(Error::SendFailed(format!(
            "Slack unexpected response: {snippet}"
        )))
    }
}

/// Factory for creating Slack channels.
#[cfg(feature = "slack")]
pub struct SlackChannelFactory;

#[cfg(feature = "slack")]
impl super::ChannelFactory for SlackChannelFactory {
    fn channel_type(&self) -> &str {
        "slack"
    }

    fn create(&self, config: &serde_json::Value) -> Result<std::sync::Arc<dyn MessageChannel>> {
        let webhook_url = config
            .get("webhook_url")
            .and_then(|v| v.as_str())
            .ok_or_else(|| Error::InvalidConfiguration("Missing webhook_url".to_string()))?;

        validate_slack_webhook_url(webhook_url)?;

        let name = config
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("slack")
            .to_string();

        let mut channel = SlackChannel::new(name, webhook_url.to_string());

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

#[cfg(feature = "slack")]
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
    fn test_factory_missing_webhook_url() {
        let factory = SlackChannelFactory;
        let config = serde_json::json!({});
        let result = factory.create(&config);
        assert!(result.is_err());
        assert!(result.err().unwrap().to_string().contains("webhook_url"));
    }

    #[test]
    fn test_factory_valid_config() {
        let factory = SlackChannelFactory;
        let config = serde_json::json!({
            "webhook_url": "https://hooks.slack.com/services/Txxx/Bxxx/xxxx"
        });
        let result = factory.create(&config);
        assert!(result.is_ok());
        let channel = result.unwrap();
        assert_eq!(channel.name(), "slack");
        assert_eq!(channel.channel_type(), "slack");
        assert!(channel.is_enabled());
    }

    #[test]
    fn test_channel_disabled_send() {
        let channel = SlackChannel::new(
            "test".to_string(),
            "https://hooks.slack.com/services/T/B/X".to_string(),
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
        let channel = SlackChannel::new(
            "test".to_string(),
            "https://hooks.slack.com/services/T/B/X".to_string(),
        );
        let msg = make_test_message();
        let body = channel.format_message(&msg);

        assert!(body["text"].as_str().unwrap().contains("WARNING"));
        let blocks = body["blocks"].as_array().unwrap();
        assert!(!blocks.is_empty());
        assert!(blocks[0]["text"]["text"].as_str().unwrap().chars().count() <= 150);
    }

    #[test]
    fn slack_formats_header_limit_blank_body_and_multi_blocks() {
        let channel = SlackChannel::new(
            "test".to_string(),
            "https://hooks.slack.com/services/T/B/X".to_string(),
        );

        // Blank body becomes "(no details)" and header is truncated <= 150 chars.
        let mut blank_msg = make_test_message();
        blank_msg.title = "A".repeat(200);
        blank_msg.message = "   \n  ".to_string();
        let body = channel.format_message(&blank_msg);
        let header = body["blocks"][0]["text"]["text"].as_str().unwrap();
        assert_eq!(header.chars().count(), 150);
        assert!(header.ends_with('…'));
        assert_eq!(body["blocks"][2]["text"]["text"], "(no details)");

        // Huge multi-line body splits into <= 8 section blocks, each <= 2900 chars.
        let mut huge_msg = make_test_message();
        huge_msg.message = (0..600)
            .map(|i| format!("Line {i:04}: telemetry reading nominal across sensor cluster"))
            .collect::<Vec<_>>()
            .join("\n");
        let huge_body = channel.format_message(&huge_msg);
        let blocks = huge_body["blocks"].as_array().unwrap();
        // header (1) + fields (1) + <=8 sections + context (1) <= 11 blocks
        assert!(blocks.len() <= 11, "too many blocks: {}", blocks.len());
        let section_texts: Vec<&str> = blocks
            .iter()
            .filter(|b| b["type"] == "section" && b.get("text").is_some())
            .map(|b| b["text"]["text"].as_str().unwrap())
            .collect();
        assert_eq!(section_texts.len(), 8);
        for t in &section_texts {
            assert!(t.chars().count() <= 2900);
        }
        assert!(section_texts[7].contains("truncated"));
    }

    #[tokio::test]
    async fn slack_send_handles_ok_and_error_bodies() {
        use axum::{Router, http::StatusCode, routing::post};

        let app = Router::new()
            .route("/ok", post(|| async { (StatusCode::OK, "ok") }))
            .route(
                "/bad_text",
                post(|| async { (StatusCode::OK, "invalid_payload") }),
            )
            .route(
                "/bad_400",
                post(|| async { (StatusCode::BAD_REQUEST, "invalid_blocks") }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let msg = make_test_message();

        let ok_ch = SlackChannel::new("s1".into(), format!("http://{addr}/ok"));
        ok_ch.send(&msg).await.expect("plain text 'ok' succeeds");

        let bad_text_ch = SlackChannel::new("s2".into(), format!("http://{addr}/bad_text"));
        let err = bad_text_ch.send(&msg).await.unwrap_err().to_string();
        assert!(err.contains("invalid_payload"), "{err}");

        let bad_400_ch = SlackChannel::new("s3".into(), format!("http://{addr}/bad_400"));
        let err400 = bad_400_ch.send(&msg).await.unwrap_err().to_string();
        assert!(
            err400.contains("400") && err400.contains("invalid_blocks"),
            "{err400}"
        );
    }

    #[test]
    fn slack_rejects_metadata_and_redacts_debug() {
        let factory = SlackChannelFactory;
        assert!(
            factory
                .create(&serde_json::json!({
                    "webhook_url": "http://169.254.169.254/latest/meta-data/"
                }))
                .is_err()
        );
        assert!(
            factory
                .create(&serde_json::json!({
                    "webhook_url": "https://evil.example.com/steal"
                }))
                .is_err()
        );

        let ch = SlackChannel::new(
            "ops".to_string(),
            "https://hooks.slack.com/services/T123/B456/SECRETTOKEN".to_string(),
        );
        let dbg = format!("{:?}", ch);
        assert!(
            !dbg.contains("SECRETTOKEN"),
            "slack webhook_url leaked: {dbg}"
        );
    }
}
