//! LSP server configuration and defaults.

use super::default_true;
use super::*;

/// A language server the editor can launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspServerConfig {
    /// LSP language id this server handles (e.g. `rust`, `typescript`).
    pub language: String,
    /// Program to spawn (must be on `PATH`).
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

pub(super) fn default_lsp_servers() -> Vec<LspServerConfig> {
    vec![
        LspServerConfig {
            language: "rust".into(),
            command: "rust-analyzer".into(),
            args: Vec::new(),
            enabled: true,
        },
        LspServerConfig {
            language: "typescript".into(),
            command: "typescript-language-server".into(),
            args: vec!["--stdio".into()],
            enabled: true,
        },
        LspServerConfig {
            language: "python".into(),
            command: "pyright-langserver".into(),
            args: vec!["--stdio".into()],
            enabled: true,
        },
        LspServerConfig {
            language: "go".into(),
            command: "gopls".into(),
            args: Vec::new(),
            enabled: true,
        },
    ]
}
