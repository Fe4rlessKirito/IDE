//! Minimal Language Server Protocol client.
//!
//! JSON-RPC 2.0 over a child process's stdio, with `Content-Length` framing.
//! This is the transport/plumbing foundation: spawn a server, initialize it,
//! sync one document, and receive `textDocument/publishDiagnostics`. Wiring it
//! into the editor UI is a follow-up.

pub mod client;
pub mod framing;
pub mod types;

pub use client::{apply_text_edits, LspClient, LspError, LspEvent, SyncKind};
pub use types::{
    CodeAction, CompletionItem, Diagnostic, FileEdits, Location, Position,
    PublishDiagnosticsParams, Range, Severity, Symbol, TextEdit,
};
