//! The daemon wire protocol: typed methods over the JSON transport.
//!
//! `dispatch` runs one request against a `Core`; the `CoreClient` speaks the
//! same methods from the other side of the pipe. The GUI still links `Core`
//! in-process — this is the seam that lets it move out of process, method by
//! method.

use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use ide_agent::PermissionMode;
use ide_app::Core;
use ide_core::config::Config;
use ide_core::ids::{ProjectId, SessionId};
use ide_core::message::Message;
use ide_core::project::Project;
use ide_core::session::Session;
use tokio::sync::mpsc::unbounded_channel;

use crate::transport::{Request, Response};
use crate::turns::TurnManager;

/// Method names as they appear on the wire.
pub mod method {
    pub const PING: &str = "ping";
    pub const CONFIG: &str = "config";
    pub const SET_CONFIG: &str = "set_config";
    pub const PROVIDERS: &str = "providers";
    pub const SKILLS: &str = "skills";
    pub const TOOL_COUNT: &str = "tool_count";
    pub const MODELS: &str = "models";
    pub const PROBE: &str = "probe";
    pub const ACCOUNT_STATUS: &str = "account_status";
    pub const PROJECTS: &str = "projects";
    pub const OPEN_PROJECT: &str = "open_project";
    pub const SESSIONS: &str = "sessions";
    pub const CREATE_SESSION: &str = "create_session";
    pub const SESSION: &str = "session";
    pub const SAVE_SESSION: &str = "save_session";
    pub const SAVE_MESSAGES: &str = "save_messages";
    pub const AGENT_START: &str = "agent_start";
    pub const AGENT_STATUS: &str = "agent_status";
    pub const AGENT_POLL: &str = "agent_poll";
    pub const AGENT_APPROVE: &str = "agent_approve";
    pub const AGENT_STOP: &str = "agent_stop";
}

#[derive(Debug, serde::Deserialize)]
struct PathParams {
    path: String,
}

#[derive(Debug, serde::Deserialize)]
struct SetConfigParams {
    config: Config,
}

#[derive(Debug, serde::Deserialize)]
struct ProjectParams {
    project_id: ProjectId,
}

#[derive(Debug, serde::Deserialize)]
struct ProviderParams {
    provider: String,
}

#[derive(Debug, serde::Deserialize)]
struct ProbeParams {
    provider: String,
    #[serde(default)]
    model: String,
}

#[derive(Debug, serde::Deserialize)]
struct CreateSessionParams {
    project_id: ProjectId,
    title: String,
}

#[derive(Debug, serde::Deserialize)]
struct SessionParams {
    project_id: ProjectId,
    session_id: SessionId,
}

#[derive(Debug, serde::Deserialize)]
struct SaveSessionParams {
    session: Session,
}

#[derive(Debug, serde::Deserialize)]
struct SaveMessagesParams {
    project_id: ProjectId,
    session_id: SessionId,
    messages: Vec<Message>,
}

#[derive(Debug, serde::Deserialize)]
struct AgentStartParams {
    provider: String,
    model: String,
    root: PathBuf,
    #[serde(default)]
    messages: Vec<Message>,
    /// `"plan"` / `"ask"` / `"auto"`; defaults to ask.
    #[serde(default)]
    mode: Option<String>,
    /// The chat this turn belongs to, for reattach.
    #[serde(default)]
    project_id: Option<ProjectId>,
    #[serde(default)]
    session_id: Option<SessionId>,
    /// Request input-token budget (project/global preference).
    #[serde(default)]
    input_budget: Option<u64>,
    /// Context-folding policy for old turns (defaults when omitted).
    #[serde(default)]
    fold: Option<FoldParams>,
}

/// Folding knobs sent with `agent_start` (see `ide_agent::FoldConfig`).
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct FoldParams {
    pub enabled: bool,
    pub trigger_pct: u64,
    pub target_pct: u64,
    pub keep_recent_groups: usize,
}

impl Default for FoldParams {
    fn default() -> Self {
        let config = ide_agent::FoldConfig::default();
        Self {
            enabled: config.enabled,
            trigger_pct: config.trigger_pct,
            target_pct: config.target_pct,
            keep_recent_groups: config.keep_recent_groups,
        }
    }
}

