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

impl Vault {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn exists(&self) -> bool {
        self.dir.is_dir()
    }

    pub fn index_path(&self) -> PathBuf {
        self.dir.join(INDEX_FILE)
    }

    /// Read every note (excluding the generated index). Unreadable files are
    /// skipped, so one broken note never takes the vault down.
    pub fn notes(&self) -> Vec<Note> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut notes = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            if path.file_name().and_then(|n| n.to_str()) == Some(INDEX_FILE) {
                continue;
            }
            if let Ok(note) = load_note(&path) {
                notes.push(note);
            }
        }
        notes.sort_by_key(|note| note.title.to_lowercase());
        notes
    }

    pub fn get(&self, name: &str) -> Option<Note> {
        let wanted = normalize_name(name);
        self.notes().into_iter().find(|note| {
            normalize_name(&note.slug) == wanted || normalize_name(&note.title) == wanted
        })
    }

    /// Notes that list `slug` in their `hubs`.
    pub fn members(&self, slug: &str) -> Vec<Note> {
        let wanted = normalize_name(slug);
        self.notes()
            .into_iter()
            .filter(|note| note.hubs.iter().any(|h| normalize_name(h) == wanted))
            .collect()
    }

    /// Notes whose authored body links `[[slug]]`.
    pub fn backlinks(&self, slug: &str) -> Vec<Note> {
        let wanted = normalize_name(slug);
        self.notes()
            .into_iter()
            .filter(|note| {
                links_in(&note.authored_body())
                    .iter()
                    .any(|link| normalize_name(link) == wanted)
            })
            .collect()
    }

    /// Top-level notes (no hubs) — what `index.md` lists.
    pub fn hubs(&self) -> Vec<Note> {
        self.notes()
            .into_iter()
            .filter(|note| note.hubs.is_empty())
            .collect()
    }

    /// The generated body of `index.md` (without its prose header).
    pub fn index_block(&self) -> String {
        let mut block = String::from(HUBS_START);
        block.push('\n');
        let hubs = self.hubs();
        if hubs.is_empty() {
            block.push_str("_No hubs yet._\n");
        } else {
            for hub in hubs {
                block.push_str(&format!("- [[{}]] — {}\n", hub.slug, hub.description));
            }
        }
        block.push_str(HUBS_END);
        block
    }

    /// Notes that no top-level hub reaches by following `hubs` downwards.
    pub fn unreachable(&self) -> Vec<String> {
        let notes = self.notes();
        let mut by_hub: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for note in &notes {
            for hub in &note.hubs {
                by_hub
                    .entry(normalize_name(hub))
                    .or_default()
                    .push(note.slug.clone());
            }
        }
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut queue: Vec<String> = notes
            .iter()
            .filter(|note| note.hubs.is_empty())
            .map(|note| note.slug.clone())
            .collect();
        while let Some(slug) = queue.pop() {
            if !seen.insert(normalize_name(&slug)) {
                continue;
            }
            if let Some(children) = by_hub.get(&normalize_name(&slug)) {
                queue.extend(children.iter().cloned());
            }
        }
        notes
            .into_iter()
            .filter(|note| !seen.contains(&normalize_name(&note.slug)))
            .map(|note| note.slug)
            .collect()
    }

    /// Write (or refresh) a note and regenerate the touched hubs and index.
    pub fn remember(
        &self,
        input: RememberInput<'_>,
        replace: bool,
    ) -> Result<Remembered, MemoryError> {
        let title = input.title.trim();
        let description = input.description.trim();
        let body = input.body.trim();

        if title.is_empty() {
            return Err(MemoryError::Invalid("`title` is required".into()));
        }
        if title.chars().count() > MAX_TITLE {
            return Err(MemoryError::Invalid(format!(
                "`title` is longer than {MAX_TITLE} characters"
            )));
        }
        if description.is_empty() {
            return Err(MemoryError::Invalid("`description` is required".into()));
        }
        if description.chars().count() > MAX_DESCRIPTION {
            return Err(MemoryError::Invalid(format!(
                "`description` is longer than {MAX_DESCRIPTION} characters"
            )));
        }
        if body.chars().count() > MAX_BODY {
            return Err(MemoryError::Invalid(format!(
                "`body` is longer than {MAX_BODY} characters"
            )));
        }

        let existing = self.notes();
        let mut hubs: Vec<String> = Vec::new();
        for hub in input.hubs {
            let hub = hub.trim();
            if hub.is_empty() {
                continue;
            }
            if hub.eq_ignore_ascii_case("index") {
                return Err(MemoryError::Invalid(
                    "`index` is generated and cannot be a hub".into(),
                ));
            }
            let known = existing
                .iter()
                .find(|note| normalize_name(&note.slug) == normalize_name(hub))
                .ok_or_else(|| {
                    MemoryError::UnknownHub(hub.to_string(), self.hub_names(&existing))
                })?;
            if !hubs
                .iter()
                .any(|h| normalize_name(h) == normalize_name(&known.slug))
            {
                hubs.push(known.slug.clone());
            }
        }

        // Same title (case-insensitive) means the same note.
        let same_title = existing
            .iter()
            .find(|note| normalize_name(&note.title) == normalize_name(title));

        if let Some(note) = same_title {
            if !replace {
                return Ok(Remembered {
                    slug: note.slug.clone(),
                    wrote: false,
                    replaced: false,
                    warnings: vec![format!(
                        "note `{}` already exists: {}. Nothing written; pass replace=true to update it.",
                        note.slug, note.description
                    )],
                });
            }
            let raw = render_note(title, description, &hubs, body);
            std::fs::write(&note.path, raw)?;
            self.regenerate()?;
            self.assert_reachable()?;
            return Ok(Remembered {
                slug: note.slug.clone(),
                wrote: true,
                replaced: true,
                warnings: Vec::new(),
            });
        }

        // A different title with the same slug gets a numeric suffix.
        let base = slugify(title);
        let mut slug = base.clone();
        let mut suffix = 2;
        while self.dir.join(format!("{slug}.md")).exists() {
            slug = format!("{base}-{suffix}");
            suffix += 1;
        }

        std::fs::create_dir_all(&self.dir)?;
        let path = self.dir.join(format!("{slug}.md"));
        std::fs::write(&path, render_note(title, description, &hubs, body))?;
        self.regenerate()?;
        if let Err(err) = self.assert_reachable() {
            // Never leave an unreachable note behind.
            let _ = std::fs::remove_file(&path);
            let _ = self.regenerate();
            return Err(err);
        }
        Ok(Remembered {
            slug: slug.clone(),
            wrote: true,
            replaced: false,
            warnings: if slug != base {
                vec![format!("slug `{base}` was taken; filed as `{slug}`")]
            } else {
                Vec::new()
            },
        })
    }

    /// Remove a note. A hub with members is refused unless `cascade`, which
    /// promotes its members to the hub's own hubs rather than deleting them.
    pub fn forget(&self, name: &str, cascade: bool) -> Result<Forgotten, MemoryError> {
        let wanted = normalize_name(name);
        let note = self
            .get(name)
            .ok_or_else(|| MemoryError::NotFound(name.to_string()))?;
        let members = self.members(&note.slug);
        if !members.is_empty() && !cascade {
            return Err(MemoryError::HubHasMembers(
                note.slug.clone(),
                members
                    .iter()
                    .map(|member| member.slug.clone())
                    .collect::<Vec<_>>()
                    .join(", "),
            ));
        }

        let mut reparented = Vec::new();
        for member in &members {
            let mut hubs: Vec<String> = member
                .hubs
                .iter()
                .filter(|hub| normalize_name(hub) != wanted)
                .cloned()
                .collect();
            for parent in &note.hubs {
                if !hubs
                    .iter()
                    .any(|hub| normalize_name(hub) == normalize_name(parent))
                {
                    hubs.push(parent.clone());
                }
            }
            let raw = render_note(
                &member.title,
                &member.description,
                &hubs,
                member.authored_body().trim(),
            );
            std::fs::write(&member.path, raw)?;
            reparented.push(member.slug.clone());
        }

        std::fs::remove_file(&note.path)?;
        self.regenerate()?;
        self.assert_reachable()?;

        let references = self
            .notes()
            .into_iter()
            .filter(|other| {
                links_in(&other.authored_body())
                    .iter()
                    .any(|link| normalize_name(link) == wanted)
            })
            .map(|other| other.slug)
            .collect();

        Ok(Forgotten {
            slug: note.slug,
            references,
            reparented,
        })
    }

    /// Rewrite `index.md` and every hub's generated member section. Idempotent.
    pub fn regenerate(&self) -> Result<(), MemoryError> {
        std::fs::create_dir_all(&self.dir)?;
        let notes = self.notes();

        // Member lists, computed before rewriting (notes are re-read from disk
        // so a stale copy never wins).
        let mut members: BTreeMap<String, Vec<Note>> = BTreeMap::new();
        for note in &notes {
            for hub in &note.hubs {
                members
                    .entry(normalize_name(hub))
                    .or_default()
                    .push(note.clone());
            }
        }
        for list in members.values_mut() {
            list.sort_by_key(|note| note.title.to_lowercase());
        }

        for note in &notes {
            let list = members
                .get(&normalize_name(&note.slug))
                .cloned()
                .unwrap_or_default();
            if list.is_empty() && !note.raw.contains(MEMBERS_START) {
                continue;
            }
            let updated = with_members_section(&note.raw, &list);
            if updated != note.raw {
                std::fs::write(&note.path, updated)?;
            }
        }

        let index_path = self.index_path();
        let existing = std::fs::read_to_string(&index_path).unwrap_or_default();
        let header = if existing.contains(HUBS_START) {
            existing
                .split(HUBS_START)
                .next()
                .unwrap_or("")
                .trim_end()
                .to_string()
        } else if existing.trim().is_empty() {
            "# Memory\n\nEntry point. Each hub explains one area; open it to find its notes."
                .to_string()
        } else {
            existing.trim_end().to_string()
        };
        let text = format!("{header}\n\n{}\n", self.index_block());
        if text != existing {
            std::fs::write(&index_path, text)?;
        }
        Ok(())
    }

    fn hub_names(&self, notes: &[Note]) -> String {
        let names: Vec<String> = notes
            .iter()
            .filter(|note| note.hubs.is_empty())
            .map(|note| note.slug.clone())
            .collect();
        if names.is_empty() {
            "none (create a top-level note first)".to_string()
        } else {
            names.join(", ")
        }
    }

    fn assert_reachable(&self) -> Result<(), MemoryError> {
        let unreachable = self.unreachable();
        if unreachable.is_empty() {
            Ok(())
        } else {
            Err(MemoryError::Invalid(format!(
                "these notes would be unreachable from index.md: {}",
                unreachable.join(", ")
            )))
        }
    }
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

