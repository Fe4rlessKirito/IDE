//! The Core facade.
//!
//! This is the single API surface a frontend talks to. Today the GUI links it
//! in-process; a daemon would expose the same methods over a local socket, which
//! is why nothing here touches `egui`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use ide_agent::{Agent, ToolRegistry};
use ide_core::config::{AccountConfig, Config, McpServerConfig, ProviderConfig};
use ide_core::ids::{ProjectId, SessionId};
use ide_core::session::Session;
use ide_provider::{AccountPool, Credentials, ProviderRegistry, RotatingProvider};
use ide_skills::SkillSet;
use tokio::sync::Mutex;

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
}

impl Core {
    pub fn boot() -> Result<Self, CoreInitError> {
        let config = Config::load_or_default();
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

    pub fn from_config_with_root(config: Config, sessions_root: PathBuf) -> Self {
        let (registry, providers) = Self::build_providers(&config);
        let skills = SkillSet::discover(&config.skills_dirs);

        Self {
            config,
            registry,
            providers,
            skills,
            tools: Arc::new(ToolRegistry::with_builtins()),
            sessions: HashMap::new(),
            sessions_root,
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

    fn session_file(&self, project_id: ProjectId) -> PathBuf {
        self.sessions_root.join(format!("{project_id}.json"))
    }

    /// Load persisted sessions for a project (tolerant of missing/corrupt files).
    pub fn load_sessions(&mut self, project_id: ProjectId) {
        let path = self.session_file(project_id);
        let sessions = match std::fs::read_to_string(&path) {
            Ok(text) => {
                match serde_json::from_str::<Vec<Session>>(text.trim_start_matches('\u{feff}')) {
                    Ok(sessions) => sessions,
                    Err(err) => {
                        tracing::warn!(path = %path.display(), error = %err, "failed to parse sessions");
                        Vec::new()
                    }
                }
            }
            Err(_) => Vec::new(),
        };
        self.sessions.insert(project_id, sessions);
    }

    fn persist_sessions(&self, project_id: ProjectId) -> ide_core::Result<()> {
        std::fs::create_dir_all(&self.sessions_root)?;
        let sessions = self.sessions.get(&project_id).cloned().unwrap_or_default();
        let text = serde_json::to_string_pretty(&sessions)?;
        std::fs::write(self.session_file(project_id), text)?;
        Ok(())
    }

    pub fn create_session(&mut self, project_id: ProjectId, title: impl Into<String>) -> Session {
        let session = Session::new(project_id, title);
        self.sessions
            .entry(project_id)
            .or_default()
            .push(session.clone());
        if let Err(err) = self.persist_sessions(project_id) {
            tracing::warn!(error = %err, "failed to persist new session");
        }
        session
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

    /// Persist a whole session (insert or replace).
    pub fn save_session(&mut self, session: &Session) -> ide_core::Result<()> {
        let list = self.sessions.entry(session.project_id).or_default();
        match list.iter_mut().find(|existing| existing.id == session.id) {
            Some(existing) => *existing = session.clone(),
            None => list.push(session.clone()),
        }
        self.persist_sessions(session.project_id)
    }

    /// Replace a session's messages and persist it.
    pub fn save_messages(
        &mut self,
        project_id: ProjectId,
        session_id: SessionId,
        messages: Vec<ide_core::Message>,
    ) -> ide_core::Result<()> {
        {
            let list = self.sessions.entry(project_id).or_default();
            let Some(session) = list.iter_mut().find(|s| s.id == session_id) else {
                return Err(ide_core::CoreError::other("session not found"));
            };
            session.set_messages(messages);
        }
        self.persist_sessions(project_id)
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
        for name in &self.config.allowed_tools {
            registry.set_permission(name, ide_agent::Permission::Allow);
        }
        let registry = Arc::new(registry);

        let mut system = String::from(
            "You are a coding agent inside Rush IDE. Use the provided tools to inspect and edit \
             the workspace. Prefer small, verifiable changes and explain what you did. For \
             multi-step work, first record a plan with the `todo_write` tool (one step \
             in_progress at a time) and update it as you complete each step. You can hand a \
             self-contained chunk of work to a sub-agent with the `task` tool.",
        );
        if !self.skills.is_empty() {
            system.push_str("\n\nAvailable skills:\n");
            system.push_str(&self.skills.catalog());
        }

        Some(Agent::new(rotating, registry, model, root).with_system(system))
    }

    /// Number of tools currently available to agents.
    pub fn tool_count(&self) -> usize {
        self.tools.names().count()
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

#[derive(Debug, Clone)]
pub struct AccountStatus {
    pub label: String,
    pub has_key: bool,
    pub available: bool,
    pub cooldown_secs: Option<u64>,
    pub failures: u32,
}
