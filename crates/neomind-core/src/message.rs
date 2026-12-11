//! Message types for LLM interactions.

pub mod convert;

use serde::{Deserialize, Serialize};
use std::fmt;

/// Role of the message sender.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    /// System message - sets the behavior of the assistant.
    System,
    /// User message.
    User,
    /// Assistant message.
    Assistant,
    /// Tool result message (for tool-calling workflows).
    Tool,
}

impl fmt::Display for MessageRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::System => write!(f, "system"),
            Self::User => write!(f, "user"),
            Self::Assistant => write!(f, "assistant"),
            Self::Tool => write!(f, "tool"),
        }
    }
}

/// Content of a message.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Content {
    /// Plain text content.
    Text(String),
    /// Structured content with multiple parts.
    Parts(Vec<ContentPart>),
}

impl Content {
    /// Create a new text content.
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    /// Get the text representation of this content.
    pub fn as_text(&self) -> String {
        match self {
            Self::Text(s) => s.clone(),
            Self::Parts(parts) => parts
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }
}

impl From<String> for Content {
    fn from(s: String) -> Self {
        Self::Text(s)
    }
}

impl From<&str> for Content {
    fn from(s: &str) -> Self {
        Self::Text(s.to_string())
    }
}

/// A part of structured content.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ContentPart {
    /// Text part.
    #[serde(rename = "text")]
    Text { text: String },

    /// Image part for multimodal models.
    #[serde(rename = "image_url")]
    ImageUrl {
        url: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<ImageDetail>,
    },

    /// Image from base64 data.
    #[serde(rename = "image_base64")]
    ImageBase64 {
        data: String,
        mime_type: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<ImageDetail>,
    },
}

/// Image detail level for multimodal inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum ImageDetail {
    /// Low detail (faster, less accurate)
    Low,
    /// High detail (slower, more accurate)
    High,
    /// Auto (default)
    #[default]
    Auto,
}

impl ContentPart {
    /// Create a text part.
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    /// Create an image URL part.
    pub fn image_url(url: impl Into<String>) -> Self {
        Self::ImageUrl {
            url: url.into(),
            detail: None,
        }
    }

    /// Create an image URL part with detail level.
    pub fn image_url_with_detail(url: impl Into<String>, detail: ImageDetail) -> Self {
        Self::ImageUrl {
            url: url.into(),
            detail: Some(detail),
        }
    }

    /// Create an image from base64 data.
    pub fn image_base64(data: impl Into<String>, mime_type: impl Into<String>) -> Self {
        Self::ImageBase64 {
            data: data.into(),
            mime_type: mime_type.into(),
            detail: None,
        }
    }

    /// Check if this part contains an image.
    pub fn is_image(&self) -> bool {
        matches!(self, Self::ImageUrl { .. } | Self::ImageBase64 { .. })
    }
}

impl fmt::Display for ContentPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text { text } => write!(f, "{}", text),
            Self::ImageUrl { url, .. } => write!(f, "[Image: {}]", url),
            Self::ImageBase64 { mime_type, .. } => write!(f, "[Image: {}]", mime_type),
        }
    }
}

/// Lightweight tool call metadata attached to an assistant `Message`
/// so backends with native multi-turn tool templates (e.g. RKNN3) can emit
/// structured `tool_calls` without disturbing text-based history budgeting.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MessageToolCall {
    /// Tool call identifier.
    pub id: String,
    /// Tool function name.
    pub name: String,
    /// Tool arguments (JSON value or serialized JSON string).
    pub arguments: serde_json::Value,
}

/// A chat message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    /// Role of the sender.
    pub role: MessageRole,
    /// Content of the message.
    pub content: Content,
    /// Tool name for tool result messages (Ollama format).
    /// Only meaningful when role == MessageRole::Tool.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// Optional structured tool calls preserved from `AgentMessage`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<MessageToolCall>>,
    /// Verbatim assistant text before `to_core()` synthesized a text summary
    /// for legacy backends. In-process only.
    #[serde(skip)]
    pub native_assistant_text: Option<String>,
    /// Original tool name when a `"tool"` message was converted to `User` by
    /// `to_core()`, allowing native `role: "tool"` emission by stripping
    /// `[Tool: <name> returned]\n` from the current `content`. In-process only.
    #[serde(skip)]
    pub native_tool_role_name: Option<String>,
    /// Optional reasoning/thinking trace produced alongside an assistant message.
    /// Populated in-process from assistant thinking output and replayed only
    /// when a backend explicitly opts in (e.g. RK1828 `tail` continuation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    /// Optional timestamp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<chrono::DateTime<chrono::Utc>>,
    /// System-generated compress evidence (needles). In-process only — never
    /// serialized to the LLM wire or disk. Body markers like `[kept evidence]`
    /// cannot mint trusted identity; only this field can.
    #[serde(skip)]
    pub compress_evidence: Option<Vec<String>>,
}

