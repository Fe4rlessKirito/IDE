//! The Core facade.
//!
//! This is the single API surface a frontend talks to. Today the GUI links it
//! in-process; a daemon would expose the same methods over a local socket, which
//! is why nothing here touches `egui`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ide_agent::{Agent, ToolRegistry};
use ide_core::config::{AccountConfig, Config, McpServerConfig, ProviderConfig};
use ide_core::ids::{ProjectId, SessionId};
use ide_core::session::Session;
use ide_provider::{AccountPool, Credentials, ProviderRegistry, RotatingProvider};
use ide_skills::SkillSet;
use tokio::sync::Mutex;

mod session_db;
use session_db::SessionDb;

/// Load a project's session **metadata** without a `Core` instance, so a
/// frontend can do it on a worker thread. Opens the SQLite store, migrates a
/// legacy JSONL/JSON log on first load, and returns metadata-only rows. The
/// running `Core` re-reads the same store, so this is safe alongside it (WAL).
pub fn load_sessions_snapshot(sessions_root: &Path, project_id: ProjectId) -> Vec<Session> {
    fn legacy_sessions(sessions_root: &Path, project_id: ProjectId) -> Vec<Session> {
        let log = sessions_root.join(format!("{project_id}.jsonl"));
        if log.exists() {
            return replay_log(&log);
        }
        std::fs::read_to_string(sessions_root.join(format!("{project_id}.json")))
            .ok()
            .and_then(|text| {
                serde_json::from_str::<Vec<Session>>(text.trim_start_matches('\u{feff}')).ok()
            })
            .unwrap_or_default()
    }

    if let Ok(db) = SessionDb::open(sessions_root) {
        let mut sessions = db.load_meta(project_id);
        if sessions.is_empty() {
            let fallback = legacy_sessions(sessions_root, project_id);
            if !fallback.is_empty() {
                db.insert_all(&fallback);
                for path in [
                    sessions_root.join(format!("{project_id}.jsonl")),
                    sessions_root.join(format!("{project_id}.json")),
                ] {
                    if path.exists() {
                        let mut dest = path.clone().into_os_string();
                        dest.push(".migrated");
                        let _ = std::fs::rename(&path, PathBuf::from(dest));
                    }
                }
                sessions = fallback;
            }
        }
        return sessions;
    }
    legacy_sessions(sessions_root, project_id)
}

#[derive(Debug, thiserror::Error)]
pub enum CoreInitError {
    #[error("failed to load config: {0}")]
    Config(#[from] ide_core::CoreError),
}

/// Per-provider runtime state: the HTTP client and its rotation pool.
pub struct ProviderRuntime {
    pub config: ProviderConfig,
    pub pool: Arc<Mutex<AccountPool>>,
}

pub struct Core {
    config: Config,
    registry: ProviderRegistry,
    providers: HashMap<String, ProviderRuntime>,
    skills: SkillSet,
    /// Built-in tools plus any MCP tools connected at runtime.
    tools: Arc<ToolRegistry>,
    sessions: HashMap<ProjectId, Vec<Session>>,
    sessions_root: PathBuf,
    /// SQLite-backed session store; `None` falls back to the legacy JSONL log.
    /// Wrapped in a `Mutex` because `rusqlite::Connection` is `Send` but not
    /// `Sync`, and `Core` is shared across the daemon's async tasks.
    session_db: Option<std::sync::Mutex<SessionDb>>,
}

/// Apply the user's "always allow" list and per-tool permission overrides to a
/// registry (overrides win). Shared by `Core::agent` and tests.
fn apply_tool_permissions(registry: &mut ide_agent::ToolRegistry, config: &Config) {
    for name in &config.allowed_tools {
        registry.set_permission(name, ide_agent::Permission::Allow);
    }
    for (name, level) in &config.tool_permissions {
        let permission = match level.as_str() {
            "allow" => ide_agent::Permission::Allow,
            "deny" => ide_agent::Permission::Deny,
            _ => ide_agent::Permission::Ask,
        };
        registry.set_permission(name, permission);
    }
}

/// Parse `<tool>:<path-prefix>` config entries into `(tool, prefix)` pairs.
/// Entries without a `:` are ignored.
fn parse_allowed_paths(entries: &[String]) -> Vec<(String, String)> {
    entries
        .iter()
        .filter_map(|entry| {
            entry.split_once(':').and_then(|(tool, prefix)| {
                let tool = tool.trim();
                let prefix = prefix.trim();
                if tool.is_empty() || prefix.is_empty() {
                    None
                } else {
                    Some((tool.to_string(), prefix.to_string()))
                }
            })
        })
        .collect()
}
/// The agent's system prompt: base instructions, the skill catalog (loaded on
/// demand with `read_skill`), a pointer to connected MCP servers (their tools
/// are discovered, not all injected) and the memory block.
fn agent_system_prompt(
    skills: &SkillSet,
    servers: &[ide_core::config::McpServerConfig],
    memory: &str,
) -> String {
    let mut system = String::from(
        "You are a coding agent inside Rush IDE. Use the provided tools to inspect and edit \
         the workspace. Prefer small, verifiable changes and explain what you did. For \
         multi-step work, first record a plan with the `todo_write` tool (one step \
         in_progress at a time) and update it as you complete each step. You can hand a \
         self-contained chunk of work to a sub-agent with the `task` tool. When you need to \
         find code, prefer `search_symbols` + `read_symbol` over reading whole files. \
         Paths or symbols the user writes with a leading `@` (e.g. `@src/theme.rs` or \
         `@src/theme.rs#apply`) name exact project files/symbols to inspect with `read_file`, \
         `search_symbols` or `read_symbol`.",
    );
    system.push_str(
        "\n\nDesktop control (Windows): `desktop_windows`, `desktop_read` and `desktop_click` can \
         inspect and click other programs. Prefer background ways of completing the task (edit \
         files, CLI/shell commands, APIs, config) and only use these desktop tools when the user \
         explicitly asks for desktop control or clearly implies it. When you do use them, prefer \
         targeting a specific program via the `program` parameter (process name, window title, \
         or 0x<HWND>) over the whole desktop: call `desktop_windows` to find it, `desktop_read` \
         to see its controls and screenshot, then `desktop_click` with an element ref. Clicks \
         run in the background with the agent's own cursor so the user can keep using the \
         computer; use `foreground: true` only if a background click has no effect. If the user \
         disables desktop control (Ctrl+Alt+Shift+D or the top-of-screen pill), the tools report \
         it is disabled — stop using them and do not try to re-enable it.",
    );
    if !skills.is_empty() {
        system.push_str(
            "\n\nAvailable skills (call `read_skill` with a name to load its full \
             instructions before following it):\n",
        );
        system.push_str(&skills.catalog());
    }
    let servers: Vec<String> = servers
        .iter()
        .filter(|server| server.enabled)
        .map(|server| match server.description.as_deref() {
            Some(description) if !description.trim().is_empty() => {
                format!("- {}: {}", server.name, description.trim())
            }
            _ => format!("- {}", server.name),
        })
        .collect();
    if !servers.is_empty() {
        system.push_str(
            "\n\nConnected MCP servers (their tools are not all listed; use \
             `search_mcp_tools` to find one, `describe_mcp_tool` for its schema, then \
             `call_mcp_tool`):\n",
        );
        system.push_str(&servers.join("\n"));
        system.push('\n');
    }
    system.push_str(memory);
    system
}

/// One tool as shown in onboarding/settings, with its effective permission.
#[derive(Debug, Clone)]
pub struct AgentTool {
    pub name: String,
    pub description: String,
    /// `allow`, `ask` or `deny`.
    pub level: String,
}

impl Core {
    pub fn boot() -> Result<Self, CoreInitError> {
        let mut config = Config::load_or_default();
        if config.sanitize_projects() {
            let _ = config.save();
        }
        tracing::info!(
            config = %Config::path().display(),
            providers = config.providers.len(),
            "core booted"
        );
        Ok(Self::from_config(config))
    }

