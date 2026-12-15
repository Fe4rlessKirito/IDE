use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use ide_core::message::{ContentBlock, Message, Role};
use ide_provider::{RotatingProvider, ToolSchema};
use serde_json::{json, Value};

use crate::agent::Agent;
use crate::changes::ChangeLedger;
use crate::memory;

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Failed(String),
    /// The user stopped the turn while this tool was running.
    #[error("cancelled")]
    Cancelled,
}

pub type ToolOutput = Result<String, ToolError>;

/// A skill the agent may load on demand with `read_skill`.
#[derive(Debug, Clone)]
pub struct SkillRef {
    pub name: String,
    pub description: String,
    pub instructions: String,
}

#[derive(Clone, Default)]
pub struct ToolContext {
    pub root: PathBuf,
    pub approvals: Option<Arc<dyn ApprovalGate>>,
    /// Optional log of pre-edit file contents, filled by mutating tools.
    pub ledger: Option<ChangeLedger>,
    /// The autonomy mode this agent is running under. Resolved at the call
    /// boundary so even tools the registry has no explicit permission for
    /// (e.g. freshly connected MCP tools) obey Plan/Ask/Auto.
    pub mode: PermissionMode,
    /// Searchable archive of folded conversation groups (`search_archive`,
    /// `read_archive`). Shared with the running `Agent`.
    pub archive: Option<Arc<std::sync::Mutex<crate::archive::Archive>>>,
    /// Project symbol index (`search_symbols`, `read_symbol`).
    pub symbols: Option<Arc<std::sync::Mutex<crate::symbols::SymbolIndex>>>,
    /// Skills listed in the system prompt, loadable with `read_skill`.
    pub skills: Vec<SkillRef>,
    /// App-wide memory directory (`<config>/memory`), when configured. Holds
    /// `preferences.md` and the `vault/` of cross-project notes.
    pub app_memory: Option<PathBuf>,
    /// Per-path "always allow" pairs `(tool, prefix)`. A call whose `path`
    /// argument falls under `prefix` (relative to the root) skips the approval
    /// prompt, even though the tool itself is `Ask`.
    pub allowed_paths: Vec<(String, String)>,
}

impl ToolContext {
    /// Stash the current contents of `path` (once) before a mutation.
    fn record(&self, path: &Path) {
        if let Some(ledger) = &self.ledger {
            let before = std::fs::read_to_string(path).ok();
            ledger.record(path.to_path_buf(), before);
        }
    }

