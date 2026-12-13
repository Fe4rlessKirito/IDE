//! Drives one language server per **workspace root and language** on a
//! background thread. A workspace can have several roots (the project plus any
//! `extra_roots`); each root gets its own server, started lazily when a file
//! under it first opens, so a monorepo's `tsconfig.json` and `Cargo.toml` are
//! each served by the server rooted at their own folder. Requests are routed to
//! the server whose root owns the file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use ide_core::config::LspServerConfig;
use ide_lsp::{
    CodeAction, CompletionItem, Diagnostic, FileEdits, Location, LspClient, LspEvent, Position,
    Range, Symbol, SyncKind, TextEdit,
};

/// One range replacement, computed by the UI from the last synced text.
#[derive(Debug, Clone)]
pub struct TextChange {
    pub range: Range,
    pub text: String,
}

/// A message from the manager thread to the UI.
pub enum LspUpdate {
    Status(String),
    /// A `$/progress` update: `Some(text)` while the server works, `None` when
    /// the work-done token ends.
    Progress(Option<String>),
    Failed {
        language: String,
        message: String,
    },
    Diagnostics {
        path: PathBuf,
        items: Vec<Diagnostic>,
    },
    Hover {
        id: u64,
        text: Option<String>,
    },
    Definition {
        id: u64,
        locations: Vec<Location>,
    },
    Completion {
        id: u64,
        items: Vec<CompletionItem>,
    },
    /// A `completionItem/resolve` result: the extra documentation/detail for the
    /// item at `index` in the current completion list.
    CompletionResolved {
        id: u64,
        index: usize,
        documentation: Option<String>,
        detail: Option<String>,
    },
    SignatureHelp {
        id: u64,
        signatures: Vec<String>,
    },
    Symbols {
        id: u64,
        symbols: Vec<Symbol>,
    },
    Format {
        id: u64,
        edits: Vec<TextEdit>,
    },
    Rename {
        id: u64,
        files: Vec<FileEdits>,
    },
    References {
        id: u64,
        locations: Vec<Location>,
    },
    TypeDefinition {
        id: u64,
        locations: Vec<Location>,
    },
    Implementation {
        id: u64,
        locations: Vec<Location>,
    },
    WorkspaceSymbols {
        id: u64,
        symbols: Vec<Symbol>,
    },
    CodeActions {
        id: u64,
        actions: Vec<CodeAction>,
    },
}

enum LspCommand {
    Open {
        path: PathBuf,
        language: String,
        text: String,
    },
    Change {
        path: PathBuf,
        text: String,
        /// A range replacement when the server syncs incrementally.
        change: Option<TextChange>,
    },
    Close {
        path: PathBuf,
    },
    Hover {
        id: u64,
        path: PathBuf,
        position: Position,
    },
    Definition {
        id: u64,
        path: PathBuf,
        position: Position,
    },
    Completion {
        id: u64,
        path: PathBuf,
        position: Position,
    },
    ResolveCompletion {
        id: u64,
        index: usize,
        path: PathBuf,
        item: CompletionItem,
    },
    SignatureHelp {
        id: u64,
        path: PathBuf,
        position: Position,
    },
    Symbols {
        id: u64,
        path: PathBuf,
    },
    Format {
        id: u64,
        path: PathBuf,
    },
    Rename {
        id: u64,
        path: PathBuf,
        position: Position,
        new_name: String,
    },
    References {
        id: u64,
        path: PathBuf,
        position: Position,
    },
    TypeDefinition {
        id: u64,
        path: PathBuf,
        position: Position,
    },
    Implementation {
        id: u64,
        path: PathBuf,
        position: Position,
    },
    WorkspaceSymbols {
        id: u64,
        /// The active file, to route the query to the right server.
        path: Option<PathBuf>,
        query: String,
    },
    CodeActions {
        id: u64,
        path: PathBuf,
        range: Range,
        diagnostics: Vec<Diagnostic>,
    },
    Shutdown,
}

