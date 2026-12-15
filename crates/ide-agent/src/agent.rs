use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use futures::StreamExt;
use ide_core::message::{ContentBlock, Message, MessageMeta, Role};
use ide_core::ToolCallId;
use ide_provider::{ChatEvent, ChatRequest, ProviderError, RotatingProvider, TokenUsage};
use tokio::sync::mpsc::UnboundedSender;

use crate::archive::Archive;
use crate::symbols::SymbolIndex;
use crate::tools::{PermissionMode, SkillRef, ToolContext, ToolError, ToolOutput, ToolRegistry};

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
    /// Rough composition of the request just sent (system / conversation /
    /// tools), so the UI can show what is filling the context window.
    Estimate(RequestEstimate),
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

/// How old conversation turns leave the request view.
///
/// Folding keeps the full transcript (and [archive](crate::archive)) intact and
/// only rewrites what is sent to the model: the system prompt, tool schemas and
/// the most recent groups stay; older groups become a one-line-each archive
/// block that the model can search.
#[derive(Debug, Clone, Copy)]
pub struct FoldConfig {
    /// Fold at all. Off falls back to dropping the oldest turns.
    pub enabled: bool,
    /// Start folding when the request reaches this % of the input budget.
    pub trigger_pct: u64,
    /// Keep extra recent groups while they fit in this % of the budget
    /// (floored at [`FoldConfig::keep_recent_groups`]).
    pub target_pct: u64,
    /// Interaction groups always kept verbatim.
    pub keep_recent_groups: usize,
}

impl Default for FoldConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            // Let the agent use most of its window; folding is rare and the
            // archive keeps everything recoverable.
            trigger_pct: 92,
            target_pct: 10,
            keep_recent_groups: 5,
        }
    }
}

impl FoldConfig {
    /// Clamp user-supplied percentages to a sane range.
    pub fn with_percentages(mut self, trigger_pct: u64, target_pct: u64) -> Self {
        self.trigger_pct = trigger_pct.clamp(50, 97);
        self.target_pct = target_pct.clamp(1, self.trigger_pct);
        self
    }
}