/// Search a vault. Case-insensitive; every query term must appear somewhere,
/// scored title > description > body.
pub fn search_vault(vault: &Vault, query: &str, limit: usize) -> Vec<SearchHit> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|term| term.to_lowercase())
        .filter(|term| !term.is_empty())
        .collect();
    if terms.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for note in vault.notes() {
        let title = note.title.to_lowercase();
        let description = note.description.to_lowercase();
        let body = note.authored_body().to_lowercase();
        if !terms
            .iter()
            .all(|term| title.contains(term) || description.contains(term) || body.contains(term))
        {
            continue;
        }
        let mut score = 0;
        for term in &terms {
            if title.contains(term) {
                score += 3;
            }
            if description.contains(term) {
                score += 2;
            }
            if body.contains(term) {
                score += 1;
            }
        }
        let snippet = snippet_for(&note.authored_body(), &terms);
        hits.push(SearchHit {
            scope: "project",
            slug: note.slug,
            title: note.title,
            description: note.description,
            score,
            snippet,
        });
    }
    hits.sort_by(|a, b| b.score.cmp(&a.score).then(a.title.cmp(&b.title)));
    hits.truncate(limit);
    hits
}

/// A prompt block describing memory: guidance, preferences, the project index
/// and a pointer to the searchable app vault. Empty string when nothing exists.
pub fn prompt_block(project_root: &Path, config_dir: &Path) -> String {
    let preferences = Preferences::new(preferences_path(config_dir));
    let prefs = preferences.load();
    let project = Vault::new(project_vault_dir(project_root));
    let app = Vault::new(app_vault_dir(config_dir));

    let project_hubs: Vec<Note> = project.hubs();
    let app_has_notes = app.exists() && !app.notes().is_empty();
    if prefs.is_empty() && project_hubs.is_empty() && !app_has_notes {
        return String::new();
    }

    let mut block = String::from(
        "\n\nMemory: durable facts live in Markdown notes, not in this conversation. \
         The project vault is `.rush/memory/` — read `index.md` first, then follow \
         `[[links]]` with `read_note`. Record a durable fact (a decision, a gotcha, \
         a build/run step) with `remember`; don't record what a grep could recover, \
         and don't record task state (the plan covers that).",
    );

    if !prefs.is_empty() {
        let mut text = String::from("\n\nPreferences (always apply):\n");
        for pref in prefs {
            text.push_str(&format!("- {pref}\n"));
            if text.len() >= MAX_PREFS_PROMPT {
                break;
            }
        }
        block.push_str(&truncate_chars(&text, MAX_PREFS_PROMPT));
    }

    if !project_hubs.is_empty() {
        let mut text = String::from("\n\nProject memory (hub notes; open one with `read_note`):\n");
        for hub in &project_hubs {
            text.push_str(&format!("- [[{}]] — {}\n", hub.slug, hub.description));
            if text.len() >= MAX_INDEX_PROMPT {
                break;
            }
        }
        block.push_str(&truncate_chars(&text, MAX_INDEX_PROMPT));
    }

    if app_has_notes {
        block.push_str(
            "\n\nThere is also a searchable app-wide vault of notes from past work \
             (across projects). Use `search_memory` with scope `app` to find one.\n",
        );
    }
    block
}

