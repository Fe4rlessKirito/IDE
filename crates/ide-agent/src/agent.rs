use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use futures::StreamExt;
use ide_core::message::{ContentBlock, Message, Role};
use ide_core::ToolCallId;
use ide_provider::{ChatEvent, ChatRequest, ProviderError, RotatingProvider};
use tokio::sync::mpsc::UnboundedSender;

use crate::tools::{PermissionMode, ToolContext, ToolRegistry};

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error(transparent)]
    Provider(#[from] ProviderError),
    #[error("{0}")]
    Other(String),
}

/// Progress events for the UI. The agent never renders anything itself.
#[derive(Debug, Clone)]
pub enum AgentEvent {
    /// The provider rotated to another account mid-turn; drop partial output.
    Restart {
        reason: String,
    },
    TextDelta(String),
    ReasoningDelta(String),
    ToolCall {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    ToolResult {
        id: String,
        name: String,
        output: String,
        is_error: bool,
    },
    TurnDone,
    Error(String),
}

struct PendingCall {
    name: String,
    args: String,
}

pub struct Agent {
    provider: Arc<RotatingProvider>,
    registry: Arc<ToolRegistry>,
    model: String,
    system: Option<String>,
    max_steps: usize,
    max_tokens: Option<u32>,
    context: ToolContext,
    cancel: Option<Arc<AtomicBool>>,
}

impl Agent {
    pub fn new(
        provider: Arc<RotatingProvider>,
        registry: Arc<ToolRegistry>,
        model: impl Into<String>,
        root: impl Into<std::path::PathBuf>,
    ) -> Self {
        Self {
            provider,
            registry,
            model: model.into(),
            system: None,
            max_steps: 24,
            max_tokens: None,
            context: ToolContext {
                root: root.into(),
                approvals: None,
                ledger: None,
                mode: PermissionMode::Ask,
            },
            cancel: None,
        }
    }

    pub fn with_system(mut self, system: impl Into<String>) -> Self {
        self.system = Some(system.into());
        self
    }

    pub fn with_max_steps(mut self, max_steps: usize) -> Self {
        self.max_steps = max_steps.max(1);
        self
    }

    /// Route mutating tools through an interactive approval gate.
    pub fn with_approvals(mut self, gate: Arc<dyn crate::tools::ApprovalGate>) -> Self {
        self.context.approvals = Some(gate);
        self
    }

    /// Apply an autonomy mode (Plan / Ask / Auto) to every tool call.
    pub fn with_mode(mut self, mode: PermissionMode) -> Self {
        self.context.mode = mode;
        self
    }

    /// Allow the frontend to interrupt a running turn.
    pub fn with_cancel(mut self, cancel: Arc<AtomicBool>) -> Self {
        self.cancel = Some(cancel);
        self
    }

    /// Cap the response length (maps to the composer's effort level).
    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = Some(max_tokens);
        self
    }

    /// Record pre-edit file contents so a frontend can offer per-hunk review.
    pub fn with_ledger(mut self, ledger: crate::changes::ChangeLedger) -> Self {
        self.context.ledger = Some(ledger);
        self
    }

    fn cancelled(&self) -> bool {
        self.cancel
            .as_ref()
            .map(|flag| flag.load(Ordering::SeqCst))
            .unwrap_or(false)
    }