impl From<FoldParams> for ide_agent::FoldConfig {
    fn from(params: FoldParams) -> Self {
        Self {
            enabled: params.enabled,
            trigger_pct: params.trigger_pct,
            target_pct: params.target_pct,
            keep_recent_groups: params.keep_recent_groups,
        }
    }
}

#[derive(Debug, serde::Deserialize)]
struct AgentPollParams {
    #[serde(default)]
    since: usize,
}

#[derive(Debug, serde::Deserialize)]
struct AgentApproveParams {
    approve: bool,
}

/// Run one request against the core. Failures become `Response::error`, so the
/// daemon never has to abort a connection on a bad method.
pub fn dispatch(core: &mut Core, request: Request) -> Response {
    match dispatch_inner(core, &request.method, request.params) {
        Ok(result) => Response::ok(request.id, result),
        Err(err) => Response::error(request.id, err),
    }
}

fn dispatch_inner(core: &mut Core, method: &str, params: Value) -> Result<Value, String> {
    match method {
        method::PING => Ok(json!({ "pong": true })),
        method::CONFIG => to_value(core.config()),
        method::SET_CONFIG => {
            let params: SetConfigParams = parse(params)?;
            core.apply_config(params.config);
            core.save().map_err(display)?;
            Ok(Value::Null)
        }
        method::PROVIDERS => to_value(core.provider_ids()),
        method::SKILLS => to_value(
            core.skills()
                .skills()
                .iter()
                .map(|skill| skill.name.clone())
                .collect::<Vec<_>>(),
        ),
        method::TOOL_COUNT => Ok(json!(core.tool_count())),
        method::PROJECTS => to_value(&core.config().projects),
        method::OPEN_PROJECT => {
            let params: PathParams = parse(params)?;
            to_value(core.open_project(params.path))
        }
        method::SESSIONS => {
            let params: ProjectParams = parse(params)?;
            core.load_sessions(params.project_id);
            to_value(core.sessions(params.project_id))
        }
        method::CREATE_SESSION => {
            let params: CreateSessionParams = parse(params)?;
            to_value(core.create_session(params.project_id, params.title))
        }
        method::SESSION => {
            let params: SessionParams = parse(params)?;
            to_value(core.open_session(params.project_id, params.session_id))
        }
        method::SAVE_SESSION => {
            let params: SaveSessionParams = parse(params)?;
            core.save_session(&params.session).map_err(display)?;
            Ok(Value::Null)
        }
        method::SAVE_MESSAGES => {
            let params: SaveMessagesParams = parse(params)?;
            core.save_messages(params.project_id, params.session_id, params.messages)
                .map_err(display)?;
            Ok(Value::Null)
        }
        other => Err(format!("unknown method: {other}")),
    }
}

fn to_value<T: serde::Serialize>(value: T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(display)
}

fn parse<T: DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|err| format!("bad params: {err}"))
}

fn display<E: std::fmt::Display>(err: E) -> String {
    err.to_string()
}

/// A stateful daemon: one `Core` plus the active agent turn.
///
/// Stateless methods delegate to [`dispatch`]; the `agent_*` methods run a turn
/// on the runtime and buffer its events for polling.
pub struct Daemon {
    core: Core,
    turns: TurnManager,
}

impl Daemon {
    pub fn new(core: Core) -> Self {
        Self {
            core,
            turns: TurnManager::idle(),
        }
    }

    pub fn core(&self) -> &Core {
        &self.core
    }

    /// Whether an agent turn is currently running.
    pub fn turn_active(&self) -> bool {
        self.turns.active()
    }

    /// Route one request. Falls back to the stateless [`dispatch`].
    pub fn dispatch(&mut self, request: Request) -> Response {
        match request.method.as_str() {
            method::AGENT_START => self.agent_start(request),
            method::AGENT_STATUS => self.agent_status(request),
            method::AGENT_POLL => self.agent_poll(request),
            method::AGENT_APPROVE => self.agent_approve(request),
            method::AGENT_STOP => self.agent_stop(request),
            _ => dispatch(&mut self.core, request),
        }
    }