    /// Drop a file's stale symbols so the next `search_symbols`/`read_symbol`
    /// sees an agent's own edit.
    fn refresh_symbols(&self, path: &Path) {
        if let Some(index) = &self.symbols {
            if let Ok(mut index) = index.lock() {
                index.refresh_file(path);
            }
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
        registry.register(Arc::new(SearchSymbolsTool));
        registry.register(Arc::new(ReadSymbolTool));
        registry.register(Arc::new(SearchArchiveTool));
        registry.register(Arc::new(ReadArchiveTool));
        registry.register(Arc::new(ReadSkillTool));
        registry.register(Arc::new(RememberTool));
        registry.register(Arc::new(ForgetTool));
        registry.register(Arc::new(ReadNoteTool));
        registry.register(Arc::new(SearchMemoryTool));
        // Desktop control (Windows): gated by the global Ctrl+Alt+Shift+D
        // kill switch rather than per-call prompts (see `ide-desktop`).
        registry.register(Arc::new(crate::desktop_tools::DesktopWindowsTool));
        registry.register(Arc::new(crate::desktop_tools::DesktopReadTool));
        registry.register(Arc::new(crate::desktop_tools::DesktopClickTool));
        // Read-only / plan-state tools can run in every mode, including Plan.
        registry.set_permission("read_file", Permission::Allow);
        registry.set_permission("list_dir", Permission::Allow);
        registry.set_permission("todo_write", Permission::Allow);
        registry.set_permission("search_symbols", Permission::Allow);
        registry.set_permission("read_symbol", Permission::Allow);
        registry.set_permission("search_archive", Permission::Allow);
        registry.set_permission("read_archive", Permission::Allow);
        registry.set_permission("read_skill", Permission::Allow);
        registry.set_permission("read_note", Permission::Allow);
        registry.set_permission("search_memory", Permission::Allow);
        // Memory writes need approval and land in the change ledger.
        registry.set_permission("remember", Permission::Ask);
        registry.set_permission("forget", Permission::Ask);
        // Desktop control is armed/disarmed by the overlay kill switch; while
        // armed the tools are Allow (no per-call prompts). `tool_permissions`
        // can still override them to Ask/Deny.
        registry.set_permission("desktop_windows", Permission::Allow);
        registry.set_permission("desktop_read", Permission::Allow);
        registry.set_permission("desktop_click", Permission::Allow);
        // File mutations always need approval.
        registry.set_permission("write_file", Permission::Ask);
        registry.set_permission("replace_in_file", Permission::Ask);
        registry
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        self.tools.insert(tool.schema().name, tool);
    }

    /// Drop a tool (so its schema and policy never reach a model).
    pub fn remove(&mut self, name: &str) -> bool {
        self.permissions.remove(name);
        self.tools.remove(name).is_some()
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
            PermissionMode::Ask => {
                ask = permission == Permission::Ask && !allowed_by_path(ctx, name, &input)
            }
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
    // Case-insensitive so Windows' case-insensitive filesystem can't be used to
    // sneak past (`.GIT/hooks/pre-commit`, `.Env`).
    for component in normalized.components() {
        if let Component::Normal(name) = component {
            let name = name.to_string_lossy().to_ascii_lowercase();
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
    // `resolve_inside` returns `Result` (a link may escape the workspace).
    resolve_inside(&root_norm, &normalized, relative)
}

/// Resolve symlinks / Windows junctions on the deepest existing ancestor and
/// confirm the result stays inside `root`. The non-existent tail (a file about
/// to be created) is appended verbatim — nothing can be linked there yet.
fn resolve_inside(
    root_norm: &Path,
    normalized: &Path,
    relative: &str,
) -> Result<PathBuf, ToolError> {
    let Some(root_canon) = root_norm.canonicalize().ok() else {
        // Root missing (headless test with a fake root): keep the lexical path.
        return Ok(normalized.to_path_buf());
    };
    let mut existing = normalized.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name().map(|n| n.to_os_string()) else {
            break;
        };
        let Some(parent) = existing.parent() else {
            break;
        };
        tail.push(name);
        existing = parent.to_path_buf();
    }
    let Ok(mut resolved) = existing.canonicalize() else {
        return Ok(normalized.to_path_buf());
    };
    for part in tail.iter().rev() {
        resolved.push(part);
    }
    if !resolved.starts_with(&root_canon) {
        tracing::warn!(
            path = relative,
            "refusing a path that resolves outside the workspace"
        );
        return Err(ToolError::Failed(format!(
            "path `{relative}` escapes the workspace through a link"
        )));
    }
    Ok(resolved)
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

/// Whether `tool`'s call is covered by a per-path "always allow" entry: the
/// input's `path` equals the prefix or sits under it (slash-normalised, so
/// `src` covers `src/main.rs` and `src/`, but not `src2`).
fn allowed_by_path(ctx: &ToolContext, tool: &str, input: &Value) -> bool {
    let Some(path) = input_path(input) else {
        return false;
    };
    let path = path.replace('\\', "/");
    ctx.allowed_paths.iter().any(|(allowed_tool, prefix)| {
        if allowed_tool != tool {
            return false;
        }
        let prefix = prefix.trim().replace('\\', "/");
        let prefix = prefix.trim_end_matches('/');
        if prefix.is_empty() {
            return false;
        }
        path == prefix || path.starts_with(&format!("{prefix}/"))
    })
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
        ctx.refresh_symbols(&path);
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
        ctx.refresh_symbols(&path);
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
// search_symbols / read_symbol
// ---------------------------------------------------------------------------

pub struct SearchSymbolsTool;

#[async_trait]
impl Tool for SearchSymbolsTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "search_symbols".into(),
            description: "Search the project's symbol index across Rust, TypeScript/JavaScript, \
                          Python and Go (functions, methods, classes, structs, interfaces, \
                          traits, constants, types and modules) and return a short list of \
                          matches with their file and line. Cheaper than reading whole files: \
                          follow up with read_symbol to fetch one definition's current code."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Name or part of a name (case-insensitive); multiple terms must all match." },
                    "path": { "type": "string", "description": "Optional path substring filter, e.g. `src/editor`." },
                    "kind": { "type": "string", "description": "Optional kind filter: fn, class, struct, interface, enum, trait, const, static, var, type, mod." },
                    "limit": { "type": "integer", "description": "Maximum matches (default 20, max 50)." }
                },
                "required": ["query"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let query = require_str(&input, "query")?;
        let path = input.get("path").and_then(Value::as_str);
        let kind = input.get("kind").and_then(Value::as_str);
        let limit = input
            .get("limit")
            .and_then(Value::as_u64)
            .map(|l| (l as usize).clamp(1, 50))
            .unwrap_or(20);
        let Some(index) = &ctx.symbols else {
            return Err(ToolError::Failed(
                "the symbol index is not available in this run".into(),
            ));
        };
        let mut index = index.lock().unwrap_or_else(|e| e.into_inner());
        let hits = index.search(&query, path, kind, limit);
        if hits.is_empty() {
            return Ok(format!(
                "no symbols match `{query}` (indexed: Rust, TypeScript/JavaScript, Python, Go; \
                 use list_dir/read_file for other languages)"
            ));
        }
        let mut out = String::new();
        for symbol in &hits {
            out.push_str(&format!(
                "{}\t{}\t{}\n",
                symbol.id(),
                symbol.kind,
                symbol.qualified
            ));
        }
        out.push_str("\nCall read_symbol with the first column (path:line) to read one.");
        Ok(out)
    }
}

pub struct ReadSymbolTool;

#[async_trait]
impl Tool for ReadSymbolTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "read_symbol".into(),
            description: "Read the current source of one symbol by its `path:line` id from \
                          search_symbols. Re-reads the file, so the code is never stale."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "`path/to/file.rs:line` from search_symbols." }
                },
                "required": ["id"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let id = require_str(&input, "id")?;
        let Some(index) = &ctx.symbols else {
            return Err(ToolError::Failed(
                "the symbol index is not available in this run".into(),
            ));
        };
        let mut index = index.lock().unwrap_or_else(|e| e.into_inner());
        let (symbol, code) = index.read(id.trim()).map_err(ToolError::Failed)?;
        Ok(format!(
            "// {} ({} {}, lines {}-{})\n{}",
            symbol.id(),
            symbol.kind,
            symbol.qualified,
            symbol.line,
            symbol.end_line,
            code
        ))
    }
}