    pub fn from_config(config: Config) -> Self {
        Self::from_config_with_root(config, Config::dir().join("sessions"))
    }

    /// Boot without building provider runtimes (the thin-client path: the daemon
    /// owns providers). [`Core::reload_providers`] rebuilds them if an in-process
    /// turn is later needed (e.g. the daemon turns out to be unavailable).
    pub fn boot_thin() -> Result<Self, CoreInitError> {
        let mut config = Config::load_or_default();
        if config.sanitize_projects() {
            let _ = config.save();
        }
        tracing::info!(
            config = %Config::path().display(),
            providers = config.providers.len(),
            thin = true,
            "core booted"
        );
        Ok(Self::from_config_thin(config))
    }

    pub fn from_config_thin(config: Config) -> Self {
        let sessions_root = Config::dir().join("sessions");
        let session_db = SessionDb::open(&sessions_root)
            .ok()
            .map(std::sync::Mutex::new);
        let skills = SkillSet::discover(&config.skills_dirs);
        Self {
            config,
            registry: ProviderRegistry::from_config(&[]),
            providers: HashMap::new(),
            skills,
            tools: Arc::new(ToolRegistry::with_builtins()),
            sessions: HashMap::new(),
            sessions_root,
            session_db,
        }
    }

    /// Whether a provider has a usable API key, read from config/env only (no
    /// provider runtime needed — safe for a thin core).
    pub fn provider_has_key(&self, id: &str) -> bool {
        let Some(provider) = self.config.provider(id) else {
            return false;
        };
        provider.accounts.iter().any(|account| {
            account.api_key.is_some()
                || account
                    .api_key_env
                    .as_deref()
                    .is_some_and(|env| std::env::var_os(env).is_some())
        })
    }

    pub fn from_config_with_root(config: Config, sessions_root: PathBuf) -> Self {
        Self::build(config, sessions_root, true)
    }

    /// Legacy JSONL backend only (no SQLite) — used by the log-behaviour tests.
    pub fn from_config_with_root_jsonl(config: Config, sessions_root: PathBuf) -> Self {
        Self::build(config, sessions_root, false)
    }

    fn build(config: Config, sessions_root: PathBuf, use_db: bool) -> Self {
        let (registry, providers) = Self::build_providers(&config);
        let skills = SkillSet::discover(&config.skills_dirs);
        let session_db = if use_db {
            SessionDb::open(&sessions_root)
                .ok()
                .map(std::sync::Mutex::new)
        } else {
            None
        };

        Self {
            config,
            registry,
            providers,
            skills,
            tools: Arc::new(ToolRegistry::with_builtins()),
            sessions: HashMap::new(),
            sessions_root,
            session_db,
        }
    }

