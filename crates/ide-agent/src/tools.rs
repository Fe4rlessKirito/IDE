use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use ide_core::message::{Message, Role};
use ide_provider::{RotatingProvider, ToolSchema};
use serde_json::{json, Value};

use crate::agent::Agent;
use crate::changes::ChangeLedger;

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Failed(String),
}

pub type ToolOutput = Result<String, ToolError>;

#[derive(Clone)]
pub struct ToolContext {
    pub root: PathBuf,
    pub approvals: Option<Arc<dyn ApprovalGate>>,
    /// Optional log of pre-edit file contents, filled by mutating tools.
    pub ledger: Option<ChangeLedger>,
    /// The autonomy mode this agent is running under. Resolved at the call
    /// boundary so even tools the registry has no explicit permission for
    /// (e.g. freshly connected MCP tools) obey Plan/Ask/Auto.
    pub mode: PermissionMode,
}

impl ToolContext {
    /// Stash the current contents of `path` (once) before a mutation.
    fn record(&self, path: &Path) {
        if let Some(ledger) = &self.ledger {
            let before = std::fs::read_to_string(path).ok();
            ledger.record(path.to_path_buf(), before);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    Allow,
    Ask,
    Deny,
}

/// The agent's autonomy mode, applied to every tool call.
///
/// The mode is the outer policy; a tool's own [`Permission`] is the inner
/// classification. Resolving them together in [`ToolRegistry::call`] is what
/// stops a tool with no registered permission (such as a newly connected MCP
/// tool) from bypassing Plan mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PermissionMode {
    /// Read-only: run only tools explicitly marked [`Permission::Allow`].
    Plan,
    /// Prompt before tools marked [`Permission::Ask`].
    #[default]
    Ask,
    /// Apply everything except tools explicitly marked [`Permission::Deny`].
    Auto,
}

/// What the UI shows when a tool needs approval.
pub struct ApprovalPrompt {
    pub tool: String,
    pub path: Option<String>,
    pub preview: String,
}

/// Delivered to the UI thread; the agent blocks until a decision is sent back.
pub struct ApprovalRequest {
    pub tool: String,
    pub path: Option<String>,
    pub preview: String,
    pub responder: std::sync::mpsc::SyncSender<bool>,
}

pub trait ApprovalGate: Send + Sync {
    /// Block until the user approves or denies. `false` denies.
    fn approve(&self, prompt: ApprovalPrompt) -> bool;
}

struct ChannelApproval {
    sender: std::sync::mpsc::Sender<ApprovalRequest>,
}

impl ApprovalGate for ChannelApproval {
    fn approve(&self, prompt: ApprovalPrompt) -> bool {
        let (responder, response) = std::sync::mpsc::sync_channel(1);
        let request = ApprovalRequest {
            tool: prompt.tool,
            path: prompt.path,
            preview: prompt.preview,
            responder,
        };
        if self.sender.send(request).is_err() {
            return false;
        }
        response.recv().unwrap_or(false)
    }
}

/// Create a gate for the agent and the receiver the UI polls.
pub fn approval_channel() -> (
    Arc<dyn ApprovalGate>,
    std::sync::mpsc::Receiver<ApprovalRequest>,
) {
    let (sender, receiver) = std::sync::mpsc::channel();
    (Arc::new(ChannelApproval { sender }), receiver)
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn schema(&self) -> ToolSchema;
    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput;
}

/// Maps tool name -> implementation, with a per-tool permission policy.
#[derive(Clone)]
pub struct ToolRegistry {
    tools: HashMap<String, Arc<dyn Tool>>,
    permissions: HashMap<String, Permission>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self {
            tools: HashMap::new(),
            permissions: HashMap::new(),
        }
    }

