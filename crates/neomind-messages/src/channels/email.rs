//! Email notification channel.

#[cfg(feature = "email")]
use async_trait::async_trait;

#[cfg(feature = "email")]
use std::sync::Arc;

#[cfg(feature = "email")]
use super::super::{Error, Message, Result};
#[cfg(feature = "email")]
use super::MessageChannel;

/// Escape HTML special characters to prevent XSS and display issues
#[cfg(feature = "email")]
fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// How a TLS SMTP session is established. Port 465 speaks TLS from the first
/// byte (implicit TLS / SMTPS); 587 and 25 start plaintext and upgrade via
/// STARTTLS. lettre models these as `Tls::Wrapper` and `Tls::Required`
/// respectively — this used to hardcode `Required`, which made every 465
/// server (smtp.qq.com, smtp.163.com, Gmail SSL) fail the handshake while
/// waiting for a plaintext greeting that never comes.
#[cfg(feature = "email")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SmtpTlsMode {
    /// Implicit TLS (`Tls::Wrapper`) — port 465 convention.
    ImplicitTls,
    /// STARTTLS (`Tls::Required`) — ports 587/25 convention.
    StartTls,
}

#[cfg(feature = "email")]
fn tls_mode_for_port(smtp_port: u16) -> SmtpTlsMode {
    if smtp_port == 465 {
        SmtpTlsMode::ImplicitTls
    } else {
        SmtpTlsMode::StartTls
    }
}

/// Cap on any single SMTP exchange (connect, handshake, DATA). lettre has no
/// default timeout, and send() runs on a blocking thread awaited by the
/// delivery loop — without this a hung server stalls every alert behind it.
#[cfg(feature = "email")]
const SMTP_TIMEOUT_SECS: u64 = 30;

/// Build the SMTP transport from config.
#[cfg(feature = "email")]
fn build_smtp_transport(
    smtp_server: &str,
    smtp_port: u16,
    username: String,
    password: String,
    use_tls: bool,
    tls_mode_override: Option<SmtpTlsMode>,
) -> std::result::Result<lettre::SmtpTransport, Error> {
    let creds = lettre::transport::smtp::authentication::Credentials::new(username, password);

    if use_tls {
        use lettre::transport::smtp::client::Tls;
        use lettre::transport::smtp::client::TlsParametersBuilder;

        let tls_params = TlsParametersBuilder::new(smtp_server.to_string())
            .build()
            .map_err(|e| {
                Error::InvalidConfiguration(format!("Failed to build TLS params: {}", e))
            })?;

        let mode = tls_mode_override.unwrap_or_else(|| tls_mode_for_port(smtp_port));
        let tls = match mode {
            SmtpTlsMode::ImplicitTls => Tls::Wrapper(tls_params),
            SmtpTlsMode::StartTls => Tls::Required(tls_params),
        };

        Ok(lettre::SmtpTransport::relay(smtp_server)
            .map_err(|e| Error::InvalidConfiguration(format!("Invalid SMTP server: {}", e)))?
            .port(smtp_port)
            .tls(tls)
            .credentials(creds)
            .timeout(Some(std::time::Duration::from_secs(SMTP_TIMEOUT_SECS)))
            .build())
    } else {
        Ok(lettre::SmtpTransport::builder_dangerous(smtp_server)
            .port(smtp_port)
            .credentials(creds)
            .timeout(Some(std::time::Duration::from_secs(SMTP_TIMEOUT_SECS)))
            .build())
    }
}

/// Email channel for sending messages via SMTP.
#[cfg(feature = "email")]
#[derive(Clone)]
pub struct EmailChannel {
    name: String,
    enabled: bool,
    smtp_server: String,
    smtp_port: u16,
    username: String,
    password: String,
    from_address: String,
    to_addresses: Vec<String>,
    use_tls: bool,
    tls_mode_override: Option<SmtpTlsMode>,
    /// Cached SMTP transport for reuse (`SmtpTransport` is `Send + Sync` without a Mutex).
    transport: Option<Arc<lettre::SmtpTransport>>,
}

#[cfg(feature = "email")]
impl std::fmt::Debug for EmailChannel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmailChannel")
            .field("name", &self.name)
            .field("enabled", &self.enabled)
            .field("smtp_server", &self.smtp_server)
            .field("smtp_port", &self.smtp_port)
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .field("from_address", &self.from_address)
            .field("to_addresses", &self.to_addresses)
            .field("use_tls", &self.use_tls)
            .finish()
    }
}

