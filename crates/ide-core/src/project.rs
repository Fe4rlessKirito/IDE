use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::ids::ProjectId;

/// A workspace the user has opened. The path is the single source of truth;
/// everything else is display metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub path: std::path::PathBuf,
    #[serde(default)]
    pub last_opened_ms: u64,
}

impl Project {
    pub fn new(name: impl Into<String>, path: impl Into<std::path::PathBuf>) -> Self {
        Self {
            id: ProjectId::new(),
            name: name.into(),
            path: path.into(),
            last_opened_ms: now_ms(),
        }
    }

    pub fn touch(&mut self) {
        self.last_opened_ms = now_ms();
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
