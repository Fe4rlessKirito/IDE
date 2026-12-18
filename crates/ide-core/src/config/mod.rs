//! Config root: providers/MCP/skills/UI fields and load/save, context budget and sanitization methods.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::ids::AccountId;

mod lsp;
mod models;
mod project;

use lsp::default_lsp_servers;
pub use lsp::LspServerConfig;
pub use models::{estimated_context, estimated_price, normalize_model, ModelMeta};
use project::project_path_key;
pub use project::ProjectSettings;
#[cfg(test)]
mod tests;
use crate::project::Project;

/// Wire format a provider speaks. Everything else (OpenRouter, Groq, Ollama,
/// LM Studio, Together, DeepSeek, ...) is OpenAI-compatible.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    #[default]
    OpenAiCompatible,
    Anthropic,
}

/// How a provider's account pool picks the next credential.
///
/// Configured per provider, because the right answer differs: free/cheap tiers
/// usually want `RoundRobin` to spread rate limits, while paid tiers with prompt
/// caching want `Sticky` so the same account sees the same prompt prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RotationStrategy {
    /// Hold one healthy account for the session; rotate only on failure.
    Sticky,
    /// Cycle accounts per request.
    RoundRobin,
    /// Prefer the account that has gone longest without being used.
    LeastRecentlyUsed,
    /// Weighted random over healthy accounts (weights from each account).
    #[default]
    Weighted,
}

/// One credential set inside a provider's pool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountConfig {
    pub id: AccountId,
    pub label: String,
    /// Inline key. Prefer `api_key_env` so keys never land in the config file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Environment variable to read the key from at runtime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    /// Per-account base URL override (e.g. different regional endpoints).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Per-account default model override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Higher priority is tried first when healthy.
    #[serde(default)]
    pub priority: i32,
    /// Weight for `Weighted` rotation.
    #[serde(default = "default_weight")]
    pub weight: u32,
}

fn default_weight() -> u32 {
    1
}

impl AccountConfig {
    pub fn new(label: impl Into<String>, api_key_env: impl Into<String>) -> Self {
        Self {
            id: AccountId::new(),
            label: label.into(),
            api_key: None,
            api_key_env: Some(api_key_env.into()),
            base_url: None,
            model: None,
            priority: 0,
            weight: 1,
        }
    }

    /// An account that stores the secret inline (the in-app "paste your API
    /// key" flow) rather than reading an environment variable.
    pub fn with_key(label: impl Into<String>, api_key: impl Into<String>) -> Self {
        let mut account = Self::new(label, "");
        account.api_key = Some(api_key.into());
        account.api_key_env = None;
        account
    }

    /// Resolve the actual secret, preferring the env var over an inline value.
    pub fn resolve_api_key(&self) -> Option<String> {
        if let Some(env) = &self.api_key_env {
            if let Ok(v) = std::env::var(env) {
                if !v.is_empty() {
                    return Some(v);
                }
            }
        }
        self.api_key.clone().filter(|k| !k.is_empty())
    }
}

/// A provider plus its pool of accounts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    /// Stable id used in the UI and model refs, e.g. `anthropic`, `openrouter`.
    pub id: String,
    #[serde(default)]
    pub kind: ProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(default)]
    pub rotation: RotationStrategy,
    #[serde(default)]
    pub accounts: Vec<AccountConfig>,
    /// Context window for this provider's models (tokens), used to derive the
    /// agent's input budget. `None` falls back to a per-kind default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u32>,
}

impl ProviderConfig {
    pub fn new(id: impl Into<String>, kind: ProviderKind) -> Self {
        Self {
            id: id.into(),
            kind,
            base_url: None,
            default_model: None,
            rotation: RotationStrategy::default(),
            accounts: Vec::new(),
            context_tokens: None,
        }
    }
}

