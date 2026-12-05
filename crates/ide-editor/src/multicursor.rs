//! Multiple cursors/selections and the edits that apply at all of them.
//!
//! This is the editing core for the custom editor widget. Edits are applied
//! from the highest index down so earlier offsets stay valid; then every caret
//! is recomputed from the original ranges plus the cumulative length delta of
//! the edits before it.

use crate::buffer::TextBuffer;
use crate::cursor::{Cursor, Selection};

#[derive(Debug, Clone, Default)]
pub struct MultiCursor {
    primary: Selection,
    others: Vec<Selection>,
}

impl MultiCursor {
    pub fn single(selection: Selection) -> Self {
        Self {
            primary: selection,
            others: Vec::new(),
        }
    }

    pub fn primary(&self) -> Selection {
        self.primary
    }

    pub fn set_primary(&mut self, selection: Selection) {
        self.primary = selection;
    }

    /// Collapse back to a single selection (e.g. on a plain click).
    pub fn reset(&mut self, selection: Selection) {
        self.primary = selection;
        self.others.clear();
    }

    pub fn count(&self) -> usize {
        1 + self.others.len()
    }

    pub fn selections(&self) -> impl Iterator<Item = Selection> + '_ {
        std::iter::once(self.primary).chain(self.others.iter().copied())
    }

    /// Add a caret on the line below the lowest caret, at the same column.
    pub fn add_below(&mut self, buffer: &TextBuffer) -> bool {
        let Some(lowest) = self
            .selections()
            .max_by_key(|selection| selection.head.line)
        else {
            return false;
        };
        let line = lowest.head.line + 1;
        if line >= buffer.len_lines() {
            return false;
        }
        let mut cursor = Cursor::new(line, lowest.head.col);
        cursor.clamp(buffer);
        if self
            .selections()
            .any(|selection| selection.is_empty() && selection.head == cursor)
        {
            return false;
        }
        self.others.push(Selection::caret(cursor));
        true
    }

    /// Add a caret on the line above the highest caret, at the same column.
    pub fn add_above(&mut self, buffer: &TextBuffer) -> bool {
        let Some(highest) = self
            .selections()
            .min_by_key(|selection| selection.head.line)
        else {
            return false;
        };
        if highest.head.line == 0 {
            return false;
        }
        let mut cursor = Cursor::new(highest.head.line - 1, highest.head.col);
        cursor.clamp(buffer);
        if self
            .selections()
            .any(|selection| selection.is_empty() && selection.head == cursor)
        {
            return false;
        }
        self.others.push(Selection::caret(cursor));
        true
    }

    /// Remove the most recently added secondary caret.
    pub fn remove_last(&mut self) -> bool {
        self.others.pop().is_some()
    }

    /// Insert `text` at every caret, replacing any selection.
    pub fn insert(&mut self, buffer: &mut TextBuffer, text: &str) {
        let ranges: Vec<Option<(usize, usize)>> = self
            .selections()
            .map(|selection| Some(selection.range(buffer)))
            .collect();
        self.apply(buffer, text, ranges);
    }

    /// Backspace at every caret (deleting the selection, or one char before).
    pub fn backspace(&mut self, buffer: &mut TextBuffer) {
        let ranges: Vec<Option<(usize, usize)>> = self
            .selections()
            .map(|selection| {
                let (start, end) = selection.range(buffer);
                if start != end {
                    Some((start, end))
                } else if start > 0 {
                    Some((start - 1, start))
                } else {
                    None
                }
            })
            .collect();
        self.apply(buffer, "", ranges);
    }

    /// Delete at every caret (deleting the selection, or one char after).
    pub fn delete(&mut self, buffer: &mut TextBuffer) {
        let total = buffer.len_chars();
        let ranges: Vec<Option<(usize, usize)>> = self
            .selections()
            .map(|selection| {
                let (start, end) = selection.range(buffer);
                if start != end {
                    Some((start, end))
                } else if start < total {
                    Some((start, start + 1))
                } else {
                    None
                }
            })
            .collect();
        self.apply(buffer, "", ranges);
    }

    fn apply(&mut self, buffer: &mut TextBuffer, text: &str, ranges: Vec<Option<(usize, usize)>>) {
        let inserted = text.chars().count() as isize;

        // Normalize: sort by start, drop exact duplicates and overlaps.
        let mut sorted: Vec<(usize, usize)> = ranges
            .into_iter()
            .flatten()
            .map(|(a, b)| (a.min(b), a.max(b)))
            .collect();
        sorted.sort_by_key(|(start, _)| *start);

        let mut unique: Vec<(usize, usize)> = Vec::new();
        for (start, end) in sorted {
            if unique.iter().any(|&(a, b)| a == start && b == end) {
                continue;
            }
            if let Some(&(_, previous_end)) = unique.last() {
                if start < previous_end {
                    continue; // overlapping edit: keep the first
                }
            }
            unique.push((start, end));
        }
        if unique.is_empty() {
            return;
        }

        let deltas: Vec<isize> = unique
            .iter()
            .map(|(start, end)| inserted - (*end as isize - *start as isize))
            .collect();

        for (start, end) in unique.iter().rev() {
            buffer.replace(*start, *end, text);
        }

        let mut selections = Vec::with_capacity(unique.len());
        for (index, (start, _)) in unique.iter().enumerate() {
            let shift: isize = deltas.iter().take(index).sum();
            let caret = (*start as isize + inserted + shift).max(0) as usize;
            selections.push(Selection::caret(Cursor::from_char_index(buffer, caret)));
        }

        self.primary = selections[0];
        self.others = selections.into_iter().skip(1).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(text: &str) -> TextBuffer {
        TextBuffer::from_str(text)
    }

    #[test]
    fn inserts_at_every_caret() {
        let mut buffer = buffer("aaa\nbbb");
        let mut cursors = MultiCursor::single(Selection::caret(Cursor::new(0, 0)));
        assert!(cursors.add_below(&buffer));
        assert_eq!(cursors.count(), 2);

        cursors.insert(&mut buffer, "X");
        assert_eq!(buffer.text(), "Xaaa\nXbbb");
        assert_eq!(cursors.count(), 2);
    }

    #[test]
    fn insert_replaces_selections() {
        let mut buffer = buffer("hello world");
        let selection = Selection {
            anchor: Cursor::new(0, 0),
            head: Cursor::new(0, 5),
        };
        MultiCursor::single(selection).insert(&mut buffer, "hi");
        assert_eq!(buffer.text(), "hi world");
    }

    #[test]
    fn backspace_deletes_at_each_caret() {
        let mut buffer = buffer("aa\nbb");
        let mut cursors = MultiCursor::single(Selection::caret(Cursor::new(0, 1)));
        assert!(cursors.add_below(&buffer));
        cursors.backspace(&mut buffer);
        assert_eq!(buffer.text(), "a\nb");
    }

    #[test]
    fn delete_removes_forward() {
        let mut buffer = buffer("ab\ncd");
        let mut cursors = MultiCursor::single(Selection::caret(Cursor::new(0, 0)));
        assert!(cursors.add_below(&buffer));
        cursors.delete(&mut buffer);
        assert_eq!(buffer.text(), "b\nd");
    }

    #[test]
    fn add_and_remove_secondary_cursors() {
        let buffer = buffer("one\ntwo\nthree");
        let mut cursors = MultiCursor::single(Selection::caret(Cursor::new(0, 1)));
        assert!(cursors.add_below(&buffer));
        assert!(cursors.add_below(&buffer));
        assert_eq!(cursors.count(), 3);
        assert!(cursors.remove_last());
        assert_eq!(cursors.count(), 2);
        // Can't add below the last line.
        let mut at_end = MultiCursor::single(Selection::caret(Cursor::new(2, 0)));
        assert!(!at_end.add_below(&buffer));
    }

    #[test]
    fn duplicate_carets_are_not_double_inserted() {
        let mut buffer = buffer("ab");
        let mut cursors = MultiCursor::single(Selection::caret(Cursor::new(0, 1)));
        // Same caret added twice via add_above/below should be rejected.
        assert!(!cursors.add_below(&buffer));
        cursors.insert(&mut buffer, "X");
        assert_eq!(buffer.text(), "aXb");
    }
}