pub fn project_vault_dir(root: &Path) -> PathBuf {
    root.join(".rush").join("memory")
}

pub fn memory_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("memory")
}

pub fn app_vault_dir(config_dir: &Path) -> PathBuf {
    memory_dir(config_dir).join("vault")
}

pub fn preferences_path(config_dir: &Path) -> PathBuf {
    memory_dir(config_dir).join("preferences.md")
}

// ---------------------------------------------------------------------------
// parsing helpers
// ---------------------------------------------------------------------------

fn load_note(path: &Path) -> Result<Note, MemoryError> {
    let raw = std::fs::read_to_string(path)?;
    let (front, body) = split_frontmatter(&raw).ok_or_else(|| {
        MemoryError::Invalid(format!("{} has no `---` frontmatter", path.display()))
    })?;
    let mut title = None;
    let mut description = String::new();
    let mut hubs = Vec::new();
    for line in front.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "title" => title = Some(unquote(value)),
            "description" => description = unquote(value),
            "hubs" => hubs = parse_list(value),
            _ => {}
        }
    }
    let slug = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
        .to_string();
    Ok(Note {
        title: title.unwrap_or_else(|| slug.clone()),
        description,
        hubs,
        body: body.trim().to_string(),
        raw,
        slug,
        path: path.to_path_buf(),
    })
}