// ---------------------------------------------------------------------------
// search_archive / read_archive
// ---------------------------------------------------------------------------

pub struct SearchArchiveTool;

#[async_trait]
impl Tool for SearchArchiveTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "search_archive".into(),
            description: "Search earlier conversation turns that were folded out of the prompt to \
                          save context. Returns matching group ids; use read_archive(id) for the \
                          original messages."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words to look for (case-insensitive)." },
                    "limit": { "type": "integer", "description": "Maximum matches (default 8, max 20)." }
                },
                "required": ["query"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let query = require_str(&input, "query")?;
        let limit = input
            .get("limit")
            .and_then(Value::as_u64)
            .map(|l| (l as usize).clamp(1, 20))
            .unwrap_or(8);
        let Some(archive) = &ctx.archive else {
            return Err(ToolError::Failed(
                "no conversation archive in this run".into(),
            ));
        };
        let archive = archive.lock().unwrap_or_else(|e| e.into_inner());
        let hits = archive.search(&query, limit);
        if hits.is_empty() {
            return Ok(format!("nothing in the archive matches `{query}`"));
        }
        let mut out = String::new();
        for (id, snippet) in hits {
            out.push_str(&format!("#{id}\t{snippet}\n"));
        }
        Ok(out)
    }
}

pub struct ReadArchiveTool;

