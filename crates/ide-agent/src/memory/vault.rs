//! Vault operations: load/save/list/members/backlinks/index regeneration.

use super::parse::{load_note, render_note, with_members_section};
use super::search::{normalize_name, slugify};
use super::*;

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
