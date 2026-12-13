//! The subset of LSP types the client exposes.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Information,
    Hint,
}

impl Severity {
    /// LSP severities are 1..=4; anything missing/unknown is a hint.
    pub fn from_lsp(value: Option<u8>) -> Self {
        match value {
            Some(1) => Severity::Error,
            Some(2) => Severity::Warning,
            Some(3) => Severity::Information,
            _ => Severity::Hint,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Diagnostic {
    pub range: Range,
    #[serde(default)]
    pub severity: Option<u8>,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub source: Option<String>,
}

impl Diagnostic {
    pub fn severity(&self) -> Severity {
        Severity::from_lsp(self.severity)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct PublishDiagnosticsParams {
    pub uri: String,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// A location returned by `textDocument/definition`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    pub uri: String,
    pub range: Range,
}

/// A completion candidate (label shown, `insert_text` inserted, plus any docs).
#[derive(Debug, Clone, PartialEq)]
pub struct CompletionItem {
    pub label: String,
    pub insert_text: String,
    /// Short type/detail string the server provides inline.
    pub detail: Option<String>,
    /// Longer documentation, if provided.
    pub documentation: Option<String>,
    /// Opaque server token echoed back to `completionItem/resolve`.
    pub data: Option<serde_json::Value>,
}

/// A text replacement at a range (formatting, rename).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub range: Range,
    pub new_text: String,
}

/// Edits to apply to one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEdits {
    pub uri: String,
    pub edits: Vec<TextEdit>,
}

/// One entry in a document outline (or a workspace symbol search).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    /// LSP `SymbolKind` (1 = file … 26 = type parameter).
    pub kind: u32,
    pub line: u32,
    /// Source file URI, set for workspace symbols; `None` for document symbols.
    pub uri: Option<String>,
}

/// A code action (quick fix / refactor): a title and the edits it applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeAction {
    pub title: String,
    pub files: Vec<FileEdits>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_publish_diagnostics() {
        let raw = serde_json::json!({
            "uri": "file:///a.rs",
            "diagnostics": [
                {
                    "range": { "start": { "line": 1, "character": 2 }, "end": { "line": 1, "character": 5 } },
                    "severity": 1,
                    "message": "boom",
                    "source": "rustc"
                }
            ]
        });
        let params: PublishDiagnosticsParams = serde_json::from_value(raw).unwrap();
        assert_eq!(params.uri, "file:///a.rs");
        assert_eq!(params.diagnostics.len(), 1);
        assert_eq!(params.diagnostics[0].severity(), Severity::Error);
        assert_eq!(params.diagnostics[0].message, "boom");
    }

    #[test]
    fn missing_severity_is_a_hint() {
        assert_eq!(Severity::from_lsp(None), Severity::Hint);
        assert_eq!(Severity::from_lsp(Some(2)), Severity::Warning);
    }
}
