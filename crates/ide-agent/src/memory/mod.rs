//! Agent memory: plain Markdown notes with a generated index.
//!
//! Three stores share this code:
//!
//! * **preferences** — a flat bullet file, injected in full;
//! * **project vault** — `<root>/.rush/memory`, committed, index injected;
//! * **app vault** — `<config>/memory/vault`, searchable, not injected.
//!
//! A note is a Markdown file with frontmatter:
//!
//! ```text
//! ---
//! title: Stale release rlibs
//! description: ide-core changes don't reach rush.exe without clearing deps
//! hubs: [build, gotchas]
//! ---
//! body with [[slug]] references
//! ```
//!
//! Hub pages get a generated `## Notes` section between sentinel comments; the
//! root `index.md` is generated from the top-level notes. Both regenerations
//! are idempotent and never touch authored prose.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

mod parse;
mod prompt;
mod search;
mod vault;

use parse::*;
use search::*;

pub use prompt::{app_vault_dir, memory_dir, preferences_path, project_vault_dir, prompt_block};
pub use search::{links_in, search_vault, slugify};

#[cfg(test)]
mod tests;

pub const INDEX_FILE: &str = "index.md";
const MEMBERS_START: &str = "<!-- members:start -->";
const MEMBERS_END: &str = "<!-- members:end -->";
const HUBS_START: &str = "<!-- hubs:start -->";
const HUBS_END: &str = "<!-- hubs:end -->";
const NOTES_HEADING: &str = "## Notes";

/// Longest accepted description (it is the one-line table of contents entry).
pub const MAX_DESCRIPTION: usize = 160;
/// Longest accepted note body.
pub const MAX_BODY: usize = 6_000;
/// Longest accepted title.
pub const MAX_TITLE: usize = 120;
/// Carried by `remember` for the preferences file.
pub const MAX_PREFERENCES: usize = 20;
/// Hard cap on injected preferences text.
pub const MAX_PREFS_PROMPT: usize = 1_000;
/// Hard cap on the injected project index.
pub const MAX_INDEX_PROMPT: usize = 1_500;

#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Invalid(String),
    #[error("no note named `{0}`")]
    NotFound(String),
    #[error("unknown hub `{0}`. Hubs: {1}")]
    UnknownHub(String, String),
    #[error("`{0}` is a hub with members: {1}. Reparent them first or pass cascade")]
    HubHasMembers(String, String),
    #[error("preferences are full ({0}); forget one first")]
    PreferencesFull(usize),
}

/// One parsed note.
#[derive(Debug, Clone)]
pub struct Note {
    pub slug: String,
    pub title: String,
    pub description: String,
    pub hubs: Vec<String>,
    /// Body after the frontmatter, including any generated member section.
    pub body: String,
    /// The whole file, so a rewrite can preserve unknown frontmatter fields.
    pub raw: String,
    pub path: PathBuf,
}

impl Note {
    /// The body with generated member sections removed (for search/snippets).
    pub fn authored_body(&self) -> String {
        strip_member_section(&self.body)
    }
}

/// Outcome of `remember`.
#[derive(Debug, Clone, Default)]
pub struct Remembered {
    pub slug: String,
    /// False when the write was refused as a duplicate.
    pub wrote: bool,
    pub replaced: bool,
    /// Human-facing warnings (duplicate found, slug suffixed, …).
    pub warnings: Vec<String>,
}

/// Outcome of `forget`.
#[derive(Debug, Clone)]
pub struct Forgotten {
    pub slug: String,
    /// Notes whose body still references the removed slug.
    pub references: Vec<String>,
    /// Members moved up to the removed hub's own hubs (cascade).
    pub reparented: Vec<String>,
}

/// Result of `preferences.add`.
#[derive(Debug, Clone)]
pub enum PreferenceAdd {
    Added,
    Duplicate,
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub scope: &'static str,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub score: u32,
    pub snippet: String,
}

/// A memory note vault (one directory of `.md` files, plus `index.md`).
#[derive(Debug, Clone)]
pub struct Vault {
    dir: PathBuf,
}

/// Input for [`Vault::remember`].
#[derive(Debug, Clone, Copy)]
pub struct RememberInput<'a> {
    pub title: &'a str,
    pub description: &'a str,
    pub body: &'a str,
    pub hubs: &'a [String],
}

/// The preferences file (app-wide, injected in full).
#[derive(Debug, Clone)]
pub struct Preferences {
    path: PathBuf,
}

impl Preferences {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Vec<String> {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return Vec::new();
        };
        text.lines()
            .filter_map(|line| {
                let line = line.trim();
                line.strip_prefix("- ")
                    .or_else(|| line.strip_prefix("* "))
                    .map(|item| item.trim().to_string())
            })
            .filter(|item| !item.is_empty())
            .collect()
    }

    pub fn add(&self, text: &str) -> Result<PreferenceAdd, MemoryError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(MemoryError::Invalid("`text` is required".into()));
        }
        if text.chars().count() > 300 {
            return Err(MemoryError::Invalid(
                "a preference must be one short sentence (≤300 chars)".into(),
            ));
        }
        let mut items = self.load();
        if items
            .iter()
            .any(|item| normalize_name(item) == normalize_name(text))
        {
            return Ok(PreferenceAdd::Duplicate);
        }
        if items.len() >= MAX_PREFERENCES {
            return Err(MemoryError::PreferencesFull(MAX_PREFERENCES));
        }
        items.push(text.to_string());
        self.write(&items)?;
        Ok(PreferenceAdd::Added)
    }

    pub fn remove(&self, text: &str) -> Result<Option<String>, MemoryError> {
        let wanted = normalize_name(text);
        let mut items = self.load();
        let Some(index) = items.iter().position(|item| {
            normalize_name(item) == wanted || normalize_name(item).contains(&wanted)
        }) else {
            return Ok(None);
        };
        let removed = items.remove(index);
        self.write(&items)?;
        Ok(Some(removed))
    }

    fn write(&self, items: &[String]) -> Result<(), MemoryError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut text = String::from("# Preferences\n\n");
        for item in items {
            text.push_str(&format!("- {item}\n"));
        }
        std::fs::write(&self.path, text)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// parsing helpers
// ---------------------------------------------------------------------------
