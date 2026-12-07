//! Adapts MCP server tools to the agent's `Tool` trait.
//!
//! MCP tool names are namespaced as `server__tool` so two servers can expose
//! `search` without colliding, and so the model can see where a tool came from.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use ide_core::config::{McpServerConfig, McpTransportKind};
use ide_mcp::{McpClient, McpConnection, McpHttpClient, McpTool};
use ide_provider::ToolSchema;
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::tools::{Tool, ToolContext, ToolError, ToolOutput};

pub struct McpToolAdapter {
    server: String,
    tool: McpTool,
    client: Arc<Mutex<McpConnection>>,
}

impl McpToolAdapter {
    pub fn qualified_name(&self) -> String {
        format!("{}__{}", self.server, self.tool.name)
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    pub fn tool_name(&self) -> &str {
        &self.tool.name
    }
}

#[async_trait]
impl Tool for McpToolAdapter {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.qualified_name(),
            description: if self.tool.description.is_empty() {
                format!(
                    "Tool `{}` provided by MCP server `{}`.",
                    self.tool.name, self.server
                )
            } else {
                format!("[{}] {}", self.server, self.tool.description)
            },
            input_schema: self.tool.input_schema.clone(),
        }
    }

    async fn run(&self, _ctx: &ToolContext, input: Value) -> ToolOutput {
        let mut client = self.client.lock().await;
        let result = client
            .call_tool(&self.tool.name, input)
            .await
            .map_err(|err| ToolError::Failed(err.to_string()))?;

        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let text = render_content(&result);

        if is_error {
            Err(ToolError::Failed(text))
        } else {
            Ok(text)
        }
    }
}

/// Servers with more tools than this are hidden behind the discovery meta-tools
/// instead of shipping every schema on each request. Small servers keep direct
/// injection (better tool-use on weak models, one fewer round trip).
pub const MCP_DISCOVERY_THRESHOLD: usize = 12;

/// One MCP tool held in the discovery catalog.
struct McpEntry {
    qualified: String,
    server: String,
    description: String,
    input_schema: Value,
}

/// In-memory catalog of tools that were not registered directly, plus the live
/// adapters needed to call them. Rebuilt on every reconnect.
pub struct McpDiscovery {
    entries: Vec<McpEntry>,
    adapters: HashMap<String, Arc<dyn Tool>>,
}

impl McpDiscovery {
    fn search(&self, query: &str) -> Vec<&McpEntry> {
        let q = query.trim().to_lowercase();
        self.entries
            .iter()
            .filter(|entry| {
                q.is_empty()
                    || entry.qualified.to_lowercase().contains(&q)
                    || entry.server.to_lowercase().contains(&q)
                    || entry.description.to_lowercase().contains(&q)
            })
            .collect()
    }

    fn find(&self, qualified: &str) -> Option<&McpEntry> {
        self.entries
            .iter()
            .find(|entry| entry.qualified.eq_ignore_ascii_case(qualified))
    }