    /// Like [`Daemon::dispatch`], but supports methods that need to await (e.g.
    /// listing provider models over the network). This is what the server calls.
    pub async fn dispatch_async(&mut self, request: Request) -> Response {
        match request.method.as_str() {
            method::MODELS => self.models(request).await,
            method::PROBE => self.probe(request).await,
            method::ACCOUNT_STATUS => self.account_status(request).await,
            _ => self.dispatch(request),
        }
    }

    /// List a provider's models via its highest-priority account.
    async fn models(&mut self, request: Request) -> Response {
        let params: ProviderParams = match parse(request.params) {
            Ok(params) => params,
            Err(err) => return Response::error(request.id, err),
        };
        match self.core.list_models(&params.provider).await {
            Ok(models) => Response::ok(request.id, json!(models)),
            Err(err) => Response::error(request.id, err),
        }
    }

    /// Test connectivity to a provider (server-side, so the client never needs
    /// the API key). Returns `{ "message": "…" }` — the same human string the
    /// in-process probe produces, errors included.
    async fn probe(&mut self, request: Request) -> Response {
        let params: ProbeParams = match parse(request.params) {
            Ok(params) => params,
            Err(err) => return Response::error(request.id, err),
        };
        let Some(client) = self.core.provider_client(&params.provider) else {
            return Response::error(request.id, "unknown provider");
        };
        let Some(credentials) = self.core.probe_credentials(&params.provider) else {
            return Response::error(request.id, "no API key configured");
        };
        let message = match client.probe(&credentials, &params.model).await {
            Ok(message) => message,
            Err(err) => format!("error: {err}"),
        };
        Response::ok(request.id, json!({ "message": message }))
    }

    /// Per-account health for a provider (`Vec<AccountStatus>`).
    async fn account_status(&mut self, request: Request) -> Response {
        let params: ProviderParams = match parse(request.params) {
            Ok(params) => params,
            Err(err) => return Response::error(request.id, err),
        };
        let statuses = self.core.account_status(&params.provider).await;
        Response::ok(request.id, json!(statuses))
    }

    /// Start a turn and return immediately; the client polls `agent_poll`.
    fn agent_start(&mut self, request: Request) -> Response {
        let params: AgentStartParams = match parse(request.params) {
            Ok(params) => params,
            Err(err) => return Response::error(request.id, err),
        };
        // One turn at a time. A freshly restarted GUI attaches with
        // `agent_status`/`agent_poll` instead of starting a second one.
        if self.turns.active() {
            return Response::error(request.id, "a turn is already running");
        }
        let Some(agent) = self.core.agent(&params.provider, params.model, params.root) else {
            return Response::error(request.id, format!("unknown provider: {}", params.provider));
        };
        let agent = match params.mode.as_deref() {
            Some("plan") => agent.with_mode(PermissionMode::Plan),
            Some("auto") => agent.with_mode(PermissionMode::Auto),
            _ => agent.with_mode(PermissionMode::Ask),
        };

        let cancel = Arc::new(AtomicBool::new(false));
        let agent = agent.with_cancel(cancel.clone());
        // In Ask mode the agent blocks on an approval gate; its prompts are
        // carried to the client through the turn manager.
        let (agent, approvals) = match params.mode.as_deref() {
            Some("ask") | None => {
                let (gate, rx) = ide_agent::approval_channel();
                (
                    agent.with_mode(PermissionMode::Ask).with_approvals(gate),
                    Some(rx),
                )
            }
            _ => (agent, None),
        };
        let agent = match params.input_budget {
            Some(budget) => agent.with_input_budget(budget),
            None => agent,
        };
        let agent = match params.fold {
            Some(fold) => agent.with_folding(fold.into()),
            None => agent,
        };
        let (tx, rx) = unbounded_channel();
        let finished = Arc::new(Mutex::new(None));
        let input = params.messages.clone();
        self.turns = TurnManager::begin(
            rx,
            cancel,
            finished.clone(),
            approvals,
            params.project_id,
            params.session_id,
            input,
        );
        let messages = params.messages;
        tokio::spawn(async move {
            // Keep a sender alive so the channel only closes (marking the turn
            // done) after the result is stored — then `done` and `messages`
            // always agree.
            let outcome = agent.run(messages, Some(tx.clone())).await;
            if let Ok(mut slot) = finished.lock() {
                *slot = Some(outcome.map_err(|err| err.to_string()));
            }
            drop(tx);
        });
        Response::ok(request.id, Value::Null)
    }