    fn build_providers(config: &Config) -> (ProviderRegistry, HashMap<String, ProviderRuntime>) {
        let registry = ProviderRegistry::from_config(&config.providers);

        let mut providers = HashMap::new();
        for provider in &config.providers {
            let pool = AccountPool::from_config(provider);
            providers.insert(
                provider.id.clone(),
                ProviderRuntime {
                    config: provider.clone(),
                    pool: Arc::new(Mutex::new(pool)),
                },
            );
        }

        (registry, providers)
    }

    /// Rebuild provider clients and pools from the current config (after editing
    /// accounts, base URLs or rotation).
    pub fn reload_providers(&mut self) {
        let (registry, providers) = Self::build_providers(&self.config);
        self.registry = registry;
        self.providers = providers;
    }

    /// Replace the whole config (e.g. a client pushing a change to the daemon)
    /// and rebuild everything derived from it.
    pub fn apply_config(&mut self, config: Config) {
        self.config = config;
        self.reload_providers();
        self.skills = SkillSet::discover(&self.config.skills_dirs);
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn config_mut(&mut self) -> &mut Config {
        &mut self.config
    }

    pub fn skills(&self) -> &SkillSet {
        &self.skills
    }

    pub fn provider_ids(&self) -> Vec<String> {
        self.config.providers.iter().map(|p| p.id.clone()).collect()
    }

    pub fn provider_config(&self, id: &str) -> Option<&ProviderConfig> {
        self.config.provider(id)
    }

    pub fn provider_runtime(&self, id: &str) -> Option<&ProviderRuntime> {
        self.providers.get(id)
    }

    /// The provider client, for connectivity probes.
    pub fn provider_client(&self, id: &str) -> Option<Arc<dyn ide_provider::Provider>> {
        self.registry.get(id)
    }

    /// Credentials of the highest-priority account, for connectivity probes.
    pub fn probe_credentials(&self, id: &str) -> Option<Credentials> {
        let runtime = self.providers.get(id)?;
        let pool = runtime.pool.try_lock().ok()?;
        let index = pool.acquire_any()?;
        let account = pool.get(index)?;
        Some(Credentials {
            api_key: account.api_key.clone(),
            base_url: account.base_url.clone(),
        })
    }

    /// Add an account to a provider and rebuild its pool.
    pub fn add_account(&mut self, provider_id: &str, account: AccountConfig) -> bool {
        {
            let Some(provider) = self.config.provider_mut(provider_id) else {
                return false;
            };
            provider.accounts.push(account);
        }
        self.reload_providers();
        true
    }

    /// Remove an account by index and rebuild the pool.
    pub fn remove_account(&mut self, provider_id: &str, index: usize) -> bool {
        {
            let Some(provider) = self.config.provider_mut(provider_id) else {
                return false;
            };
            if index >= provider.accounts.len() {
                return false;
            }
            provider.accounts.remove(index);
        }
        self.reload_providers();
        true
    }

    pub fn mcp_servers(&self) -> &[McpServerConfig] {
        &self.config.mcp_servers
    }

    pub fn add_mcp_server(&mut self, server: McpServerConfig) {
        self.config.mcp_servers.push(server);
        let _ = self.config.save();
    }

    pub fn remove_mcp_server(&mut self, index: usize) -> bool {
        if index >= self.config.mcp_servers.len() {
            return false;
        }
        self.config.mcp_servers.remove(index);
        let _ = self.config.save();
        true
    }

    /// List models for a provider using its highest-priority account.
    pub async fn list_models(&self, provider_id: &str) -> Result<Vec<String>, String> {
        let client = self
            .registry
            .get(provider_id)
            .ok_or_else(|| "unknown provider".to_string())?;
        let credentials = self
            .probe_credentials(provider_id)
            .ok_or_else(|| "no accounts configured".to_string())?;
        client
            .list_models(&credentials)
            .await
            .map_err(|err| err.to_string())
    }

    /// Persist the current config to disk.
    pub fn save(&self) -> ide_core::Result<()> {
        self.config.save()
    }

    pub fn open_project(&mut self, path: impl Into<PathBuf>) -> ProjectId {
        let id = self.config.remember_project(path.into());
        self.load_sessions(id);
        id
    }

    /// Append-only session log for a project: one JSON `Session` per line.
    fn session_log(&self, project_id: ProjectId) -> PathBuf {
        self.sessions_root.join(format!("{project_id}.jsonl"))
    }

    /// The legacy whole-array file, migrated into the log on first load.
    fn legacy_session_file(&self, project_id: ProjectId) -> PathBuf {
        self.sessions_root.join(format!("{project_id}.json"))
    }

    /// Load persisted sessions for a project. Uses the SQLite store when present
    /// (migrating a legacy JSONL log / JSON array on first load), else replays the
    /// append-only log.
    pub fn load_sessions(&mut self, project_id: ProjectId) {
        if let Some(db) = &self.session_db {
            let (loaded, migrated) = if let Ok(db) = db.lock() {
                let mut sessions = db.load_meta(project_id);
                let mut migrated = false;
                if sessions.is_empty() {
                    let legacy = self.read_legacy_sessions(project_id);
                    if !legacy.is_empty() {
                        db.insert_all(&legacy);
                        sessions = legacy;
                        migrated = true;
                    }
                }
                (Some(sessions), migrated)
            } else {
                (None, false)
            };
            if let Some(sessions) = loaded {
                if migrated {
                    self.retire_legacy_files(project_id);
                }
                self.sessions.insert(project_id, sessions);
                return;
            }
        }

        let log = self.session_log(project_id);
        let sessions = if log.exists() {
            replay_log(&log)
        } else {
            let legacy = self.legacy_session_file(project_id);
            let sessions = std::fs::read_to_string(&legacy)
                .ok()
                .and_then(|text| {
                    serde_json::from_str::<Vec<Session>>(text.trim_start_matches('\u{feff}')).ok()
                })
                .unwrap_or_default();
            if legacy.exists() {
                if let Err(err) = rewrite_log(&log, &sessions) {
                    tracing::warn!(error = %err, "failed to migrate session log");
                } else {
                    let _ = std::fs::remove_file(&legacy);
                }
            }
            sessions
        };
        self.sessions.insert(project_id, sessions);
    }

    /// Sessions from a legacy `.jsonl` log or `.json` array (for DB migration).
    fn read_legacy_sessions(&self, project_id: ProjectId) -> Vec<Session> {
        let log = self.session_log(project_id);
        if log.exists() {
            return replay_log(&log);
        }
        let legacy = self.legacy_session_file(project_id);
        std::fs::read_to_string(&legacy)
            .ok()
            .and_then(|text| {
                serde_json::from_str::<Vec<Session>>(text.trim_start_matches('\u{feff}')).ok()
            })
            .unwrap_or_default()
    }

    /// Rename migrated legacy files so they aren't imported twice.
    fn retire_legacy_files(&self, project_id: ProjectId) {
        for path in [
            self.session_log(project_id),
            self.legacy_session_file(project_id),
        ] {
            if path.exists() {
                let mut dest = path.clone().into_os_string();
                dest.push(".migrated");
                let _ = std::fs::rename(&path, PathBuf::from(dest));
            }
        }
    }

    /// Persist one session snapshot (SQLite upsert, or append to the log).
    fn append_session(&self, session: &Session) -> ide_core::Result<()> {
        if let Some(db) = &self.session_db {
            let db = db
                .lock()
                .map_err(|_| ide_core::CoreError::other("session db lock poisoned"))?;
            return db
                .upsert(session)
                .map_err(|err| ide_core::CoreError::other(format!("session db: {err}")));
        }

        use std::io::Write;
        std::fs::create_dir_all(&self.sessions_root)?;
        let path = self.session_log(session.project_id);
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        serde_json::to_writer(&mut file, session)?;
        file.write_all(b"\n")?;
        file.flush()?;

        let live = self
            .sessions
            .get(&session.project_id)
            .map(Vec::len)
            .unwrap_or(0);
        if log_line_count(&path) > (live.max(8) * 4).max(64) {
            if let Some(sessions) = self.sessions.get(&session.project_id) {
                let _ = rewrite_log(&path, sessions);
            }
        }
        Ok(())
    }

    pub fn create_session(&mut self, project_id: ProjectId, title: impl Into<String>) -> Session {
        let session = Session::new(project_id, title);
        self.sessions
            .entry(project_id)
            .or_default()
            .push(session.clone());
        if let Err(err) = self.append_session(&session) {
            tracing::warn!(error = %err, "failed to persist new session");
        }
        session
    }

    /// Root of the session store (the GUI uses it for background loads).
    pub fn sessions_root(&self) -> &Path {
        &self.sessions_root
    }

    pub fn sessions(&self, project_id: ProjectId) -> &[Session] {
        self.sessions
            .get(&project_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Replace the in-memory session list for a project (e.g. after pulling the
    /// daemon's view).
    pub fn set_sessions(&mut self, project_id: ProjectId, sessions: Vec<Session>) {
        self.sessions.insert(project_id, sessions);
    }

    pub fn session(&self, project_id: ProjectId, session_id: SessionId) -> Option<&Session> {
        self.sessions
            .get(&project_id)?
            .iter()
            .find(|session| session.id == session_id)
    }

    /// Load a session's full message history (lazy-loaded from SQLite when the
    /// cached copy is metadata-only) and cache it. Returns `None` if unknown.
    pub fn open_session(
        &mut self,
        project_id: ProjectId,
        session_id: SessionId,
    ) -> Option<Session> {
        if let Some(existing) = self
            .sessions
            .get(&project_id)
            .and_then(|list| list.iter().find(|session| session.id == session_id))
        {
            if !existing.messages.is_empty() {
                return Some(existing.clone());
            }
        }
        let full = if let Some(db) = &self.session_db {
            db.lock().ok().and_then(|db| db.load_session(session_id))
        } else {
            None
        };
        let session = full.or_else(|| {
            self.sessions
                .get(&project_id)
                .and_then(|list| list.iter().find(|s| s.id == session_id))
                .cloned()
        })?;
        if let Some(list) = self.sessions.get_mut(&project_id) {
            match list.iter_mut().find(|s| s.id == session_id) {
                Some(slot) => *slot = session.clone(),
                None => list.push(session.clone()),
            }
        }
        Some(session)
    }

    /// Session ids in `project_id` whose title or **message text** matches    /// `query`. Uses the FTS5 index when the SQLite store is present, otherwise a
    /// linear in-memory scan. An empty query returns every session id.
    pub fn search_sessions(&self, project_id: ProjectId, query: &str) -> Vec<SessionId> {
        let query = query.trim();
        let Some(list) = self.sessions.get(&project_id) else {
            return Vec::new();
        };
        if query.is_empty() {
            return list.iter().map(|session| session.id).collect();
        }
        if let Some(db) = &self.session_db {
            if let Ok(db) = db.lock() {
                let ids = db.search(project_id, query);
                return list
                    .iter()
                    .filter(|session| ids.iter().any(|id| id == &session.id.to_string()))
                    .map(|session| session.id)
                    .collect();
            }
        }
        let needle = query.to_lowercase();
        list.iter()
            .filter(|session| {
                session.title.to_lowercase().contains(&needle)
                    || session
                        .messages
                        .iter()
                        .any(|message| message.text_content().to_lowercase().contains(&needle))
            })
            .map(|session| session.id)
            .collect()
    }

    /// Persist a whole session (insert or replace) by appending to the log.
    pub fn save_session(&mut self, session: &Session) -> ide_core::Result<()> {
        let list = self.sessions.entry(session.project_id).or_default();
        match list.iter_mut().find(|existing| existing.id == session.id) {
            Some(existing) => *existing = session.clone(),
            None => list.push(session.clone()),
        }
        self.append_session(session)
    }

    /// Replace a session's messages and append the new snapshot.
    pub fn save_messages(
        &mut self,
        project_id: ProjectId,
        session_id: SessionId,
        messages: Vec<ide_core::Message>,
    ) -> ide_core::Result<()> {
        let session = {
            let list = self.sessions.entry(project_id).or_default();
            let Some(session) = list.iter_mut().find(|s| s.id == session_id) else {
                return Err(ide_core::CoreError::other("session not found"));
            };
            session.set_messages(messages);
            session.clone()
        };
        self.append_session(&session)
    }

    /// Build an agent bound to a provider + working directory. Returns `None` if
    /// the provider is unknown. Fails later, with a clear error, if the provider
    /// has no usable accounts.
    pub fn agent(
        &self,
        provider_id: &str,
        model: impl Into<String>,
        root: impl Into<PathBuf>,
    ) -> Option<Agent> {
        let client = self.registry.get(provider_id)?;
        let runtime = self.providers.get(provider_id)?;
        let rotating = Arc::new(RotatingProvider::new(client, runtime.pool.clone()));
        let base = self.tools.clone();
        let model: String = model.into();
        let root: PathBuf = root.into();

        // The top-level agent also gets the `task` tool so it can delegate a
        // self-contained subtask; sub-agents share `base` and therefore cannot
        // recurse.
        let mut registry = (*base).clone();
        registry.register(Arc::new(ide_agent::TaskTool::new(
            rotating.clone(),
            base.clone(),
            model.clone(),
        )));
        // Delegation is safe on its own; the sub-agent inherits this mode and
        // enforces permissions on the tools it calls.
        registry.set_permission("task", ide_agent::Permission::Allow);
        // Tools the user marked "always allow" skip the approval gate.
        // Tools the user marked "always allow" skip the approval gate, then
        // explicit per-tool overrides (onboarding / settings) win over both.
        apply_tool_permissions(&mut registry, &self.config);
        if !self.config.ui.symbol_index {
            registry.remove("search_symbols");
            registry.remove("read_symbol");
        }
        if !self.config.ui.memory {
            registry.remove("remember");
            registry.remove("forget");
            registry.remove("read_note");
            registry.remove("search_memory");
        }
        let registry = Arc::new(registry);

        let config_dir = Config::dir();
        let memory_block = if self.config.ui.memory {
            ide_agent::memory::prompt_block(&root, &config_dir)
        } else {
            String::new()
        };
        let system = agent_system_prompt(&self.skills, &self.config.mcp_servers, &memory_block);

        let skills: Vec<ide_agent::SkillRef> = self
            .skills
            .skills()
            .iter()
            .map(|skill| ide_agent::SkillRef {
                name: skill.name.clone(),
                description: skill.description.clone(),
                instructions: skill.instructions.clone(),
            })
            .collect();

        Some(
            Agent::new(rotating, registry, model, root)
                .with_system(system)
                .with_skills(skills)
                .with_symbol_index(self.config.ui.symbol_index)
                .with_app_memory(if self.config.ui.memory {
                    Some(ide_agent::memory::memory_dir(&config_dir))
                } else {
                    None
                })
                .with_allowed_paths(parse_allowed_paths(&self.config.allowed_paths)),
        )
    }

    /// Number of tools currently available to agents.
    pub fn tool_count(&self) -> usize {
        self.tools.names().count()
    }

    /// The tool list with descriptions and effective permissions, sorted by
    /// name. Used by onboarding and settings; MCP tools appear once connected.
    pub fn agent_tools(&self) -> Vec<AgentTool> {
        let mut names: Vec<&str> = self.tools.names().collect();
        names.sort_unstable();
        names
            .into_iter()
            .map(|name| {
                let description = self
                    .tools
                    .get(name)
                    .map(|tool| tool.schema().description)
                    .unwrap_or_default();
                let level = if let Some(level) = self.config.tool_permissions.get(name) {
                    level.clone()
                } else if self.config.allowed_tools.iter().any(|tool| tool == name) {
                    "allow".to_string()
                } else {
                    match self.tools.permission(name) {
                        ide_agent::Permission::Allow => "allow",
                        ide_agent::Permission::Ask => "ask",
                        ide_agent::Permission::Deny => "deny",
                    }
                    .to_string()
                };
                AgentTool {
                    name: name.to_string(),
                    description,
                    level,
                }
            })
            .collect()
    }

    /// Replace the tool registry with built-ins plus freshly connected MCP tools.
    pub fn install_tools(&mut self, adapters: Vec<Arc<dyn ide_agent::Tool>>) {
        self.install_mcp(adapters, None);
    }

    /// Replace the tool registry with built-ins, the directly-injected MCP
    /// tools, and — when a large server was connected — the discovery meta-tools.
    pub fn install_mcp(
        &mut self,
        adapters: Vec<Arc<dyn ide_agent::Tool>>,
        discovery: Option<Arc<ide_agent::McpDiscovery>>,
    ) {
        let mut registry = ToolRegistry::with_builtins();
        for tool in adapters {
            registry.register(tool);
        }
        if let Some(discovery) = discovery {
            registry.register(Arc::new(ide_agent::SearchMcpToolsTool::new(
                discovery.clone(),
            )));
            registry.register(Arc::new(ide_agent::DescribeMcpToolTool::new(
                discovery.clone(),
            )));
            registry.register(Arc::new(ide_agent::CallMcpToolTool::new(discovery)));
            // Searching/describing a catalog is read-only; calling a tool asks.
            registry.set_permission("search_mcp_tools", ide_agent::Permission::Allow);
            registry.set_permission("describe_mcp_tool", ide_agent::Permission::Allow);
        }
        self.tools = Arc::new(registry);
    }

    /// Connect every enabled MCP server and install its tools. Returns
    /// `(server, error)` pairs for servers that failed. Servers with more than
    /// [`ide_agent::MCP_DISCOVERY_THRESHOLD`] tools go behind the discovery
    /// meta-tools instead of shipping every schema per request.
    pub async fn connect_mcp(&mut self) -> Vec<(String, String)> {
        let configs = self.config.mcp_servers.clone();
        let result =
            ide_agent::connect_with_discovery(&configs, ide_agent::MCP_DISCOVERY_THRESHOLD).await;
        let errors = result.errors;
        let direct = result.direct.len();
        let discovered = result.discovery.as_ref().map(|d| d.len()).unwrap_or(0);
        self.install_mcp(result.direct, result.discovery);
        tracing::info!(
            direct,
            discovered,
            errors = errors.len(),
            "mcp tools installed"
        );
        errors
    }

    /// Human-readable account status for the UI.
    pub async fn account_status(&self, provider_id: &str) -> Vec<AccountStatus> {
        let Some(runtime) = self.providers.get(provider_id) else {
            return Vec::new();
        };
        let pool = runtime.pool.lock().await;
        pool.accounts()
            .iter()
            .zip(pool.health().iter())
            .map(|(account, health)| AccountStatus {
                label: account.label.clone(),
                has_key: account.api_key.is_some(),
                available: health.is_available(std::time::Instant::now()),
                cooldown_secs: health
                    .cooldown_remaining(std::time::Instant::now())
                    .map(|d| d.as_secs()),
                failures: health.consecutive_failures,
            })
            .collect()
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AccountStatus {
    pub label: String,
    pub has_key: bool,
    pub available: bool,
    pub cooldown_secs: Option<u64>,
    pub failures: u32,
}

/// Replay an append-only JSONL session log into a list (last write per id wins,
/// first-seen order kept). Corrupt lines are skipped, not fatal.
fn replay_log(path: &Path) -> Vec<Session> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut out: Vec<Session> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match serde_json::from_str::<Session>(line) {
            Ok(session) => match out.iter_mut().find(|existing| existing.id == session.id) {
                Some(existing) => *existing = session,
                None => out.push(session),
            },
            Err(err) => tracing::warn!(error = %err, "skipping corrupt session log line"),
        }
    }
    out
}

/// Rewrite a session log as one line per session (used for compaction/migration).
fn rewrite_log(path: &Path, sessions: &[Session]) -> std::io::Result<()> {
    let mut text = String::new();
    for session in sessions {
        let line = serde_json::to_string(session)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        text.push_str(&line);
        text.push('\n');
    }
    std::fs::write(path, text)
}

/// Non-empty line count of a session log.
fn log_line_count(path: &Path) -> usize {
    std::fs::read_to_string(path)
        .map(|text| text.lines().filter(|line| !line.trim().is_empty()).count())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_core::config::Config;
    use ide_core::ids::ProjectId;

    fn temp_root(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "rush-sessions-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn session_log_replays_into_a_fresh_core() {
        let root = temp_root("replay");
        let project = ProjectId::new();
        {
            let mut core = Core::from_config_with_root(Config::default(), root.clone());
            let session = core.create_session(project, "hello");
            core.save_messages(
                project,
                session.id,
                vec![ide_core::Message::user("hi there")],
            )
            .unwrap();
        }
        let mut reloaded = Core::from_config_with_root(Config::default(), root.clone());
        reloaded.load_sessions(project);
        let sessions = reloaded.sessions(project);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "hello");
        // Sessions load lazily: the list is metadata-only; open for messages.
        assert!(sessions[0].messages.is_empty());
        let full = reloaded
            .open_session(project, sessions[0].id)
            .expect("open");
        assert_eq!(full.messages.len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn migrates_a_legacy_json_array() {
        let root = temp_root("migrate");
        std::fs::create_dir_all(&root).unwrap();
        let project = ProjectId::new();
        let legacy = root.join(format!("{project}.json"));
        let sessions = vec![ide_core::Session::new(project, "legacy")];
        std::fs::write(&legacy, serde_json::to_string(&sessions).unwrap()).unwrap();

        let mut core = Core::from_config_with_root_jsonl(Config::default(), root.clone());
        core.load_sessions(project);
        assert_eq!(core.sessions(project).len(), 1);
        assert!(root.join(format!("{project}.jsonl")).exists());
        assert!(!legacy.exists(), "legacy file should be migrated away");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compacts_a_long_log() {
        let root = temp_root("compact");
        let project = ProjectId::new();
        let session = {
            let mut core = Core::from_config_with_root_jsonl(Config::default(), root.clone());
            let session = core.create_session(project, "s");
            for i in 0..100 {
                core.save_messages(
                    project,
                    session.id,
                    vec![ide_core::Message::user(format!("m{i}"))],
                )
                .unwrap();
            }
            session
        };
        let log = root.join(format!("{project}.jsonl"));
        assert!(
            log_line_count(&log) <= 65,
            "log grew unbounded: {} lines",
            log_line_count(&log)
        );

        let mut reloaded = Core::from_config_with_root_jsonl(Config::default(), root.clone());
        reloaded.load_sessions(project);
        let sessions = reloaded.sessions(project);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, session.id);
        assert_eq!(sessions[0].messages[0].text_content(), "m99");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sqlite_store_round_trips_and_searches() {
        let root = temp_root("sqlite");
        let project = ProjectId::new();
        let first_id;
        {
            let mut core = Core::from_config_with_root(Config::default(), root.clone());
            let a = core.create_session(project, "Alpha chat");
            core.save_messages(project, a.id, vec![ide_core::Message::user("hello world")])
                .unwrap();
            first_id = a.id;
            let b = core.create_session(project, "Beta");
            core.save_messages(
                project,
                b.id,
                vec![ide_core::Message::assistant("the quick brown fox")],
            )
            .unwrap();
        }
        assert!(
            SessionDb::path(&root).exists(),
            "the SQLite store should exist"
        );

        let mut reloaded = Core::from_config_with_root(Config::default(), root.clone());
        reloaded.load_sessions(project);
        assert_eq!(reloaded.sessions(project).len(), 2);

        // Message-text search (FTS), title search, and empty query.
        let hits = reloaded.search_sessions(project, "brown");
        assert_eq!(hits.len(), 1);
        let alpha = reloaded.search_sessions(project, "alpha");
        assert_eq!(alpha.len(), 1);
        assert_eq!(alpha[0], first_id);
        assert_eq!(reloaded.search_sessions(project, "").len(), 2);
        assert!(reloaded.search_sessions(project, "zzzz").is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn snapshot_load_reads_sessions_without_a_core() {
        let root = temp_root("snapshot");
        let project = ProjectId::new();
        {
            let mut core = Core::from_config_with_root(Config::default(), root.clone());
            let session = core.create_session(project, "Snapshot me");
            core.save_messages(project, session.id, vec![ide_core::Message::user("hello")])
                .unwrap();
        }
        let sessions = load_sessions_snapshot(&root, project);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "Snapshot me");
        // Another project (or an empty store) yields nothing.
        assert!(load_sessions_snapshot(&root, ProjectId::new()).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sqlite_migrates_a_legacy_jsonl_log() {
        let root = temp_root("sqlite-migrate");
        std::fs::create_dir_all(&root).unwrap();
        let project = ProjectId::new();
        let session = {
            let mut s = ide_core::Session::new(project, "legacy log");
            s.set_messages(vec![ide_core::Message::user("migrated message")]);
            s
        };
        let log = root.join(format!("{project}.jsonl"));
        std::fs::write(
            &log,
            format!("{}\n", serde_json::to_string(&session).unwrap()),
        )
        .unwrap();

        let mut core = Core::from_config_with_root(Config::default(), root.clone());
        core.load_sessions(project);
        assert_eq!(core.sessions(project).len(), 1);
        assert!(root.join("sessions.db").exists());
        assert!(!log.exists(), "the legacy log is renamed after migration");
        assert_eq!(core.search_sessions(project, "migrated").len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn thin_core_holds_no_providers_but_keeps_config() {
        let core = Core::from_config_thin(Config::default());
        assert!(core.provider_ids().is_empty());
        // A thin core still exposes the config (source of truth for the GUI).
        assert_eq!(core.config().ui.text_scale, 1.0);
    }

    #[test]
    fn provider_has_key_reads_config_and_env() {
        let root = temp_root("haskey");
        let mut config = Config::with_defaults();
        // Default providers have no accounts → no key.
        let core = Core::from_config_with_root(config.clone(), root.clone());
        assert!(!core.provider_has_key("anthropic"));
        assert!(!core.provider_has_key("ghost"));

        // Add an account whose key comes from an env var we set.
        let account: ide_core::config::AccountConfig = serde_json::from_str(
            r#"{ "id": "00000000-0000-0000-0000-000000000001", "label": "test", "api_key_env": "RUSH_TEST_KEY" }"#,
        )
        .unwrap();
        config
            .provider_mut("anthropic")
            .unwrap()
            .accounts
            .push(account);
        std::env::set_var("RUSH_TEST_KEY", "secret");
        let core = Core::from_config_with_root(config, root.clone());
        assert!(core.provider_has_key("anthropic"));
        std::env::remove_var("RUSH_TEST_KEY");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn system_prompt_lists_skills_and_connected_servers() {
        let root =
            std::env::temp_dir().join(format!("rush-prompt-{}-{}", std::process::id(), "skills"));
        let skill_dir = root.join("demo-skill");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: demo-skill\ndescription: Review Rust code.\n---\nCheck ownership.\n",
        )
        .unwrap();
        let skills = SkillSet::discover(std::slice::from_ref(&root));

        let server = |name: &str, enabled: bool, description: Option<&str>| {
            ide_core::config::McpServerConfig {
                name: name.into(),
                enabled,
                transport: ide_core::config::McpTransportKind::Stdio,
                command: None,
                args: Vec::new(),
                env: Vec::new(),
                url: None,
                description: description.map(str::to_string),
            }
        };
        let servers = vec![
            server("github", true, Some("Issues, PRs and code search")),
            server("hidden", false, Some("should not be listed")),
        ];

        let prompt = agent_system_prompt(&skills, &servers, "");
        assert!(prompt.contains("demo-skill: Review Rust code."), "{prompt}");
        assert!(prompt.contains("read_skill"), "{prompt}");
        assert!(
            prompt.contains("github: Issues, PRs and code search"),
            "{prompt}"
        );
        assert!(!prompt.contains("hidden"), "{prompt}");
        assert!(prompt.contains("search_mcp_tools"), "{prompt}");
        assert!(prompt.contains("search_symbols"), "{prompt}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn system_prompt_guides_desktop_control_usage() {
        let prompt = agent_system_prompt(&SkillSet::default(), &[], "");
        assert!(prompt.contains("Desktop control (Windows)"));
        // Prefer background ways; only use desktop tools when the user asks or
        // implies it; prefer a specific program over the whole desktop.
        assert!(prompt.contains("Prefer background ways of completing the task"));
        assert!(prompt.contains("only use these desktop tools when the user explicitly asks"));
        assert!(prompt.contains("prefer targeting a specific program"));
        assert!(prompt.contains("Ctrl+Alt+Shift+D"));
    }

    #[test]
    fn system_prompt_appends_the_memory_block_verbatim() {
        let prompt = agent_system_prompt(&SkillSet::default(), &[], "\n\nMemory: X");
        assert!(prompt.contains("Memory: X"), "{prompt}");
        assert!(
            prompt.contains("todo_write"),
            "base prompt is kept: {prompt}"
        );
        let without = agent_system_prompt(&SkillSet::default(), &[], "");
        assert!(!without.contains("Memory: X"));
    }

    #[test]
    fn builtins_expose_memory_tools_with_the_right_permissions() {
        let registry = ide_agent::ToolRegistry::with_builtins();
        for name in ["remember", "forget", "read_note", "search_memory"] {
            assert!(registry.get(name).is_some(), "{name} is registered");
        }
        assert_eq!(registry.permission("remember"), ide_agent::Permission::Ask);
        assert_eq!(registry.permission("forget"), ide_agent::Permission::Ask);
        assert_eq!(
            registry.permission("read_note"),
            ide_agent::Permission::Allow
        );
        assert_eq!(
            registry.permission("search_memory"),
            ide_agent::Permission::Allow
        );
    }

    #[test]
    fn memory_is_enabled_by_default() {
        let prefs = ide_core::config::UiPrefs::default();
        assert!(prefs.memory);
        let json = serde_json::to_string(&prefs).unwrap();
        let back: ide_core::config::UiPrefs = serde_json::from_str(&json).unwrap();
        assert!(back.memory);
    }

    #[test]
    fn tool_permissions_override_defaults() {
        let mut registry = ide_agent::ToolRegistry::with_builtins();
        let mut config = Config::default();
        config.allowed_tools.push("write_file".into());
        apply_tool_permissions(&mut registry, &config);
        assert_eq!(
            registry.permission("write_file"),
            ide_agent::Permission::Allow,
            "always-allow lifts the default Ask"
        );

        config
            .tool_permissions
            .insert("write_file".into(), "deny".into());
        config
            .tool_permissions
            .insert("read_file".into(), "ask".into());
        apply_tool_permissions(&mut registry, &config);
        assert_eq!(
            registry.permission("write_file"),
            ide_agent::Permission::Deny,
            "explicit override wins over always-allow"
        );
        assert_eq!(registry.permission("read_file"), ide_agent::Permission::Ask);
    }

    #[test]
    fn parse_allowed_paths_splits_tool_and_prefix() {
        let entries = vec![
            "write_file:src".to_string(),
            "replace_in_file:src/lib".to_string(),
            "malformed".to_string(),
            ":noselect".to_string(),
            "write_file:".to_string(),
        ];
        let parsed = parse_allowed_paths(&entries);
        assert_eq!(
            parsed,
            vec![
                ("write_file".to_string(), "src".to_string()),
                ("replace_in_file".to_string(), "src/lib".to_string()),
            ]
        );
    }

    #[test]
    fn agent_tools_report_effective_levels() {
        let root = std::env::temp_dir().join(format!("rush-agent-tools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut core = Core::from_config_with_root(Config::default(), root.clone());

        let tools = core.agent_tools();
        let read = tools.iter().find(|tool| tool.name == "read_file").unwrap();
        assert_eq!(read.level, "allow");
        let write = tools.iter().find(|tool| tool.name == "write_file").unwrap();
        assert_eq!(write.level, "ask");
        assert!(!write.description.is_empty());

        core.config_mut()
            .tool_permissions
            .insert("write_file".into(), "deny".into());
        let write = core
            .agent_tools()
            .into_iter()
            .find(|tool| tool.name == "write_file")
            .unwrap();
        assert_eq!(write.level, "deny");
        let _ = std::fs::remove_dir_all(&root);
    }
}