#[async_trait]
impl Tool for ReadArchiveTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "read_archive".into(),
            description: "Read the original messages of one folded conversation group by id."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Group id from the archive block or search_archive, e.g. `#3`." }
                },
                "required": ["id"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let raw = require_str(&input, "id")?;
        let id: usize = raw
            .trim()
            .trim_start_matches('#')
            .parse()
            .map_err(|_| ToolError::InvalidInput(format!("`{raw}` is not a group id")))?;
        let Some(archive) = &ctx.archive else {
            return Err(ToolError::Failed(
                "no conversation archive in this run".into(),
            ));
        };
        let archive = archive.lock().unwrap_or_else(|e| e.into_inner());
        let group = archive
            .read(id)
            .ok_or_else(|| ToolError::Failed(format!("no archived group #{id}")))?;
        let mut out = String::new();
        for message in &group.messages {
            for block in &message.content {
                match block {
                    ContentBlock::Text { text } => {
                        out.push_str(&format!("[{}] {text}\n\n", role_name(message.role)));
                    }
                    ContentBlock::ToolUse { name, input, .. } => {
                        out.push_str(&format!("[tool call] {name} {input}\n\n"));
                    }
                    ContentBlock::ToolResult {
                        content, is_error, ..
                    } => {
                        let label = if *is_error {
                            "tool error"
                        } else {
                            "tool result"
                        };
                        out.push_str(&format!("[{label}] {content}\n\n"));
                    }
                    ContentBlock::Image { .. } => {
                        out.push_str("[image]\n\n");
                    }
                }
            }
        }
        const MAX_CHARS: usize = 24_000;
        if out.chars().count() > MAX_CHARS {
            out = out.chars().take(MAX_CHARS).collect::<String>();
            out.push_str("\n… [archived group truncated]");
        }
        Ok(out)
    }
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

// ---------------------------------------------------------------------------
// read_skill
// ---------------------------------------------------------------------------

pub struct ReadSkillTool;

#[async_trait]
impl Tool for ReadSkillTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "read_skill".into(),
            description: "Load the full instructions of a skill listed in the system prompt. \
                          Read the skill before following it."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Skill name exactly as listed." }
                },
                "required": ["name"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let name = require_str(&input, "name")?;
        let skill = ctx
            .skills
            .iter()
            .find(|skill| skill.name == name.trim())
            .ok_or_else(|| {
                let available: Vec<&str> =
                    ctx.skills.iter().map(|skill| skill.name.as_str()).collect();
                ToolError::Failed(format!(
                    "unknown skill `{name}`. Available: {}",
                    if available.is_empty() {
                        "none".to_string()
                    } else {
                        available.join(", ")
                    }
                ))
            })?;
        Ok(format!(
            "# {}\n{}\n\n{}",
            skill.name, skill.description, skill.instructions
        ))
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
        .with_mode(ctx.mode)
        .with_skills(ctx.skills.clone())
        .with_app_memory(ctx.app_memory.clone())
        .with_allowed_paths(ctx.allowed_paths.clone());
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

// ---------------------------------------------------------------------------
// memory (vault notes + preferences)
// ---------------------------------------------------------------------------

/// Resolve `scope` to a vault. `project` is the committed `<root>/.rush/memory`;
/// `app` is the searchable `<config>/memory/vault`.
fn memory_vault(ctx: &ToolContext, scope: &str) -> Result<memory::Vault, ToolError> {
    match scope {
        "" | "project" => Ok(memory::Vault::new(memory::project_vault_dir(&ctx.root))),
        "app" => ctx
            .app_memory
            .as_ref()
            .map(|dir| memory::Vault::new(dir.join("vault")))
            .ok_or_else(|| ToolError::Failed("app memory is not configured in this run".into())),
        other => Err(ToolError::InvalidInput(format!(
            "unknown scope `{other}` (expected `project`, `app` or `preference`)"
        ))),
    }
}

fn preferences_file(ctx: &ToolContext) -> Result<PathBuf, ToolError> {
    ctx.app_memory
        .as_ref()
        .map(|dir| dir.join("preferences.md"))
        .ok_or_else(|| ToolError::Failed("app memory is not configured in this run".into()))
}

/// Stash every file in a vault (and its index) before a write, so Review can
/// show and revert memory changes like any other edit.
fn record_vault(ctx: &ToolContext, dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("md") {
                ctx.record(&path);
            }
        }
    }
    ctx.record(&dir.join(memory::INDEX_FILE));
}

pub struct RememberTool;

