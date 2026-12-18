//! MQTT device adapter configuration.

use serde::{Deserialize, Serialize};

/// Configuration for an MQTT device.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MqttConfig {
    /// MQTT broker address
    pub broker: String,

    /// MQTT broker port
    pub port: u16,

    /// Client ID (auto-generated if not provided)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,

    /// Username for authentication
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,

    /// Password for authentication
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,

    /// Use TLS/SSL for secure connection
    #[serde(default)]
    pub tls: bool,

    /// CA certificate for TLS verification (PEM format)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_cert: Option<String>,

    /// Client certificate for mTLS (PEM format)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_cert: Option<String>,

    /// Client private key for mTLS (PEM format)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_key: Option<String>,

    /// Keep-alive interval in seconds
    #[serde(default = "default_keep_alive")]
    pub keep_alive: u64,

    /// Clean session flag
    #[serde(default = "default_clean_session")]
    pub clean_session: bool,

    /// QoS level for subscriptions
    #[serde(default = "default_qos")]
    pub qos: u8,

    /// Topic prefix for this device's metrics
    pub topic_prefix: String,

    /// Command topic (device receives commands here)
    pub command_topic: String,
}

fn default_keep_alive() -> u64 {
    60
}
fn default_clean_session() -> bool {
    true
}
fn default_qos() -> u8 {
    1
}

impl MqttConfig {
    pub fn new(broker: impl Into<String>, topic_prefix: impl Into<String>) -> Self {
        Self {
            broker: broker.into(),
            port: 1883,
            client_id: None,
            username: None,
            password: None,
            tls: false,
            ca_cert: None,
            client_cert: None,
            client_key: None,
            keep_alive: 60,
            clean_session: true,
            qos: 1,
            topic_prefix: topic_prefix.into(),
            command_topic: "command".to_string(),
        }
    }

    pub fn with_port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    pub fn with_auth(mut self, username: impl Into<String>, password: impl Into<String>) -> Self {
        self.username = Some(username.into());
        self.password = Some(password.into());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mqtt_config() {
        let config = MqttConfig::new("localhost", "sensors/temp")
            .with_port(1883)
            .with_auth("user", "pass");

        assert_eq!(config.broker, "localhost");
        assert_eq!(config.port, 1883);
        assert_eq!(config.topic_prefix, "sensors/temp");
        assert_eq!(config.username, Some("user".to_string()));
        assert_eq!(config.password, Some("pass".to_string()));
    }
}
