//! MCP over Streamable HTTP.
//!
//! Each JSON-RPC request is a POST. The server may answer with plain JSON or
//! with a short `text/event-stream`; both are handled. `Mcp-Session-Id` returned
//! by the server is echoed on subsequent requests.

use eventsource_stream::Eventsource;
use futures::StreamExt;
use ide_core::config::McpServerConfig;
use serde_json::{json, Value};

use crate::client::{McpError, McpTool};

pub struct McpHttpClient {
    name: String,
    url: String,
    session_id: Option<String>,
    http: reqwest::Client,
    next_id: u64,
    initialized: bool,
}

impl McpHttpClient {
    pub async fn connect(config: &McpServerConfig) -> Result<Self, McpError> {
        let url = config
            .url
            .clone()
            .ok_or_else(|| McpError::Protocol("http server has no `url`".into()))?;

        let mut client = Self {
            name: config.name.clone(),
            url,
            session_id: None,
            http: reqwest::Client::new(),
            next_id: 1,
            initialized: false,
        };
        client.initialize().await?;
        Ok(client)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    async fn initialize(&mut self) -> Result<(), McpError> {
        self.request(
            "initialize",
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "rush-ide", "version": env!("CARGO_PKG_VERSION") }
            }),
        )
        .await?;

        self.notify("notifications/initialized", json!({})).await?;
        self.initialized = true;
        Ok(())
    }

    pub async fn list_tools(&mut self) -> Result<Vec<McpTool>, McpError> {
        let result = self.request("tools/list", json!({})).await?;
        Ok(parse_tools(&result))
    }

    pub async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<Value, McpError> {
        self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
        .await
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<(), McpError> {
        let payload = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        let _ = self.post(payload).await?;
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

        let response = self.post(payload).await?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(McpError::Server(format!(
                "HTTP {}: {text}",
                status.as_u16()
            )));
        }

        if let Some(session) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
        {
            self.session_id = Some(session.to_string());
        }

        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        if content_type.contains("text/event-stream") {
            let mut events = response.bytes_stream().eventsource();
            while let Some(item) = events.next().await {
                let event = item.map_err(|err| McpError::Protocol(format!("{err}")))?;
                if event.data.trim().is_empty() {
                    continue;
                }
                let value: Value = serde_json::from_str(&event.data)?;
                if response_id(&value) == Some(id) {
                    return extract_result(value);
                }
            }
            Err(McpError::Protocol(
                "event stream ended without a response".into(),
            ))
        } else {
            let text = response.text().await?;
            if text.trim().is_empty() {
                return Ok(Value::Null);
            }
            let value: Value = serde_json::from_str(&text)?;
            if let Some(batch) = value.as_array() {
                for entry in batch {
                    if response_id(entry) == Some(id) {
                        return extract_result(entry.clone());
                    }
                }
                return Err(McpError::Protocol("no matching response in batch".into()));
            }
            extract_result(value)
        }
    }

    async fn post(&self, payload: Value) -> Result<reqwest::Response, McpError> {
        let mut request = self
            .http
            .post(&self.url)
            .header(
                reqwest::header::ACCEPT,
                "application/json, text/event-stream",
            )
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .json(&payload);

        if let Some(session) = &self.session_id {
            request = request.header("mcp-session-id", session);
        }

        Ok(request.send().await?)
    }
}

fn response_id(value: &Value) -> Option<u64> {
    value.get("id").and_then(Value::as_u64)
}

fn extract_result(value: Value) -> Result<Value, McpError> {
    if let Some(error) = value.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown MCP error")
            .to_string();
        return Err(McpError::Server(message));
    }
    Ok(value.get("result").cloned().unwrap_or(Value::Null))
}

fn parse_tools(result: &Value) -> Vec<McpTool> {
    result
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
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
        .collect()
}