    fn adapter(&self, qualified: &str) -> Option<Arc<dyn Tool>> {
        self.adapters.get(qualified).cloned()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// The outcome of connecting every configured MCP server.
pub struct McpConnect {
    /// Adapters to register directly (small servers).
    pub direct: Vec<Arc<dyn Tool>>,
    /// Present when at least one server exceeded the discovery threshold.
    pub discovery: Option<Arc<McpDiscovery>>,
    pub errors: Vec<(String, String)>,
}

/// Spawn/connect every enabled MCP server, splitting their tools into the ones
/// to register directly and the ones to put behind discovery.
pub async fn connect_with_discovery(configs: &[McpServerConfig], threshold: usize) -> McpConnect {
    let mut direct: Vec<Arc<dyn Tool>> = Vec::new();
    let mut entries: Vec<McpEntry> = Vec::new();
    let mut adapters: HashMap<String, Arc<dyn Tool>> = HashMap::new();
    let mut errors: Vec<(String, String)> = Vec::new();

    for config in configs.iter().filter(|server| server.enabled) {
        let connection = match config.transport {
            McpTransportKind::Stdio => {
                if config.command.is_none() {
                    errors.push((
                        config.name.clone(),
                        "stdio server has no `command`".to_string(),
                    ));
                    continue;
                }
                McpClient::spawn(config).await.map(McpConnection::Stdio)
            }
            McpTransportKind::Http => McpHttpClient::connect(config)
                .await
                .map(McpConnection::Http),
        };

        let client = match connection {
            Ok(client) => Arc::new(Mutex::new(client)),
            Err(err) => {
                errors.push((config.name.clone(), err.to_string()));
                continue;
            }
        };

        let listed = {
            let mut guard = client.lock().await;
            guard.list_tools().await
        };

        match listed {
            Ok(list) => {
                let server_tools: Vec<Arc<dyn Tool>> = list
                    .into_iter()
                    .map(|tool| {
                        Arc::new(McpToolAdapter {
                            server: config.name.clone(),
                            tool,
                            client: client.clone(),
                        }) as Arc<dyn Tool>
                    })
                    .collect();

                if server_tools.len() > threshold {
                    for adapter in server_tools {
                        let schema = adapter.schema();
                        entries.push(McpEntry {
                            qualified: schema.name.clone(),
                            server: config.name.clone(),
                            description: schema.description.clone(),
                            input_schema: schema.input_schema,
                        });
                        adapters.insert(schema.name, adapter);
                    }
                } else {
                    direct.extend(server_tools);
                }
            }
            Err(err) => errors.push((config.name.clone(), err.to_string())),
        }
    }

    let discovery = if entries.is_empty() {
        None
    } else {
        Some(Arc::new(McpDiscovery { entries, adapters }))
    };

    McpConnect {
        direct,
        discovery,
        errors,
    }
}

/// Connect every enabled MCP server and return all adapters directly (no
/// discovery). Kept for callers that want the flat list.
pub async fn connect_servers(
    configs: &[McpServerConfig],
) -> (Vec<Arc<dyn Tool>>, Vec<(String, String)>) {
    let result = connect_with_discovery(configs, usize::MAX).await;
    (result.direct, result.errors)
}

fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    line.chars().take(140).collect()
}

fn validate_arguments(entry: &McpEntry, arguments: &Value) -> Result<(), String> {
    if !arguments.is_object() && !arguments.is_null() {
        return Err(format!(
            "`arguments` must be a JSON object for `{}`. Current schema: {}",
            entry.qualified, entry.input_schema
        ));
    }
    if let Some(required) = entry.input_schema.get("required").and_then(Value::as_array) {
        for key in required {
            if let Some(key) = key.as_str() {
                if arguments.get(key).is_none() {
                    return Err(format!(
                        "missing required argument `{key}` for `{}`. Current schema: {}",
                        entry.qualified, entry.input_schema
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Find MCP tools by name, server or description.
pub struct SearchMcpToolsTool {
    discovery: Arc<McpDiscovery>,
}

impl SearchMcpToolsTool {
    pub fn new(discovery: Arc<McpDiscovery>) -> Self {
        Self { discovery }
    }
}

#[async_trait]
impl Tool for SearchMcpToolsTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "search_mcp_tools".into(),
            description: "Search the connected MCP servers' tool catalog by name, server or \
                          description. Returns qualified names to pass to describe_mcp_tool and \
                          call_mcp_tool."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words to match against tool names, servers or descriptions." }
                },
                "required": ["query"]
            }),
        }
    }

    async fn run(&self, _ctx: &ToolContext, input: Value) -> ToolOutput {
        let query = input.get("query").and_then(Value::as_str).unwrap_or("");
        let matches = self.discovery.search(query);
        if matches.is_empty() {
            return Ok("no MCP tools matched".into());
        }
        let mut out = String::new();
        for entry in matches.iter().take(40) {
            out.push_str(&format!(
                "{} — {}\n",
                entry.qualified,
                first_line(&entry.description)
            ));
        }
        Ok(out.trim_end().to_string())
    }
}

/// Show the full input schema for one MCP tool.
pub struct DescribeMcpToolTool {
    discovery: Arc<McpDiscovery>,
}

impl DescribeMcpToolTool {
    pub fn new(discovery: Arc<McpDiscovery>) -> Self {
        Self { discovery }
    }
}

#[async_trait]
impl Tool for DescribeMcpToolTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "describe_mcp_tool".into(),
            description: "Show the full input schema for an MCP tool so you can call it with \
                          the right arguments."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tool": { "type": "string", "description": "Qualified tool name from search_mcp_tools (server__tool)." }
                },
                "required": ["tool"]
            }),
        }
    }

    async fn run(&self, _ctx: &ToolContext, input: Value) -> ToolOutput {
        let name = input.get("tool").and_then(Value::as_str).unwrap_or("");
        let Some(entry) = self.discovery.find(name) else {
            return Err(ToolError::Failed(format!(
                "unknown MCP tool `{name}`; try search_mcp_tools"
            )));
        };
        let schema =
            serde_json::to_string_pretty(&entry.input_schema).unwrap_or_else(|_| "{}".into());
        Ok(format!(
            "{}\n{}\n\nInput schema:\n{}",
            entry.qualified,
            first_line(&entry.description),
            schema
        ))
    }
}

/// Call a discovered MCP tool by qualified name.
pub struct CallMcpToolTool {
    discovery: Arc<McpDiscovery>,
}

impl CallMcpToolTool {
    pub fn new(discovery: Arc<McpDiscovery>) -> Self {
        Self { discovery }
    }
}