pub struct Agent {
    provider: Arc<RotatingProvider>,
    registry: Arc<ToolRegistry>,
    model: String,
    system: Option<String>,
    max_steps: usize,
    max_tokens: Option<u32>,
    /// Cap on system + tools + conversation tokens for one request.
    input_budget: u64,
    /// Folding policy for old turns.
    fold: FoldConfig,
    /// Searchable view of the full transcript, shared with the archive tools.
    archive: Arc<std::sync::Mutex<Archive>>,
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
        let root = root.into();
        let archive = Arc::new(std::sync::Mutex::new(Archive::default()));
        Self {
            provider,
            registry,
            model: model.into(),
            system: None,
            max_steps: 24,
            max_tokens: None,
            input_budget: DEFAULT_INPUT_BUDGET_TOKENS,
            fold: FoldConfig::default(),
            context: ToolContext {
                root: root.clone(),
                approvals: None,
                ledger: None,
                mode: PermissionMode::Ask,
                archive: Some(archive.clone()),
                symbols: Some(Arc::new(std::sync::Mutex::new(SymbolIndex::new(root)))),
                skills: Vec::new(),
                app_memory: None,
                allowed_paths: Vec::new(),
            },
            archive,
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

    /// Use a custom folding policy for old turns.
    pub fn with_folding(mut self, fold: FoldConfig) -> Self {
        self.fold = fold;
        self
    }

    /// Skills listed in the system prompt, loadable with the `read_skill` tool.
    pub fn with_skills(mut self, skills: Vec<SkillRef>) -> Self {
        self.context.skills = skills;
        self
    }

    /// App-wide memory directory (`<config>/memory`). Without it the `app` and
    /// `preference` scopes report that they are unavailable.
    pub fn with_app_memory(mut self, dir: Option<std::path::PathBuf>) -> Self {
        self.context.app_memory = dir;
        self
    }

    /// Per-path "always allow" entries `(tool, prefix)`. In Ask mode a call
    /// whose `path` argument falls under `prefix` skips the approval prompt.
    pub fn with_allowed_paths(mut self, paths: Vec<(String, String)>) -> Self {
        self.context.allowed_paths = paths;
        self
    }

    /// Enable or disable the project symbol index (`search_symbols` /
    /// `read_symbol`). Off keeps the tools but they report the index is off.
    pub fn with_symbol_index(mut self, enabled: bool) -> Self {
        if enabled {
            if self.context.symbols.is_none() {
                self.context.symbols = Some(Arc::new(std::sync::Mutex::new(SymbolIndex::new(
                    self.context.root.clone(),
                ))));
            }
        } else {
            self.context.symbols = None;
        }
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
        // Set after a context-length rejection: fold harder and retry the step.
        let mut aggressive_fold = false;
        // A screenshot produced by `desktop_read` for the current conversation
        // step: appended as a transient image to the request view (never saved
        // in the history). Cleared/replaced by the next `desktop_read`.
        ide_desktop::clear_pending_image();
        let mut screenshot: Option<ide_desktop::PendingImage> = None;
        for _step in 0..self.max_steps {
            if self.cancelled() {
                let message = "stopped by user".to_string();
                emit(&tx, AgentEvent::Error(message.clone()));
                return Err(AgentError::Other(message));
            }

            // Refresh the archive view (ids stay stable: groups only append).
            if let Ok(mut archive) = self.archive.lock() {
                *archive = Archive::build(&messages);
            }

            // Build a request view: cap oversized tool results, then fold old
            // groups into the archive so the live window fits the budget. The
            // saved history keeps everything.
            let tools = self.registry.schemas();
            let overhead = estimate_tokens(self.system.as_deref().unwrap_or(""))
                + tools
                    .iter()
                    .map(|tool| estimate_tokens(&serde_json::to_string(tool).unwrap_or_default()))
                    .sum::<u64>();
            let conversation_budget = self.input_budget.saturating_sub(overhead);
            let mut view = self.request_view(&messages, conversation_budget, aggressive_fold);
            if let Some(image) = &screenshot {
                view.push(desktop_image_message(image));
            }
            let request = ChatRequest {
                model: self.model.clone(),
                system: self.system.clone(),
                messages: view,
                tools,
                max_tokens: self.max_tokens,
                temperature: None,
            };

            let estimate = RequestEstimate::of(&request);
            emit(&tx, AgentEvent::Estimate(estimate));
            tracing::debug!(
                system_tokens = estimate.system,
                conversation_tokens = estimate.conversation,
                tool_tokens = estimate.tools,
                "request token estimate"
            );

            let mut events = self.provider.stream_chat(request);
            let step_start = std::time::Instant::now();
            let mut text = String::new();
            let mut reasoning = String::new();
            let mut step_usage = TokenUsage::default();
            let mut calls: Vec<(String, String, serde_json::Value)> = Vec::new();
            let mut pending: HashMap<String, PendingCall> = HashMap::new();
            let mut order: Vec<String> = Vec::new();
            let mut retry_step = false;

            while let Some(item) = events.next().await {
                let event = match item {
                    Ok(event) => event,
                    Err(err) => {
                        // A context-length rejection means our estimate was low:
                        // fold the older groups away and retry this step once.
                        if !aggressive_fold && is_context_overflow(&err) {
                            aggressive_fold = true;
                            retry_step = true;
                            emit(
                                &tx,
                                AgentEvent::Restart {
                                    reason: "context window exceeded; folding older turns".into(),
                                },
                            );
                            break;
                        }
                        return Err(AgentError::Provider(err));
                    }
                };
                match event {
                    ChatEvent::Restart { reason } => {
                        text.clear();
                        reasoning.clear();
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
                        reasoning.push_str(&delta);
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
                        // Cache tokens make a folding change judgeable on hit
                        // rate, not just prompt size (docs/CONTEXT.md).
                        tracing::debug!(
                            input = usage.input_tokens,
                            output = usage.output_tokens,
                            cache_read = usage.cache_read_tokens,
                            cache_write = usage.cache_write_tokens,
                            "provider usage"
                        );
                        emit(&tx, AgentEvent::Usage(usage));
                        step_usage = usage;
                    }
                    ChatEvent::Done { .. } => {}
                }
            }

            // Any tool call that never received a terminal event still gets a
            // best-effort input so the loop does not silently drop it.
            if retry_step {
                continue;
            }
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
            let reasoning = reasoning.trim().to_string();
            messages.push(Message {
                role: Role::Assistant,
                content: assistant,
                meta: Some(MessageMeta {
                    model: Some(self.model.clone()),
                    reasoning: (!reasoning.is_empty()).then_some(reasoning),
                    elapsed_ms: step_start.elapsed().as_millis() as u64,
                    output_tokens: step_usage.output_tokens,
                }),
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
            let mut saw_desktop_read = false;
            for (id, name, input) in calls {
                if name == "desktop_read" {
                    saw_desktop_read = true;
                }
                let outcome = call_tool_cancellable(
                    &self.registry,
                    &self.context,
                    &name,
                    input,
                    self.cancel.clone(),
                )
                .await;
                // A stop that landed mid-tool ends the turn cleanly, like a stop
                // between steps.
                if matches!(&outcome, Err(ToolError::Cancelled)) {
                    let message = "stopped by user".to_string();
                    emit(&tx, AgentEvent::Error(message.clone()));
                    return Err(AgentError::Other(message));
                }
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
            if saw_desktop_read {
                screenshot = ide_desktop::take_pending_image();
            }
            messages.push(Message {
                role: Role::Tool,
                content: results,
                meta: None,
            });
        }

        let message = format!("agent stopped after {} steps", self.max_steps);
        emit(&tx, AgentEvent::Error(message.clone()));
        Err(AgentError::Other(message))
    }

    /// Build the message view for one provider request.
    ///
    /// Under the trigger this is just the capped history. Above it, older
    /// interaction groups are replaced by the archive block, keeping the system
    /// prompt, tools and the newest groups verbatim. `aggressive` (used after a
    /// provider rejected the request as too long) keeps only the newest group.
    fn request_view(&self, messages: &[Message], budget: u64, aggressive: bool) -> Vec<Message> {
        let capped = request_messages(messages);
        if !self.fold.enabled {
            return budgeted_messages(messages, budget);
        }
        let total: u64 = capped.iter().map(message_tokens).sum();
        let trigger = budget.saturating_mul(self.fold.trigger_pct) / 100;
        if !aggressive && total <= trigger {
            return capped;
        }

        let archive = Archive::build(&capped);
        let mut keep = if aggressive {
            1
        } else {
            self.fold.keep_recent_groups
        }
        .min(archive.len());
        if keep >= archive.len() {
            // Nothing old enough to fold (or folding is off): fall back to the
            // old drop-oldest behavior so the request still fits.
            return budgeted_messages(messages, budget);
        }

        // Keep extra recent groups while the target allows it, so the live
        // window stays as rich as possible without exceeding the target.
        if !aggressive {
            let target = budget.saturating_mul(self.fold.target_pct) / 100;
            let mut kept_tokens: u64 = archive.groups[archive.len() - keep..]
                .iter()
                .flat_map(|group| group.messages.iter())
                .map(message_tokens)
                .sum();
            while keep < archive.len() {
                let next = &archive.groups[archive.len() - keep - 1];
                let next_tokens: u64 = next.messages.iter().map(message_tokens).sum();
                if kept_tokens + next_tokens > target {
                    break;
                }
                kept_tokens += next_tokens;
                keep += 1;
            }
        }

        let folded = archive.len() - keep;
        let mut out = Vec::with_capacity(capped.len() - folded + 1);
        out.push(Message::user(archive.block(folded)));
        for group in &archive.groups[folded..] {
            out.extend(group.messages.iter().cloned());
        }

        let after: u64 = out.iter().map(message_tokens).sum();
        tracing::info!(
            folded,
            kept = keep,
            before = total,
            after,
            budget,
            "folded conversation context"
        );

        // Hard cap: if folding to the floor still does not fit, drop the oldest
        // kept groups as a last resort.
        let hard_cap = budget.saturating_mul(97) / 100;
        if after > hard_cap {
            return budgeted_messages(&out, hard_cap);
        }
        out
    }
}

/// Turn a desktop screenshot into a request-only user message (text caption +
/// image block) appended after the tool-result message of the same step.
fn desktop_image_message(image: &ide_desktop::PendingImage) -> Message {
    Message {
        role: Role::User,
        content: vec![
            ContentBlock::Text {
                text: format!("Screenshot from desktop_read ({}):", image.caption),
            },
            ContentBlock::Image {
                media_type: image.media_type.clone(),
                data: image.data.clone(),
            },
        ],
        meta: None,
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
#[derive(Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
pub struct RequestEstimate {
    pub system: u64,
    pub conversation: u64,
    pub tools: u64,
}

impl RequestEstimate {
    pub fn of(request: &ChatRequest) -> Self {
        Self {
            system: estimate_tokens(request.system.as_deref().unwrap_or("")),
            conversation: request.messages.iter().map(message_tokens).sum(),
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

/// Resolve once the cancel flag flips. Polls every ~40 ms so an in-flight tool
/// (a slow file write, an MCP/network call, or a pending approval) can be
/// aborted. Never resolves when no flag is configured.
async fn cancel_watch(cancel: Option<Arc<AtomicBool>>) {
    let flag = match cancel {
        Some(flag) => flag,
        None => std::future::pending::<Arc<AtomicBool>>().await,
    };
    while !flag.load(Ordering::SeqCst) {
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }
}

/// Run one tool, aborting it (dropping its future) if the turn is stopped while
/// it runs. Returns [`ToolError::Cancelled`] when that happens.
async fn call_tool_cancellable(
    registry: &ToolRegistry,
    context: &ToolContext,
    name: &str,
    input: serde_json::Value,
    cancel: Option<Arc<AtomicBool>>,
) -> ToolOutput {
    tokio::select! {
        biased;
        _ = cancel_watch(cancel) => Err(ToolError::Cancelled),
        outcome = registry.call(context, name, input) => outcome,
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
            meta: message.meta.clone(),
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
    let mut tokens = 0u64;
    for block in &message.content {
        match block {
            // Base64 bytes are not tokens; charge a fixed image estimate
            // (vision models typically bill a few hundred to ~1.5k).
            ContentBlock::Image { .. } => tokens += 1_000,
            other => {
                tokens += estimate_tokens(&serde_json::to_string(other).unwrap_or_default());
            }
        }
    }
    tokens + 10
}

/// Whether a provider error looks like "the request was longer than the model's
/// context window" (so folding and retrying may help).
fn is_context_overflow(err: &ProviderError) -> bool {
    let text = err.to_string().to_lowercase();
    [
        "context length",
        "context window",
        "too many tokens",
        "maximum context",
        "prompt is too long",
        "reduce the length",
        "token limit",
        "exceeds the maximum",
    ]
    .iter()
    .any(|marker| text.contains(marker))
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
            meta: None,
        }
    }

    #[test]
    fn desktop_screenshot_becomes_a_transient_user_image_message() {
        let image = ide_desktop::PendingImage {
            media_type: "image/jpeg".into(),
            data: "QUFB".into(),
            caption: "window \"Calc\" (CalculatorApp.exe), 800x600".into(),
        };
        let message = desktop_image_message(&image);
        assert_eq!(message.role, Role::User);
        assert!(message.text_content().contains("desktop_read"));
        assert!(message.text_content().contains("CalculatorApp.exe"));
        assert!(message.content.iter().any(|block| matches!(
            block,
            ContentBlock::Image { media_type, data }
                if media_type == "image/jpeg" && data == "QUFB"
        )));
    }

    #[test]
    fn desktop_pending_image_round_trips() {
        ide_desktop::clear_pending_image();
        assert!(ide_desktop::take_pending_image().is_none());
        ide_desktop::set_pending_image(ide_desktop::PendingImage {
            media_type: "image/jpeg".into(),
            data: "AAAA".into(),
            caption: "shot".into(),
        });
        let taken = ide_desktop::take_pending_image().expect("queued image");
        assert_eq!(taken.data, "AAAA");
        assert!(
            ide_desktop::take_pending_image().is_none(),
            "take clears it"
        );
    }

    fn result_text(message: &Message) -> &str {
        match &message.content[0] {
            ContentBlock::ToolResult { content, .. } => content,
            _ => panic!("expected a tool result"),
        }
    }

    #[test]
    fn estimate_event_round_trips_for_the_daemon() {
        let event = AgentEvent::Estimate(RequestEstimate {
            system: 120,
            conversation: 900,
            tools: 40,
        });
        let json = serde_json::to_string(&event).expect("serialize");
        let back: AgentEvent = serde_json::from_str(&json).expect("deserialize");
        match back {
            AgentEvent::Estimate(est) => {
                assert_eq!(est.system, 120);
                assert_eq!(est.conversation, 900);
                assert_eq!(est.tools, 40);
                assert_eq!(est.total(), 1_060);
            }
            other => panic!("expected Estimate, got {other:?}"),
        }
    }

    #[test]
    fn cancelling_aborts_an_in_flight_tool() {
        use crate::tools::Tool;

        struct SlowTool;
        #[async_trait::async_trait]
        impl Tool for SlowTool {
            fn schema(&self) -> ide_provider::ToolSchema {
                ide_provider::ToolSchema {
                    name: "slow".into(),
                    description: "sleeps".into(),
                    input_schema: serde_json::json!({ "type": "object" }),
                }
            }
            async fn run(&self, _ctx: &ToolContext, _input: serde_json::Value) -> ToolOutput {
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                Ok("finished".into())
            }
        }

        let mut registry = ToolRegistry::new();
        registry.register(Arc::new(SlowTool));

        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let outcome = runtime.block_on(async move {
            // Flip the stop flag shortly after the tool starts running.
            let flip = tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                flag.store(true, Ordering::SeqCst);
            });
            let ctx = ToolContext::default();
            let result =
                call_tool_cancellable(&registry, &ctx, "slow", serde_json::json!({}), Some(cancel))
                    .await;
            let _ = flip.await;
            result
        });
        assert!(
            matches!(outcome, Err(ToolError::Cancelled)),
            "expected an aborted tool, got {outcome:?}"
        );
    }

    #[test]
    fn an_unstopped_tool_runs_to_completion() {
        use crate::tools::Tool;

        struct FastTool;
        #[async_trait::async_trait]
        impl Tool for FastTool {
            fn schema(&self) -> ide_provider::ToolSchema {
                ide_provider::ToolSchema {
                    name: "fast".into(),
                    description: "returns at once".into(),
                    input_schema: serde_json::json!({ "type": "object" }),
                }
            }
            async fn run(&self, _ctx: &ToolContext, _input: serde_json::Value) -> ToolOutput {
                Ok("done".into())
            }
        }

        let mut registry = ToolRegistry::new();
        registry.register(Arc::new(FastTool));
        let cancel = Arc::new(AtomicBool::new(false));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let outcome = runtime.block_on(async move {
            let ctx = ToolContext::default();
            call_tool_cancellable(&registry, &ctx, "fast", serde_json::json!({}), Some(cancel))
                .await
        });
        assert_eq!(outcome.unwrap(), "done");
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

    #[test]
    fn image_bytes_get_a_small_fixed_token_estimate() {
        let message = Message {
            role: Role::User,
            content: vec![
                ContentBlock::Text {
                    text: "look".into(),
                },
                ContentBlock::Image {
                    media_type: "image/png".into(),
                    data: "A".repeat(200_000),
                },
            ],
            meta: None,
        };
        let tokens = message_tokens(&message);
        assert!(
            tokens < 2_000,
            "base64 bytes must not count as text tokens: {tokens}"
        );
        assert!(tokens >= 1_000);
    }
}
