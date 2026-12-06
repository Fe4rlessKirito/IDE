use std::path::{Path, PathBuf};

use ropey::Rope;

/// One reversible edit. Undo/redo are derived from these, so memory cost is
/// proportional to what changed, not to file size.
#[derive(Debug, Clone)]
pub struct Edit {
    pub start: usize,
    pub removed: String,
    pub inserted: String,
}

impl Edit {
    pub fn inserted_len(&self) -> usize {
        self.inserted.chars().count()
    }

    pub fn removed_len(&self) -> usize {
        self.removed.chars().count()
    }
}

const HISTORY_LIMIT: usize = 500;

#[derive(Clone)]
pub struct TextBuffer {
    rope: Rope,
    path: Option<PathBuf>,
    revision: u64,
    saved_revision: u64,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
}

impl Default for TextBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl TextBuffer {
    pub fn new() -> Self {
        Self {
            rope: Rope::new(),
            path: None,
            revision: 0,
            saved_revision: 0,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn from_str(text: &str) -> Self {
        Self {
            rope: Rope::from_str(text),
            ..Self::new()
        }
    }

    pub fn load(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path)?;
        let mut buffer = Self::from_str(&text);
        buffer.path = Some(path.to_path_buf());
        buffer.saved_revision = buffer.revision;
        Ok(buffer)
    }

    pub fn save(&mut self) -> std::io::Result<()> {
        let path = self.path.clone().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "buffer has no path")
        })?;
        std::fs::write(path, self.rope.to_string())?;
        self.saved_revision = self.revision;
        Ok(())
    }

    pub fn save_as(&mut self, path: impl Into<PathBuf>) -> std::io::Result<()> {
        self.path = Some(path.into());
        self.save()
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn set_path(&mut self, path: Option<PathBuf>) {
        self.path = path;
    }

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    pub fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }

    pub fn line(&self, line: usize) -> String {
        if line >= self.len_lines() {
            return String::new();
        }
        let slice = self.rope.line(line);
        slice
            .to_string()
            .trim_end_matches(|c| c == '\n' || c == '\r')
            .to_string()
    }

    /// Character count of a line, excluding the trailing newline.
    pub fn line_len(&self, line: usize) -> usize {
        self.line(line).chars().count()
    }

    pub fn line_to_char(&self, line: usize) -> usize {
        self.rope
            .line_to_char(line.min(self.len_lines().saturating_sub(1)))
    }

    /// The char at `index`, or `None` past the end. Cheap (rope lookup), so
    /// motion/word scanning stays off the full-text path.
    pub fn char_at(&self, index: usize) -> Option<char> {
        if index < self.rope.len_chars() {
            Some(self.rope.char(index))
        } else {
            None
        }
    }

    pub fn char_to_line(&self, char_idx: usize) -> usize {
        self.rope.char_to_line(char_idx.min(self.rope.len_chars()))
    }

    pub fn char_to_col(&self, char_idx: usize) -> usize {
        let line = self.char_to_line(char_idx);
        char_idx.saturating_sub(self.rope.line_to_char(line))
    }

    pub fn slice(&self, start: usize, end: usize) -> String {
        let start = start.min(self.rope.len_chars());
        let end = end.min(self.rope.len_chars()).max(start);
        self.rope.slice(start..end).to_string()
    }

    pub fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    // ---------------------------------------------------------------------
    // Edits
    // ---------------------------------------------------------------------

    pub fn insert(&mut self, start: usize, text: &str) {
        if text.is_empty() {
            return;
        }
        let start = start.min(self.rope.len_chars());
        self.rope.insert(start, text);
        self.record(Edit {
            start,
            removed: String::new(),
            inserted: text.to_string(),
        });
    }

    pub fn insert_char(&mut self, start: usize, ch: char) {
        let mut buf = [0u8; 4];
        self.insert(start, ch.encode_utf8(&mut buf));
    }

    pub fn remove(&mut self, start: usize, end: usize) -> String {
        let start = start.min(self.rope.len_chars());
        let end = end.min(self.rope.len_chars()).max(start);
        if start == end {
            return String::new();
        }
        let removed = self.rope.slice(start..end).to_string();
        self.rope.remove(start..end);
        self.record(Edit {
            start,
            removed: removed.clone(),
            inserted: String::new(),
        });
        removed
    }

    pub fn replace(&mut self, start: usize, end: usize, text: &str) {
        let start = start.min(self.rope.len_chars());
        let end = end.min(self.rope.len_chars()).max(start);
        let removed = self.rope.slice(start..end).to_string();
        self.rope.remove(start..end);
        self.rope.insert(start, text);
        self.record(Edit {
            start,
            removed,
            inserted: text.to_string(),
        });
    }

    /// Replace the whole document (e.g. external change), resetting history.
    pub fn reset(&mut self, text: &str) {
        self.rope = Rope::from_str(text);
        self.undo.clear();
        self.redo.clear();
        self.revision += 1;
    }

    fn record(&mut self, edit: Edit) {
        self.revision += 1;
        self.redo.clear();
        self.undo.push(edit);
        if self.undo.len() > HISTORY_LIMIT {
            self.undo.remove(0);
        }
    }

    /// Returns the cursor position after the undo, if anything changed.
    pub fn undo(&mut self) -> Option<usize> {
        let edit = self.undo.pop()?;
        let inserted_len = edit.inserted_len();
        if inserted_len > 0 {
            self.rope
                .remove(edit.start..(edit.start + inserted_len).min(self.rope.len_chars()));
        }
        if !edit.removed.is_empty() {
            self.rope.insert(edit.start, &edit.removed);
        }
        self.revision += 1;
        let cursor = edit.start + edit.removed_len();
        self.redo.push(edit);
        Some(cursor)
    }

    pub fn redo(&mut self) -> Option<usize> {
        let edit = self.redo.pop()?;
        let removed_len = edit.removed_len();
        if removed_len > 0 {
            self.rope
                .remove(edit.start..(edit.start + removed_len).min(self.rope.len_chars()));
        }
        if !edit.inserted.is_empty() {
            self.rope.insert(edit.start, &edit.inserted);
        }
        self.revision += 1;
        let cursor = edit.start + edit.inserted_len();
        self.undo.push(edit);
        Some(cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_and_remove_round_trip() {
        let mut buffer = TextBuffer::from_str("hello");
        buffer.insert(5, " world");
        assert_eq!(buffer.text(), "hello world");
        buffer.remove(5, 11);
        assert_eq!(buffer.text(), "hello");
    }

    #[test]
    fn undo_redo_restores_text() {
        let mut buffer = TextBuffer::from_str("hello world");
        buffer.replace(6, 11, "rust");
        assert_eq!(buffer.text(), "hello rust");
        buffer.undo();
        assert_eq!(buffer.text(), "hello world");
        buffer.redo();
        assert_eq!(buffer.text(), "hello rust");
    }

    #[test]
    fn undo_respects_unicode_chars() {
        let mut buffer = TextBuffer::from_str("héllo");
        buffer.insert(1, "é");
        assert_eq!(buffer.text(), "hééllo");
        buffer.undo();
        assert_eq!(buffer.text(), "héllo");
    }

    #[test]
    fn dirty_tracks_save() {
        let mut buffer = TextBuffer::from_str("a");
        assert!(!buffer.is_dirty());
        buffer.insert(1, "b");
        assert!(buffer.is_dirty());
    }

    #[test]
    fn char_at_bounds() {
        let buffer = TextBuffer::from_str("aé\nb");
        assert_eq!(buffer.char_at(0), Some('a'));
        assert_eq!(buffer.char_at(1), Some('é'));
        assert_eq!(buffer.char_at(3), Some('b'));
        assert_eq!(buffer.char_at(4), None);
    }
}