/// Owns the background thread and the channels to it.
pub struct LspManager {
    commands: Sender<LspCommand>,
    updates: Receiver<LspUpdate>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl LspManager {
    /// Start a manager for `roots` (the project root first, then any extra
    /// workspace roots). Servers are started lazily as files open.
    pub fn start(configs: Vec<LspServerConfig>, roots: Vec<PathBuf>) -> Self {
        let (commands, command_rx) = mpsc::channel();
        let (update_tx, updates) = mpsc::channel();
        let thread = std::thread::spawn(move || run(configs, roots, command_rx, update_tx));
        Self {
            commands,
            updates,
            thread: Some(thread),
        }
    }

    pub fn open(&self, path: &Path, language: &str, text: &str) {
        let _ = self.commands.send(LspCommand::Open {
            path: path.to_path_buf(),
            language: language.to_string(),
            text: text.to_string(),
        });
    }

    pub fn change(&self, path: &Path, text: &str, change: Option<TextChange>) {
        let _ = self.commands.send(LspCommand::Change {
            path: path.to_path_buf(),
            text: text.to_string(),
            change,
        });
    }

    pub fn close(&self, path: &Path) {
        let _ = self.commands.send(LspCommand::Close {
            path: path.to_path_buf(),
        });
    }

    pub fn hover(&self, id: u64, path: &Path, position: Position) {
        let _ = self.commands.send(LspCommand::Hover {
            id,
            path: path.to_path_buf(),
            position,
        });
    }

    pub fn definition(&self, id: u64, path: &Path, position: Position) {
        let _ = self.commands.send(LspCommand::Definition {
            id,
            path: path.to_path_buf(),
            position,
        });
    }

    pub fn completion(&self, id: u64, path: &Path, position: Position) {
        let _ = self.commands.send(LspCommand::Completion {
            id,
            path: path.to_path_buf(),
            position,
        });
    }

    /// Resolve a completion item's extra detail/documentation on demand.
    pub fn resolve_completion(&self, id: u64, index: usize, path: &Path, item: CompletionItem) {
        let _ = self.commands.send(LspCommand::ResolveCompletion {
            id,
            index,
            path: path.to_path_buf(),
            item,
        });
    }

    pub fn signature_help(&self, id: u64, path: &Path, position: Position) {
        let _ = self.commands.send(LspCommand::SignatureHelp {
            id,
            path: path.to_path_buf(),
            position,
        });
    }

    pub fn symbols(&self, id: u64, path: &Path) {
        let _ = self.commands.send(LspCommand::Symbols {
            id,
            path: path.to_path_buf(),
        });
    }

    pub fn format(&self, id: u64, path: &Path) {
        let _ = self.commands.send(LspCommand::Format {
            id,
            path: path.to_path_buf(),
        });
    }

    pub fn rename(&self, id: u64, path: &Path, position: Position, new_name: &str) {
        let _ = self.commands.send(LspCommand::Rename {
            id,
            path: path.to_path_buf(),
            position,
            new_name: new_name.to_string(),
        });
    }

    pub fn references(&self, id: u64, path: &Path, position: Position) {
        let _ = self.commands.send(LspCommand::References {
            id,
            path: path.to_path_buf(),
            position,
        });
    }

    pub fn type_definition(&self, id: u64, path: &Path, position: Position) {
        let _ = self.commands.send(LspCommand::TypeDefinition {
            id,
            path: path.to_path_buf(),
            position,
        });
    }

    pub fn implementation(&self, id: u64, path: &Path, position: Position) {
        let _ = self.commands.send(LspCommand::Implementation {
            id,
            path: path.to_path_buf(),
            position,
        });
    }

    pub fn workspace_symbols(&self, id: u64, path: Option<&Path>, query: &str) {
        let _ = self.commands.send(LspCommand::WorkspaceSymbols {
            id,
            path: path.map(Path::to_path_buf),
            query: query.to_string(),
        });
    }

    pub fn code_actions(&self, id: u64, path: &Path, range: Range, diagnostics: &[Diagnostic]) {
        let _ = self.commands.send(LspCommand::CodeActions {
            id,
            path: path.to_path_buf(),
            range,
            diagnostics: diagnostics.to_vec(),
        });
    }

    /// Drain pending updates (non-blocking).
    pub fn poll(&self) -> Vec<LspUpdate> {
        let mut out = Vec::new();
        while let Ok(update) = self.updates.try_recv() {
            out.push(update);
        }
        out
    }
}

impl Drop for LspManager {
    fn drop(&mut self) {
        let _ = self.commands.send(LspCommand::Shutdown);
        // Detach: shutdown can wait on a slow server, and the app should not
        // block closing. The thread exits on its own.
        let _ = self.thread.take();
    }
}

/// The workspace root that owns `path`: the longest configured root that is a
/// prefix of it (slash-normalised, case-insensitive on Windows), else the
/// primary (first) root. Files outside every root fall back to their own folder.
fn owning_root(roots: &[PathBuf], path: &Path) -> PathBuf {
    let target = path_key(path);
    let mut best: Option<(&PathBuf, usize)> = None;
    for root in roots {
        let key = path_key(root);
        let matches = target == key || target.starts_with(&format!("{key}/"));
        if matches && best.is_none_or(|(_, len)| key.len() > len) {
            best = Some((root, key.len()));
        }
    }
    best.map(|(root, _)| root.clone())
        .or_else(|| roots.first().cloned())
        .unwrap_or_else(|| path.parent().map(Path::to_path_buf).unwrap_or_default())
}

/// A short label for a root ("IDE", "scripts", …) used in status messages.
fn root_label(root: &Path) -> String {
    root.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| root.display().to_string())
}

