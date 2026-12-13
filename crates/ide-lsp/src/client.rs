//! A minimal stdio LSP client: spawn, initialize, sync a document, and collect
//! diagnostics. Request/response ids are correlated so callers can await a
//! reply; server-initiated requests are answered so the server never blocks.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, Mutex};

use crate::framing;
use crate::types::{
    CodeAction, CompletionItem, Diagnostic, FileEdits, Location, Position,
    PublishDiagnosticsParams, Range, Symbol, TextEdit,
};

#[derive(Debug, Clone)]
pub enum LspEvent {
    Diagnostics {
        uri: String,
        diagnostics: Vec<Diagnostic>,
    },
    Log(String),
    /// A `$/progress` update: `text` is empty when the work-done token ended.
    Progress {
        token: String,
        text: String,
    },
    Exited,
}

/// How the server wants document changes (`textDocumentSync`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncKind {
    /// Range-based `didChange`.
    Incremental,
    /// Whole-document `didChange`.
    Full,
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
    sync_kind: SyncKind,
}

impl LspClient {
    /// Spawn `program` and perform the `initialize` / `initialized` handshake.
    /// `root_uri` should be a `file://` URI for the workspace root.
    pub async fn spawn(program: &str, args: &[String], root_uri: &str) -> Result<Self, LspError> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let stdin = child.stdin.take().expect("stdin piped");
        let stdout = child.stdout.take().expect("stdout piped");
        let stderr = child.stderr.take();
        let writer = Arc::new(Mutex::new(stdin));

        let pending: Arc<Mutex<HashMap<i64, oneshot::Sender<Value>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (tx, events) = mpsc::unbounded_channel();