    /// Run the model/tool loop to completion, returning the grown history.
    ///
    /// `tx` receives incremental events for streaming UIs; it is optional so the
    /// same loop can run headless (batch/CI).
    pub async fn run(
        &self,
        mut messages: Vec<Message>,
        tx: Option<UnboundedSender<AgentEvent>>,
    ) -> Result<Vec<Message>, AgentError> {
        for _step in 0..self.max_steps {
            if self.cancelled() {
                let message = "stopped by user".to_string();
                emit(&tx, AgentEvent::Error(message.clone()));
                return Err(AgentError::Other(message));
            }

            let request = ChatRequest {
                model: self.model.clone(),
                system: self.system.clone(),
                messages: messages.clone(),
                tools: self.registry.schemas(),
                max_tokens: self.max_tokens,
                temperature: None,
            };

            let mut events = self.provider.stream_chat(request);
            let mut text = String::new();
            let mut calls: Vec<(String, String, serde_json::Value)> = Vec::new();
            let mut pending: HashMap<String, PendingCall> = HashMap::new();
            let mut order: Vec<String> = Vec::new();

            while let Some(item) = events.next().await {
                match item.map_err(AgentError::Provider)? {
                    ChatEvent::Restart { reason } => {
                        text.clear();
                        calls.clear();
                        pending.clear();
                        order.clear();
                        emit(&tx, AgentEvent::Restart { reason });
                    }
                    ChatEvent::TextDelta(delta) => {
                        text.push_str(&delta);
                        emit(&tx, AgentEvent::TextDelta(delta));
                    }
                    ChatEvent::ReasoningDelta(delta) => {
                        emit(&tx, AgentEvent::ReasoningDelta(delta));
                    }
                    ChatEvent::ToolCallStart { id, name } => {
                        pending.entry(id.clone()).or_insert_with(|| PendingCall {
                            name,
                            args: String::new(),
                        });
                        if !order.contains(&id) {
                            order.push(id);
                        }
                    }
                    ChatEvent::ToolCallArgsDelta { id, delta } => {
                        if let Some(call) = pending.get_mut(&id) {
                            call.args.push_str(&delta);
                        }
                    }
                    ChatEvent::ToolCallEnd { id, input } => {
                        let name = pending
                            .remove(&id)
                            .map(|c| c.name)
                            .unwrap_or_else(|| "unknown".to_string());
                        order.retain(|x| x != &id);
                        emit(
                            &tx,
                            AgentEvent::ToolCall {
                                id: id.clone(),
                                name: name.clone(),
                                input: input.clone(),
                            },
                        );
                        calls.push((id, name, input));
                    }
                    ChatEvent::Usage(_) => {}
                    ChatEvent::Done { .. } => {}
                }
            }

            // Any tool call that never received a terminal event still gets a
            // best-effort input so the loop does not silently drop it.
            for id in order.drain(..) {
                if let Some(call) = pending.remove(&id) {
                    let input: serde_json::Value =
                        serde_json::from_str(&call.args).unwrap_or_default();
                    emit(
                        &tx,
                        AgentEvent::ToolCall {
                            id: id.clone(),
                            name: call.name.clone(),
                            input: input.clone(),
                        },
                    );
                    calls.push((id, call.name, input));
                }
            }

            // Build the assistant turn.
            let mut assistant = Vec::new();
            if !text.is_empty() {
                assistant.push(ContentBlock::Text { text });
            }
            for (id, name, input) in &calls {
                assistant.push(ContentBlock::ToolUse {
                    id: ToolCallId(id.clone()),
                    name: name.clone(),
                    input: input.clone(),
                });
            }
            messages.push(Message {
                role: Role::Assistant,
                content: assistant,
            });

            if calls.is_empty() {
                emit(&tx, AgentEvent::TurnDone);
                return Ok(messages);
            }

            // Execute tools and append their results as a single turn.
            if self.cancelled() {
                let message = "stopped by user".to_string();
                emit(&tx, AgentEvent::Error(message.clone()));
                return Err(AgentError::Other(message));
            }

            let mut results = Vec::new();
            for (id, name, input) in calls {
                let outcome = self.registry.call(&self.context, &name, input).await;
                let (output, is_error) = match outcome {
                    Ok(output) => (output, false),
                    Err(err) => (err.to_string(), true),
                };
                emit(
                    &tx,
                    AgentEvent::ToolResult {
                        id: id.clone(),
                        name: name.clone(),
                        output: output.clone(),
                        is_error,
                    },
                );
                results.push(ContentBlock::ToolResult {
                    id: ToolCallId(id),
                    content: output,
                    is_error,
                });
            }
            messages.push(Message {
                role: Role::Tool,
                content: results,
            });
        }

        let message = format!("agent stopped after {} steps", self.max_steps);
        emit(&tx, AgentEvent::Error(message.clone()));
        Err(AgentError::Other(message))
    }
}

fn emit(tx: &Option<UnboundedSender<AgentEvent>>, event: AgentEvent) {
    if let Some(tx) = tx {
        let _ = tx.send(event);
    }
}