/// How to launch or reach an MCP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum McpTransportKind {
    #[default]
    Stdio,
    /// Streamable HTTP / SSE endpoint.
    Http,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub transport: McpTransportKind,
    /// For `Stdio`.
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: Vec<(String, String)>,
    /// For `Http`.
    #[serde(default)]
    pub url: Option<String>,
    /// One-line description shown to the agent (what this server is for).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    #[serde(default)]
    pub providers: Vec<ProviderConfig>,
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub skills_dirs: Vec<PathBuf>,
    #[serde(default)]
    pub mcp_servers: Vec<McpServerConfig>,
    /// `provider/model` keys the user hid from the normal model selector.
    #[serde(default)]
    pub hidden_models: Vec<String>,
    /// Tool names the user marked "always allow" (skip the approval gate).
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    /// Per-path "always allow" entries, each `<tool>:<path-prefix>` (relative to
    /// the project root). A call to that tool whose `path` argument falls under
    /// the prefix skips the approval prompt. Set by the approval dialog's
    /// "Always allow here".
    #[serde(default)]
    pub allowed_paths: Vec<String>,
    /// Per-tool permission overrides from onboarding/settings:
    /// `tool name` → `allow` / `ask` / `deny`. Applied after `allowed_tools`.
    #[serde(default)]
    pub tool_permissions: std::collections::BTreeMap<String, String>,
    /// General app preferences (theme, controls, startup).
    #[serde(default)]
    pub ui: UiPrefs,
    /// Language servers the editor may launch.
    #[serde(default = "default_lsp_servers")]
    pub lsp_servers: Vec<LspServerConfig>,
    /// Per-model context-window overrides, keyed `provider/model`.
    #[serde(default)]
    pub model_context: std::collections::HashMap<String, u32>,
    /// Fetched/estimated model metadata, keyed `provider/model` and
    /// `model/<normalized name>` (see [`normalize_model`]).
    #[serde(default)]
    pub model_meta: std::collections::BTreeMap<String, ModelMeta>,
}

/// Persisted, user-facing app preferences (the Settings → General/Appearance
/// sections). Provider/model configuration does not live here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiPrefs {
    /// Reopen the most recently used project on launch.
    #[serde(default = "default_true")]
    pub reopen_last_project: bool,
    /// Show the right-hand side panel on startup.
    #[serde(default = "default_true")]
    pub show_side_panel: bool,
    /// Default autonomy mode: `plan`, `ask` or `auto` (empty = ask).
    #[serde(default)]
    pub default_mode: String,
    /// Disable the side-panel slide animation.
    #[serde(default)]
    pub reduce_motion: bool,
    /// Maximum input tokens assembled per request. `0` = **auto** (the model's
    /// context window minus a reply reserve); a positive value caps that.
    #[serde(default = "default_input_budget")]
    pub input_budget_tokens: u32,
    /// Keybinding overrides: action id → key spec (e.g. `ctrl+p`). Missing
    /// actions use the built-in defaults.
    #[serde(default)]
    pub keybindings: std::collections::HashMap<String, String>,
    /// GitHub `owner/name` to check for updates against (empty = disabled).
    #[serde(default = "default_update_repo")]
    pub update_repo: String,
    /// High-contrast chrome (stronger borders, higher-contrast selection/text).
    #[serde(default)]
    pub high_contrast: bool,
    /// UI zoom / text scale (1.0 = default).
    #[serde(default = "default_text_scale")]
    pub text_scale: f32,
    /// Files that were open at the last quit, restored on the next launch.
    #[serde(default)]
    pub open_files: Vec<PathBuf>,
    /// The file that was active at the last quit.
    #[serde(default)]
    pub active_file: Option<PathBuf>,
    /// Per-file vertical scroll offset (keyed by file path key), restored on open.
    #[serde(default)]
    pub file_scroll: std::collections::HashMap<String, f32>,
    /// Fold older conversation turns into a searchable archive instead of
    /// dropping them (the full transcript is always kept).
    #[serde(default = "default_true")]
    pub fold_context: bool,
    /// Start folding at this % of the input budget.
    #[serde(default = "default_fold_trigger")]
    pub fold_trigger_pct: u32,
    /// Keep extra recent groups while they fit in this % of the budget.
    #[serde(default = "default_fold_target")]
    pub fold_target_pct: u32,
    /// Interaction groups always kept verbatim.
    #[serde(default = "default_keep_groups")]
    pub keep_recent_groups: u32,
    /// Keep a per-project symbol index (Rust, TypeScript/JavaScript, Python, Go)
    /// so the agent can search symbols instead of reading whole files.
    #[serde(default = "default_true")]
    pub symbol_index: bool,
    /// Durable agent memory: a committed project vault (`.rush/memory`), an
    /// app-wide preferences file and a searchable app vault.
    #[serde(default = "default_true")]
    pub memory: bool,
    /// The first-run "Agent setup" panel has been shown.
    #[serde(default)]
    pub agent_setup_seen: bool,
    /// Wizard page to resume on (0 = code map, 1 = memory, 2 = tools).
    #[serde(default)]
    pub agent_setup_step: u32,
    /// Consent to use the signed-in GitHub CLI (`gh`) and git credentials.
    #[serde(default)]
    pub github_consent: bool,
    /// The user chose "Not now"; the Diff tab offers an Allow button instead of
    /// prompting again automatically.
    #[serde(default)]
    pub github_consent_denied: bool,
    /// Saved Memory-graph node offsets, keyed by `"project|app:<slug>"`. Only
    /// the drawing is affected — notes are never rewritten.
    #[serde(default)]
    pub memory_graph: std::collections::BTreeMap<String, (f32, f32)>,
}

