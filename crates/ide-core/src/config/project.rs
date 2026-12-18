//! Per-project settings and path normalization.

use super::*;

/// Optional per-project overrides, read from `<root>/.rush/settings.json`.
///
/// A missing or corrupt file means "no overrides" (the global `UiPrefs` win).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSettings {
    /// Overrides `UiPrefs::default_mode` for this project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_mode: Option<String>,
    /// Overrides `UiPrefs::input_budget_tokens` for this project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_budget_tokens: Option<u32>,
    /// Extra workspace roots shown alongside the project folder (multi-root).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_roots: Vec<PathBuf>,
    /// Extra names (files or folders) hidden from the explorer, palette file
    /// search and find-in-files, on top of the built-in ignore list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore: Vec<String>,
}

impl ProjectSettings {
    /// `<root>/.rush/settings.json`.
    pub fn path(root: &Path) -> PathBuf {
        root.join(".rush").join("settings.json")
    }

    /// Load a project's overrides, or `None` when there is no usable file.
    pub fn load(root: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(Self::path(root)).ok()?;
        serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
    }

    /// Persist these overrides under `<root>/.rush/settings.json`.
    pub fn save(&self, root: &Path) -> Result<()> {
        let path = Self::path(root);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self)?;
        std::fs::write(path, text)?;
        Ok(())
    }

    /// The input budget to use, given the global preference as a fallback.
    pub fn effective_input_budget(&self, fallback: u32) -> u32 {
        match self.input_budget_tokens {
            Some(tokens) => tokens.max(1_000),
            // Preserve `0` = auto (derive from the model's context).
            None => fallback,
        }
    }
}

/// Normalised key for comparing two project paths. Windows paths are
/// case-insensitive and accept both separators, so `C:\Repo`, `c:/repo/` and
/// `C:\repo` share one key. Long-path (`\\?\`) prefixes are stripped. Other
/// platforms keep the path as-is (except for trailing separators).
pub(crate) fn project_path_key(path: &Path) -> String {
    let mut key = path.to_string_lossy().into_owned();
    while key.len() > 1 && (key.ends_with('/') || key.ends_with('\\')) {
        key.pop();
    }
    #[cfg(windows)]
    {
        if let Some(rest) = key.strip_prefix("\\\\?\\UNC\\") {
            key = format!("\\\\{rest}");
        } else if let Some(rest) = key.strip_prefix("\\\\?\\") {
            key = rest.to_string();
        }
        key = key.replace('/', "\\").to_ascii_lowercase();
    }
    key
}
