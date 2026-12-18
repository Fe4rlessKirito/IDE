//! Tool trait, registry, context, permissions, path sandbox and shared helpers. Tool families live in sibling modules.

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

mod files;
mod memory_tools;
mod plan_tools;
mod search;
mod task;
pub use files::*;
pub use memory_tools::*;
pub use plan_tools::*;
pub use search::*;
pub use task::*;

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

// ---------------------------------------------------------------------------
// write_file
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// list_dir
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// replace_in_file
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// todo_write
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// search_symbols / read_symbol
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// search_archive / read_archive
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// read_skill
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// task (sub-agent delegation)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// memory (vault notes + preferences)
// ---------------------------------------------------------------------------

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
