use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use futures::StreamExt;
use ide_core::message::{ContentBlock, Message, Role};
use ide_core::ToolCallId;
use ide_provider::{ChatEvent, ChatRequest, ProviderError, RotatingProvider, TokenUsage};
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
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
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
    /// Provider-reported token usage for one request (there is one per step).
    Usage(TokenUsage),
    TurnDone,
    Error(String),
}

struct PendingCall {
    name: String,
    args: String,
}

/// Default cap on the input we assemble for one request, before trimming old
/// turns. Conservative: leaves room for the response on large-context models and
/// keeps small-context ones from erroring. Override with
/// [`Agent::with_input_budget`].
pub const DEFAULT_INPUT_BUDGET_TOKENS: u64 = 48_000;

pub struct Agent {
    provider: Arc<RotatingProvider>,
    registry: Arc<ToolRegistry>,
    model: String,
    system: Option<String>,
    max_steps: usize,
    max_tokens: Option<u32>,
    /// Cap on system + tools + conversation tokens for one request.
    input_budget: u64,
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
            input_budget: DEFAULT_INPUT_BUDGET_TOKENS,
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

    /// Cap the input assembled for one request. Older turns are dropped (at a
    /// user boundary) when the history would exceed it; the saved history is
    /// untouched.
    pub fn with_input_budget(mut self, tokens: u64) -> Self {
        self.input_budget = tokens.max(1_000);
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

            // Build a request view: cap oversized tool results and trim old turns
            // to fit the input budget. The saved history keeps everything.
            let tools = self.registry.schemas();
            let overhead = estimate_tokens(self.system.as_deref().unwrap_or(""))
                + tools
                    .iter()
                    .map(|tool| estimate_tokens(&serde_json::to_string(tool).unwrap_or_default()))
                    .sum::<u64>();
            let conversation_budget = self.input_budget.saturating_sub(overhead);
            let request = ChatRequest {
                model: self.model.clone(),
                system: self.system.clone(),
                messages: budgeted_messages(&messages, conversation_budget),
                tools,
                max_tokens: self.max_tokens,
                temperature: None,
            };

            let estimate = RequestEstimate::of(&request);
            tracing::debug!(
                system_tokens = estimate.system,
                conversation_tokens = estimate.conversation,
                tool_tokens = estimate.tools,
                "request token estimate"
            );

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
                    ChatEvent::Usage(usage) => {
                        emit(&tx, AgentEvent::Usage(usage));
                    }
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

/// Rough size of one request, split by source (~4 chars per token). Used to
/// compare composition — e.g. to decide whether tool schemas are a meaningful
/// share of the input, which gates the per-server discovery work.
#[derive(Debug, Clone, Copy, Default)]
pub struct RequestEstimate {
    pub system: u64,
    pub conversation: u64,
    pub tools: u64,
}

impl RequestEstimate {
    pub fn of(request: &ChatRequest) -> Self {
        Self {
            system: estimate_tokens(request.system.as_deref().unwrap_or("")),
            conversation: request
                .messages
                .iter()
                .map(|message| estimate_tokens(&serde_json::to_string(message).unwrap_or_default()))
                .sum(),
            tools: request
                .tools
                .iter()
                .map(|tool| estimate_tokens(&serde_json::to_string(tool).unwrap_or_default()))
                .sum(),
        }
    }

    pub fn total(&self) -> u64 {
        self.system + self.conversation + self.tools
    }
}

fn estimate_tokens(text: &str) -> u64 {
    (text.chars().count() as u64).div_ceil(4)
}

/// Cap on a single tool result inside the request view. One large file read or
/// MCP dump should not dominate the context; the full text stays in the saved
/// history (which is what the transcript renders).
const MAX_TOOL_RESULT_CHARS: usize = 24_000;

/// Clone the history into a request-specific view, truncating oversized tool
/// results. The original messages are left untouched.
fn request_messages(messages: &[Message]) -> Vec<Message> {
    messages
        .iter()
        .map(|message| Message {
            role: message.role,
            content: message
                .content
                .iter()
                .map(|block| match block {
                    ContentBlock::ToolResult {
                        id,
                        content,
                        is_error,
                    } => ContentBlock::ToolResult {
                        id: id.clone(),
                        content: cap_tool_result(content),
                        is_error: *is_error,
                    },
                    other => other.clone(),
                })
                .collect(),
        })
        .collect()
}

fn cap_tool_result(content: &str) -> String {
    let count = content.chars().count();
    if count <= MAX_TOOL_RESULT_CHARS {
        return content.to_string();
    }
    let head: String = content.chars().take(MAX_TOOL_RESULT_CHARS).collect();
    format!(
        "{head}\n… [truncated {} chars]",
        count - MAX_TOOL_RESULT_CHARS
    )
}

fn message_tokens(message: &Message) -> u64 {
    estimate_tokens(&serde_json::to_string(message).unwrap_or_default())
}

/// Cap tool results, then drop the oldest turns until the request fits
/// `budget_tokens`. Trimming only happens at a `User` boundary, so a
/// `ToolUse`/`ToolResult` pair is never split. The dropped span is replaced by
/// a short note so the model knows history was elided.
fn budgeted_messages(messages: &[Message], budget_tokens: u64) -> Vec<Message> {
    let capped = request_messages(messages);
    let tokens: Vec<u64> = capped.iter().map(message_tokens).collect();
    if tokens.iter().sum::<u64>() <= budget_tokens {
        return capped;
    }

    // Walk back from the newest message; remember the earliest user boundary
    // that still fits.
    let mut acc = 0u64;
    let mut best: Option<usize> = None;
    for index in (0..capped.len()).rev() {
        acc += tokens[index];
        if acc > budget_tokens {
            break;
        }
        if capped[index].role == Role::User {
            best = Some(index);
        }
    }
    // If even the last turn is over budget, keep it anyway (never split a turn).
    let start = best
        .or_else(|| {
            capped
                .iter()
                .rposition(|message| message.role == Role::User)
        })
        .unwrap_or(0);

    let mut out: Vec<Message> = capped[start..].to_vec();
    if start > 0 {
        let note =
            format!("[Earlier conversation omitted to fit the context window: {start} messages]");
        match out.first_mut() {
            Some(first) if first.role == Role::User => {
                first.content.insert(0, ContentBlock::Text { text: note });
            }
            _ => out.insert(0, Message::user(note)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool_message(content: &str) -> Message {
        Message {
            role: Role::Tool,
            content: vec![ContentBlock::ToolResult {
                id: ToolCallId("t".into()),
                content: content.to_string(),
                is_error: false,
            }],
        }
    }

    fn result_text(message: &Message) -> &str {
        match &message.content[0] {
            ContentBlock::ToolResult { content, .. } => content,
            _ => panic!("expected a tool result"),
        }
    }

    #[test]
    fn caps_oversized_tool_results_in_the_request_view_only() {
        let long = "x".repeat(MAX_TOOL_RESULT_CHARS + 50);
        let messages = vec![tool_message(&long)];

        let view = request_messages(&messages);
        let capped = result_text(&view[0]);
        assert!(capped.contains("truncated"), "marker present");
        assert!(capped.chars().count() < long.chars().count());
        // The stored history is untouched.
        assert_eq!(
            result_text(&messages[0]).chars().count(),
            long.chars().count()
        );
    }

    #[test]
    fn leaves_short_tool_results_alone() {
        let messages = vec![tool_message("ok")];
        let view = request_messages(&messages);
        assert_eq!(result_text(&view[0]), "ok");
    }

    fn user(text: &str) -> Message {
        Message::user(text.to_string())
    }

    #[test]
    fn trims_old_turns_at_a_user_boundary() {
        // 40 turns of "user + assistant" with small text.
        let mut messages = Vec::new();
        for i in 0..40 {
            messages.push(user(&format!("question {i} {}", "x".repeat(200))));
            messages.push(Message::assistant(format!(
                "answer {i} {}",
                "y".repeat(200)
            )));
        }
        let original_len = messages.len();

        // A budget far below the whole conversation keeps only the newest turns.
        let view = budgeted_messages(&messages, 300);
        assert!(view.len() < original_len, "old turns dropped");
        assert_eq!(
            view[0].role,
            Role::User,
            "first kept message is a user turn"
        );
        // History is untouched.
        assert_eq!(messages.len(), original_len);
        // The last message is still the newest assistant turn.
        assert_eq!(
            view.last().unwrap().text_content().split(' ').nth(1),
            Some("39")
        );
    }

    #[test]
    fn keeps_everything_when_under_budget() {
        let messages = vec![user("hi"), Message::assistant("hello")];
        let view = budgeted_messages(&messages, 10_000);
        assert_eq!(view.len(), 2);
        assert!(!view[0].text_content().contains("omitted"));
    }
}