    pub fn with_builtins() -> Self {
        let mut registry = Self::new();
        registry.register(Arc::new(ReadFileTool));
        registry.register(Arc::new(WriteFileTool));
        registry.register(Arc::new(ListDirTool));
        registry.register(Arc::new(ReplaceInFileTool));
        registry.register(Arc::new(TodoWriteTool));
        // Read-only / plan-state tools can run in every mode, including Plan.
        registry.set_permission("read_file", Permission::Allow);
        registry.set_permission("list_dir", Permission::Allow);
        registry.set_permission("todo_write", Permission::Allow);
        // File mutations always need approval.
        registry.set_permission("write_file", Permission::Ask);
        registry.set_permission("replace_in_file", Permission::Ask);
        registry
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        self.tools.insert(tool.schema().name, tool);
    }

    pub fn set_permission(&mut self, name: &str, permission: Permission) {
        self.permissions.insert(name.to_string(), permission);
    }

    pub fn permission(&self, name: &str) -> Permission {
        // Unknown tools (e.g. MCP tools registered without a policy) are treated
        // as mutating until proven otherwise, so Plan mode cannot run them by
        // accident and Ask mode prompts.
        self.permissions
            .get(name)
            .copied()
            .unwrap_or(Permission::Ask)
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    pub fn schemas(&self) -> Vec<ToolSchema> {
        self.tools.values().map(|t| t.schema()).collect()
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.tools.keys().map(|s| s.as_str())
    }

    pub async fn call(&self, ctx: &ToolContext, name: &str, input: Value) -> ToolOutput {
        let permission = self.permission(name);
        if permission == Permission::Deny {
            return Err(ToolError::Failed(format!("tool `{name}` is denied")));
        }

        // Resolve the mode against the tool's own permission. Plan is
        // read-only, Ask prompts for mutating tools, Auto applies them.
        let mut ask = false;
        match ctx.mode {
            PermissionMode::Plan => {
                if permission != Permission::Allow {
                    return Err(ToolError::Failed(format!(
                        "tool `{name}` is not allowed in plan mode"
                    )));
                }
            }
            PermissionMode::Ask => ask = permission == Permission::Ask,
            PermissionMode::Auto => {}
        }

        if ask {
            match &ctx.approvals {
                Some(gate) => {
                    let prompt = ApprovalPrompt {
                        tool: name.to_string(),
                        path: input_path(&input),
                        preview: preview_input(&input),
                    };
                    if !gate.approve(prompt) {
                        return Err(ToolError::Failed(format!(
                            "tool `{name}` was denied by the user"
                        )));
                    }
                }
                None => {
                    // Headless runs (CI, daemon without a UI) proceed.
                    tracing::warn!(tool = name, "mutating tool used without an approval gate");
                }
            }
        }

        match self.get(name) {
            Some(tool) => tool.run(ctx, input).await,
            None => Err(ToolError::Failed(format!("unknown tool `{name}`"))),
        }
    }
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Path safety
// ---------------------------------------------------------------------------

/// Lexically normalize and confine a path to the workspace root.
fn safe_path(root: &Path, relative: &str) -> Result<PathBuf, ToolError> {
    let relative = relative.trim();
    if relative.is_empty() {
        return Err(ToolError::InvalidInput("path is empty".into()));
    }
    let joined = if Path::new(relative).is_absolute() {
        PathBuf::from(relative)
    } else {
        root.join(relative)
    };

    let normalized = normalize(&joined);
    let root_norm = normalize(root);
    if !normalized.starts_with(&root_norm) {
        return Err(ToolError::Failed(format!(
            "path `{relative}` escapes the workspace"
        )));
    }
    // Refuse VCS internals and obvious secret files even inside the root.
    for component in normalized.components() {
        if let Component::Normal(name) = component {
            let name = name.to_string_lossy();
            if name == ".git" {
                return Err(ToolError::Failed(format!(
                    "path `{relative}` is inside .git"
                )));
            }
            if name == ".env" || name.starts_with(".env.") {
                return Err(ToolError::Failed(format!(
                    "path `{relative}` looks like a secrets file"
                )));
            }
        }
    }
    Ok(normalized)
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn require_str(input: &Value, key: &str) -> Result<String, ToolError> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| ToolError::InvalidInput(format!("missing string field `{key}`")))
}

fn input_path(input: &Value) -> Option<String> {
    input
        .get("path")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn preview_input(input: &Value) -> String {
    let rendered = serde_json::to_string_pretty(input).unwrap_or_else(|_| input.to_string());
    let mut preview: String = rendered.chars().take(4000).collect();
    if rendered.chars().count() > 4000 {
        preview.push_str("\n…");
    }
    preview
}

// ---------------------------------------------------------------------------
// read_file
// ---------------------------------------------------------------------------

pub struct ReadFileTool;

#[async_trait]
impl Tool for ReadFileTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "read_file".into(),
            description: "Read a UTF-8 text file from the workspace.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path relative to the workspace root." },
                    "offset": { "type": "integer", "description": "1-based first line to return." },
                    "limit": { "type": "integer", "description": "Maximum number of lines." }
                },
                "required": ["path"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let path = safe_path(&ctx.root, &require_str(&input, "path")?)?;
        let text = std::fs::read_to_string(&path)?;
        let offset = input
            .get("offset")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1) as usize;
        let limit = input
            .get("limit")
            .and_then(Value::as_u64)
            .map(|l| l as usize)
            .unwrap_or(2000);

        let mut out = String::new();
        for (i, line) in text.lines().enumerate().skip(offset - 1).take(limit) {
            out.push_str(&format!("{:>5}\t{}\n", i + 1, line));
        }
        if out.is_empty() {
            out.push_str("(empty file or range beyond end)\n");
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// write_file
// ---------------------------------------------------------------------------

pub struct WriteFileTool;

#[async_trait]
impl Tool for WriteFileTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "write_file".into(),
            description: "Create or overwrite a workspace file with the given contents.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["path", "content"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let path = safe_path(&ctx.root, &require_str(&input, "path")?)?;
        let content = require_str(&input, "content")?;
        ctx.record(&path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, &content)?;
        Ok(format!(
            "wrote {} bytes to {}",
            content.len(),
            path.display()
        ))
    }
}