impl Message {
    /// Create a new message.
    pub fn new(role: MessageRole, content: impl Into<Content>) -> Self {
        Self {
            role,
            content: content.into(),
            tool_name: None,
            tool_calls: None,
            native_assistant_text: None,
            native_tool_role_name: None,
            reasoning_content: None,
            timestamp: Some(chrono::Utc::now()),
            compress_evidence: None,
        }
    }

    /// Create a tool result message.
    pub fn tool_result(tool_name: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Tool,
            content: Content::text(content),
            tool_name: Some(tool_name.into()),
            tool_calls: None,
            native_assistant_text: None,
            native_tool_role_name: None,
            reasoning_content: None,
            timestamp: Some(chrono::Utc::now()),
            compress_evidence: None,
        }
    }

    /// Attach optional reasoning content (for assistant messages).
    pub fn with_reasoning_content(mut self, reasoning: impl Into<String>) -> Self {
        self.reasoning_content = Some(reasoning.into());
        self
    }

    /// Create a system message.
    pub fn system(content: impl Into<String>) -> Self {
        Self::new(MessageRole::System, Content::text(content))
    }

    /// Create a user message.
    pub fn user(content: impl Into<String>) -> Self {
        Self::new(MessageRole::User, Content::text(content))
    }

    /// Create an assistant message.
    pub fn assistant(content: impl Into<String>) -> Self {
        Self::new(MessageRole::Assistant, Content::text(content))
    }

    /// Create a multimodal user message with text and image.
    pub fn user_with_image(text: impl Into<String>, image_url: impl Into<String>) -> Self {
        Self::new(
            MessageRole::User,
            Content::Parts(vec![
                ContentPart::text(text),
                ContentPart::image_url(image_url),
            ]),
        )
    }

    /// Create a multimodal user message with text, image URL and detail level.
    pub fn user_with_image_detail(
        text: impl Into<String>,
        image_url: impl Into<String>,
        detail: ImageDetail,
    ) -> Self {
        Self::new(
            MessageRole::User,
            Content::Parts(vec![
                ContentPart::text(text),
                ContentPart::image_url_with_detail(image_url, detail),
            ]),
        )
    }

    /// Create a user message with base64 image.
    pub fn user_with_image_base64(
        text: impl Into<String>,
        image_data: impl Into<String>,
        mime_type: impl Into<String>,
    ) -> Self {
        Self::new(
            MessageRole::User,
            Content::Parts(vec![
                ContentPart::text(text),
                ContentPart::image_base64(image_data, mime_type),
            ]),
        )
    }

    /// Create a message from parts.
    pub fn from_parts(role: MessageRole, parts: Vec<ContentPart>) -> Self {
        Self::new(role, Content::Parts(parts))
    }

    /// Get the text content.
    pub fn text(&self) -> String {
        self.content.as_text()
    }

    /// Check if this message contains images.
    pub fn has_images(&self) -> bool {
        match &self.content {
            Content::Text(_) => false,
            Content::Parts(parts) => parts.iter().any(|p| p.is_image()),
        }
    }

    /// Add a part to this message (converts to Parts if needed).
    pub fn with_part(mut self, part: ContentPart) -> Self {
        match &mut self.content {
            Content::Parts(parts) => {
                parts.push(part);
            }
            Content::Text(text) => {
                self.content = Content::Parts(vec![ContentPart::text(std::mem::take(text)), part]);
            }
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_message_creation() {
        let msg = Message::user("Hello, world!");
        assert_eq!(msg.role, MessageRole::User);
        assert_eq!(msg.text(), "Hello, world!");
    }
}