    /// Report the current turn so a (re)connecting client can reattach.
    fn agent_status(&mut self, request: Request) -> Response {
        let status = self.turns.status();
        match serde_json::to_value(&status) {
            Ok(value) => Response::ok(request.id, value),
            Err(err) => Response::error(request.id, display(err)),
        }
    }

    /// Return events from the client's cursor to the end of the journal.
    fn agent_poll(&mut self, request: Request) -> Response {
        let since = parse::<AgentPollParams>(request.params)
            .map(|params| params.since)
            .unwrap_or(0);
        let poll = self.turns.poll(since);
        match serde_json::to_value(&poll) {
            Ok(value) => Response::ok(request.id, value),
            Err(err) => Response::error(request.id, display(err)),
        }
    }

    /// Answer the pending approval, letting the blocked tool proceed or fail.
    fn agent_approve(&mut self, request: Request) -> Response {
        let params: AgentApproveParams = match parse(request.params) {
            Ok(params) => params,
            Err(err) => return Response::error(request.id, err),
        };
        self.turns.approve(params.approve);
        Response::ok(request.id, Value::Null)
    }

    /// Ask the running turn to stop.
    fn agent_stop(&mut self, request: Request) -> Response {
        self.turns.stop();
        Response::ok(request.id, Value::Null)
    }
}

#[cfg(windows)]
pub use client::CoreClient;

#[cfg(windows)]
mod client {
    use super::{
        method, Config, FoldParams, Project, ProjectId, Request, Session, SessionId, Value,
    };
    use ide_app::AccountStatus;

    /// A typed client for the daemon protocol over a named pipe.
    pub struct CoreClient {
        pipe: crate::transport::windows::Client,
        next_id: u64,
    }

    impl CoreClient {
        /// Connect to the daemon, retrying while it creates its pipe instance.
        pub async fn connect(name: &str) -> std::io::Result<Self> {
            Ok(Self {
                pipe: crate::transport::windows::Client::connect(name).await?,
                next_id: 1,
            })
        }

        /// Connect once with no retry (a fast "is a daemon already serving?").
        pub async fn connect_once(name: &str) -> std::io::Result<Self> {
            Ok(Self {
                pipe: crate::transport::windows::Client::connect_once(name)?,
                next_id: 1,
            })
        }

        /// Send one method and return the raw result, or the daemon's error.
        pub async fn raw(&mut self, method: &str, params: Value) -> Result<Value, String> {
            let id = self.next_id;
            self.next_id += 1;
            let response = self
                .pipe
                .call(&Request {
                    id,
                    method: method.to_string(),
                    params,
                })
                .await
                .map_err(|err| err.to_string())?;
            match response.error {
                Some(err) => Err(err),
                None => Ok(response.result),
            }
        }

        async fn get<T: serde::de::DeserializeOwned>(
            &mut self,
            method: &str,
            params: Value,
        ) -> Result<T, String> {
            let value = self.raw(method, params).await?;
            serde_json::from_value(value).map_err(|err| format!("bad result: {err}"))
        }

        pub async fn config(&mut self) -> Result<Config, String> {
            self.get(method::CONFIG, Value::Null).await
        }

        /// Replace the daemon's config (rebuilding providers) and persist it.
        pub async fn set_config(&mut self, config: &Config) -> Result<(), String> {
            self.raw(method::SET_CONFIG, serde_json::json!({ "config": config }))
                .await
                .map(|_| ())
        }

        pub async fn provider_ids(&mut self) -> Result<Vec<String>, String> {
            self.get(method::PROVIDERS, Value::Null).await
        }

        pub async fn skills(&mut self) -> Result<Vec<String>, String> {
            self.get(method::SKILLS, Value::Null).await
        }

        pub async fn tool_count(&mut self) -> Result<usize, String> {
            self.get(method::TOOL_COUNT, Value::Null).await
        }

        /// List a provider's models (proxied through the daemon's own accounts).
        pub async fn list_models(&mut self, provider: &str) -> Result<Vec<String>, String> {
            self.get(method::MODELS, serde_json::json!({ "provider": provider }))
                .await
        }