// ---------------------------------------------------------------------------
// list_dir
// ---------------------------------------------------------------------------

pub struct ListDirTool;

#[async_trait]
impl Tool for ListDirTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "list_dir".into(),
            description: "List entries in a workspace directory.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Defaults to the workspace root." }
                }
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let relative = input.get("path").and_then(Value::as_str).unwrap_or(".");
        let path = safe_path(&ctx.root, relative)?;
        let mut entries: Vec<(bool, String)> = Vec::new();
        for entry in std::fs::read_dir(&path)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            entries.push((is_dir, name));
        }
        entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let mut out = String::new();
        for (is_dir, name) in entries {
            out.push_str(if is_dir { "d " } else { "f " });
            out.push_str(&name);
            out.push('\n');
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// replace_in_file
// ---------------------------------------------------------------------------

pub struct ReplaceInFileTool;

#[async_trait]
impl Tool for ReplaceInFileTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "replace_in_file".into(),
            description:
                "Replace an exact substring in a workspace file. Fails if the substring occurs \
                 more than once unless `all` is true."
                    .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "old": { "type": "string" },
                    "new": { "type": "string" },
                    "all": { "type": "boolean", "default": false }
                },
                "required": ["path", "old", "new"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let path = safe_path(&ctx.root, &require_str(&input, "path")?)?;
        let old = require_str(&input, "old")?;
        let new = require_str(&input, "new")?;
        let all = input.get("all").and_then(Value::as_bool).unwrap_or(false);
        if old.is_empty() {
            return Err(ToolError::InvalidInput("`old` must not be empty".into()));
        }
        let text = std::fs::read_to_string(&path)?;
        let count = text.matches(&old).count();
        if count == 0 {
            return Err(ToolError::Failed("substring not found".into()));
        }
        if count > 1 && !all {
            return Err(ToolError::Failed(format!(
                "substring occurs {count} times; pass `all: true` or be more specific"
            )));
        }
        ctx.record(&path);
        let updated = if all {
            text.replace(&old, &new)
        } else {
            text.replacen(&old, &new, 1)
        };
        std::fs::write(&path, &updated)?;
        Ok(format!(
            "replaced {count} occurrence(s) in {}",
            path.display()
        ))
    }
}

