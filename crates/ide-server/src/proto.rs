//! The daemon wire protocol: typed methods over the JSON transport.
//!
//! `dispatch` runs one request against a `Core`; the `CoreClient` speaks the
//! same methods from the other side of the pipe. The GUI still links `Core`
//! in-process — this is the seam that lets it move out of process, method by
//! method.

use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use ide_app::Core;
use ide_core::config::Config;
use ide_core::ids::{ProjectId, SessionId};
use ide_core::project::Project;
use ide_core::session::Session;

use crate::transport::{Request, Response};

/// Method names as they appear on the wire.
pub mod method {
    pub const PING: &str = "ping";
    pub const CONFIG: &str = "config";
    pub const PROVIDERS: &str = "providers";
    pub const SKILLS: &str = "skills";
    pub const TOOL_COUNT: &str = "tool_count";
    pub const PROJECTS: &str = "projects";
    pub const OPEN_PROJECT: &str = "open_project";
    pub const SESSIONS: &str = "sessions";
    pub const CREATE_SESSION: &str = "create_session";
    pub const SESSION: &str = "session";
    pub const SAVE_SESSION: &str = "save_session";
}

#[derive(Debug, serde::Deserialize)]
struct PathParams {
    path: String,
}

#[derive(Debug, serde::Deserialize)]
struct ProjectParams {
    project_id: ProjectId,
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
            to_value(core.session(params.project_id, params.session_id))
        }
        method::SAVE_SESSION => {
            let params: SaveSessionParams = parse(params)?;
            core.save_session(&params.session).map_err(display)?;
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

#[cfg(windows)]
pub use client::CoreClient;

#[cfg(windows)]
mod client {
    use super::{method, Config, Project, ProjectId, Request, Session, Value};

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

        pub async fn provider_ids(&mut self) -> Result<Vec<String>, String> {
            self.get(method::PROVIDERS, Value::Null).await
        }

        pub async fn skills(&mut self) -> Result<Vec<String>, String> {
            self.get(method::SKILLS, Value::Null).await
        }

        pub async fn tool_count(&mut self) -> Result<usize, String> {
            self.get(method::TOOL_COUNT, Value::Null).await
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                    .serve(|request| dispatch(&mut core, request))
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
                let sessions = client.sessions(id).await.expect("sessions");
                assert_eq!(sessions.len(), 1);
                assert_eq!(sessions[0].title, "hello");
            },
        );
    }
}
