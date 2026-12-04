use serde::{Deserialize, Serialize};

use crate::ids::{ProjectId, SessionId};
use crate::message::Message;
use crate::project::now_ms;

/// A conversation with the agent, scoped to a project.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    pub project_id: ProjectId,
    pub title: String,
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default)]
    pub created_ms: u64,
    #[serde(default)]
    pub updated_ms: u64,
    /// Model used for the session, e.g. `anthropic/claude-sonnet-4`.
    #[serde(default)]
    pub model: Option<String>,
}

impl Session {
    pub fn new(project_id: ProjectId, title: impl Into<String>) -> Self {
        let now = now_ms();
        Self {
            id: SessionId::new(),
            project_id,
            title: title.into(),
            messages: Vec::new(),
            created_ms: now,
            updated_ms: now,
            model: None,
        }
    }

    pub fn push(&mut self, message: Message) {
        self.messages.push(message);
        self.updated_ms = now_ms();
    }

    pub fn set_messages(&mut self, messages: Vec<Message>) {
        self.messages = messages;
        self.updated_ms = now_ms();
    }
}