// ---------------------------------------------------------------------------
// todo_write
// ---------------------------------------------------------------------------

/// Records the agent's task plan. The plan lives in the conversation (as this
/// tool call), so it needs no shared state — the frontend reads the input.
pub struct TodoWriteTool;

#[async_trait]
impl Tool for TodoWriteTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "todo_write".into(),
            description:
                "Record or update the task plan for multi-step work. Pass the full list every \
                 time; each item has `content`, a `status` (pending / in_progress / completed) \
                 and an optional present-tense `active_form` shown while it runs. Keep exactly \
                 one task in_progress."
                    .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "content": { "type": "string", "description": "Imperative task, e.g. \"Add the parser\"." },
                                "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] },
                                "active_form": { "type": "string", "description": "Present-continuous form, e.g. \"Adding the parser\"." }
                            },
                            "required": ["content", "status"]
                        }
                    }
                },
                "required": ["todos"]
            }),
        }
    }

    async fn run(&self, _ctx: &ToolContext, input: Value) -> ToolOutput {
        let todos = crate::plan::parse_todos(&input).map_err(ToolError::InvalidInput)?;
        Ok(crate::plan::summarize(&todos))
    }
}

// ---------------------------------------------------------------------------
// task (sub-agent delegation)
// ---------------------------------------------------------------------------

/// Delegate a self-contained subtask to a fresh agent with isolated context.
///
/// The sub-agent shares the workspace root, the approval gate and the change
/// ledger, but gets a clean history and no `task` tool of its own (so it cannot
/// recurse). Its final message is returned as the tool result.
pub struct TaskTool {
    provider: Arc<RotatingProvider>,
    registry: Arc<ToolRegistry>,
    model: String,
}

impl TaskTool {
    pub fn new(
        provider: Arc<RotatingProvider>,
        registry: Arc<ToolRegistry>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            provider,
            registry,
            model: model.into(),
        }
    }
}