#[cfg(feature = "email")]
impl EmailChannel {
    pub fn new(
        name: String,
        smtp_server: String,
        smtp_port: u16,
        username: String,
        password: String,
        from_address: String,
    ) -> Self {
        let transport = build_smtp_transport(
            &smtp_server,
            smtp_port,
            username.clone(),
            password.clone(),
            true,
            None,
        )
        .ok()
        .map(Arc::new);

        Self {
            name,
            enabled: true,
            smtp_server,
            smtp_port,
            username,
            password,
            from_address,
            to_addresses: Vec::new(),
            use_tls: true,
            tls_mode_override: None,
            transport,
        }
    }

    #[allow(dead_code)]
    fn try_new(
        name: String,
        from_address: String,
        smtp_server: String,
        smtp_port: u16,
        username: String,
        password: String,
    ) -> Result<Self> {
        Self::try_new_with_tls(
            name,
            from_address,
            smtp_server,
            smtp_port,
            username,
            password,
            true,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn try_new_with_tls(
        name: String,
        from_address: String,
        smtp_server: String,
        smtp_port: u16,
        username: String,
        password: String,
        use_tls: bool,
        tls_mode_override: Option<SmtpTlsMode>,
    ) -> Result<Self> {
        let transport = build_smtp_transport(
            &smtp_server,
            smtp_port,
            username.clone(),
            password.clone(),
            use_tls,
            tls_mode_override,
        )?;

        Ok(Self {
            name,
            enabled: true,
            smtp_server,
            smtp_port,
            username,
            password,
            from_address,
            to_addresses: Vec::new(),
            use_tls,
            tls_mode_override,
            transport: Some(Arc::new(transport)),
        })
    }

    pub fn add_recipient(mut self, address: String) -> Self {
        self.to_addresses.push(address);
        self
    }

    pub fn with_recipients(mut self, addresses: Vec<String>) -> Self {
        self.to_addresses = addresses;
        self
    }

    /// Set recipients (for updating after creation)
    pub fn set_recipients_internal(&mut self, addresses: Vec<String>) {
        self.to_addresses = addresses;
    }

    /// Get current recipients
    pub fn get_recipients_internal(&self) -> &[String] {
        &self.to_addresses
    }

    pub fn without_tls(mut self) -> Self {
        self.use_tls = false;
        self.tls_mode_override = None;
        self.transport = build_smtp_transport(
            &self.smtp_server,
            self.smtp_port,
            self.username.clone(),
            self.password.clone(),
            false,
            None,
        )
        .ok()
        .map(Arc::new);
        self
    }

    pub fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }

    pub fn enable(&mut self) {
        self.enabled = true;
    }

    pub fn disable(&mut self) {
        self.enabled = false;
    }

    fn build_email_body(&self, message: &Message) -> String {
        // Build XSS-safe HTML from Markdown report content
        let message_content = super::format::markdown_to_email_html(&message.message);
        let display_source = super::format::format_display_source(message);
        let local_time = super::format::format_local_timestamp(&message.timestamp);
        let severity_upper = message.severity.as_str().to_uppercase();

        // Severity colors using orange accent theme
        let (severity_color, severity_bg, severity_border) = match message.severity {
            super::super::MessageSeverity::Info => ("#28a745", "#e8f5e9", "#28a745"),
            super::super::MessageSeverity::Warning => ("#e67e22", "#fff3e0", "#e67e22"),
            super::super::MessageSeverity::Critical => ("#e74c3c", "#ffebee", "#e74c3c"),
            super::super::MessageSeverity::Emergency => ("#c0392b", "#fce4ec", "#c0392b"),
        };

        format!(
            r#"<!DOCTYPE html>
<html>
<head>
    <meta charset="UTF-8">
    <meta name="viewport" content="width=device-width, initial-scale=1.0">
    <style>
        * {{ margin: 0; padding: 0; box-sizing: border-box; }}
        body {{ font-family: Arial, Helvetica, sans-serif; background-color: #f8f9fa; color: #333; line-height: 1.6; }}
        .email-container {{ max-width: 640px; margin: 0 auto; background-color: #ffffff; border-radius: 8px; overflow: hidden; box-shadow: 0 2px 8px rgba(0,0,0,0.1); }}
        .header {{ background-color: #1a1a1a; color: #ffffff; padding: 24px 32px; text-align: center; }}
        .header h1 {{ font-size: 24px; font-weight: bold; margin-bottom: 4px; }}
        .header p {{ font-size: 12px; color: #888; letter-spacing: 2px; text-transform: uppercase; }}
        .content {{ padding: 32px; }}
        .message-card {{ background-color: {}; border-left: 4px solid {}; border-radius: 6px; padding: 24px; margin-bottom: 24px; }}
        .message-header {{ display: flex; align-items: center; justify-content: space-between; margin-bottom: 16px; flex-wrap: wrap; gap: 12px; }}
        .message-title {{ font-size: 20px; font-weight: bold; color: #1a1a1a; flex: 1; }}
        .severity-badge {{ display: inline-block; padding: 4px 12px; border-radius: 4px; font-size: 12px; font-weight: bold; background-color: {}; color: #ffffff; }}
        .meta-info {{ margin-bottom: 16px; }}
        .meta-row {{ display: flex; margin-bottom: 8px; font-size: 14px; }}
        .meta-label {{ color: #888; width: 80px; flex-shrink: 0; }}
        .meta-value {{ color: #333; font-weight: 500; }}
        .message-body {{ font-size: 15px; color: #444; line-height: 1.7; padding: 16px; background-color: #ffffff; border-radius: 4px; white-space: normal; word-break: break-word; }}
        .message-body p {{ margin: 8px 0; white-space: pre-wrap; }}
        .message-body table {{ border-collapse: collapse; width: 100%; margin: 12px 0; font-size: 14px; }}
        .message-body th, .message-body td {{ border: 1px solid #dee2e6; padding: 8px 12px; text-align: left; }}
        .footer {{ background-color: #1a1a1a; color: #888; padding: 24px 32px; text-align: center; }}
        .footer p {{ font-size: 13px; margin-bottom: 8px; }}
        .footer a {{ color: #e67e22; text-decoration: none; }}
        .divider {{ height: 1px; background-color: #eee; margin: 16px 0; }}
    </style>
</head>
<body style="background-color: #f8f9fa; padding: 20px;">
    <div class="email-container">
        <div class="header">
            <h1>NeoMind</h1>
            <p>Edge AI Platform</p>
        </div>
        <div class="content">
            <div class="message-card">
                <div class="message-header">
                    <span class="message-title">{}</span>
                </div>
                <div style="margin-bottom: 12px;">
                    <span class="severity-badge" style="background-color: {};">{}</span>
                </div>
                <div class="meta-info">
                    <div class="meta-row">
                        <span class="meta-label">Time:</span>
                        <span class="meta-value">{}</span>
                    </div>
                    <div class="meta-row">
                        <span class="meta-label">Source:</span>
                        <span class="meta-value">{}</span>
                    </div>
                </div>
                <div class="divider"></div>
                <div class="message-body">{}</div>
            </div>
        </div>
        <div class="footer">
            <p>This email was automatically sent by NeoMind Edge AI Platform.</p>
        </div>
    </div>
</body>
</html>"#,
            severity_bg,
            severity_border,
            severity_color,
            // [html-injection] title and source carry user-controlled strings
            // (rule names, device names) and used to be interpolated raw —
            // a name containing <img onerror=...> rendered as live HTML in
            // recipients' clients. Only severity/timestamp are trusted here.
            html_escape(&message.title),
            severity_color,
            severity_upper,
            html_escape(&local_time),
            html_escape(&display_source),
            message_content,
        )
    }
}

#[cfg(feature = "email")]
#[async_trait]
impl MessageChannel for EmailChannel {
    fn name(&self) -> &str {
        &self.name
    }

    fn channel_type(&self) -> &str {
        "email"
    }

    fn is_enabled(&self) -> bool {
        self.enabled
    }

    async fn send(&self, message: &Message) -> Result<()> {
        if !self.enabled {
            return Err(Error::ChannelDisabled(self.name.clone()));
        }

        if self.to_addresses.is_empty() {
            return Err(Error::SendFailed("No recipients configured".to_string()));
        }

        let html_body = self.build_email_body(message);
        let severity_upper = message.severity.as_str().to_uppercase();
        // Strip CR/LF from subject to prevent email header injection.
        let subject: String = format!("[{}] {}", severity_upper, message.title)
            .chars()
            .filter(|&c| c != '\r' && c != '\n')
            .collect();
        let plain_body = format!(
            "[{}] {}\nSeverity: {}\nSource: {}\nTime: {}\n\n{}",
            severity_upper,
            message.title,
            severity_upper,
            super::format::format_display_source(message),
            super::format::format_local_timestamp(&message.timestamp),
            message.message,
        );

        let from_mailbox: lettre::message::Mailbox = self
            .from_address
            .parse()
            .map_err(|e| Error::InvalidConfiguration(format!("Invalid from address: {}", e)))?;

        let mut email_builder = lettre::Message::builder()
            .from(from_mailbox.clone())
            .subject(subject);

        for to_addr in &self.to_addresses {
            let mailbox: lettre::message::Mailbox = to_addr
                .parse()
                .map_err(|e| Error::InvalidConfiguration(format!("Invalid to address: {}", e)))?;
            email_builder = email_builder.to(mailbox);
        }

        let email = email_builder
            .multipart(
                lettre::message::MultiPart::alternative()
                    .singlepart(
                        lettre::message::SinglePart::builder()
                            .header(lettre::message::header::ContentType::TEXT_PLAIN)
                            .body(plain_body),
                    )
                    .singlepart(
                        lettre::message::SinglePart::builder()
                            .header(lettre::message::header::ContentType::TEXT_HTML)
                            .body(html_body),
                    ),
            )
            .map_err(|e| Error::SendFailed(format!("Failed to build email: {}", e)))?;

        let smtp_server = self.smtp_server.clone();
        let smtp_port = self.smtp_port;
        let username = self.username.clone();
        let password = self.password.clone();
        let use_tls = self.use_tls;
        let tls_mode_override = self.tls_mode_override;
        let transport = self.transport.clone();

        tokio::task::spawn_blocking(move || {
            if let Some(mailer) = transport {
                // Reuse cached transport directly (`SmtpTransport` is Send + Sync)
                lettre::Transport::send(mailer.as_ref(), &email)
                    .map_err(|e| Error::SendFailed(format!("Failed to send email: {}", e)))?;
            } else {
                // Fallback: build transport on-the-fly (only when constructed via EmailChannel::new with invalid config)
                let mailer = build_smtp_transport(
                    &smtp_server,
                    smtp_port,
                    username,
                    password,
                    use_tls,
                    tls_mode_override,
                )?;
                lettre::Transport::send(&mailer, &email)
                    .map_err(|e| Error::SendFailed(format!("Failed to send email: {}", e)))?;
            }

            Ok::<(), Error>(())
        })
        .await
        .map_err(|e| Error::SendFailed(format!("Task join error: {}", e)))?
    }

    fn set_recipients(&mut self, recipients: Vec<String>) {
        self.to_addresses = recipients;
    }

    fn get_recipients(&self) -> Vec<String> {
        self.to_addresses.clone()
    }
}

/// Factory for creating email channels.
#[cfg(feature = "email")]
pub struct EmailChannelFactory;

#[cfg(feature = "email")]
impl super::ChannelFactory for EmailChannelFactory {
    fn channel_type(&self) -> &str {
        "email"
    }

    fn create(&self, config: &serde_json::Value) -> Result<std::sync::Arc<dyn MessageChannel>> {
        let smtp_server = config
            .get("smtp_server")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::InvalidConfiguration("Missing smtp_server".to_string()))?;

        // Support both number and string types for smtp_port, validating 1..=65535
        let smtp_port_u64 = config
            .get("smtp_port")
            .and_then(|v| {
                if let Some(n) = v.as_u64() {
                    Some(n)
                } else if let Some(s) = v.as_str() {
                    s.trim().parse::<u64>().ok()
                } else {
                    None
                }
            })
            .ok_or_else(|| {
                Error::InvalidConfiguration("Missing or invalid smtp_port".to_string())
            })?;
        let smtp_port = u16::try_from(smtp_port_u64)
            .ok()
            .filter(|&p| p >= 1)
            .ok_or_else(|| {
                Error::InvalidConfiguration(
                    "Invalid smtp_port: must be between 1 and 65535".to_string(),
                )
            })?;

        let username = config
            .get("username")
            .and_then(|v| v.as_str())
            .ok_or_else(|| Error::InvalidConfiguration("Missing username".to_string()))?
            .to_string();

        let password = config
            .get("password")
            .and_then(|v| v.as_str())
            .ok_or_else(|| Error::InvalidConfiguration("Missing password".to_string()))?
            .to_string();

        let from_address = config
            .get("from_address")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::InvalidConfiguration("Missing from_address".to_string()))?
            .to_string();
        from_address
            .parse::<lettre::message::Mailbox>()
            .map_err(|e| Error::InvalidConfiguration(format!("Invalid from_address: {}", e)))?;

        let mut recipients = Vec::new();
        if let Some(recips) = config.get("recipients") {
            if let Some(arr) = recips.as_array() {
                for addr in arr {
                    if let Some(str_addr) = addr.as_str() {
                        let trimmed = str_addr.trim();
                        if !trimmed.is_empty() {
                            trimmed.parse::<lettre::message::Mailbox>().map_err(|e| {
                                Error::InvalidConfiguration(format!(
                                    "Invalid recipient address '{}': {}",
                                    trimmed, e
                                ))
                            })?;
                            recipients.push(trimmed.to_string());
                        }
                    }
                }
            }
        }

        let (use_tls, tls_mode_override) = match config.get("tls_mode").and_then(|v| v.as_str()) {
            Some(mode) => match mode.trim().to_ascii_lowercase().as_str() {
                "implicit" => (true, Some(SmtpTlsMode::ImplicitTls)),
                "starttls" => (true, Some(SmtpTlsMode::StartTls)),
                "none" => (false, None),
                other => {
                    return Err(Error::InvalidConfiguration(format!(
                        "Invalid tls_mode '{}': expected 'starttls', 'implicit', or 'none'",
                        other
                    )));
                }
            },
            None => {
                let use_tls = config
                    .get("use_tls")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                (use_tls, None)
            }
        };

        let name = config
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("email")
            .to_string();

        let mut channel = EmailChannel::try_new_with_tls(
            name,
            from_address,
            smtp_server.to_string(),
            smtp_port,
            username,
            password,
            use_tls,
            tls_mode_override,
        )?
        .with_recipients(recipients);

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

#[cfg(feature = "email")]
#[cfg(test)]
mod tests {
    use super::*;

    /// 465 is the implicit-TLS (SMTPS) convention and must map to
    /// `Tls::Wrapper`; 587/25 use STARTTLS and must map to `Tls::Required`.
    /// Sending STARTTLS to a 465 endpoint waits for a plaintext greeting
    /// that never arrives — every QQ/163-style mail config used to fail.
    #[test]
    fn test_tls_mode_by_port() {
        assert_eq!(tls_mode_for_port(465), SmtpTlsMode::ImplicitTls);
        assert_eq!(tls_mode_for_port(587), SmtpTlsMode::StartTls);
        assert_eq!(tls_mode_for_port(25), SmtpTlsMode::StartTls);
    }

    #[test]
    fn email_validates_port_mailboxes_tls_mode_and_renders_markdown_html() {
        use crate::channels::ChannelFactory;

        let factory = EmailChannelFactory;
        let base = serde_json::json!({
            "smtp_server": "smtp.example.com",
            "smtp_port": 587,
            "username": "bot@example.com",
            "password": "secret",
            "from_address": "bot@example.com",
            "recipients": ["ops@example.com"]
        });

        // Out-of-range ports rejected
        let mut bad_port = base.clone();
        bad_port["smtp_port"] = serde_json::json!(70000);
        assert!(factory.create(&bad_port).is_err());

        let mut zero_port = base.clone();
        zero_port["smtp_port"] = serde_json::json!(0);
        assert!(factory.create(&zero_port).is_err());

        // Invalid mailboxes rejected
        let mut bad_from = base.clone();
        bad_from["from_address"] = serde_json::json!("not-an-email");
        assert!(factory.create(&bad_from).is_err());

        let mut bad_recip = base.clone();
        bad_recip["recipients"] = serde_json::json!(["bad-addr"]);
        assert!(factory.create(&bad_recip).is_err());

        // tls_mode variants
        for mode in ["starttls", "implicit", "none"] {
            let mut cfg = base.clone();
            cfg["tls_mode"] = serde_json::json!(mode);
            assert!(factory.create(&cfg).is_ok(), "mode {mode} should succeed");
        }
        let mut bad_mode = base.clone();
        bad_mode["tls_mode"] = serde_json::json!("bogus");
        assert!(factory.create(&bad_mode).is_err());

        // Body rendering: markdown table, XSS safe, uppercase badge, no © 2024
        let ch = EmailChannel::new(
            "mail".into(),
            "smtp.example.com".into(),
            587,
            "u".into(),
            "p".into(),
            "bot@example.com".into(),
        );
        let msg = Message::alert(
            crate::MessageSeverity::Critical,
            "Alert\r\nBcc: evil@attacker.com".into(),
            "| Key | Val |\n|---|---|\n| k | <script>x</script> |".into(),
            "agent-exec:99".into(),
        );
        let html = ch.build_email_body(&msg);
        assert!(html.contains("CRITICAL"));
        assert!(html.contains(">Agent<"));
        assert!(html.contains("<table "));
        assert!(!html.contains("<script>"));
        assert!(!html.contains("© 2024"));
    }
}