        // Surface the server's stderr as log events so failures are visible.
        if let Some(stderr) = stderr {
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr);
                let mut line = String::new();
                while reader.read_line(&mut line).await.unwrap_or(0) > 0 {
                    let text = line.trim_end().to_string();
                    if !text.is_empty() {
                        let _ = tx.send(LspEvent::Log(text));
                    }
                    line.clear();
                }
            });
        }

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
                    "$/progress" => {
                        if let Some(params) = value.get("params") {
                            if let Some((token, text)) = progress_summary(params) {
                                let _ = tx.send(LspEvent::Progress { token, text });
                            }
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
            sync_kind: SyncKind::Full,
        };

        let initialized = match client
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
                            "typeDefinition": { "linkSupport": true },
                            "implementation": { "linkSupport": true },
                            "references": {},
                            "codeAction": {
                                "codeActionLiteralSupport": {
                                    "codeActionKind": { "valueSet": ["quickfix", "refactor", "source"] }
                                }
                            },
                            "completion": { "completionItem": { "snippetSupport": false, "resolveSupport": { "properties": ["documentation", "detail"] } } },
                            "signatureHelp": { "signatureInformation": { "documentationFormat": ["plaintext"] } },
                            "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
                            "rename": { "prepareSupport": false }
                        },
                        "window": { "workDoneProgress": true },
                        "workspace": { "symbol": {} }
                    }
                }),
            )
            .await
        {
            Ok(value) => value,
            Err(err) => {
                client.shutdown().await;
                return Err(err);
            }
        };
        client.sync_kind = parse_sync_kind(&initialized);
        client.notify("initialized", json!({})).await?;
        Ok(client)
    }

    /// How the server wants `didChange` (from its initialize capabilities).
    pub fn sync_kind(&self) -> SyncKind {
        self.sync_kind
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

    /// Range-based sync (`TextDocumentSyncKind::Incremental`): one replacement.
    pub async fn did_change_incremental(
        &self,
        uri: &str,
        version: i64,
        range: Range,
        text: &str,
    ) -> std::io::Result<()> {
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri, "version": version },
                "contentChanges": [ { "range": range, "text": text } ]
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

    /// Ask the server to fill in a completion item's documentation/detail
    /// (`completionItem/resolve`). Falls back to the original item on any error.
    pub async fn resolve_completion(
        &mut self,
        item: &CompletionItem,
    ) -> Result<CompletionItem, LspError> {
        let result = self
            .request("completionItem/resolve", completion_to_json(item))
            .await?;
        Ok(parse_one_completion(&result).unwrap_or_else(|| item.clone()))
    }

    /// Signature help at a position (signature labels).
    pub async fn signature_help(
        &mut self,
        uri: &str,
        position: Position,
    ) -> Result<Vec<String>, LspError> {
        let result = self
            .request(
                "textDocument/signatureHelp",
                json!({ "textDocument": { "uri": uri }, "position": position }),
            )
            .await?;
        Ok(parse_signatures(&result))
    }

    /// The document outline.
    pub async fn document_symbols(&mut self, uri: &str) -> Result<Vec<Symbol>, LspError> {
        let result = self
            .request(
                "textDocument/documentSymbol",
                json!({ "textDocument": { "uri": uri } }),
            )
            .await?;
        Ok(parse_symbols(&result))
    }

    /// Whole-document formatting edits.
    pub async fn formatting(
        &mut self,
        uri: &str,
        tab_size: u32,
    ) -> Result<Vec<TextEdit>, LspError> {
        let result = self
            .request(
                "textDocument/formatting",
                json!({
                    "textDocument": { "uri": uri },
                    "options": { "tabSize": tab_size, "insertSpaces": true }
                }),
            )
            .await?;
        Ok(parse_text_edits(&result))
    }

    /// Rename edits grouped by file.
    pub async fn rename(
        &mut self,
        uri: &str,
        position: Position,
        new_name: &str,
    ) -> Result<Vec<FileEdits>, LspError> {
        let result = self
            .request(
                "textDocument/rename",
                json!({
                    "textDocument": { "uri": uri },
                    "position": position,
                    "newName": new_name
                }),
            )
            .await?;
        Ok(parse_workspace_edit(&result))
    }

    /// All references to the symbol at a position.
    pub async fn references(
        &mut self,
        uri: &str,
        position: Position,
        include_declaration: bool,
    ) -> Result<Vec<Location>, LspError> {
        let result = self
            .request(
                "textDocument/references",
                json!({
                    "textDocument": { "uri": uri },
                    "position": position,
                    "context": { "includeDeclaration": include_declaration }
                }),
            )
            .await?;
        Ok(parse_locations(&result))
    }

    /// The type-definition location(s) for the symbol at a position.
    pub async fn type_definition(
        &mut self,
        uri: &str,
        position: Position,
    ) -> Result<Vec<Location>, LspError> {
        let result = self
            .request(
                "textDocument/typeDefinition",
                json!({ "textDocument": { "uri": uri }, "position": position }),
            )
            .await?;
        Ok(parse_locations(&result))
    }

    /// The implementation location(s) for the symbol at a position.
    pub async fn implementation(
        &mut self,
        uri: &str,
        position: Position,
    ) -> Result<Vec<Location>, LspError> {
        let result = self
            .request(
                "textDocument/implementation",
                json!({ "textDocument": { "uri": uri }, "position": position }),
            )
            .await?;
        Ok(parse_locations(&result))
    }

    /// Workspace-wide symbol search.
    pub async fn workspace_symbols(&mut self, query: &str) -> Result<Vec<Symbol>, LspError> {
        let result = self
            .request("workspace/symbol", json!({ "query": query }))
            .await?;
        Ok(parse_symbols(&result))
    }

    /// Code actions available for a range, given the diagnostics there.
    pub async fn code_actions(
        &mut self,
        uri: &str,
        range: Range,
        diagnostics: &[Diagnostic],
    ) -> Result<Vec<CodeAction>, LspError> {
        let result = self
            .request(
                "textDocument/codeAction",
                json!({
                    "textDocument": { "uri": uri },
                    "range": range,
                    "context": { "diagnostics": diagnostics }
                }),
            )
            .await?;
        Ok(parse_code_actions(&result))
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

/// Read the server's `textDocumentSync` from an initialize result.
fn parse_sync_kind(initialized: &Value) -> SyncKind {
    let sync = initialized
        .get("capabilities")
        .and_then(|caps| caps.get("textDocumentSync"));
    let change = match sync {
        Some(Value::Number(number)) => number.as_u64(),
        Some(Value::Object(object)) => object.get("change").and_then(Value::as_u64),
        _ => None,
    };
    match change {
        Some(2) => SyncKind::Incremental,
        _ => SyncKind::Full,
    }
}

/// Summarise a `$/progress` notification as `(token, text)`. `text` is empty
/// when the work-done token finished, so the caller can clear its indicator.
fn progress_summary(params: &Value) -> Option<(String, String)> {
    let token = match params.get("token")? {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    let value = params.get("value")?;
    if value.get("kind").and_then(Value::as_str) == Some("end") {
        return Some((token, String::new()));
    }
    let title = value.get("title").and_then(Value::as_str).unwrap_or("");
    let message = value.get("message").and_then(Value::as_str).unwrap_or("");
    let mut text = if !message.is_empty() {
        message.to_string()
    } else {
        title.to_string()
    };
    if let Some(percentage) = value.get("percentage").and_then(Value::as_u64) {
        text = if text.is_empty() {
            format!("{percentage}%")
        } else {
            format!("{text} {percentage}%")
        };
    }
    Some((token, text))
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
    array.iter().filter_map(parse_one_completion).collect()
}

/// One completion entry. `data` is kept for `completionItem/resolve`.
fn parse_one_completion(item: &Value) -> Option<CompletionItem> {
    let label = item.get("label")?.as_str()?.to_string();
    let insert_text = item
        .get("insertText")
        .and_then(Value::as_str)
        .unwrap_or(&label)
        .to_string();
    let detail = item
        .get("detail")
        .and_then(Value::as_str)
        .map(str::to_string);
    let documentation = documentation_text(item.get("documentation"));
    let data = item.get("data").cloned();
    Some(CompletionItem {
        label,
        insert_text,
        detail,
        documentation,
        data,
    })
}

/// Rebuild the JSON for a `completionItem/resolve` request from a parsed item:
/// the resolvable fields plus the opaque `data` the server needs to identify it.
fn completion_to_json(item: &CompletionItem) -> Value {
    let mut object = serde_json::Map::new();
    object.insert("label".into(), Value::String(item.label.clone()));
    object.insert("insertText".into(), Value::String(item.insert_text.clone()));
    if let Some(detail) = &item.detail {
        object.insert("detail".into(), Value::String(detail.clone()));
    }
    if let Some(documentation) = &item.documentation {
        object.insert("documentation".into(), Value::String(documentation.clone()));
    }
    if let Some(data) = &item.data {
        object.insert("data".into(), data.clone());
    }
    Value::Object(object)
}

/// LSP `documentation` is a string, a `{ value }` object, or a MarkupContent.
fn documentation_text(value: Option<&Value>) -> Option<String> {
    let value = value?;
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Object(object) => object
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    };
    (!text.trim().is_empty()).then_some(text)
}

fn parse_signatures(value: &Value) -> Vec<String> {
    let Some(signatures) = value.get("signatures").and_then(Value::as_array) else {
        return Vec::new();
    };
    signatures
        .iter()
        .filter_map(|signature| {
            signature
                .get("label")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect()
}

fn parse_symbols(value: &Value) -> Vec<Symbol> {
    let Some(array) = value.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in array {
        collect_symbol(item, &mut out);
    }
    out
}

fn collect_symbol(item: &Value, out: &mut Vec<Symbol>) {
    let name = item
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let kind = item.get("kind").and_then(Value::as_u64).unwrap_or(0) as u32;
    let line = item
        .get("range")
        .and_then(|range| range.get("start"))
        .and_then(|start| start.get("line"))
        .and_then(Value::as_u64)
        .or_else(|| {
            item.get("location")
                .and_then(|location| location.get("range"))
                .and_then(|range| range.get("start"))
                .and_then(|start| start.get("line"))
                .and_then(Value::as_u64)
        })
        .unwrap_or(0) as u32;
    let uri = item
        .get("location")
        .and_then(|location| location.get("uri"))
        .and_then(Value::as_str)
        .map(str::to_string);
    if !name.is_empty() {
        out.push(Symbol {
            name,
            kind,
            line,
            uri,
        });
    }
    if let Some(children) = item.get("children").and_then(Value::as_array) {
        for child in children {
            collect_symbol(child, out);
        }
    }
}

fn parse_text_edits(value: &Value) -> Vec<TextEdit> {
    let Some(array) = value.as_array() else {
        return Vec::new();
    };
    array
        .iter()
        .filter_map(|item| {
            let range: Range = serde_json::from_value(item.get("range")?.clone()).ok()?;
            let new_text = item
                .get("newText")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            Some(TextEdit { range, new_text })
        })
        .collect()
}

fn parse_workspace_edit(value: &Value) -> Vec<FileEdits> {
    let mut out = Vec::new();
    if let Some(changes) = value.get("changes").and_then(Value::as_object) {
        for (uri, edits) in changes {
            out.push(FileEdits {
                uri: uri.clone(),
                edits: parse_text_edits(edits),
            });
        }
    }
    if let Some(changes) = value.get("documentChanges").and_then(Value::as_array) {
        for change in changes {
            let Some(uri) = change
                .get("textDocument")
                .and_then(|document| document.get("uri"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let edits = change
                .get("edits")
                .map(parse_text_edits)
                .unwrap_or_default();
            out.push(FileEdits {
                uri: uri.to_string(),
                edits,
            });
        }
    }
    out
}

fn parse_code_actions(value: &Value) -> Vec<CodeAction> {
    let Some(array) = value.as_array() else {
        return Vec::new();
    };
    array
        .iter()
        .filter_map(|item| {
            let title = item.get("title")?.as_str()?.to_string();
            let files = item
                .get("edit")
                .map(parse_workspace_edit)
                .unwrap_or_default();
            Some(CodeAction { title, files })
        })
        .collect()
}

/// Apply LSP text edits to a buffer. Edits are applied back-to-front so earlier
/// offsets stay valid.
pub fn apply_text_edits(text: &str, edits: &[TextEdit]) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    let mut ordered: Vec<&TextEdit> = edits.iter().collect();
    ordered
        .sort_by_key(|edit| std::cmp::Reverse((edit.range.start.line, edit.range.start.character)));
    for edit in ordered {
        let start = char_offset(&chars, edit.range.start);
        let end = char_offset(&chars, edit.range.end);
        let end = end.clamp(start, chars.len());
        let start = start.min(chars.len());
        let replacement: Vec<char> = edit.new_text.chars().collect();
        chars.splice(start..end, replacement);
    }
    chars.into_iter().collect()
}

fn char_offset(chars: &[char], position: Position) -> usize {
    let mut index = 0;
    let mut line = 0;
    while line < position.line && index < chars.len() {
        if chars[index] == '\n' {
            line += 1;
        }
        index += 1;
    }
    // `position.character` is a UTF-16 code-unit offset, not a char count. An
    // astral char (emoji, some CJK) is two units, so counting chars would land
    // one position early for every one before the edit point. Consume chars
    // until their `len_utf16` adds up, and stop at the end of the line.
    let mut units = 0u32;
    while index < chars.len() && units < position.character {
        if chars[index] == '\n' {
            break;
        }
        units += chars[index].len_utf16() as u32;
        index += 1;
    }
    index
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

    #[test]
    fn applies_edits_with_utf16_positions_after_astral_chars() {
        // '🌍' is one char but two UTF-16 units, so 'b' sits at character 3.
        let text = "a🌍b";
        let edits = vec![TextEdit {
            range: Range {
                start: Position {
                    line: 0,
                    character: 3,
                },
                end: Position {
                    line: 0,
                    character: 4,
                },
            },
            new_text: "B".into(),
        }];
        assert_eq!(apply_text_edits(text, &edits), "a🌍B");
    }

    #[test]
    fn applies_edits_back_to_front() {
        let text = "hello world";
        let edits = vec![
            TextEdit {
                range: Range {
                    start: Position {
                        line: 0,
                        character: 0,
                    },
                    end: Position {
                        line: 0,
                        character: 5,
                    },
                },
                new_text: "hi".into(),
            },
            TextEdit {
                range: Range {
                    start: Position {
                        line: 0,
                        character: 6,
                    },
                    end: Position {
                        line: 0,
                        character: 11,
                    },
                },
                new_text: "there".into(),
            },
        ];
        assert_eq!(apply_text_edits(text, &edits), "hi there");
    }

    #[test]
    fn parses_progress_notifications() {
        assert_eq!(
            progress_summary(&serde_json::json!({
                "token": "ra",
                "value": { "kind": "begin", "title": "Indexing" }
            })),
            Some(("ra".into(), "Indexing".into()))
        );
        // report: the message wins over the title, and the percentage is appended.
        assert_eq!(
            progress_summary(&serde_json::json!({
                "token": 7,
                "value": { "kind": "report", "title": "Indexing", "message": "crates/ide-gui", "percentage": 42 }
            })),
            Some(("7".into(), "crates/ide-gui 42%".into()))
        );
        // end: an empty text clears the indicator.
        assert_eq!(
            progress_summary(&serde_json::json!({
                "token": "ra",
                "value": { "kind": "end" }
            })),
            Some(("ra".into(), String::new()))
        );
        // A notification without a value is ignored.
        assert_eq!(progress_summary(&serde_json::json!({ "token": "x" })), None);
    }

    #[test]
    fn completion_items_round_trip_through_resolve_json() {
        let raw = serde_json::json!({
            "label": "apply",
            "insertText": "apply()",
            "detail": "fn",
            "data": { "id": 7, "kind": "fn" }
        });
        let item = parse_one_completion(&raw).expect("parsed");
        assert_eq!(item.label, "apply");
        assert_eq!(item.insert_text, "apply()");
        assert_eq!(item.detail.as_deref(), Some("fn"));
        assert!(item.data.is_some(), "data is kept for resolve");
        // The resolve request echoes the label, insert text and opaque data.
        let json = completion_to_json(&item);
        assert_eq!(json.get("label").and_then(Value::as_str), Some("apply"));
        assert_eq!(
            json.get("insertText").and_then(Value::as_str),
            Some("apply()")
        );
        assert_eq!(json.pointer("/data/id").and_then(Value::as_u64), Some(7));
    }

    #[test]
    fn parses_sync_kind() {
        assert_eq!(
            parse_sync_kind(&serde_json::json!({ "capabilities": { "textDocumentSync": 2 } })),
            SyncKind::Incremental
        );
        assert_eq!(
            parse_sync_kind(
                &serde_json::json!({ "capabilities": { "textDocumentSync": { "change": 2 } } })
            ),
            SyncKind::Incremental
        );
        assert_eq!(
            parse_sync_kind(&serde_json::json!({ "capabilities": { "textDocumentSync": 1 } })),
            SyncKind::Full
        );
        assert_eq!(parse_sync_kind(&serde_json::json!({})), SyncKind::Full);
    }

    #[test]
    fn parses_signatures_symbols_and_renames() {
        let signatures = serde_json::json!({ "signatures": [ { "label": "fn f(a: i32)" } ] });
        assert_eq!(parse_signatures(&signatures), vec!["fn f(a: i32)"]);

        let symbols = serde_json::json!([
            {
                "name": "outer",
                "kind": 12,
                "range": { "start": { "line": 1, "character": 0 }, "end": { "line": 1, "character": 0 } },
                "children": [
                    { "name": "inner", "kind": 6, "range": { "start": { "line": 2, "character": 0 }, "end": { "line": 2, "character": 0 } } }
                ]
            }
        ]);
        let parsed = parse_symbols(&symbols);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "outer");
        assert_eq!(parsed[1].name, "inner");
        assert_eq!(parsed[1].line, 2);

        let rename = serde_json::json!({
            "changes": {
                "file:///a.rs": [
                    { "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 1 } }, "newText": "x" }
                ]
            }
        });
        let files = parse_workspace_edit(&rename);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].edits.len(), 1);
        assert_eq!(files[0].edits[0].new_text, "x");
    }
}