fn split_frontmatter(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("---")?;
    let rest = rest
        .strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))?;
    let end = rest.find("\n---")?;
    let front = &rest[..end];
    let body_start = end + 4; // skip "\n---"
    let body = rest.get(body_start..).unwrap_or("");
    Some((front, body))
}

fn parse_list(value: &str) -> Vec<String> {
    let inner = value.trim().trim_start_matches('[').trim_end_matches(']');
    inner
        .split(',')
        .map(|item| unquote(item.trim()))
        .filter(|item| !item.is_empty())
        .collect()
}

fn unquote(value: &str) -> String {
    value
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .to_string()
}

fn render_note(title: &str, description: &str, hubs: &[String], body: &str) -> String {
    format!(
        "---\ntitle: {}\ndescription: {}\nhubs: [{}]\n---\n\n{}\n",
        title.trim(),
        description.trim(),
        hubs.join(", "),
        body.trim()
    )
}

/// Replace (or add) the generated member section in a note's raw text.
fn with_members_section(raw: &str, members: &[Note]) -> String {
    let mut block = String::from(MEMBERS_START);
    block.push('\n');
    for member in members {
        block.push_str(&format!("- [[{}]] — {}\n", member.slug, member.description));
    }
    block.push_str(MEMBERS_END);

    if let Some(start) = raw.find(MEMBERS_START) {
        if let Some(rel_end) = raw[start..].find(MEMBERS_END) {
            let end = start + rel_end + MEMBERS_END.len();
            return format!("{}{}{}", &raw[..start], block, &raw[end..]);
        }
    }
    if let Some(heading) = raw.find(NOTES_HEADING) {
        let insert_at = raw[heading..]
            .find('\n')
            .map(|offset| heading + offset + 1)
            .unwrap_or(raw.len());
        let before = raw[..insert_at].trim_end();
        let after = raw[insert_at..].trim_start();
        return if after.is_empty() {
            format!("{before}\n\n{block}\n")
        } else {
            format!("{before}\n\n{block}\n\n{after}\n")
        };
    }
    format!("{}\n\n{NOTES_HEADING}\n\n{block}\n", raw.trim_end())
}