/// Fold when the request reaches 92% of the usable input budget.
fn default_fold_trigger() -> u32 {
    92
}

/// Aim the live window at roughly 10% of the budget (floored at the kept set).
fn default_fold_target() -> u32 {
    10
}

/// Five verbatim interaction groups is enough to keep the current task's shape.
fn default_keep_groups() -> u32 {
    5
}

/// Context window assumed when neither the provider nor a model override sets one.
pub const DEFAULT_CONTEXT_TOKENS: u32 = 128_000;

/// Tokens reserved for the model's reply before deriving the input budget.
const REPLY_RESERVE_TOKENS: u64 = 4_096;

/// Default input budget: `0` means "auto" (derive from the model's context).
fn default_input_budget() -> u32 {
    0
}

/// Default repository the in-app update check queries (editable in Settings).
fn default_update_repo() -> String {
    "Fe4rlessKirito/IDE".to_string()
}

fn default_text_scale() -> f32 {
    1.0
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            reopen_last_project: true,
            show_side_panel: true,
            default_mode: String::new(),
            reduce_motion: false,
            input_budget_tokens: default_input_budget(),
            keybindings: std::collections::HashMap::new(),
            update_repo: default_update_repo(),
            high_contrast: false,
            text_scale: default_text_scale(),
            open_files: Vec::new(),
            active_file: None,
            file_scroll: std::collections::HashMap::new(),
            fold_context: true,
            fold_trigger_pct: default_fold_trigger(),
            fold_target_pct: default_fold_target(),
            keep_recent_groups: default_keep_groups(),
            symbol_index: true,
            memory: true,
            agent_setup_seen: false,
            agent_setup_step: 0,
            github_consent: false,
            github_consent_denied: false,
            memory_graph: std::collections::BTreeMap::new(),
        }
    }
}

