//! Memory prompt injection and vault directory helpers.

use super::parse::truncate_chars;
use super::*;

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
