use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::ids::AccountId;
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

/// A language server the editor can launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspServerConfig {
    /// LSP language id this server handles (e.g. `rust`, `typescript`).
    pub language: String,
    /// Program to spawn (must be on `PATH`).
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_lsp_servers() -> Vec<LspServerConfig> {
    vec![
        LspServerConfig {
            language: "rust".into(),
            command: "rust-analyzer".into(),
            args: Vec::new(),
            enabled: true,
        },
        LspServerConfig {
            language: "typescript".into(),
            command: "typescript-language-server".into(),
            args: vec!["--stdio".into()],
            enabled: true,
        },
        LspServerConfig {
            language: "python".into(),
            command: "pyright-langserver".into(),
            args: vec!["--stdio".into()],
            enabled: true,
        },
        LspServerConfig {
            language: "go".into(),
            command: "gopls".into(),
            args: Vec::new(),
            enabled: true,
        },
    ]
}

fn default_true() -> bool {
    true
}

/// Normalised key for comparing two project paths. Windows paths are
/// case-insensitive and accept both separators, so `C:\Repo`, `c:/repo/` and
/// `C:\repo` share one key. Long-path (`\\?\`) prefixes are stripped. Other
/// platforms keep the path as-is (except for trailing separators).
pub(crate) fn project_path_key(path: &Path) -> String {
    let mut key = path.to_string_lossy().into_owned();
    while key.len() > 1 && (key.ends_with('/') || key.ends_with('\\')) {
        key.pop();
    }
    #[cfg(windows)]
    {
        if let Some(rest) = key.strip_prefix("\\\\?\\UNC\\") {
            key = format!("\\\\{rest}");
        } else if let Some(rest) = key.strip_prefix("\\\\?\\") {
            key = rest.to_string();
        }
        key = key.replace('/', "\\").to_ascii_lowercase();
    }
    key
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

/// Capabilities and limits for one model, either fetched from a provider
/// catalog (OpenRouter) or estimated from the model family.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    /// e.g. `text`, `image`, `audio`, `video`.
    #[serde(default)]
    pub input: Vec<String>,
    /// e.g. `text`, `image`, `audio`, `embeddings`.
    #[serde(default)]
    pub output: Vec<String>,
    #[serde(default)]
    pub tools: bool,
    #[serde(default)]
    pub reasoning: bool,
    /// USD per **input** token, when the provider catalogue reports it
    /// (OpenRouter `/pricing/prompt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_price: Option<f64>,
    /// USD per **output** token (`/pricing/completion`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_price: Option<f64>,
}

impl ModelMeta {
    /// Merge another entry's known fields over this one (used to layer exact
    /// fetched data over family estimates).
    pub fn merge(&mut self, other: &ModelMeta) {
        if other.context_tokens.is_some() {
            self.context_tokens = other.context_tokens;
        }
        if other.max_output_tokens.is_some() {
            self.max_output_tokens = other.max_output_tokens;
        }
        if !other.input.is_empty() {
            self.input = other.input.clone();
        }
        if !other.output.is_empty() {
            self.output = other.output.clone();
        }
        if other.prompt_price.is_some() {
            self.prompt_price = other.prompt_price;
        }
        if other.completion_price.is_some() {
            self.completion_price = other.completion_price;
        }
        self.tools |= other.tools;
        self.reasoning |= other.reasoning;
    }
}

/// Rough USD-per-token `(input, output)` for well-known models, used only when no
/// catalogue price is available. Deliberately approximate — the tooltip labels
/// it an estimate. Values are per **1M** tokens, divided down here.
pub fn estimated_price(model: &str) -> Option<(f64, f64)> {
    let lower = model.to_ascii_lowercase();
    let per_m = |input: f64, output: f64| Some((input / 1_000_000.0, output / 1_000_000.0));
    if lower.contains("opus") {
        per_m(15.0, 75.0)
    } else if lower.contains("sonnet") {
        per_m(3.0, 15.0)
    } else if lower.contains("haiku") {
        per_m(0.8, 4.0)
    } else if lower.contains("gpt-4o-mini") {
        per_m(0.15, 0.6)
    } else if lower.contains("gpt-4o") || lower.contains("gpt-4.1") || lower.contains("gpt-4-turbo")
    {
        per_m(2.5, 10.0)
    } else if lower.contains("gpt-3.5") {
        per_m(0.5, 1.5)
    } else if lower.contains("gemini") && lower.contains("flash") {
        per_m(0.3, 2.5)
    } else if lower.contains("gemini") {
        per_m(1.25, 5.0)
    } else if lower.contains("grok") {
        per_m(3.0, 15.0)
    } else {
        None
    }
}