/// The server that owns `path`, if it is open and has one. Routing is by the
/// file's workspace root (longest match) and the language it was opened with.
fn server_for<'a>(
    servers: &'a mut HashMap<(PathBuf, String), LspClient>,
    roots: &[PathBuf],
    documents: &HashMap<String, (PathBuf, String, String)>,
    path: &Path,
) -> Option<&'a mut LspClient> {
    let language = documents.get(&path_key(path))?.1.clone();
    let key = (owning_root(roots, path), language);
    servers.get_mut(&key)
}

/// A deterministic fallback server (lowest key) for a request with no file,
/// e.g. workspace symbols before a file is open.
fn any_server(servers: &mut HashMap<(PathBuf, String), LspClient>) -> Option<&mut LspClient> {
    servers
        .iter_mut()
        .min_by(|a, b| a.0.cmp(b.0))
        .map(|(_, client)| client)
}

/// Spawn (and register) the server for one `(root, language)` key.
async fn spawn_server(
    configs: &[LspServerConfig],
    key: &(PathBuf, String),
    servers: &mut HashMap<(PathBuf, String), LspClient>,
    updates: &Sender<LspUpdate>,
) {
    let (root, language) = key;
    let config = configs
        .iter()
        .find(|config| config.enabled && config.language.eq_ignore_ascii_case(language));
    let Some(config) = config else {
        let _ = updates.send(LspUpdate::Status(format!(
            "no language server for {language}"
        )));
        return;
    };
    match LspClient::spawn(&config.command, &config.args, &path_to_uri(root)).await {
        Ok(client) => {
            let _ = updates.send(LspUpdate::Status(format!(
                "{} ready · {}",
                config.command,
                root_label(root)
            )));
            servers.insert(key.clone(), client);
        }
        Err(err) => {
            let _ = updates.send(LspUpdate::Failed {
                language: language.clone(),
                message: err.to_string(),
            });
        }
    }
}

