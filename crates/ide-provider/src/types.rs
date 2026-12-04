use std::pin::Pin;

use futures::Stream;
use serde::{Deserialize, Serialize};

use ide_core::message::Message;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub model: String,
    pub system: Option<String>,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSchema>,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
}

impl ChatRequest {
    pub fn new(model: impl Into<String>, messages: Vec<Message>) -> Self {
        Self {
            model: model.into(),
            system: None,
            messages,
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
}

/// Normalized streaming events. Providers translate their vendor payloads into
/// this so the agent loop and UI never care which vendor produced them.
#[derive(Debug, Clone)]
pub enum ChatEvent {
    /// The attempt failed mid-stream and the request was re-issued on another
    /// account. Consumers should discard any partial output already rendered for
    /// this turn (the model will regenerate it).
    Restart {
        reason: String,
    },
    TextDelta(String),
    ReasoningDelta(String),
    ToolCallStart {
        id: String,
        name: String,
    },
    ToolCallArgsDelta {
        id: String,
        delta: String,
    },
    ToolCallEnd {
        id: String,
        input: serde_json::Value,
    },
    Usage(TokenUsage),
    Done {
        stop_reason: Option<String>,
    },
}

pub type ChatStream = Pin<Box<dyn Stream<Item = Result<ChatEvent, super::ProviderError>> + Send>>;