/// Normalize a model id for cross-provider matching: drop the vendor prefix,
/// lowercase, keep alphanumerics only (`claude-sonnet-4.5` → `claudesonnet45`).
pub fn normalize_model(model: &str) -> String {
    let short = model.rsplit('/').next().unwrap_or(model);
    short
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Context window estimate from the model family, used when no provider
/// catalog data exists. Deliberately conservative for unknowns.
pub fn estimated_context(model: &str) -> Option<u32> {
    let lower = model.to_ascii_lowercase();
    if lower.contains("claude") {
        Some(200_000)
    } else if lower.contains("gemini") {
        Some(1_000_000)
    } else if lower.contains("grok") {
        Some(131_072)
    } else if lower.contains("deepseek")
        || lower.contains("llama")
        || lower.contains("qwen")
        || lower.contains("mixtral")
        || lower.contains("mistral")
        || lower.contains("gemma")
        || lower.contains("gpt")
        || lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
        || lower.starts_with("o5")
    {
        Some(128_000)
    } else {
        None
    }
}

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

/// Optional per-project overrides, read from `<root>/.rush/settings.json`.
///
/// A missing or corrupt file means "no overrides" (the global `UiPrefs` win).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSettings {
    /// Overrides `UiPrefs::default_mode` for this project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_mode: Option<String>,
    /// Overrides `UiPrefs::input_budget_tokens` for this project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_budget_tokens: Option<u32>,
    /// Extra workspace roots shown alongside the project folder (multi-root).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_roots: Vec<PathBuf>,
    /// Extra names (files or folders) hidden from the explorer, palette file
    /// search and find-in-files, on top of the built-in ignore list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore: Vec<String>,
}

impl ProjectSettings {
    /// `<root>/.rush/settings.json`.
    pub fn path(root: &Path) -> PathBuf {
        root.join(".rush").join("settings.json")
    }

    /// Load a project's overrides, or `None` when there is no usable file.
    pub fn load(root: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(Self::path(root)).ok()?;
        serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
    }