#[async_trait]
impl Tool for CallMcpToolTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "call_mcp_tool".into(),
            description: "Call an MCP tool by its qualified name (from search_mcp_tools). Pass \
                          `arguments` as a JSON object matching the schema from describe_mcp_tool."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tool": { "type": "string", "description": "Qualified tool name (server__tool)." },
                    "arguments": { "type": "object", "description": "Arguments matching the tool's input schema." }
                },
                "required": ["tool"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let name = input.get("tool").and_then(Value::as_str).unwrap_or("");
        let arguments = input.get("arguments").cloned().unwrap_or_else(|| json!({}));

        let Some(entry) = self.discovery.find(name) else {
            return Err(ToolError::Failed(format!(
                "unknown MCP tool `{name}`; try search_mcp_tools"
            )));
        };
        if let Err(message) = validate_arguments(entry, &arguments) {
            return Err(ToolError::Failed(message));
        }
        let Some(adapter) = self.discovery.adapter(name) else {
            return Err(ToolError::Failed(format!(
                "MCP tool `{name}` is no longer connected"
            )));
        };
        adapter.run(ctx, arguments).await
    }
}

fn render_content(result: &Value) -> String {
    let Some(items) = result.get("content").and_then(Value::as_array) else {
        return result.to_string();
    };

    let mut out = String::new();
    for item in items {
        match item.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    out.push_str(text);
                    out.push('\n');
                }
            }
            _ => {
                out.push_str(&item.to_string());
                out.push('\n');
            }
        }
    }

    let trimmed = out.trim_end();
    if trimmed.is_empty() {
        result.to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_text_blocks() {
        let value = json!({
            "content": [
                { "type": "text", "text": "a" },
                { "type": "text", "text": "b" }
            ]
        });
        assert_eq!(render_content(&value), "a\nb");
    }

    #[test]
    fn falls_back_to_raw_json() {
        let value = json!({ "foo": 1 });
        assert!(render_content(&value).contains("foo"));
    }

    use crate::tools::PermissionMode;

    struct Echo;

    #[async_trait]
    impl Tool for Echo {
        fn schema(&self) -> ToolSchema {
            ToolSchema {
                name: "srv__echo".into(),
                description: "echo back the text".into(),
                input_schema: json!({
                    "type": "object",
                    "required": ["text"],
                    "properties": { "text": { "type": "string" } }
                }),
            }
        }

        async fn run(&self, _ctx: &ToolContext, input: Value) -> ToolOutput {
            Ok(format!(
                "echo:{}",
                input.get("text").and_then(Value::as_str).unwrap_or("")
            ))
        }
    }

    fn discovery() -> Arc<McpDiscovery> {
        let adapter: Arc<dyn Tool> = Arc::new(Echo);
        let schema = adapter.schema();
        Arc::new(McpDiscovery {
            entries: vec![McpEntry {
                qualified: schema.name.clone(),
                server: "srv".into(),
                description: schema.description.clone(),
                input_schema: schema.input_schema.clone(),
            }],
            adapters: HashMap::from([(schema.name, adapter)]),
        })
    }

    fn ctx() -> ToolContext {
        ToolContext {
            root: std::env::temp_dir(),
            approvals: None,
            ledger: None,
            mode: PermissionMode::Auto,
            ..Default::default()
        }
    }

    #[test]
    fn search_matches_name_and_server() {
        let discovery = discovery();
        assert_eq!(discovery.search("echo").len(), 1);
        assert_eq!(discovery.search("srv").len(), 1);
        assert_eq!(discovery.search("nope").len(), 0);
        assert_eq!(discovery.search("").len(), 1);
    }

    #[tokio::test]
    async fn describe_returns_the_schema() {
        let tool = DescribeMcpToolTool::new(discovery());
        let out = tool
            .run(&ctx(), json!({ "tool": "srv__echo" }))
            .await
            .unwrap();
        assert!(out.contains("required"));
        assert!(out.contains("srv__echo"));
    }

    #[tokio::test]
    async fn call_rejects_a_missing_required_argument() {
        let tool = CallMcpToolTool::new(discovery());
        let err = tool
            .run(&ctx(), json!({ "tool": "srv__echo", "arguments": {} }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("missing required argument"));
    }

    #[tokio::test]
    async fn call_dispatches_to_the_adapter() {
        let tool = CallMcpToolTool::new(discovery());
        let out = tool
            .run(
                &ctx(),
                json!({ "tool": "srv__echo", "arguments": { "text": "hi" } }),
            )
            .await
            .unwrap();
        assert_eq!(out, "echo:hi");
    }

    #[tokio::test]
    async fn unknown_tool_is_a_clear_error() {
        let tool = CallMcpToolTool::new(discovery());
        let err = tool
            .run(&ctx(), json!({ "tool": "srv__nope", "arguments": {} }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("unknown MCP tool"));
    }
}
