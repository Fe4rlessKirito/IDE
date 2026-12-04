//! Adapts MCP server tools to the agent's `Tool` trait.
//!
//! MCP tool names are namespaced as `server__tool` so two servers can expose
//! `search` without colliding, and so the model can see where a tool came from.

use std::sync::Arc;

use async_trait::async_trait;
use ide_core::config::{McpServerConfig, McpTransportKind};
use ide_mcp::{McpClient, McpConnection, McpHttpClient, McpTool};
use ide_provider::ToolSchema;
use serde_json::Value;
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

/// Spawn/connect every enabled MCP server and produce adapters for its tools.
///
/// Returns the adapters plus `(server, error)` pairs for servers that failed to
/// start or list tools, so the caller can surface partial success.
pub async fn connect_servers(
    configs: &[McpServerConfig],
) -> (Vec<Arc<dyn Tool>>, Vec<(String, String)>) {
    let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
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
                for tool in list {
                    tools.push(Arc::new(McpToolAdapter {
                        server: config.name.clone(),
                        tool,
                        client: client.clone(),
                    }));
                }
            }
            Err(err) => errors.push((config.name.clone(), err.to_string())),
        }
    }

    (tools, errors)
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
}