impl Config {
    /// Directory holding the config file and any local state.
    pub fn dir() -> PathBuf {
        // Explicit override for tests, portable installs and the daemon.
        if let Some(dir) = std::env::var_os("RUSH_CONFIG_DIR") {
            return PathBuf::from(dir);
        }
        if let Some(dir) = directories::ProjectDirs::from("dev", "rushide", "rush-ide") {
            return dir.config_dir().to_path_buf();
        }
        // Deterministic fallback, Windows-first.
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("rush-ide");
        }
        PathBuf::from(".rush-ide")
    }

    pub fn path() -> PathBuf {
        Self::dir().join("config.json")
    }

    pub fn load() -> Result<Self> {
        let path = Self::path();
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let mut config: Self = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
                // A blank/corrupted config (empty provider shells) would leave the
                // Integrations flow with nothing to connect to. Seed the defaults
                // back and persist the repaired config.
                if config.backfill_defaults() {
                    if let Err(err) = config.save() {
                        tracing::warn!(error = %err, "could not persist repaired config");
                    }
                }
                Ok(config)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let config = Self::with_defaults();
                match config.save() {
                    Ok(()) => tracing::info!(path = %path.display(), "wrote default config"),
                    Err(err) => tracing::warn!(
                        path = %path.display(),
                        error = %err,
                        "could not persist default config"
                    ),
                }
                Ok(config)
            }
            Err(e) => Err(CoreError::Io(e)),
        }
    }

    pub fn load_or_default() -> Self {
        Self::load().unwrap_or_else(|err| {
            tracing::warn!(error = %err, "failed to load config, using defaults");
            Self::with_defaults()
        })
    }

    /// Repopulate the seeded defaults that should never be empty: the provider
    /// shells (so Integrations always has something to connect) and the default
    /// skills directory. Existing entries are kept. Returns whether anything
    /// changed (so the caller can persist the repaired config).
    pub fn backfill_defaults(&mut self) -> bool {
        let mut changed = false;
        if self.providers.is_empty() {
            let defaults = Self::with_defaults();
            // Keep any account keys that were somehow preserved elsewhere by
            // only replacing the (empty) list with the shells.
            self.providers = defaults.providers;
            changed = true;
        }
        if self.skills_dirs.is_empty() {
            self.skills_dirs = vec![Self::default_skills_dir()];
            changed = true;
        }
        changed
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self)?;
        std::fs::write(path, text)?;
        Ok(())
    }

    /// Starter config: provider shells with no secrets, so the app boots and the
    /// user can add accounts in Settings.
    pub fn with_defaults() -> Self {
        let mut anthropic = ProviderConfig::new("anthropic", ProviderKind::Anthropic);
        anthropic.base_url = Some("https://api.anthropic.com".into());
        anthropic.default_model = Some("claude-sonnet-4-5".into());
        anthropic.rotation = RotationStrategy::Sticky;

        let mut openrouter = ProviderConfig::new("openrouter", ProviderKind::OpenAiCompatible);
        openrouter.base_url = Some("https://openrouter.ai/api/v1".into());
        openrouter.default_model = Some("anthropic/claude-sonnet-4.5".into());
        openrouter.rotation = RotationStrategy::RoundRobin;

        let mut ollama = ProviderConfig::new("ollama", ProviderKind::OpenAiCompatible);
        ollama.base_url = Some("http://localhost:11434/v1".into());
        ollama.default_model = Some("qwen2.5-coder:14b".into());
        ollama.rotation = RotationStrategy::Sticky;

        Self {
            providers: vec![anthropic, openrouter, ollama],
            projects: Vec::new(),
            skills_dirs: vec![Self::default_skills_dir()],
            mcp_servers: Vec::new(),
            hidden_models: Vec::new(),
            allowed_tools: Vec::new(),
            allowed_paths: Vec::new(),
            tool_permissions: std::collections::BTreeMap::new(),
            ui: UiPrefs::default(),
            lsp_servers: default_lsp_servers(),
            model_context: std::collections::HashMap::new(),
            model_meta: std::collections::BTreeMap::new(),
        }
    }

    pub fn default_skills_dir() -> PathBuf {
        Self::dir().join("skills")
    }

    pub fn provider(&self, id: &str) -> Option<&ProviderConfig> {
        self.providers.iter().find(|p| p.id == id)
    }

    pub fn provider_mut(&mut self, id: &str) -> Option<&mut ProviderConfig> {
        self.providers.iter_mut().find(|p| p.id == id)
    }

    /// Drop scratch/demo projects that older test or `RUSH_DEMO_FULL` runs
    /// persisted. Returns true when anything was removed.
    ///
    /// `RUSH_DEMO_FULL` writes its throwaway workspace to a temp directory but
    /// renames the project after the demo ("Aurora"), so the old name-based
    /// check missed repeated runs and the Home rail filled with duplicate
    /// "Aurora" rows. Any temp-rooted project that is gone, demo-named, or under
    /// a `rush-demo` root is removed; the demo's fake `C:/demo/…` rail entries
    /// go too.
    pub fn sanitize_projects(&mut self) -> bool {
        let temp = project_path_key(&std::env::temp_dir());
        let before = self.projects.len();
        self.projects.retain(|project| {
            let name = project.name.to_ascii_lowercase();
            let key = project_path_key(&project.path);
            if name.starts_with("rushd-project-") {
                return false;
            }
            // Demo/scratch workspaces under temp: removed regardless of the
            // display name (the demo root is named "Aurora").
            if key.starts_with(&temp)
                && (name.starts_with("rush-")
                    || key.contains("rush-demo")
                    || !project.path.exists())
            {
                return false;
            }
            // Fake project roots seeded by `RUSH_DEMO_FULL` for the Home rail
            // (Windows backslashes or the forward-slash form used by seeding).
            let lower = key.to_ascii_lowercase();
            !(lower.starts_with("c:\\demo\\") || lower.starts_with("c:/demo/"))
        });
        before != self.projects.len()
    }

    /// Context window (tokens) for `provider_id`/`model`: a `provider/model`
    /// override wins, then the provider's `context_tokens`, then a per-kind
    /// default.
    pub fn context_tokens(&self, provider_id: &str, model: &str) -> u32 {
        if !model.is_empty() {
            if let Some(tokens) = self.model_context.get(&format!("{provider_id}/{model}")) {
                if *tokens > 0 {
                    return *tokens;
                }
            }
            // Fetched metadata for this exact provider/model.
            if let Some(tokens) = self
                .model_meta
                .get(&format!("{provider_id}/{model}"))
                .and_then(|meta| meta.context_tokens)
            {
                if tokens > 0 {
                    return tokens;
                }
            }
            // Cross-provider metadata is used for capabilities, not windows:
            // an aggregator's limit may not apply to the direct provider.
            if let Some(tokens) = estimated_context(model) {
                return tokens;
            }
        }
        if let Some(tokens) = self.provider(provider_id).and_then(|p| p.context_tokens) {
            if tokens > 0 {
                return tokens;
            }
        }
        match self.provider(provider_id).map(|p| p.kind) {
            Some(ProviderKind::Anthropic) => 200_000,
            _ => DEFAULT_CONTEXT_TOKENS,
        }
    }

    /// Estimated `(input, output)` USD per token for a model: an exact
    /// `provider/model` catalogue entry wins, then a normalized-name match
    /// (OpenRouter list prices apply to the same model id), then a small
    /// built-in table for well-known families.
    pub fn model_price(&self, provider_id: &str, model: &str) -> Option<(f64, f64)> {
        if !model.is_empty() {
            if let Some(meta) = self.model_meta.get(&format!("{provider_id}/{model}")) {
                if let (Some(i), Some(o)) = (meta.prompt_price, meta.completion_price) {
                    return Some((i, o));
                }
            }
            if let Some(meta) = self
                .model_meta
                .get(&format!("model/{}", normalize_model(model)))
            {
                if let (Some(i), Some(o)) = (meta.prompt_price, meta.completion_price) {
                    return Some((i, o));
                }
            }
            if let Some(price) = estimated_price(model) {
                return Some(price);
            }
        }
        None
    }

    /// The agent's input budget: the model's context window minus a reply reserve
    /// (plus 5% for token-estimate error). `configured` caps it; `0` means
    /// "auto" (use the whole usable window).
    pub fn usable_input_tokens(&self, provider_id: &str, model: &str, configured: u32) -> u64 {
        let context = self.context_tokens(provider_id, model) as u64;
        let reserve = REPLY_RESERVE_TOKENS + context / 20;
        let auto = context.saturating_sub(reserve).max(4_000);
        if configured == 0 {
            auto
        } else {
            (configured as u64).min(auto)
        }
    }

    /// Whether a model is hidden from the normal model selector.
    pub fn model_hidden(&self, provider: &str, model: &str) -> bool {
        let key = format!("{provider}/{model}");
        self.hidden_models.iter().any(|k| k == &key)
    }

    /// Hide or show a model in the normal model selector.
    pub fn set_model_hidden(&mut self, provider: &str, model: &str, hidden: bool) {
        let key = format!("{provider}/{model}");
        let present = self.hidden_models.iter().any(|k| k == &key);
        match (hidden, present) {
            (true, false) => self.hidden_models.push(key),
            (false, true) => self.hidden_models.retain(|k| k != &key),
            _ => {}
        }
    }

    /// Rename a project for display (the path stays the source of truth).
    pub fn set_project_name(&mut self, id: crate::ids::ProjectId, name: &str) {
        if let Some(project) = self.projects.iter_mut().find(|p| p.id == id) {
            project.name = name.to_string();
        }
    }

    /// Remember (or refresh) a project by path without duplicating it.
    ///
    /// Paths are compared with [`project_path_key`], so on Windows the same
    /// folder opened as `C:\Repo`, `c:/repo` or with a trailing slash reuses one
    /// project row instead of adding another under a new id.
    pub fn remember_project(&mut self, path: impl AsRef<Path>) -> crate::ids::ProjectId {
        let path = path.as_ref();
        let key = project_path_key(path);
        if let Some(existing) = self
            .projects
            .iter_mut()
            .find(|project| project_path_key(&project.path) == key)
        {
            existing.touch();
            return existing.id;
        }
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let project = Project::new(name, path.to_path_buf());
        let id = project.id;
        self.projects.push(project);
        id
    }
}
