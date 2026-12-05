//! A minimal stdio LSP client: spawn, initialize, sync a document, and collect
//! diagnostics. Request/response ids are correlated so callers can await a
//! reply; server-initiated requests are answered so the server never blocks.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, Mutex};

use crate::framing;
use crate::types::{
    CompletionItem, Diagnostic, Location, Position, PublishDiagnosticsParams, Range,
};

#[derive(Debug, Clone)]
pub enum LspEvent {
    Diagnostics {
        uri: String,
        diagnostics: Vec<Diagnostic>,
    },
    Log(String),
    Exited,
}

#[derive(Debug, thiserror::Error)]
pub enum LspError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("language server error: {0}")]
    Server(String),
    #[error("language server closed")]
    Closed,
    #[error("language server timed out")]
    Timeout,
}

/// A running language server.
pub struct LspClient {
    writer: Arc<Mutex<ChildStdin>>,
    child: Child,
    next_id: i64,
    pending: Arc<Mutex<HashMap<i64, oneshot::Sender<Value>>>>,
    events: mpsc::UnboundedReceiver<LspEvent>,
    reader: tokio::task::JoinHandle<()>,
}

impl LspClient {
    /// Spawn `program` and perform the `initialize` / `initialized` handshake.
    /// `root_uri` should be a `file://` URI for the workspace root.
    pub async fn spawn(program: &str, args: &[String], root_uri: &str) -> Result<Self, LspError> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let stdin = child.stdin.take().expect("stdin piped");
        let stdout = child.stdout.take().expect("stdout piped");
        let writer = Arc::new(Mutex::new(stdin));

        let pending: Arc<Mutex<HashMap<i64, oneshot::Sender<Value>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (tx, events) = mpsc::unbounded_channel();

        let reader_writer = writer.clone();
        let reader_pending = pending.clone();
        let reader = tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            loop {
                let body = match framing::read_message(&mut reader).await {
                    Ok(Some(body)) => body,
                    _ => {
                        let _ = tx.send(LspEvent::Exited);
                        break;
                    }
                };
                let Ok(value) = serde_json::from_str::<Value>(&body) else {
                    continue;
                };
                let id = value.get("id").and_then(Value::as_i64);
                let method = value.get("method").and_then(Value::as_str).unwrap_or("");

                if method.is_empty() {
                    // Response to one of our requests.
                    if let Some(id) = id {
                        if let Some(sender) = reader_pending.lock().await.remove(&id) {
                            let _ = sender.send(value);
                        }
                    }
                    continue;
                }

                match method {
                    "textDocument/publishDiagnostics" => {
                        if let Some(params) = value.get("params") {
                            if let Ok(parsed) =
                                serde_json::from_value::<PublishDiagnosticsParams>(params.clone())
                            {
                                let _ = tx.send(LspEvent::Diagnostics {
                                    uri: parsed.uri,
                                    diagnostics: parsed.diagnostics,
                                });
                            }
                        }
                    }
                    "window/logMessage" | "window/showMessage" => {
                        if let Some(message) = value
                            .get("params")
                            .and_then(|params| params.get("message"))
                            .and_then(Value::as_str)
                        {
                            let _ = tx.send(LspEvent::Log(message.to_string()));
                        }
                    }
                    _ => {}
                }

                // A server->client request has an id; answer with null so the
                // server does not stall waiting on us.
                if let Some(id) = id {
                    let reply = json!({ "jsonrpc": "2.0", "id": id, "result": Value::Null });
                    let mut guard = reader_writer.lock().await;
                    let _ = guard.write_all(&framing::encode(&reply.to_string())).await;
                    let _ = guard.flush().await;
                }
            }
        });

        let mut client = Self {
            writer,
            child,
            next_id: 1,
            pending,
            events,
            reader,
        };

        let initialized = client
            .request(
                "initialize",
                json!({
                    "processId": std::process::id(),
                    "clientInfo": { "name": "Rush IDE" },
                    "rootUri": root_uri,
                    "capabilities": {
                        "textDocument": {
                            "publishDiagnostics": { "relatedInformation": false },
                            "hover": { "contentFormat": ["plaintext"] },
                            "definition": { "linkSupport": true },
                            "completion": { "completionItem": { "snippetSupport": false } }
                        }
                    }
                }),
            )
            .await;
        if let Err(err) = initialized {
            client.shutdown().await;
            return Err(err);
        }
        client.notify("initialized", json!({})).await?;
        Ok(client)
    }

    async fn send(&self, value: Value) -> std::io::Result<()> {
        let body = value.to_string();
        let mut guard = self.writer.lock().await;
        guard.write_all(&framing::encode(&body)).await?;
        guard.flush().await
    }

    pub async fn notify(&self, method: &str, params: Value) -> std::io::Result<()> {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }))
            .await
    }

    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, LspError> {
        let id = self.next_id;
        self.next_id += 1;
        let (sender, receiver) = oneshot::channel();
        self.pending.lock().await.insert(id, sender);
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?;

        match tokio::time::timeout(Duration::from_secs(15), receiver).await {
            Ok(Ok(value)) => {
                if let Some(error) = value.get("error") {
                    Err(LspError::Server(error.to_string()))
                } else {
                    Ok(value.get("result").cloned().unwrap_or(Value::Null))
                }
            }
            Ok(Err(_)) => Err(LspError::Closed),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(LspError::Timeout)
            }
        }
    }

    pub async fn did_open(
        &self,
        uri: &str,
        language_id: &str,
        version: i64,
        text: &str,
    ) -> std::io::Result<()> {
        self.notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": uri,
                    "languageId": language_id,
                    "version": version,
                    "text": text
                }
            }),
        )
        .await
    }

    /// Full-document sync (`TextDocumentSyncKind::Full`).
    pub async fn did_change(&self, uri: &str, version: i64, text: &str) -> std::io::Result<()> {
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri, "version": version },
                "contentChanges": [ { "text": text } ]
            }),
        )
        .await
    }

    pub async fn did_close(&self, uri: &str) -> std::io::Result<()> {
        self.notify(
            "textDocument/didClose",
            json!({ "textDocument": { "uri": uri } }),
        )
        .await
    }

    /// Hover text at a position, if the server has any.
    pub async fn hover(
        &mut self,
        uri: &str,
        position: Position,
    ) -> Result<Option<String>, LspError> {
        let result = self
            .request(
                "textDocument/hover",
                json!({ "textDocument": { "uri": uri }, "position": position }),
            )
            .await?;
        Ok(hover_text(&result))
    }

    /// Definition location(s) for the symbol at a position.
    pub async fn definition(
        &mut self,
        uri: &str,
        position: Position,
    ) -> Result<Vec<Location>, LspError> {
        let result = self
            .request(
                "textDocument/definition",
                json!({ "textDocument": { "uri": uri }, "position": position }),
            )
            .await?;
        Ok(parse_locations(&result))
    }

    /// Completion candidates at a position.
    pub async fn completion(
        &mut self,
        uri: &str,
        position: Position,
    ) -> Result<Vec<CompletionItem>, LspError> {
        let result = self
            .request(
                "textDocument/completion",
                json!({ "textDocument": { "uri": uri }, "position": position }),
            )
            .await?;
        Ok(parse_completions(&result))
    }

    /// Non-blocking poll of the event stream (diagnostics, logs, exit).
    pub fn try_recv(&mut self) -> Option<LspEvent> {
        self.events.try_recv().ok()
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    pub async fn shutdown(&mut self) {
        let _ = self.request("shutdown", Value::Null).await;
        let _ = self.notify("exit", Value::Null).await;
        self.reader.abort();
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        self.reader.abort();
        let _ = self.child.start_kill();
    }
}