    /// Persist these overrides under `<root>/.rush/settings.json`.
    pub fn save(&self, root: &Path) -> Result<()> {
        let path = Self::path(root);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self)?;
        std::fs::write(path, text)?;
        Ok(())
    }

    /// The input budget to use, given the global preference as a fallback.
    pub fn effective_input_budget(&self, fallback: u32) -> u32 {
        match self.input_budget_tokens {
            Some(tokens) => tokens.max(1_000),
            // Preserve `0` = auto (derive from the model's context).
            None => fallback,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "rush-projsettings-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn ui_prefs_accessibility_defaults_and_round_trip() {
        let prefs = UiPrefs::default();
        assert!(!prefs.high_contrast);
        assert_eq!(prefs.text_scale, 1.0);
        // Old configs without the fields still deserialize (serde defaults).
        let parsed: UiPrefs = serde_json::from_str("{}").unwrap();
        assert!(!parsed.high_contrast);
        assert_eq!(parsed.text_scale, 1.0);
        // New fields round-trip.
        let mut edited = UiPrefs {
            high_contrast: true,
            text_scale: 1.25,
            open_files: vec![PathBuf::from("C:/proj/a.rs")],
            active_file: Some(PathBuf::from("C:/proj/a.rs")),
            ..UiPrefs::default()
        };
        edited.file_scroll.insert("C:/proj/a.rs".into(), 42.5);
        let json = serde_json::to_string(&edited).unwrap();
        let back: UiPrefs = serde_json::from_str(&json).unwrap();
        assert!(back.high_contrast);
        assert_eq!(back.text_scale, 1.25);
        assert_eq!(back.file_scroll.get("C:/proj/a.rs"), Some(&42.5));
        assert_eq!(back.open_files, edited.open_files);
        assert_eq!(back.active_file, edited.active_file);
    }

    #[test]
    fn context_window_resolution_and_auto_budget() {
        let mut config = Config::with_defaults();
        // Per-kind default (Anthropic 200k), global default fallback.
        assert_eq!(
            config.context_tokens("anthropic", "claude-sonnet-4-5"),
            200_000
        );
        assert_eq!(config.context_tokens("ghost", "m"), DEFAULT_CONTEXT_TOKENS);

        // Provider override, then a per-model override wins.
        config.provider_mut("anthropic").unwrap().context_tokens = Some(64_000);
        assert_eq!(config.context_tokens("anthropic", "x"), 64_000);
        config.model_context.insert("anthropic/x".into(), 32_000);
        assert_eq!(config.context_tokens("anthropic", "x"), 32_000);

        // Auto budget = context - (4096 + 5%); explicit caps are clamped.
        let auto = config.usable_input_tokens("anthropic", "x", 0);
        assert!(auto > 20_000 && auto < 32_000, "auto = {auto}");
        assert_eq!(config.usable_input_tokens("anthropic", "x", 100_000), auto);
        assert_eq!(config.usable_input_tokens("anthropic", "x", 8_000), 8_000);
    }

    #[test]
    fn model_meta_resolves_context_and_capabilities() {
        assert_eq!(
            normalize_model("anthropic/claude-sonnet-4.5"),
            "claudesonnet45"
        );
        assert_eq!(estimated_context("claude-sonnet-4-5"), Some(200_000));
        assert_eq!(estimated_context("gemini-2.5-pro"), Some(1_000_000));

        let mut config = Config::default();
        // Cross-provider metadata contributes capabilities, not the window.
        config.model_meta.insert(
            "model/claudesonnet45".into(),
            ModelMeta {
                context_tokens: Some(300_000),
                input: vec!["text".into(), "image".into()],
                ..Default::default()
            },
        );
        assert_eq!(
            config.context_tokens("openrouter", "claude-sonnet-4-5"),
            200_000
        );
        // Exact provider/model metadata does supply the window.
        config.model_meta.insert(
            "openrouter/claude-sonnet-4-5".into(),
            ModelMeta {
                context_tokens: Some(300_000),
                ..Default::default()
            },
        );
        assert_eq!(
            config.context_tokens("openrouter", "claude-sonnet-4-5"),
            300_000
        );
        // An explicit per-model override still wins.
        config
            .model_context
            .insert("openrouter/claude-sonnet-4-5".into(), 100_000);
        assert_eq!(
            config.context_tokens("openrouter", "claude-sonnet-4-5"),
            100_000
        );
    }

    #[test]
    fn model_price_prefers_catalogue_then_estimates() {
        // No data → a known family still gets a rough estimate.
        let config = Config::default();
        let (opus_in, opus_out) = estimated_price("claude-opus-4").unwrap();
        assert!((opus_in - 15e-6).abs() < 1e-12 && (opus_out - 75e-6).abs() < 1e-12);
        let (input, output) = config
            .model_price("anthropic", "claude-sonnet-4-5")
            .unwrap();
        assert!((input - 3e-6).abs() < 1e-12 && (output - 15e-6).abs() < 1e-12);
        assert_eq!(config.model_price("anthropic", "some-unknown-model"), None);

        // A catalogue entry (exact or normalized) overrides the estimate.
        let mut config = config;
        config.model_meta.insert(
            "openrouter/vendor/claude-sonnet-4.5".into(),
            ModelMeta {
                prompt_price: Some(1e-6),
                completion_price: Some(2e-6),
                ..Default::default()
            },
        );
        assert_eq!(
            config.model_price("openrouter", "vendor/claude-sonnet-4.5"),
            Some((1e-6, 2e-6))
        );
        // Normalized cross-provider match is used when there is no exact entry.
        config.model_meta.insert(
            "model/someunknownmodel".into(),
            ModelMeta {
                prompt_price: Some(4e-7),
                completion_price: Some(8e-7),
                ..Default::default()
            },
        );
        assert_eq!(
            config.model_price("anthropic", "some-unknown-model"),
            Some((4e-7, 8e-7))
        );
    }

    #[test]
    fn sanitize_drops_scratch_and_demo_projects() {
        let mut config = Config::default();
        config.projects.push(crate::project::Project::new(
            "rushd-project-1-2",
            std::env::temp_dir().join("rushd-project-1-2"),
        ));
        // `RUSH_DEMO_FULL` names its temp workspace "Aurora" — the old name-only
        // check missed these and repeated runs filled Home with duplicate rows.
        config.projects.push(crate::project::Project::new(
            "Aurora",
            std::env::temp_dir().join("rush-demo-full-1234"),
        ));
        // A stale temp project whose folder is gone.
        config.projects.push(crate::project::Project::new(
            "Old scratch",
            std::env::temp_dir().join("definitely-gone-project"),
        ));
        // The demo's fake Home-rail roots.
        config
            .projects
            .push(crate::project::Project::new("Aurora", "C:/demo/Aurora"));
        config
            .projects
            .push(crate::project::Project::new("Tide", "C:/demo/Tide"));
        // A real project survives.
        config
            .projects
            .push(crate::project::Project::new("real", "C:/real"));
        assert!(config.sanitize_projects());
        assert_eq!(config.projects.len(), 1);
        assert_eq!(config.projects[0].name, "real");
        assert!(!config.sanitize_projects());
    }

    #[test]
    fn remember_project_dedupes_path_variants() {
        let mut config = Config::default();
        let base = std::env::temp_dir().join("rush-dedupe-project");
        let first = config.remember_project(&base);
        let with_separator = std::path::PathBuf::from(format!("{}/", base.display()));
        let second = config.remember_project(&with_separator);
        assert_eq!(first, second);
        assert_eq!(config.projects.len(), 1);

        #[cfg(windows)]
        {
            let upper = base.to_string_lossy().to_uppercase();
            let third = config.remember_project(upper);
            let mixed = base.to_string_lossy().replace('\\', "/");
            let fourth = config.remember_project(mixed);
            assert_eq!(first, third);
            assert_eq!(first, fourth);
            assert_eq!(config.projects.len(), 1);
        }
    }

    #[test]
    fn inline_api_key_account_resolves() {
        let account = AccountConfig::with_key("test", "sk-123");
        assert_eq!(account.api_key.as_deref(), Some("sk-123"));
        assert!(account.api_key_env.is_none());
        assert_eq!(account.resolve_api_key().as_deref(), Some("sk-123"));
    }

    #[test]
    fn agent_setup_and_tool_permissions_round_trip() {
        let mut config = Config::default();
        config.ui.agent_setup_step = 2;
        config
            .tool_permissions
            .insert("write_file".into(), "deny".into());
        config.allowed_paths.push("write_file:src".into());
        let json = serde_json::to_string(&config).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(back.ui.agent_setup_step, 2);
        assert_eq!(
            back.tool_permissions.get("write_file").map(String::as_str),
            Some("deny")
        );
        assert_eq!(back.allowed_paths, vec!["write_file:src".to_string()]);

        // Absent fields fall back to defaults so old configs still load.
        let empty: Config = serde_json::from_str("{}").unwrap();
        assert_eq!(empty.ui.agent_setup_step, 0);
        assert!(empty.tool_permissions.is_empty());
        assert!(empty.allowed_paths.is_empty());
    }

    #[test]
    fn backfill_restores_provider_shells_and_skills_dir() {
        // A blank config (e.g. `Config::default()` persisted by an old build)
        // has no provider shells to connect to.
        let mut config = Config::default();
        assert!(config.providers.is_empty());
        assert!(config.backfill_defaults());
        assert!(config.providers.iter().any(|p| p.id == "anthropic"));
        assert!(config.providers.iter().any(|p| p.id == "openrouter"));
        assert!(!config.skills_dirs.is_empty());
        // Idempotent: a populated config is left alone.
        assert!(!config.backfill_defaults());
    }

    #[test]
    fn project_settings_round_trip() {
        let dir = temp_dir("rt");
        std::fs::create_dir_all(&dir).unwrap();
        let settings = ProjectSettings {
            default_mode: Some("plan".into()),
            input_budget_tokens: Some(32_000),
            extra_roots: vec![PathBuf::from("C:/other")],
            ignore: vec!["vendor".into(), "*.log".into()],
        };
        settings.save(&dir).unwrap();
        assert!(dir.join(".rush").join("settings.json").exists());
        let loaded = ProjectSettings::load(&dir).unwrap();
        assert_eq!(loaded, settings);
        assert_eq!(
            loaded.ignore,
            vec!["vendor".to_string(), "*.log".to_string()]
        );
        assert_eq!(loaded.effective_input_budget(48_000), 32_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_project_settings_is_none() {
        let dir = temp_dir("missing");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(ProjectSettings::load(&dir).is_none());
        assert_eq!(
            ProjectSettings::default().effective_input_budget(48_000),
            48_000
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
