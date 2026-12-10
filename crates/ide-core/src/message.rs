use serde::{Deserialize, Serialize};

use crate::ids::ToolCallId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<ContentBlock>,
    /// Per-message metadata the UI shows under the message (model, timing,
    /// token count, reasoning). Absent on user/system/tool messages and on
    /// messages loaded from older sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<MessageMeta>,
}

/// Metadata attached to an assistant message: which model produced it, how long
/// the step took, how many output tokens it used, and the model's reasoning.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MessageMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    /// Wall-clock time the model spent generating this step.
    #[serde(default)]
    pub elapsed_ms: u64,
    /// Provider-reported output tokens for this step.
    #[serde(default)]
    pub output_tokens: u64,
}

impl MessageMeta {
    /// Output tokens per second for this step, if both are known.
    pub fn tokens_per_second(&self) -> Option<f64> {
        if self.output_tokens == 0 || self.elapsed_ms == 0 {
            return None;
        }
        Some(self.output_tokens as f64 / (self.elapsed_ms as f64 / 1000.0))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    ToolUse {
        id: ToolCallId,
        name: String,
        input: serde_json::Value,
    },
    ToolResult {
        id: ToolCallId,
        content: String,
        #[serde(default)]
        is_error: bool,
    },
    /// An image attached to a user turn (base64 data + MIME type).
    Image {
        media_type: String,
        data: String,
    },
}

impl Message {
    pub fn text(role: Role, text: impl Into<String>) -> Self {
        Self {
            role,
            content: vec![ContentBlock::Text { text: text.into() }],
            meta: None,
        }
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self::text(Role::User, text)
    }

    pub fn assistant(text: impl Into<String>) -> Self {
        Self::text(Role::Assistant, text)
    }

    /// Attach UI metadata (model, timing, token count, reasoning).
    pub fn with_meta(mut self, meta: MessageMeta) -> Self {
        self.meta = Some(meta);
        self
    }

    /// Concatenated text of every `Text` block, joined by newlines.
    pub fn text_content(&self) -> String {
        let mut out = String::new();
        for block in &self.content {
            if let ContentBlock::Text { text } = block {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(text);
            }
        }
        out
    }

    pub fn tool_results(&self) -> impl Iterator<Item = (&ToolCallId, &str, bool)> {
        self.content.iter().filter_map(|b| match b {
            ContentBlock::ToolResult {
                id,
                content,
                is_error,
            } => Some((id, content.as_str(), *is_error)),
            _ => None,
        })
    }
}