#[async_trait]
impl Tool for RememberTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "remember".into(),
            description: "Record a durable fact so a future session does not have to relearn it. \
                          Notes are Markdown files with a title, a one-sentence description and an \
                          optional body; `hubs` attaches the note to existing hub notes (find \
                          them in the memory index). Scope `project` writes to this repo \
                          (committed), `app` to the cross-project vault, `preference` adds a \
                          behavioural rule. Do not record what a grep could recover, and do not \
                          record task state."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "scope": {
                        "type": "string",
                        "enum": ["project", "app", "preference"],
                        "description": "Where to record it (default `project`)."
                    },
                    "title": { "type": "string", "description": "Short note title." },
                    "description": {
                        "type": "string",
                        "description": "One sentence; shown in the hub's table of contents."
                    },
                    "body": { "type": "string", "description": "The fact itself (Markdown)." },
                    "hubs": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Existing hub notes this belongs to. Empty creates a top-level hub."
                    },
                    "replace": {
                        "type": "boolean",
                        "description": "Update an existing note with the same title instead of refusing."
                    },
                    "text": {
                        "type": "string",
                        "description": "The rule, when scope is `preference`."
                    }
                }
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let scope = input
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or("project");
        if scope == "preference" {
            let text = require_str(&input, "text")?;
            let path = preferences_file(ctx)?;
            ctx.record(&path);
            let prefs = memory::Preferences::new(&path);
            return match prefs.add(&text).map_err(fail)? {
                memory::PreferenceAdd::Added => Ok(format!("preference recorded: {text}")),
                memory::PreferenceAdd::Duplicate => {
                    Ok(format!("preference already recorded: {text}"))
                }
            };
        }

        let vault = memory_vault(ctx, scope)?;
        let title = require_str(&input, "title")?;
        let description = require_str(&input, "description")?;
        let body = input.get("body").and_then(Value::as_str).unwrap_or("");
        let replace = input
            .get("replace")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let hubs: Vec<String> = input
            .get("hubs")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        record_vault(ctx, vault.dir());
        let result = vault
            .remember(
                memory::RememberInput {
                    title: &title,
                    description: &description,
                    body,
                    hubs: &hubs,
                },
                replace,
            )
            .map_err(fail)?;

        let mut out = if result.wrote {
            if result.replaced {
                format!("updated `{}`", result.slug)
            } else {
                format!("recorded `{}`", result.slug)
            }
        } else {
            format!("`{}` already exists", result.slug)
        };
        if !hubs.is_empty() {
            out.push_str(&format!(" in {}", hubs.join(", ")));
        }
        for warning in result.warnings {
            out.push('\n');
            out.push_str(&warning);
        }
        Ok(out)
    }
}

pub struct ForgetTool;

#[async_trait]
impl Tool for ForgetTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "forget".into(),
            description: "Remove a memory note that is wrong or out of date. A hub with members \
                          is refused unless `cascade`, which moves its members up to the hub's \
                          own hubs instead of deleting them. Scope `preference` removes a rule."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "scope": {
                        "type": "string",
                        "enum": ["project", "app", "preference"],
                        "description": "Where the note lives (default `project`)."
                    },
                    "title": { "type": "string", "description": "Note title or slug." },
                    "text": {
                        "type": "string",
                        "description": "The rule to remove, when scope is `preference`."
                    },
                    "cascade": {
                        "type": "boolean",
                        "description": "Reparent a hub's members instead of refusing."
                    }
                }
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let scope = input
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or("project");
        if scope == "preference" {
            let text = require_str(&input, "text")?;
            let path = preferences_file(ctx)?;
            ctx.record(&path);
            let prefs = memory::Preferences::new(&path);
            return match prefs.remove(&text).map_err(fail)? {
                Some(removed) => Ok(format!("forgot preference: {removed}")),
                None => Ok(format!("no preference matching `{text}`")),
            };
        }

        let vault = memory_vault(ctx, scope)?;
        let name = input
            .get("title")
            .and_then(Value::as_str)
            .or_else(|| input.get("slug").and_then(Value::as_str))
            .ok_or_else(|| ToolError::InvalidInput("missing field `title`".into()))?;
        let cascade = input
            .get("cascade")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        record_vault(ctx, vault.dir());
        let result = vault.forget(name, cascade).map_err(fail)?;

        let mut out = format!("forgot `{}`", result.slug);
        if !result.reparented.is_empty() {
            out.push_str(&format!("; moved up: {}", result.reparented.join(", ")));
        }
        if !result.references.is_empty() {
            out.push_str(&format!(
                "\nstill referenced by: {} (links were left as-is)",
                result.references.join(", ")
            ));
        }
        Ok(out)
    }
}

pub struct ReadNoteTool;