fn run(
    configs: Vec<LspServerConfig>,
    roots: Vec<PathBuf>,
    commands: Receiver<LspCommand>,
    updates: Sender<LspUpdate>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            let _ = updates.send(LspUpdate::Status(format!("lsp runtime: {err}")));
            return;
        }
    };
    runtime.block_on(async move {
        // One server per (workspace root, language), started lazily.
        let mut servers: HashMap<(PathBuf, String), LspClient> = HashMap::new();
        let mut versions: HashMap<String, i64> = HashMap::new();
        // Open documents, so a crashed server can be restarted and re-synced.
        let mut documents: HashMap<String, (PathBuf, String, String)> = HashMap::new();

        loop {
            // Sleeping drives the current-thread runtime so the reader task can
            // forward diagnostics even while no command is queued.
            tokio::time::sleep(Duration::from_millis(20)).await;

            let mut stop = false;
            loop {
                match commands.try_recv() {
                    Ok(LspCommand::Shutdown) => {
                        stop = true;
                        break;
                    }
                    Ok(LspCommand::Open {
                        path,
                        language,
                        text,
                    }) => {
                        let key = (owning_root(&roots, &path), language.clone());
                        if !servers.contains_key(&key) {
                            spawn_server(&configs, &key, &mut servers, &updates).await;
                        }
                        if let Some(client) = servers.get(&key) {
                            let version = bump_version(&mut versions, &path);
                            let _ = client
                                .did_open(&path_to_uri(&path), &language, version, &text)
                                .await;
                        }
                        documents.insert(path_key(&path), (path, language, text));
                    }
                    Ok(LspCommand::Change { path, text, change }) => {
                        if let Some(entry) = documents.get_mut(&path_key(&path)) {
                            entry.2 = text.clone();
                        }
                        if let Some(client) = server_for(&mut servers, &roots, &documents, &path) {
                            let version = bump_version(&mut versions, &path);
                            let uri = path_to_uri(&path);
                            match (&change, client.sync_kind()) {
                                (Some(change), SyncKind::Incremental) => {
                                    let _ = client
                                        .did_change_incremental(
                                            &uri,
                                            version,
                                            change.range,
                                            &change.text,
                                        )
                                        .await;
                                }
                                _ => {
                                    let _ = client.did_change(&uri, version, &text).await;
                                }
                            }
                        }
                    }
                    Ok(LspCommand::Close { path }) => {
                        if let Some(client) = server_for(&mut servers, &roots, &documents, &path) {
                            let _ = client.did_close(&path_to_uri(&path)).await;
                        }
                        versions.remove(&path_key(&path));
                        documents.remove(&path_key(&path));
                    }
                    Ok(LspCommand::Hover { id, path, position }) => {
                        let text = match server_for(&mut servers, &roots, &documents, &path) {
                            Some(client) => client
                                .hover(&path_to_uri(&path), position)
                                .await
                                .ok()
                                .flatten(),
                            None => None,
                        };
                        let _ = updates.send(LspUpdate::Hover { id, text });
                    }
                    Ok(LspCommand::Definition { id, path, position }) => {
                        let locations = match server_for(&mut servers, &roots, &documents, &path) {
                            Some(client) => client
                                .definition(&path_to_uri(&path), position)
                                .await
                                .unwrap_or_default(),
                            None => Vec::new(),
                        };
                        let _ = updates.send(LspUpdate::Definition { id, locations });
                    }
                    Ok(LspCommand::Completion { id, path, position }) => {
                        let items = match server_for(&mut servers, &roots, &documents, &path) {
                            Some(client) => client
                                .completion(&path_to_uri(&path), position)
                                .await
                                .unwrap_or_default(),
                            None => Vec::new(),
                        };
                        let _ = updates.send(LspUpdate::Completion { id, items });
                    }
                    Ok(LspCommand::ResolveCompletion {
                        id,
                        index,
                        path,
                        item,
                    }) => {
                        let resolved = match server_for(&mut servers, &roots, &documents, &path) {
                            Some(client) => client.resolve_completion(&item).await,
                            None => Ok(item.clone()),
                        };
                        let (documentation, detail) = match resolved {
                            Ok(resolved) => (resolved.documentation, resolved.detail),
                            Err(_) => (item.documentation.clone(), item.detail.clone()),
                        };
                        let _ = updates.send(LspUpdate::CompletionResolved {
                            id,
                            index,
                            documentation,
                            detail,
                        });
                    }
                    Ok(LspCommand::SignatureHelp { id, path, position }) => {
                        let signatures = match server_for(&mut servers, &roots, &documents, &path) {
                            Some(client) => client
                                .signature_help(&path_to_uri(&path), position)
                                .await
                                .unwrap_or_default(),
                            None => Vec::new(),
                        };
                        let _ = updates.send(LspUpdate::SignatureHelp { id, signatures });
                    }
                    Ok(LspCommand::Symbols { id, path }) => {
                        let symbols = match server_for(&mut servers, &roots, &documents, &path) {
                            Some(client) => client
                                .document_symbols(&path_to_uri(&path))
                                .await
                                .unwrap_or_default(),
                            None => Vec::new(),
                        };
                        let _ = updates.send(LspUpdate::Symbols { id, symbols });
                    }
                    Ok(LspCommand::Format { id, path }) => {
                        let edits = match server_for(&mut servers, &roots, &documents, &path) {
                            Some(client) => client
                                .formatting(&path_to_uri(&path), 4)
                                .await
                                .unwrap_or_default(),
                            None => Vec::new(),
                        };
                        let _ = updates.send(LspUpdate::Format { id, edits });
                    }
                    Ok(LspCommand::Rename {
                        id,
                        path,
                        position,
                        new_name,
                    }) => {
                        let files = match server_for(&mut servers, &roots, &documents, &path) {
                            Some(client) => client
                                .rename(&path_to_uri(&path), position, &new_name)
                                .await
                                .unwrap_or_default(),
                            None => Vec::new(),
                        };
                        let _ = updates.send(LspUpdate::Rename { id, files });
                    }
                    Ok(LspCommand::References { id, path, position }) => {
                        let locations = match server_for(&mut servers, &roots, &documents, &path) {
                            Some(client) => client
                                .references(&path_to_uri(&path), position, true)
                                .await
                                .unwrap_or_default(),
                            None => Vec::new(),
                        };
                        let _ = updates.send(LspUpdate::References { id, locations });
                    }
                    Ok(LspCommand::TypeDefinition { id, path, position }) => {
                        let locations = match server_for(&mut servers, &roots, &documents, &path) {
                            Some(client) => client
                                .type_definition(&path_to_uri(&path), position)
                                .await
                                .unwrap_or_default(),
                            None => Vec::new(),
                        };
                        let _ = updates.send(LspUpdate::TypeDefinition { id, locations });
                    }
                    Ok(LspCommand::Implementation { id, path, position }) => {
                        let locations = match server_for(&mut servers, &roots, &documents, &path) {
                            Some(client) => client
                                .implementation(&path_to_uri(&path), position)
                                .await
                                .unwrap_or_default(),
                            None => Vec::new(),
                        };
                        let _ = updates.send(LspUpdate::Implementation { id, locations });
                    }
                    Ok(LspCommand::WorkspaceSymbols { id, path, query }) => {
                        let client = match &path {
                            Some(path) => server_for(&mut servers, &roots, &documents, path),
                            None => any_server(&mut servers),
                        };
                        let symbols = match client {
                            Some(client) => {
                                client.workspace_symbols(&query).await.unwrap_or_default()
                            }
                            None => Vec::new(),
                        };
                        let _ = updates.send(LspUpdate::WorkspaceSymbols { id, symbols });
                    }
                    Ok(LspCommand::CodeActions {
                        id,
                        path,
                        range,
                        diagnostics,
                    }) => {
                        let actions = match server_for(&mut servers, &roots, &documents, &path) {
                            Some(client) => client
                                .code_actions(&path_to_uri(&path), range, &diagnostics)
                                .await
                                .unwrap_or_default(),
                            None => Vec::new(),
                        };
                        let _ = updates.send(LspUpdate::CodeActions { id, actions });
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        stop = true;
                        break;
                    }
                }
            }
            if stop {
                break;
            }

            // Drain every server's events; collect the ones that exited.
            let mut exited: Vec<(PathBuf, String)> = Vec::new();
            for (key, client) in servers.iter_mut() {
                while let Some(event) = client.try_recv() {
                    match event {
                        LspEvent::Diagnostics { uri, diagnostics } => {
                            if let Some(path) = uri_to_path(&uri) {
                                let _ = updates.send(LspUpdate::Diagnostics {
                                    path,
                                    items: diagnostics,
                                });
                            }
                        }
                        LspEvent::Log(message) => {
                            let _ = updates.send(LspUpdate::Status(message));
                        }
                        LspEvent::Progress { token: _, text } => {
                            let _ = updates
                                .send(LspUpdate::Progress((!text.is_empty()).then_some(text)));
                        }
                        LspEvent::Exited => exited.push(key.clone()),
                    }
                }
            }

            for key in exited {
                servers.remove(&key);
                let (root, language) = key;
                let _ = updates.send(LspUpdate::Status(format!(
                    "{language} server exited; restarting…"
                )));
                // Back off so a crashing server cannot spin.
                tokio::time::sleep(Duration::from_millis(300)).await;
                if let Some(config) = configs.iter().find(|config| {
                    config.enabled && config.language.eq_ignore_ascii_case(&language)
                }) {
                    match LspClient::spawn(&config.command, &config.args, &path_to_uri(&root)).await
                    {
                        Ok(client) => {
                            let _ = updates
                                .send(LspUpdate::Status(format!("{} restarted", config.command)));
                            // Re-sync every open document under this root/language.
                            for (path, doc_language, text) in documents.values() {
                                if doc_language.eq_ignore_ascii_case(&language)
                                    && owning_root(&roots, path) == root
                                {
                                    let version = bump_version(&mut versions, path);
                                    let _ = client
                                        .did_open(&path_to_uri(path), doc_language, version, text)
                                        .await;
                                }
                            }
                            servers.insert((root, language), client);
                        }
                        Err(err) => {
                            let _ = updates.send(LspUpdate::Failed {
                                language,
                                message: err.to_string(),
                            });
                        }
                    }
                }
            }
        }

        for (_, mut client) in servers.drain() {
            client.shutdown().await;
        }
    });
}