fn hover_text(value: &Value) -> Option<String> {
    let contents = value.get("contents")?;
    let text = match contents {
        Value::String(text) => text.clone(),
        Value::Object(object) => object
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::String(text) => text.clone(),
                Value::Object(object) => object
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                _ => String::new(),
            })
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return None,
    };
    (!text.trim().is_empty()).then_some(text)
}

fn parse_locations(value: &Value) -> Vec<Location> {
    let items: Vec<&Value> = match value {
        Value::Array(items) => items.iter().collect(),
        Value::Object(_) => vec![value],
        _ => return Vec::new(),
    };
    items
        .iter()
        .filter_map(|item| {
            // `Location` uses uri/range; `LocationLink` uses targetUri/targetRange.
            let uri = item
                .get("uri")
                .or_else(|| item.get("targetUri"))?
                .as_str()?
                .to_string();
            let raw = item
                .get("range")
                .or_else(|| item.get("targetSelectionRange"))
                .or_else(|| item.get("targetRange"))?;
            let range: Range = serde_json::from_value(raw.clone()).ok()?;
            Some(Location { uri, range })
        })
        .collect()
}

fn parse_completions(value: &Value) -> Vec<CompletionItem> {
    let items = value.get("items").unwrap_or(value);
    let Some(array) = items.as_array() else {
        return Vec::new();
    };
    array
        .iter()
        .filter_map(|item| {
            let label = item.get("label")?.as_str()?.to_string();
            let insert_text = item
                .get("insertText")
                .and_then(Value::as_str)
                .unwrap_or(&label)
                .to_string();
            Some(CompletionItem { label, insert_text })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn spawning_a_missing_program_fails_fast() {
        let result =
            LspClient::spawn("definitely-not-a-real-lsp-binary-rush", &[], "file:///tmp").await;
        assert!(result.is_err(), "a missing server should error, not hang");
    }
}