#[async_trait]
impl Tool for ReadNoteTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "read_note".into(),
            description: "Read a memory note by slug or title, with its hubs, member notes and \
                          backlinks. `index` returns the full memory index. Use this instead of \
                          `read_file` for memory: it resolves names and shows how notes connect."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Note slug or title, or `index`." },
                    "scope": {
                        "type": "string",
                        "enum": ["project", "app"],
                        "description": "Which vault (default `project`)."
                    }
                },
                "required": ["name"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let name = require_str(&input, "name")?;
        let scope = input
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or("project");
        let vault = memory_vault(ctx, scope)?;

        if name.trim().eq_ignore_ascii_case("index") {
            let path = vault.index_path();
            let text = std::fs::read_to_string(&path).map_err(|_| {
                ToolError::Failed(format!("no memory index yet at {}", path.display()))
            })?;
            return Ok(text);
        }

        let note = vault.get(&name).ok_or_else(|| {
            let hubs: Vec<String> = vault.hubs().into_iter().map(|hub| hub.slug).collect();
            ToolError::Failed(format!(
                "no memory note `{name}`. Hubs: {}",
                if hubs.is_empty() {
                    "none".to_string()
                } else {
                    hubs.join(", ")
                }
            ))
        })?;

        let mut out = format!(
            "# {} ({})\n{}\nhubs: {}\n\n{}",
            note.title,
            note.slug,
            note.description,
            if note.hubs.is_empty() {
                "none (top-level)".to_string()
            } else {
                note.hubs.join(", ")
            },
            note.authored_body().trim()
        );
        let members = vault.members(&note.slug);
        if !members.is_empty() {
            out.push_str("\n\nMembers:\n");
            for member in members {
                out.push_str(&format!("- [[{}]] — {}\n", member.slug, member.description));
            }
        }
        let backlinks = vault.backlinks(&note.slug);
        if !backlinks.is_empty() {
            out.push_str("\nLinks here:\n");
            for link in backlinks {
                out.push_str(&format!("- [[{}]] — {}\n", link.slug, link.description));
            }
        }
        Ok(out)
    }
}

pub struct SearchMemoryTool;

#[async_trait]
impl Tool for SearchMemoryTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "search_memory".into(),
            description: "Search memory notes by words in the title, description or body. Use it \
                          when you do not know which note holds a fact — the app vault holds notes \
                          from past projects."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words to look for." },
                    "scope": {
                        "type": "string",
                        "enum": ["app", "project", "all"],
                        "description": "Which vault (default `all`)."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum hits (default 8, max 20)."
                    }
                },
                "required": ["query"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let query = require_str(&input, "query")?;
        let scope = input.get("scope").and_then(Value::as_str).unwrap_or("all");
        let limit = input
            .get("limit")
            .and_then(Value::as_u64)
            .map(|limit| (limit as usize).clamp(1, 20))
            .unwrap_or(8);

        let mut hits = Vec::new();
        if scope == "project" || scope == "all" {
            let vault = memory::Vault::new(memory::project_vault_dir(&ctx.root));
            hits.extend(memory::search_vault(&vault, &query, limit));
        }
        if scope == "app" || scope == "all" {
            if let Some(dir) = &ctx.app_memory {
                let vault = memory::Vault::new(dir.join("vault"));
                let mut app = memory::search_vault(&vault, &query, limit);
                for hit in &mut app {
                    hit.scope = "app";
                }
                hits.extend(app);
            }
        }
        hits.sort_by(|a, b| b.score.cmp(&a.score).then(a.title.cmp(&b.title)));
        hits.truncate(limit);
        if hits.is_empty() {
            return Ok(format!("nothing in memory matches `{query}`"));
        }
        let mut out = String::new();
        for hit in hits {
            out.push_str(&format!(
                "{}/{} — {}\n  {}\n",
                hit.scope, hit.slug, hit.description, hit.snippet
            ));
        }
        Ok(out)
    }
}