fn strip_member_section(body: &str) -> String {
    if let Some(start) = body.find(MEMBERS_START) {
        if let Some(rel_end) = body[start..].find(MEMBERS_END) {
            let end = start + rel_end + MEMBERS_END.len();
            return format!("{}{}", &body[..start], &body[end..])
                .trim()
                .to_string();
        }
    }
    body.to_string()
}

/// Slugs referenced with `[[…]]` in a body, ignoring code fences.
pub fn links_in(body: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut fenced = false;
    for line in body.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let mut rest = line;
        while let Some(start) = rest.find("[[") {
            let after = &rest[start + 2..];
            let Some(end) = after.find("]]") else {
                break;
            };
            let link = after[..end].split('|').next().unwrap_or("").trim();
            if !link.is_empty() {
                links.push(link.to_string());
            }
            rest = &after[end + 2..];
        }
    }
    links
}

fn snippet_for(body: &str, terms: &[String]) -> String {
    for line in body.lines() {
        let lower = line.to_lowercase();
        if terms.iter().any(|term| lower.contains(term)) {
            return truncate_chars(line.trim(), 120);
        }
    }
    truncate_chars(body.lines().next().unwrap_or("").trim(), 120)
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Lowercase and strip separators so links resolve case-insensitively.
fn normalize_name(name: &str) -> String {
    name.trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Deterministic slug: lowercase, alphanumerics kept, runs of everything else
/// collapse to a single `-`.
pub fn slugify(title: &str) -> String {
    let slug = normalize_name(title);
    if slug.is_empty() {
        "note".to_string()
    } else {
        slug
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("rush-memory-{tag}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn input<'a>(
        title: &'a str,
        description: &'a str,
        body: &'a str,
        hubs: &'a [String],
    ) -> RememberInput<'a> {
        RememberInput {
            title,
            description,
            body,
            hubs,
        }
    }

    #[test]
    fn slugify_is_stable_and_readable() {
        assert_eq!(slugify("Stale release rlibs"), "stale-release-rlibs");
        assert_eq!(slugify("  BUILD/daemon window! "), "build-daemon-window");
        assert_eq!(slugify(""), "note");
        assert_eq!(slugify("!!!"), "note");
    }

    #[test]
    fn remember_creates_a_note_and_index() {
        let dir = temp_dir("create");
        let vault = Vault::new(&dir);
        let hub = vault
            .remember(
                input("Build", "how this project builds", "prose", &[]),
                false,
            )
            .unwrap();
        assert!(hub.wrote);
        assert_eq!(hub.slug, "build");

        let leaf = vault
            .remember(
                input(
                    "Stale release rlibs",
                    "clear the deps before rebuilding",
                    "body",
                    &["build".to_string()],
                ),
                false,
            )
            .unwrap();
        assert_eq!(leaf.slug, "stale-release-rlibs");

        let index = std::fs::read_to_string(dir.join(INDEX_FILE)).unwrap();
        assert!(index.contains("[[build]] — how this project builds"));
        assert!(!index.contains("stale-release-rlibs"));

        let hub_file = std::fs::read_to_string(dir.join("build.md")).unwrap();
        assert!(hub_file.contains(MEMBERS_START));
        assert!(hub_file.contains("[[stale-release-rlibs]]"));

        assert_eq!(vault.members("build").len(), 1);
        assert_eq!(vault.backlinks("build").len(), 0);
        assert!(vault.unreachable().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn regeneration_is_idempotent() {
        let dir = temp_dir("idempotent");
        let vault = Vault::new(&dir);
        vault
            .remember(input("Build", "d", "prose", &[]), false)
            .unwrap();
        vault
            .remember(input("Leaf", "d2", "b", &["build".to_string()]), false)
            .unwrap();
        let before_hub = std::fs::read_to_string(dir.join("build.md")).unwrap();
        let before_index = std::fs::read_to_string(dir.join(INDEX_FILE)).unwrap();
        vault.regenerate().unwrap();
        vault.regenerate().unwrap();
        assert_eq!(
            before_hub,
            std::fs::read_to_string(dir.join("build.md")).unwrap()
        );
        assert_eq!(
            before_index,
            std::fs::read_to_string(dir.join(INDEX_FILE)).unwrap()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remember_dedupes_by_title_unless_replaced() {
        let dir = temp_dir("dedupe");
        let vault = Vault::new(&dir);
        vault
            .remember(input("Build", "first", "one", &[]), false)
            .unwrap();
        let dup = vault
            .remember(input("build", "second", "two", &[]), false)
            .unwrap();
        assert!(!dup.wrote);
        assert!(dup.warnings[0].contains("already exists"));
        assert_eq!(vault.get("build").unwrap().description, "first");

        let replaced = vault
            .remember(input("Build", "second", "two", &[]), true)
            .unwrap();
        assert!(replaced.wrote && replaced.replaced);
        assert_eq!(vault.get("build").unwrap().description, "second");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn slug_collision_gets_a_suffix() {
        let dir = temp_dir("collision");
        let vault = Vault::new(&dir);
        // A file that is not a valid note still owns the slug, so a new note
        // must not overwrite it.
        std::fs::write(dir.join("a-b.md"), "not a note").unwrap();
        let second = vault
            .remember(input("A B", "two", "y", &[]), false)
            .unwrap();
        assert_eq!(second.slug, "a-b-2");
        assert!(second.warnings[0].contains("was taken"));
        assert_eq!(
            std::fs::read_to_string(dir.join("a-b.md")).unwrap(),
            "not a note"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_hub_is_rejected_with_the_hub_list() {
        let dir = temp_dir("unknown-hub");
        let vault = Vault::new(&dir);
        vault
            .remember(input("Build", "d", "b", &[]), false)
            .unwrap();
        let err = vault
            .remember(input("Leaf", "d", "b", &["nope".to_string()]), false)
            .unwrap_err();
        match err {
            MemoryError::UnknownHub(hub, list) => {
                assert_eq!(hub, "nope");
                assert!(list.contains("build"));
            }
            other => panic!("unexpected error: {other}"),
        }
        assert!(vault.get("leaf").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn index_cannot_be_a_hub() {
        let dir = temp_dir("index-hub");
        let vault = Vault::new(&dir);
        let err = vault
            .remember(input("Leaf", "d", "b", &["index".to_string()]), false)
            .unwrap_err();
        assert!(matches!(err, MemoryError::Invalid(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn multi_hub_and_cycles_are_supported() {
        let dir = temp_dir("multi");
        let vault = Vault::new(&dir);
        vault
            .remember(input("Build", "d", "b", &[]), false)
            .unwrap();
        vault
            .remember(input("Gotchas", "d", "b", &[]), false)
            .unwrap();
        vault
            .remember(input("A", "d", "b", &["build".to_string()]), false)
            .unwrap();
        vault
            .remember(
                input("B", "d", "b", &["build".to_string(), "gotchas".to_string()]),
                false,
            )
            .unwrap();
        // A hub that belongs to another hub: still reachable.
        vault
            .remember(input("Sub", "d", "b", &["build".to_string()]), false)
            .unwrap();
        assert_eq!(vault.members("build").len(), 3);
        assert_eq!(vault.members("gotchas").len(), 1);
        assert!(vault.unreachable().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn forget_refuses_a_hub_with_members_then_reparents_on_cascade() {
        let dir = temp_dir("forget");
        let vault = Vault::new(&dir);
        vault.remember(input("Root", "d", "b", &[]), false).unwrap();
        vault
            .remember(input("Build", "hub", "b", &["root".to_string()]), false)
            .unwrap();
        vault
            .remember(input("Leaf", "d", "b", &["build".to_string()]), false)
            .unwrap();

        let err = vault.forget("build", false).unwrap_err();
        assert!(matches!(err, MemoryError::HubHasMembers(_, _)));
        assert!(vault.get("build").is_some());

        let result = vault.forget("build", true).unwrap();
        assert_eq!(result.slug, "build");
        assert_eq!(result.reparented, vec!["leaf".to_string()]);
        assert!(vault.get("build").is_none());
        // The leaf moved up to the removed hub's own hub.
        assert_eq!(vault.get("leaf").unwrap().hubs, vec!["root".to_string()]);
        assert!(vault.unreachable().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn forget_reports_dangling_links_without_rewriting_them() {
        let dir = temp_dir("dangling");
        let vault = Vault::new(&dir);
        vault
            .remember(input("Build", "d", "b", &[]), false)
            .unwrap();
        vault
            .remember(
                input(
                    "Leaf",
                    "d",
                    "see [[build]] for details",
                    &["build".to_string()],
                ),
                false,
            )
            .unwrap();
        let result = vault.forget("build", true).unwrap();
        assert_eq!(result.references, vec!["leaf".to_string()]);
        let leaf = std::fs::read_to_string(dir.join("leaf.md")).unwrap();
        assert!(leaf.contains("[[build]]"), "prose must not be rewritten");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn links_ignore_code_fences() {
        let body = "see [[real]]\n```\n[[fake]]\n```\nand [[other|alias]]";
        let links = links_in(body);
        assert_eq!(links, vec!["real".to_string(), "other".to_string()]);
    }

    #[test]
    fn authored_body_strips_the_generated_section() {
        let dir = temp_dir("strip");
        let vault = Vault::new(&dir);
        vault
            .remember(input("Build", "d", "prose", &[]), false)
            .unwrap();
        vault
            .remember(
                input("Leaf", "leaf desc", "body", &["build".to_string()]),
                false,
            )
            .unwrap();
        let hub = vault.get("build").unwrap();
        assert!(!hub.authored_body().contains(MEMBERS_START));
        assert!(hub.authored_body().contains("prose"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preferences_add_dedupe_remove_and_cap() {
        let dir = temp_dir("prefs");
        let prefs = Preferences::new(dir.join("preferences.md"));
        assert!(prefs.add("Prefer diffs").unwrap().is_added());
        assert!(!prefs.add("prefer diffs").unwrap().is_added());
        assert_eq!(prefs.load(), vec!["Prefer diffs".to_string()]);
        assert_eq!(
            prefs.remove("diffs").unwrap(),
            Some("Prefer diffs".to_string())
        );
        assert!(prefs.load().is_empty());

        for i in 0..MAX_PREFERENCES {
            prefs.add(&format!("rule {i}")).unwrap();
        }
        let err = prefs.add("one too many").unwrap_err();
        assert!(matches!(err, MemoryError::PreferencesFull(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_ranks_and_requires_every_term() {
        let dir = temp_dir("search");
        let vault = Vault::new(&dir);
        vault
            .remember(
                input(
                    "Vulkan memory",
                    "wgpu backend notes",
                    "gl renders black",
                    &[],
                ),
                false,
            )
            .unwrap();
        vault
            .remember(input("Other", "unrelated", "wgpu is fine", &[]), false)
            .unwrap();

        let hits = search_vault(&vault, "wgpu", 8);
        assert_eq!(hits.len(), 2);
        assert_eq!(
            hits[0].title, "Vulkan memory",
            "title hit outranks body hit"
        );

        let hits = search_vault(&vault, "wgpu black", 8);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].slug, "vulkan-memory");

        assert!(search_vault(&vault, "absent", 8).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prompt_block_contains_prefs_and_hubs_but_not_leaves() {
        let root = temp_dir("prompt-root");
        let config = temp_dir("prompt-config");
        let vault = Vault::new(project_vault_dir(&root));
        vault
            .remember(input("Build", "how it builds", "prose", &[]), false)
            .unwrap();
        vault
            .remember(
                input(
                    "Leaf fact",
                    "secret leaf detail",
                    "body",
                    &["build".to_string()],
                ),
                false,
            )
            .unwrap();
        Preferences::new(preferences_path(&config))
            .add("Prefer diffs")
            .unwrap();

        let block = prompt_block(&root, &config);
        assert!(block.contains("Prefer diffs"));
        assert!(block.contains("[[build]] — how it builds"));
        assert!(!block.contains("secret leaf detail"));
        assert!(!block.contains("searchable app-wide vault"));

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&config);
    }

    #[test]
    fn prompt_block_is_empty_without_memory() {
        let root = temp_dir("empty-root");
        let config = temp_dir("empty-config");
        assert_eq!(prompt_block(&root, &config), "");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&config);
    }

    #[test]
    fn prompt_block_mentions_the_app_vault_only_when_it_has_notes() {
        let root = temp_dir("app-root");
        let config = temp_dir("app-config");
        let app = Vault::new(app_vault_dir(&config));
        app.remember(input("Past project", "what it was", "b", &[]), false)
            .unwrap();
        let block = prompt_block(&root, &config);
        assert!(block.contains("search_memory"));
        assert!(block.contains("app"));
        // The app vault's own index must not be injected.
        assert!(!block.contains("Past project"));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&config);
    }

    impl PreferenceAdd {
        fn is_added(&self) -> bool {
            matches!(self, PreferenceAdd::Added)
        }
    }

    #[test]
    fn fuzzed_markdown_never_panics() {
        // Deterministic xorshift over a token soup full of brackets, fences and
        // sentinels, so the link/frontmatter/section parsers see adversarial
        // input.
        let mut state = 0xfeed_face_cafe_bee5u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let pieces = [
            "[[",
            "]]",
            "|",
            "#",
            "##",
            "Notes",
            "---",
            "\n",
            "```",
            "`",
            " ",
            "<-- members -->",
            "<-- hubs -->",
            "hubs: [",
            "]",
            "é",
            "布",
        ];
        for _ in 0..500 {
            let words = (next() % 30) as usize;
            let text: String = (0..words)
                .map(|_| pieces[(next() % pieces.len() as u64) as usize])
                .collect();
            let _ = links_in(&text);
            let _ = split_frontmatter(&text);
            let _ = with_members_section(&text, &[]);
            let _ = strip_member_section(&text);
        }
    }
}
