//! Skill discovery.
//!
//! A skill is a directory containing `SKILL.md` with YAML frontmatter:
//!
//! ```text
//! ---
//! name: rust-review
//! description: Review Rust code for ownership and error-handling issues.
//! ---
//! Instructions the model should follow when the skill is active...
//! ```
//!
//! Only `name` and `description` are indexed up front (cheap, always in the
//! system prompt). Full instructions are loaded lazily when a skill is invoked.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub path: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum SkillError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid skill at {path}: {message}")]
    Invalid { path: String, message: String },
}

/// All skills discovered across the configured directories.
#[derive(Debug, Default, Clone)]
pub struct SkillSet {
    skills: Vec<Skill>,
}

impl SkillSet {
    /// Walk each directory one level deep looking for `SKILL.md`. Failures are
    /// logged and skipped so one broken skill never blocks startup.
    pub fn discover(dirs: &[PathBuf]) -> Self {
        let mut skills = Vec::new();
        for dir in dirs {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let skill_file = path.join("SKILL.md");
                if !skill_file.is_file() {
                    continue;
                }
                match load_skill(&skill_file) {
                    Ok(skill) => skills.push(skill),
                    Err(err) => tracing::warn!(error = %err, "skipping invalid skill"),
                }
            }
        }
        skills.sort_by(|a, b| a.name.cmp(&b.name));
        Self { skills }
    }

    pub fn skills(&self) -> &[Skill] {
        &self.skills
    }

    pub fn len(&self) -> usize {
        self.skills.len()
    }

    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }

    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.skills.iter().find(|s| s.name == name)
    }

    /// Compact catalog suitable for a system prompt.
    pub fn catalog(&self) -> String {
        let mut out = String::new();
        for skill in &self.skills {
            out.push_str(&format!("- {}: {}\n", skill.name, skill.description));
        }
        out
    }
}

pub fn load_skill(path: &Path) -> Result<Skill, SkillError> {
    let text = std::fs::read_to_string(path)?;
    let (front, body) = split_frontmatter(&text).ok_or_else(|| SkillError::Invalid {
        path: path.display().to_string(),
        message: "missing `---` frontmatter".into(),
    })?;

    let mut name = None;
    let mut description = None;
    for line in front.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .to_string();
        match key.trim() {
            "name" => name = Some(value),
            "description" => description = Some(value),
            _ => {}
        }
    }

    let name = name.ok_or_else(|| SkillError::Invalid {
        path: path.display().to_string(),
        message: "frontmatter is missing `name`".into(),
    })?;

    Ok(Skill {
        name,
        description: description.unwrap_or_default(),
        instructions: body.trim().to_string(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_frontmatter_from_body() {
        let text = "---\nname: x\ndescription: y\n---\n# body\n";
        let (front, body) = split_frontmatter(text).expect("frontmatter");
        assert_eq!(front, "name: x\ndescription: y");
        assert_eq!(body.trim(), "# body");
    }

    #[test]
    fn parses_name_and_description() {
        let dir = std::env::temp_dir().join("rush-skills-test");
        let skill_dir = dir.join("demo");
        std::fs::create_dir_all(&skill_dir).unwrap();
        let path = skill_dir.join("SKILL.md");
        std::fs::write(
            &path,
            "---\nname: demo\ndescription: does things\n---\nDo the thing.\n",
        )
        .unwrap();

        let skill = load_skill(&path).expect("skill");
        assert_eq!(skill.name, "demo");
        assert_eq!(skill.description, "does things");
        assert_eq!(skill.instructions, "Do the thing.");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