        /// Test connectivity to a provider server-side; returns the human status
        /// string (the API key never leaves the daemon).
        pub async fn probe(&mut self, provider: &str, model: &str) -> Result<String, String> {
            let value = self
                .raw(
                    method::PROBE,
                    serde_json::json!({ "provider": provider, "model": model }),
                )
                .await?;
            Ok(value
                .get("message")
                .and_then(|message| message.as_str())
                .unwrap_or_default()
                .to_owned())
        }

        /// Per-account health for a provider.
        pub async fn account_status(
            &mut self,
            provider: &str,
        ) -> Result<Vec<AccountStatus>, String> {
            self.get(
                method::ACCOUNT_STATUS,
                serde_json::json!({ "provider": provider }),
            )
            .await
        }

        pub async fn projects(&mut self) -> Result<Vec<Project>, String> {
            self.get(method::PROJECTS, Value::Null).await
        }

        pub async fn open_project(&mut self, path: &str) -> Result<ProjectId, String> {
            self.get(method::OPEN_PROJECT, serde_json::json!({ "path": path }))
                .await
        }

        pub async fn sessions(&mut self, project_id: ProjectId) -> Result<Vec<Session>, String> {
            self.get(
                method::SESSIONS,
                serde_json::json!({ "project_id": project_id }),
            )
            .await
        }

        /// One session **with its full message history** (the list is metadata-only).
        pub async fn session(
            &mut self,
            project_id: ProjectId,
            session_id: SessionId,
        ) -> Result<Option<Session>, String> {
            self.get(
                method::SESSION,
                serde_json::json!({ "project_id": project_id, "session_id": session_id }),
            )
            .await
        }

        pub async fn create_session(
            &mut self,
            project_id: ProjectId,
            title: &str,
        ) -> Result<Session, String> {
            self.get(
                method::CREATE_SESSION,
                serde_json::json!({ "project_id": project_id, "title": title }),
            )
            .await
        }

        /// Replace a session's messages and persist it.
        pub async fn save_messages(
            &mut self,
            project_id: ProjectId,
            session_id: SessionId,
            messages: &[ide_core::message::Message],
        ) -> Result<(), String> {
            self.raw(
                method::SAVE_MESSAGES,
                serde_json::json!({
                    "project_id": project_id,
                    "session_id": session_id,
                    "messages": messages,
                }),
            )
            .await
            .map(|_| ())
        }

        /// Start an agent turn. Returns once it is running; poll for events.
        #[allow(clippy::too_many_arguments)]
        pub async fn agent_start(
            &mut self,
            provider: &str,
            model: &str,
            root: &str,
            messages: &[ide_core::message::Message],
            mode: Option<&str>,
            project_id: Option<ProjectId>,
            session_id: Option<SessionId>,
            input_budget: Option<u64>,
            fold: Option<FoldParams>,
        ) -> Result<(), String> {
            self.raw(
                method::AGENT_START,
                serde_json::json!({
                    "provider": provider,
                    "model": model,
                    "root": root,
                    "messages": messages,
                    "mode": mode,
                    "project_id": project_id,
                    "session_id": session_id,
                    "input_budget": input_budget,
                    "fold": fold,
                }),
            )
            .await
            .map(|_| ())
        }

        /// Report the current turn (for reattach).
        pub async fn agent_status(&mut self) -> Result<crate::turns::TurnStatus, String> {
            self.get(method::AGENT_STATUS, Value::Null).await
        }

        /// Return events from `since` to the end of the turn journal.
        pub async fn agent_poll(&mut self, since: usize) -> Result<crate::turns::TurnPoll, String> {
            self.get(method::AGENT_POLL, serde_json::json!({ "since": since }))
                .await
        }

        /// Answer the pending approval, letting the blocked tool proceed.
        pub async fn agent_approve(&mut self, approve: bool) -> Result<(), String> {
            self.raw(
                method::AGENT_APPROVE,
                serde_json::json!({ "approve": approve }),
            )
            .await
            .map(|_| ())
        }