fn bump_version(versions: &mut HashMap<String, i64>, path: &Path) -> i64 {
    let entry = versions.entry(path_key(path)).or_insert(0);
    *entry += 1;
    *entry
}

/// A case-insensitive key for matching diagnostics to opened files on Windows.
pub fn path_key(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        // Work on bytes, never slicing the `&str`: a malformed sequence such as
        // `%a<multibyte>` would otherwise split a UTF-8 char and panic.
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
            if let Some(value) = hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                out.push(value);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Turn an absolute path into a `file://` URI.
pub fn path_to_uri(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    if text.starts_with('/') {
        format!("file://{text}")
    } else {
        format!("file:///{text}")
    }
}

/// Parse a `file://` URI back into a path (Windows-aware).
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let decoded = percent_decode(rest);
    // Windows: "file:///C:/a" -> "/C:/a"; drop the leading slash before the drive.
    let trimmed =
        if decoded.len() >= 3 && decoded.as_bytes()[0] == b'/' && decoded.as_bytes()[2] == b':' {
            &decoded[1..]
        } else {
            &decoded[..]
        };
    Some(PathBuf::from(
        trimmed.replace('/', std::path::MAIN_SEPARATOR_STR),
    ))
}

/// The LSP language id for a path, or `None` when we don't know the language.
pub fn language_id(path: &Path) -> Option<&'static str> {
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    Some(match ext.as_str() {
        "rs" => "rust",
        "ts" => "typescript",
        "tsx" => "typescriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        "py" | "pyi" => "python",
        "go" => "go",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => "cpp",
        "json" | "jsonc" => "json",
        "md" | "markdown" => "markdown",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_round_trips_a_windows_path() {
        let path = PathBuf::from(r"C:\Users\marko\Downloads\IDE\src\main.rs");
        let uri = path_to_uri(&path);
        assert_eq!(uri, "file:///C:/Users/marko/Downloads/IDE/src/main.rs");
        let back = uri_to_path(&uri).unwrap();
        assert_eq!(path_key(&back), path_key(&path));
    }

    #[test]
    fn decodes_percent_encoded_uris() {
        let uri = "file:///C%3A/Users/a%20b/main.rs";
        let path = uri_to_path(uri).unwrap();
        assert_eq!(path_key(&path), "c:/users/a b/main.rs");
    }

    #[test]
    fn percent_decode_tolerates_malformed_and_multibyte_input() {
        // A `%` immediately followed by a multi-byte char must not panic (it used
        // to slice the string mid-character); since `a`+first byte of `é` is not
        // valid hex, the `%` is kept verbatim.
        assert_eq!(percent_decode("%aé"), "%aé");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("%41%42"), "AB");
        assert_eq!(percent_decode(""), "");
        // A lone `%` at the very end is left as-is.
        assert_eq!(percent_decode("x%"), "x%");
        // Invalid UTF-8 from a valid-looking escape becomes the replacement char.
        assert_eq!(percent_decode("%FF"), "\u{FFFD}");
    }

    #[test]
    fn maps_extensions_to_languages() {
        assert_eq!(language_id(Path::new("a.rs")), Some("rust"));
        assert_eq!(language_id(Path::new("a.tsx")), Some("typescriptreact"));
        assert_eq!(language_id(Path::new("a.txt")), None);
    }

    #[test]
    fn owning_root_picks_the_longest_matching_root() {
        let roots = vec![
            PathBuf::from(r"C:\proj"),
            PathBuf::from(r"C:\proj\frontend"),
        ];
        // A file under the nested extra root belongs to it, not the parent.
        assert_eq!(
            owning_root(&roots, Path::new(r"C:\proj\frontend\src\app.ts")),
            PathBuf::from(r"C:\proj\frontend")
        );
        // A file under the parent belongs to the parent.
        assert_eq!(
            owning_root(&roots, Path::new(r"C:\proj\src\main.rs")),
            PathBuf::from(r"C:\proj")
        );
        // Case and separators do not matter.
        assert_eq!(
            owning_root(&roots, Path::new("c:/PROJ/Frontend/app.ts")),
            PathBuf::from(r"C:\proj\frontend")
        );
    }

    #[test]
    fn owning_root_falls_back_to_the_primary_root() {
        let roots = vec![PathBuf::from(r"C:\proj")];
        assert_eq!(
            owning_root(&roots, Path::new(r"C:\elsewhere\a.rs")),
            PathBuf::from(r"C:\proj")
        );
        // No roots at all: fall back to the file's own folder.
        assert_eq!(
            owning_root(&[], Path::new(r"C:\elsewhere\a.rs")),
            PathBuf::from(r"C:\elsewhere")
        );
    }

    #[test]
    fn routing_keys_servers_by_root_and_language() {
        // A sibling root and the project root both hosting Rust should not
        // collide: the key includes the root.
        let a = (PathBuf::from(r"C:\proj"), "rust".to_string());
        let b = (PathBuf::from(r"C:\proj\vendor"), "rust".to_string());
        assert_ne!(a, b);
    }
}
