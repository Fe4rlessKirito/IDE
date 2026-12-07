use std::process::Stdio;

use ide_core::config::McpServerConfig;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

#[derive(Debug, thiserror::Error)]
pub enum McpError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("server error: {0}")]
    Server(String),
    #[error("serde error: {0}")]
    Serde(#[from] serde_json::Error),
}

#[derive(Debug, Clone)]
pub struct McpTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// A connected MCP server over stdio.
///
/// Requests are sequential for now (one `&mut self` call at a time). A real
/// multiplexer would run a reader task and route responses by id; the protocol
/// surface here is already shaped so that swap is contained.
pub struct McpClient {
    name: String,
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    initialized: bool,
}

impl McpClient {
    /// Spawn and initialize a stdio MCP server.
    pub async fn spawn(config: &McpServerConfig) -> Result<Self, McpError> {
        let command = config
            .command
            .clone()
            .ok_or_else(|| McpError::Protocol("stdio server has no `command`".into()))?;

        let (program, prefix) = resolve_program(&command);
        let mut cmd = Command::new(&program);
        cmd.args(&prefix);
        cmd.args(&config.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        for (key, value) in &config.env {
            cmd.env(key, value);
        }

        let mut child = cmd.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| McpError::Protocol("failed to capture stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| McpError::Protocol("failed to capture stdout".into()))?;

        let mut client = Self {
            name: config.name.clone(),
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
            initialized: false,
        };
        client.initialize().await?;
        Ok(client)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    async fn initialize(&mut self) -> Result<(), McpError> {
        let result = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": { "name": "rush-ide", "version": env!("CARGO_PKG_VERSION") }
                }),
            )
            .await?;
        tracing::debug!(server = %self.name, result = %result, "mcp initialized");

        self.notify("notifications/initialized", json!({})).await?;
        self.initialized = true;
        Ok(())
    }

    pub async fn list_tools(&mut self) -> Result<Vec<McpTool>, McpError> {
        let result = self.request("tools/list", json!({})).await?;
        let tools = result
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(tools
            .into_iter()
            .map(|tool| McpTool {
                name: tool
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                description: tool
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                input_schema: tool
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object" })),
            })
            .collect())
    }

    pub async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<Value, McpError> {
        self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
        .await
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<(), McpError> {
        let payload = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        let mut line = serde_json::to_string(&payload)?;
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).await?;
        self.stdin.flush().await?;
        Ok(())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, McpError> {
        let id = self.next_id;
        self.next_id += 1;

        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let mut line = serde_json::to_string(&payload)?;
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).await?;
        self.stdin.flush().await?;

        loop {
            let mut response = String::new();
            let read = self.stdout.read_line(&mut response).await?;
            if read == 0 {
                return Err(McpError::Protocol(format!(
                    "server `{}` closed the stream",
                    self.name
                )));
            }
            let response = response.trim();
            if response.is_empty() {
                continue;
            }
            let value: Value = serde_json::from_str(response)?;

            // Ignore notifications and responses to other ids.
            match value.get("id").and_then(Value::as_u64) {
                Some(response_id) if response_id == id => {
                    if let Some(error) = value.get("error") {
                        let message = error
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown MCP error")
                            .to_string();
                        return Err(McpError::Server(message));
                    }
                    return Ok(value.get("result").cloned().unwrap_or(Value::Null));
                }
                _ => continue,
            }
        }
    }

    /// Terminate the child process.
    pub async fn shutdown(mut self) {
        let _ = self.child.kill().await;
    }
}

/// A connected MCP server over either transport.
#[allow(clippy::large_enum_variant)]
pub enum McpConnection {
    Stdio(McpClient),
    Http(crate::http::McpHttpClient),
}

impl McpConnection {
    pub async fn list_tools(&mut self) -> Result<Vec<McpTool>, McpError> {
        match self {
            McpConnection::Stdio(client) => client.list_tools().await,
            McpConnection::Http(client) => client.list_tools().await,
        }
    }

    pub async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<Value, McpError> {
        match self {
            McpConnection::Stdio(client) => client.call_tool(name, arguments).await,
            McpConnection::Http(client) => client.call_tool(name, arguments).await,
        }
    }
}

/// Resolve the configured command for `Command::new`.
///
/// On Windows a bare name is only searched with `.exe` appended, so `npx`
/// (a `.cmd` shim) would fail. Search `PATH` for `.exe` / `.cmd` / `.bat` and
/// run batch shims through `cmd /C`. Everywhere else the command is unchanged.
fn resolve_program(command: &str) -> (String, Vec<String>) {
    #[cfg(windows)]
    {
        let has_sep = command.contains('\\') || command.contains('/');
        let has_ext = std::path::Path::new(command)
            .extension()
            .map(|ext| !ext.is_empty())
            .unwrap_or(false);
        let lower = command.to_lowercase();
        if !has_sep && !has_ext {
            if let Some(path) = search_path(command) {
                if is_batch(&path.to_string_lossy()) {
                    return (
                        "cmd".to_string(),
                        vec!["/C".to_string(), path.to_string_lossy().to_string()],
                    );
                }
                return (path.to_string_lossy().to_string(), Vec::new());
            }
            return (command.to_string(), Vec::new());
        }
        if is_batch(&lower) {
            return (
                "cmd".to_string(),
                vec!["/C".to_string(), command.to_string()],
            );
        }
    }
    (command.to_string(), Vec::new())
}

#[cfg(windows)]
fn is_batch(command: &str) -> bool {
    let lower = command.to_lowercase();
    lower.ends_with(".cmd") || lower.ends_with(".bat")
}

/// Find an executable on `PATH`, preferring `.exe` over `.cmd`/`.bat`.
#[cfg(windows)]
fn search_path(name: &str) -> Option<std::path::PathBuf> {
    let paths = std::env::var_os("PATH")?;
    let mut batch = None;
    for dir in std::env::split_paths(&paths) {
        let exe = dir.join(format!("{name}.exe"));
        if exe.is_file() {
            return Some(exe);
        }
        for ext in ["cmd", "bat"] {
            let candidate = dir.join(format!("{name}.{ext}"));
            if candidate.is_file() && batch.is_none() {
                batch = Some(candidate);
            }
        }
    }
    batch
}

#[cfg(test)]
mod tests {
    use super::resolve_program;

    #[test]
    fn batch_shims_run_through_cmd() {
        let (program, args) = resolve_program("C:/tools/npx.cmd");
        if cfg!(windows) {
            assert_eq!(program, "cmd");
            assert_eq!(args, vec!["/C", "C:/tools/npx.cmd"]);
        } else {
            assert_eq!(program, "C:/tools/npx.cmd");
            assert!(args.is_empty());
        }
    }

    #[test]
    fn plain_commands_are_untouched() {
        let (program, args) = resolve_program("node");
        assert!(!program.is_empty());
        assert!(args.is_empty());
    }
}