fn fail(err: memory::MemoryError) -> ToolError {
    ToolError::Failed(err.to_string())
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
    fn rejects_git_and_secret_paths_case_insensitively() {
        // Windows' filesystem is case-insensitive, so `.GIT`/`.ENV` map to the
        // protected names and must be refused too.
        let root = std::env::temp_dir().join("rush-root");
        assert!(safe_path(&root, ".GIT/hooks/pre-commit").is_err());
        assert!(safe_path(&root, "Sub/.Git/HEAD").is_err());
        assert!(safe_path(&root, ".ENV").is_err());
        assert!(safe_path(&root, ".Env.Local").is_err());
        // A normal file whose name merely contains the text is still fine.
        assert!(safe_path(&root, "src/git.rs").is_ok());
    }

    #[test]
    fn allowed_by_path_matches_only_the_tool_and_prefix() {
        let ctx = ToolContext {
            allowed_paths: vec![("write_file".to_string(), "src".to_string())],
            ..Default::default()
        };
        let input = |path: &str| json!({ "path": path });
        // Under the prefix (including the boundary) is covered.
        assert!(allowed_by_path(&ctx, "write_file", &input("src/main.rs")));
        assert!(allowed_by_path(&ctx, "write_file", &input("src/a/b.rs")));
        assert!(allowed_by_path(&ctx, "write_file", &input("src")));
        // A prefix must not match a sibling that merely shares the string.
        assert!(!allowed_by_path(&ctx, "write_file", &input("src2/main.rs")));
        // Other tools and paths outside the prefix are not covered.
        assert!(!allowed_by_path(
            &ctx,
            "replace_in_file",
            &input("src/main.rs")
        ));
        assert!(!allowed_by_path(
            &ctx,
            "write_file",
            &input("other/main.rs")
        ));
        // No path argument means no match.
        assert!(!allowed_by_path(
            &ctx,
            "write_file",
            &json!({ "content": "x" })
        ));
    }

    #[test]
    fn allowed_paths_skip_the_gate_only_under_the_prefix() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Gate(Arc<AtomicUsize>);
        impl ApprovalGate for Gate {
            fn approve(&self, _prompt: ApprovalPrompt) -> bool {
                self.0.fetch_add(1, Ordering::SeqCst);
                true
            }
        }

        let root = std::env::temp_dir().join(format!("rush-allowed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("other")).unwrap();

        let asked = Arc::new(AtomicUsize::new(0));
        let gate: Arc<dyn ApprovalGate> = Arc::new(Gate(asked.clone()));
        let ctx = ToolContext {
            root: root.clone(),
            approvals: Some(gate),
            mode: PermissionMode::Ask,
            allowed_paths: vec![("write_file".to_string(), "src".to_string())],
            ..Default::default()
        };
        let registry = ToolRegistry::with_builtins();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            // Inside the allowed prefix: runs without prompting.
            let inside = registry
                .call(
                    &ctx,
                    "write_file",
                    json!({ "path": "src/a.txt", "content": "hi" }),
                )
                .await;
            assert!(inside.is_ok(), "{inside:?}");
            assert_eq!(asked.load(Ordering::SeqCst), 0, "must not prompt inside");

            // Outside the prefix: prompts once.
            let outside = registry
                .call(
                    &ctx,
                    "write_file",
                    json!({ "path": "other/b.txt", "content": "hi" }),
                )
                .await;
            assert!(outside.is_ok(), "{outside:?}");
            assert_eq!(asked.load(Ordering::SeqCst), 1, "must prompt outside");
        });

        let _ = std::fs::remove_dir_all(&root);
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
            ..Default::default()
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
            ..Default::default()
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
            ..Default::default()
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

    #[test]
    fn memory_tools_round_trip_in_both_scopes() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("rush-mem-tools-{}-{id}", std::process::id()));
        let app = std::env::temp_dir().join(format!("rush-mem-app-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&app);
        std::fs::create_dir_all(&root).unwrap();

        let ledger = ChangeLedger::new();
        let ctx = ToolContext {
            root: root.clone(),
            approvals: None,
            ledger: Some(ledger.clone()),
            mode: PermissionMode::Ask,
            app_memory: Some(app.clone()),
            ..Default::default()
        };

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            // Top-level hub, then a leaf that belongs to it.
            RememberTool
                .run(
                    &ctx,
                    json!({ "title": "Build", "description": "how this builds", "body": "prose" }),
                )
                .await
                .unwrap();
            let leaf = RememberTool
                .run(
                    &ctx,
                    json!({
                        "title": "Stale rlibs",
                        "description": "clear the deps first",
                        "body": "body",
                        "hubs": ["build"]
                    }),
                )
                .await
                .unwrap();
            assert!(leaf.contains("recorded `stale-rlibs`"));

            // Reading returns the navigation, not just the file.
            let note = ReadNoteTool
                .run(&ctx, json!({ "name": "build" }))
                .await
                .unwrap();
            assert!(note.contains("Members:"));
            assert!(note.contains("[[stale-rlibs]]"));

            // The uncapped index is readable by name.
            let index = ReadNoteTool
                .run(&ctx, json!({ "name": "index" }))
                .await
                .unwrap();
            assert!(index.contains("[[build]]"));

            // Duplicate is reported and not written.
            let dup = RememberTool
                .run(
                    &ctx,
                    json!({ "title": "build", "description": "other", "body": "x" }),
                )
                .await
                .unwrap();
            assert!(dup.contains("already exists"));

            // A hub with members refuses deletion until cascade.
            let refused = ForgetTool.run(&ctx, json!({ "title": "build" })).await;
            assert!(refused.is_err());

            // App scope + preferences.
            RememberTool
                .run(
                    &ctx,
                    json!({
                        "scope": "app",
                        "title": "Past project",
                        "description": "what it was",
                        "body": "notes"
                    }),
                )
                .await
                .unwrap();
            let added = RememberTool
                .run(
                    &ctx,
                    json!({ "scope": "preference", "text": "Prefer diffs over prose" }),
                )
                .await
                .unwrap();
            assert!(added.contains("preference recorded"));

            // Search reaches the app vault.
            let hits = SearchMemoryTool
                .run(&ctx, json!({ "query": "past project", "scope": "app" }))
                .await
                .unwrap();
            assert!(hits.contains("app/past-project"));

            // Removing a preference prints what went.
            let removed = ForgetTool
                .run(&ctx, json!({ "scope": "preference", "text": "diffs" }))
                .await
                .unwrap();
            assert!(removed.contains("Prefer diffs over prose"));
        });

        // Memory writes are ledger-recorded, so Review can revert them.
        assert!(!ledger.is_empty());
        assert!(ledger
            .snapshot()
            .iter()
            .any(|change| change.path.ends_with("preferences.md")
                || change.path.ends_with("index.md")));

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&app);
    }

    #[test]
    fn memory_app_scope_requires_configuration() {
        let root = std::env::temp_dir().join("rush-mem-no-app");
        std::fs::create_dir_all(&root).unwrap();
        let ctx = ToolContext {
            root,
            ..Default::default()
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let err = RememberTool
                .run(
                    &ctx,
                    json!({ "scope": "app", "title": "x", "description": "y" }),
                )
                .await
                .unwrap_err();
            assert!(err.to_string().contains("not configured"));
        });
    }

    #[test]
    fn search_memory_scopes_are_separate_and_combinable() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let root =
            std::env::temp_dir().join(format!("rush-mem-search-{}-{id}", std::process::id()));
        let app =
            std::env::temp_dir().join(format!("rush-mem-search-app-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&app);
        std::fs::create_dir_all(&root).unwrap();

        let ctx = ToolContext {
            root: root.clone(),
            app_memory: Some(app.clone()),
            ..Default::default()
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            RememberTool
                .run(
                    &ctx,
                    json!({ "title": "Rate limits", "description": "429 rotation", "body": "project note" }),
                )
                .await
                .unwrap();
            RememberTool
                .run(
                    &ctx,
                    json!({
                        "scope": "app",
                        "title": "Old rate limits",
                        "description": "past project",
                        "body": "app note"
                    }),
                )
                .await
                .unwrap();

            let project = SearchMemoryTool
                .run(&ctx, json!({ "query": "rate limits", "scope": "project" }))
                .await
                .unwrap();
            assert!(project.contains("project/rate-limits"), "{project}");
            assert!(!project.contains("app/old-rate-limits"), "{project}");

            let app_hits = SearchMemoryTool
                .run(&ctx, json!({ "query": "rate limits", "scope": "app" }))
                .await
                .unwrap();
            assert!(app_hits.contains("app/old-rate-limits"), "{app_hits}");
            assert!(!app_hits.contains("project/rate-limits"), "{app_hits}");

            let all = SearchMemoryTool
                .run(&ctx, json!({ "query": "rate limits", "scope": "all" }))
                .await
                .unwrap();
            assert!(all.contains("project/rate-limits"), "{all}");
            assert!(all.contains("app/old-rate-limits"), "{all}");
        });

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&app);
    }
}