        /// Ask the running turn to stop.
        pub async fn agent_stop(&mut self) -> Result<(), String> {
            self.raw(method::AGENT_STOP, Value::Null).await.map(|_| ())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_params_round_trip_and_defaults() {
        let default = FoldParams::default();
        let config: ide_agent::FoldConfig = default.into();
        assert_eq!(config.trigger_pct, 92);
        assert_eq!(config.target_pct, 10);
        assert_eq!(config.keep_recent_groups, 5);

        let custom = FoldParams {
            enabled: false,
            trigger_pct: 85,
            target_pct: 20,
            keep_recent_groups: 8,
        };
        let wire = serde_json::to_value(custom).unwrap();
        let back: FoldParams = serde_json::from_value(wire).unwrap();
        let config: ide_agent::FoldConfig = back.into();
        assert!(!config.enabled);
        assert_eq!(
            (
                config.trigger_pct,
                config.target_pct,
                config.keep_recent_groups
            ),
            (85, 20, 8)
        );
    }

    fn core() -> Core {
        let root = std::env::temp_dir().join(format!(
            "rushd-proto-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        Core::from_config_with_root(Config::default(), root)
    }

    #[test]
    fn ping_and_unknown_methods() {
        let mut core = core();
        let pong = dispatch(
            &mut core,
            Request {
                id: 1,
                method: method::PING.into(),
                params: Value::Null,
            },
        );
        assert_eq!(pong.result["pong"], true);

        let bad = dispatch(
            &mut core,
            Request {
                id: 2,
                method: "nope".into(),
                params: Value::Null,
            },
        );
        assert!(bad.error.unwrap().contains("unknown method"));
    }

    #[tokio::test]
    async fn models_method_reports_errors_without_network() {
        let mut daemon = Daemon::new(core());
        // Unknown provider is a clean error.
        let response = daemon
            .dispatch_async(Request {
                id: 1,
                method: method::MODELS.into(),
                params: serde_json::json!({ "provider": "ghost" }),
            })
            .await;
        assert!(response.error.is_some(), "unknown provider must error");
        // Bad params are a clean error, not a panic.
        let response = daemon
            .dispatch_async(Request {
                id: 2,
                method: method::MODELS.into(),
                params: serde_json::json!({}),
            })
            .await;
        assert!(response.error.is_some(), "missing provider must error");
    }

    #[tokio::test]
    async fn probe_and_account_status_report_cleanly() {
        let mut daemon = Daemon::new(core());
        // Probe: unknown provider is a clean error.
        let response = daemon
            .dispatch_async(Request {
                id: 1,
                method: method::PROBE.into(),
                params: serde_json::json!({ "provider": "ghost", "model": "m" }),
            })
            .await;
        assert!(response.error.is_some(), "unknown provider must error");
        // Account status: unknown provider is an empty list, not an error.
        let response = daemon
            .dispatch_async(Request {
                id: 2,
                method: method::ACCOUNT_STATUS.into(),
                params: serde_json::json!({ "provider": "ghost" }),
            })
            .await;
        assert!(response.error.is_none());
        assert_eq!(response.result, serde_json::json!([]));
    }

    #[test]
    fn projects_round_trip_through_dispatch() {
        let mut core = core();
        let response = dispatch(
            &mut core,
            Request {
                id: 3,
                method: method::OPEN_PROJECT.into(),
                params: json!({ "path": std::env::temp_dir().display().to_string() }),
            },
        );
        let id: ProjectId = serde_json::from_value(response.result).unwrap();

        let response = dispatch(
            &mut core,
            Request {
                id: 4,
                method: method::CREATE_SESSION.into(),
                params: json!({ "project_id": id, "title": "hi" }),
            },
        );
        let session: Session = serde_json::from_value(response.result).unwrap();
        assert_eq!(session.title, "hi");
    }

    #[test]
    fn agent_poll_when_idle_is_done() {
        let mut daemon = Daemon::new(core());
        let response = daemon.dispatch(Request {
            id: 5,
            method: method::AGENT_POLL.into(),
            params: Value::Null,
        });
        assert!(response.error.is_none());
        assert_eq!(response.result["done"], true);
        assert_eq!(response.result["events"].as_array().unwrap().len(), 0);
        assert!(!daemon.turn_active());
    }

    #[test]
    fn agent_start_rejects_an_unknown_provider() {
        let mut daemon = Daemon::new(core());
        let response = daemon.dispatch(Request {
            id: 6,
            method: method::AGENT_START.into(),
            params: json!({
                "provider": "ghost",
                "model": "x",
                "root": std::env::temp_dir().display().to_string(),
                "messages": [],
            }),
        });
        assert!(response.error.unwrap().contains("unknown provider"));
    }
}

#[cfg(all(test, windows))]
mod pipe_tests {
    use super::*;
    use crate::transport::windows::Server;

    fn unique_pipe(tag: &str) -> String {
        format!(
            r"\\.\pipe\rushd-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )
    }

    fn unique_dir(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "rushd-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[tokio::test]
    async fn client_drives_a_core_over_a_pipe() {
        let name = unique_pipe("core");
        let server_name = name.clone();
        let sessions_root = unique_dir("sessions");
        let project_dir = unique_dir("project");
        std::fs::create_dir_all(&project_dir).unwrap();

        let ((), ()) = tokio::join!(
            async move {
                let mut core = Core::from_config_with_root(Config::default(), sessions_root);
                let mut server = Server::accept(&server_name).await.expect("accept");
                server
                    .serve(|request| {
                        let response = dispatch(&mut core, request);
                        async move { response }
                    })
                    .await
                    .expect("serve");
            },
            async move {
                let mut client = CoreClient::connect(&name).await.expect("connect");
                assert!(client.provider_ids().await.expect("providers").is_empty());
                assert!(client.tool_count().await.expect("tools") > 0);
                let id = client
                    .open_project(&project_dir.display().to_string())
                    .await
                    .expect("open");
                let created = client.create_session(id, "hello").await.expect("create");
                assert_eq!(created.title, "hello");
                client
                    .save_messages(id, created.id, &[Message::user("hi there")])
                    .await
                    .expect("save");
                let sessions = client.sessions(id).await.expect("sessions");
                assert_eq!(sessions.len(), 1);
                assert_eq!(sessions[0].title, "hello");
                // The list is metadata-only; fetch the full session for messages.
                let full = client
                    .session(id, sessions[0].id)
                    .await
                    .expect("session")
                    .expect("exists");
                assert_eq!(full.messages.len(), 1);
                // Pushing a config replaces the daemon's and persists it.
                let mut config = client.config().await.expect("config");
                config.ui.reduce_motion = true;
                client.set_config(&config).await.expect("set_config");
                let config = client.config().await.expect("config");
                assert!(config.ui.reduce_motion);
            },
        );
    }

    #[tokio::test]
    async fn agent_turn_control_over_a_pipe() {
        let name = unique_pipe("agent");
        let server_name = name.clone();
        let sessions_root = unique_dir("agent-sessions");

        let ((), ()) = tokio::join!(
            async move {
                let core = Core::from_config_with_root(Config::default(), sessions_root);
                let daemon = std::sync::Arc::new(tokio::sync::Mutex::new(Daemon::new(core)));
                let mut server = Server::accept(&server_name).await.expect("accept");
                server
                    .serve(move |request| {
                        let daemon = daemon.clone();
                        async move { daemon.lock().await.dispatch_async(request).await }
                    })
                    .await
                    .expect("serve");
            },
            async move {
                let mut client = CoreClient::connect(&name).await.expect("connect");
                // No turn running: a poll is immediately done and empty.
                let poll = client.agent_poll(0).await.expect("poll");
                assert!(poll.done);
                assert!(poll.events.is_empty());
                let status = client.agent_status().await.expect("status");
                assert!(!status.active);
                // Starting against an unknown provider is a clean error.
                assert!(client
                    .agent_start("ghost", "m", ".", &[], None, None, None, None, None)
                    .await
                    .is_err());
                assert!(client.agent_stop().await.is_ok());
                // Answering an approval when nothing is pending is a no-op.
                assert!(client.agent_approve(true).await.is_ok());
                // The async `models` method is reachable over the pipe too: an
                // unknown provider is a clean error, not a disconnect.
                assert!(client.list_models("ghost").await.is_err());
                // Same for `probe` (server-side, key never leaves the daemon)…
                assert!(client.probe("ghost", "m").await.is_err());
                // …and `account_status` returns an empty list for one.
                assert!(client.account_status("ghost").await.unwrap().is_empty());
            },
        );
    }
}