#[async_trait]
impl Tool for TaskTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "task".into(),
            description:
                "Delegate a self-contained subtask to a focused sub-agent with its own context, \
                 then get a concise report back. Use it for research or a bounded chunk of work \
                 that can run without the full conversation history."
                    .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "A complete, self-contained description of the task." },
                    "description": { "type": "string", "description": "A short 3-5 word label for the task." }
                },
                "required": ["prompt"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let prompt = require_str(&input, "prompt")?;
        let description = input.get("description").and_then(Value::as_str);

        let mut agent = Agent::new(
            self.provider.clone(),
            self.registry.clone(),
            self.model.clone(),
            ctx.root.clone(),
        )
        .with_system(
            "You are a focused sub-agent working on one delegated task. Use the tools to \
             investigate and make the change, then reply with a short report of what you did \
             and anything the caller still needs to do. Do not ask questions.",
        )
        .with_max_steps(12)
        .with_mode(ctx.mode);
        if let Some(gate) = &ctx.approvals {
            agent = agent.with_approvals(gate.clone());
        }
        if let Some(ledger) = &ctx.ledger {
            agent = agent.with_ledger(ledger.clone());
        }

        let history = agent
            .run(vec![Message::user(prompt)], None)
            .await
            .map_err(|err| ToolError::Failed(err.to_string()))?;

        let summary = history
            .iter()
            .rev()
            .find(|message| message.role == Role::Assistant)
            .map(Message::text_content)
            .unwrap_or_default();
        let summary = summary.trim();
        if summary.is_empty() {
            return Ok("sub-agent finished without a written summary".into());
        }

        Ok(match description {
            Some(label) if !label.trim().is_empty() => format!("{label}\n\n{summary}"),
            _ => summary.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_paths_that_escape_the_workspace() {
        let root = std::env::temp_dir().join("rush-root");
        assert!(safe_path(&root, "../secret").is_err());
        assert!(safe_path(&root, "src/main.rs").is_ok());
        assert!(safe_path(&root, "").is_err());
    }

    #[test]
    fn rejects_git_and_secret_paths() {
        let root = std::env::temp_dir().join("rush-root");
        assert!(safe_path(&root, ".git/config").is_err());
        assert!(safe_path(&root, "sub/.git/HEAD").is_err());
        assert!(safe_path(&root, ".env").is_err());
        assert!(safe_path(&root, ".env.local").is_err());
        assert!(safe_path(&root, "src/env.rs").is_ok());
        assert!(safe_path(&root, "environment.md").is_ok());
    }

    #[test]
    fn todo_write_accepts_a_plan_and_rejects_garbage() {
        let root = std::env::temp_dir().join("rush-tools-todo-test");
        std::fs::create_dir_all(&root).unwrap();
        let ctx = ToolContext {
            root: root.clone(),
            approvals: None,
            ledger: None,
            mode: PermissionMode::Ask,
        };

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let ok = TodoWriteTool
                .run(
                    &ctx,
                    json!({ "todos": [ { "content": "step", "status": "in_progress" } ] }),
                )
                .await
                .unwrap();
            assert!(ok.contains("step"));

            let bad = TodoWriteTool
                .run(
                    &ctx,
                    json!({ "todos": [ { "content": "", "status": "pending" } ] }),
                )
                .await;
            assert!(bad.is_err());
        });

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn write_then_read_round_trip() {
        let root = std::env::temp_dir().join("rush-tools-write-test");
        std::fs::create_dir_all(&root).unwrap();
        let ctx = ToolContext {
            root: root.clone(),
            approvals: None,
            ledger: None,
            mode: PermissionMode::Ask,
        };

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            WriteFileTool
                .run(&ctx, json!({ "path": "hello.txt", "content": "hi" }))
                .await
                .unwrap();
            let text = ReadFileTool
                .run(&ctx, json!({ "path": "hello.txt" }))
                .await
                .unwrap();
            assert!(text.contains("hi"));
        });

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mutating_tools_record_the_previous_contents() {
        let root = std::env::temp_dir().join("rush-tools-ledger-test");
        std::fs::create_dir_all(&root).unwrap();
        let ledger = ChangeLedger::new();
        let ctx = ToolContext {
            root: root.clone(),
            approvals: None,
            ledger: Some(ledger.clone()),
            mode: PermissionMode::Ask,
        };

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        // A file that already exists on disk before the agent touches it.
        std::fs::write(root.join("b.txt"), "orig").unwrap();
        runtime.block_on(async {
            // First edit creates the file: recorded base is None.
            WriteFileTool
                .run(&ctx, json!({ "path": "a.txt", "content": "one" }))
                .await
                .unwrap();
            // Second edit must not overwrite the recorded base.
            ReplaceInFileTool
                .run(&ctx, json!({ "path": "a.txt", "old": "one", "new": "two" }))
                .await
                .unwrap();
            // Recording an existing file captures its real prior contents.
            WriteFileTool
                .run(&ctx, json!({ "path": "b.txt", "content": "changed" }))
                .await
                .unwrap();
        });

        let snapshot = ledger.snapshot();
        assert_eq!(snapshot.len(), 2);
        let a = snapshot.iter().find(|c| c.path.ends_with("a.txt")).unwrap();
        let b = snapshot.iter().find(|c| c.path.ends_with("b.txt")).unwrap();
        assert_eq!(a.before, None);
        assert_eq!(b.before.as_deref(), Some("orig"));
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "two");

        let _ = std::fs::remove_dir_all(&root);
    }
}
